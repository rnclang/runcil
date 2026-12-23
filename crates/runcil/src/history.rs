//! `runcil history` (`spec/tool.md`, section "history"): lists the records of
//! runs in a directory and shows one of them.
//!
//! A program writes the record of its run (section "The record of a run").
//! This module only reads. The schemas of `spec/history/` define the lines.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rcl_diag::one_line;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::print::{message, print};
use crate::{Failure, status};

/// The variable that names the directory of the records.
const HISTORY_VAR: &str = "RUNCIL_HISTORY";

/// The version of the format of a record.
const VERSION: u32 = 1;

/// The records that the command line asks for.
#[derive(Clone, Copy)]
enum Select<'a> {
    /// All of them, as a list.
    List,
    /// The newest one.
    Last,
    /// The one of the run with this id.
    Id(&'a str),
}

/// `runcil history [--history=dir] [--last | id]`.
pub fn history(args: &[&str]) -> Result<u8, Failure> {
    let (dir, select) = options(args)?;
    let named = dir.is_some();
    let dir = match dir {
        Some(dir) => PathBuf::from(dir),
        None => default_dir().map_err(Failure::Input)?,
    };
    let files = match files(&dir) {
        // The first run on a machine creates the default directory.
        Err(e) if !named && e.kind() == io::ErrorKind::NotFound => Vec::new(),
        files => files.map_err(|e| Failure::Input(format!("{}: {e}", dir.display())))?,
    };
    let mut records = Vec::new();
    for (id, path) in files {
        if matches!(select, Select::Id(wanted) if wanted != id) {
            continue;
        }
        match read(&path) {
            Ok(record) => records.push((id, record)),
            Err(e) => warn(&format!("{} is passed over: {e}", path.display())),
        }
    }
    // The name of a file holds whole seconds, and two runs can start in one.
    records.sort_by(|(a, x), (b, y)| {
        (moment(&x.start.started), a).cmp(&(moment(&y.start.started), b))
    });
    let text = match (select, records.last()) {
        (Select::Id(id), None) => {
            return Err(Failure::Input(format!(
                "no record in {} has the id {id:?}",
                dir.display()
            )));
        }
        (_, None) => {
            message(&format!("runcil: {} holds no record", dir.display()));
            String::new()
        }
        (Select::List, Some(_)) => list(&records),
        (Select::Last | Select::Id(_), Some((id, record))) => show(id, record),
    };
    print(&text).map_err(|e| Failure::Input(e.to_string()))?;
    Ok(status::OK)
}

/// Reads the command line: the directory of `--history`, and the records.
fn options<'a>(args: &[&'a str]) -> Result<(Option<&'a str>, Select<'a>), Failure> {
    let mut dir = None;
    let mut last = false;
    let mut id = None;
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with('-') => (name, Some(value)),
            _ => (arg, None),
        };
        match name {
            "--history" => {
                let value = inline
                    .or_else(|| rest.next())
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| Failure::Usage("--history needs a directory".to_owned()))?;
                if dir.replace(value).is_some() {
                    return Err(Failure::Usage("--history is given twice".to_owned()));
                }
            }
            "--last" if inline.is_some() => {
                return Err(Failure::Usage("--last takes no value".to_owned()));
            }
            "--last" if last => return Err(Failure::Usage("--last is given twice".to_owned())),
            "--last" => last = true,
            _ if arg.starts_with('-') => {
                return Err(Failure::Usage(format!("unknown option {arg:?} of history")));
            }
            _ => {
                if id.replace(arg).is_some() {
                    return Err(Failure::Usage(
                        "history takes one id; --history=dir names a directory".to_owned(),
                    ));
                }
            }
        }
    }
    let select = match (last, id) {
        (true, Some(_)) => {
            return Err(Failure::Usage(
                "history takes --last or an id, not both".to_owned(),
            ));
        }
        (true, None) => Select::Last,
        (false, Some(id)) => Select::Id(id),
        (false, None) => Select::List,
    };
    Ok((dir, select))
}

/// The directory where a run without `--history` writes (`spec/tool.md`,
/// section "The directory").
fn default_dir() -> Result<PathBuf, String> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(dir) = var(HISTORY_VAR).filter(|dir| dir != "off") {
        return Ok(PathBuf::from(dir));
    }
    if let Some(dir) = var("XDG_STATE_HOME").map(PathBuf::from)
        && dir.is_absolute()
    {
        return Ok(dir.join("runcil/history"));
    }
    // SAFETY: geteuid takes no argument, reads no memory and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return Ok(PathBuf::from(if cfg!(target_os = "macos") {
            "/var/db/runcil/history"
        } else {
            "/var/lib/runcil/history"
        }));
    }
    var("HOME")
        .map(|home| PathBuf::from(home).join(".local/state/runcil/history"))
        .ok_or_else(|| "HOME is not set; --history names the directory of the records".to_owned())
}

/// The files of `dir` whose names have the form of a record, with their ids.
fn files(dir: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if let Some(id) = entry.file_name().to_str().and_then(run_id) {
            files.push((id.to_owned(), entry.path()));
        }
    }
    Ok(files)
}

/// The id in the name of a record, `YYYYMMDDTHHMMSSZ-id.jsonl`, or `None`
/// for a name of another form.
fn run_id(name: &str) -> Option<&str> {
    let (time, id) = name.strip_suffix(".jsonl")?.split_once('-')?;
    let valid = (1..=64).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    (valid && has_form(time, "00000000T000000Z")).then_some(id)
}

/// Whether `text` has a digit where `form` has `0`, and is `form` elsewhere.
fn has_form(text: &str, form: &str) -> bool {
    text.len() == form.len()
        && text.bytes().zip(form.bytes()).all(|(b, f)| match f {
            b'0' => b.is_ascii_digit(),
            _ => b == f,
        })
}

/// The record of one run.
struct Record {
    start: Start,
    /// The other lines. The last one is [`Line::End`], unless the run goes on
    /// or its program was killed.
    lines: Vec<Line>,
}

/// The first line of a record. A reader ignores a field that it does not
/// know.
#[derive(Deserialize)]
struct Start {
    record: String,
    version: u32,
    started: String,
    program: Program,
    args: Map<String, Value>,
    /// The tags of `--tags`, and those of `--skip-tags`.
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default, rename = "skipTags")]
    skip_tags: Vec<String>,
    user: String,
    machine: String,
}

#[derive(Deserialize)]
struct Program {
    entry: String,
    files: BTreeMap<String, String>,
}

/// A line after the first one.
#[derive(Deserialize)]
#[serde(tag = "record", rename_all = "lowercase")]
enum Line {
    Step(Step),
    Handler(Handler),
    Host(Host),
    End(End),
}

#[derive(Deserialize)]
struct Step {
    time: String,
    at: String,
    operation: String,
    module: Option<String>,
    title: Option<String>,
    index: Option<u64>,
    key: Option<String>,
    machine: Option<String>,
    status: String,
    changed: Option<bool>,
    error: Option<Error>,
}

#[derive(Deserialize)]
struct Handler {
    time: String,
    at: String,
    name: String,
    machine: String,
}

#[derive(Deserialize)]
struct Host {
    time: String,
    name: String,
    outcome: String,
    error: Option<Error>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct End {
    ended: String,
    status: String,
    exit_status: u8,
    steps: Counts,
    error: Option<Error>,
}

#[derive(Deserialize)]
struct Counts {
    ok: u64,
    changed: u64,
    failed: u64,
    skipped: u64,
}

/// A failure. A host has only a code, and only the end has a position.
#[derive(Deserialize)]
struct Error {
    code: String,
    message: Option<String>,
    at: Option<String>,
    /// Where it happened inside an operation that is a module.
    inside: Option<String>,
    #[serde(default)]
    frames: Vec<String>,
}

/// Reads a record. The error says why its first line cannot be read. Another
/// line that is not valid is left out with a warning.
fn read(path: &Path) -> Result<Record, String> {
    // Opening a pipe would wait for its writer.
    if !fs::metadata(path).map_err(|e| e.to_string())?.is_file() {
        return Err("it is not a regular file".to_owned());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    // The program ended while it wrote a line without a line feed.
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let mut lines = bytes[..end].split_inclusive(|b| *b == b'\n');
    let first = lines.next().ok_or("it has no complete line")?;
    let start: Start =
        serde_json::from_slice(first).map_err(|e| format!("its first line is not valid: {e}"))?;
    if start.record != "start" {
        return Err("its first line is not the start of a run".to_owned());
    }
    if start.version != VERSION {
        return Err(format!(
            "the version {} of its format is not known",
            start.version
        ));
    }
    if moment(&start.started).is_none() {
        return Err("its start time is not valid".to_owned());
    }
    let mut record = Record {
        start,
        lines: Vec::new(),
    };
    for (number, line) in (2..).zip(lines) {
        match serde_json::from_slice(line) {
            Ok(line) => record.lines.push(line),
            Err(e) => warn(&format!(
                "line {number} of {} is left out: {e}",
                path.display()
            )),
        }
    }
    Ok(record)
}

/// Prints a warning. Its text can hold a piece of a record.
fn warn(text: &str) {
    message(&format!("runcil: warning: {}", one_line(text)));
}

impl Record {
    fn end(&self) -> Option<&End> {
        self.lines.iter().find_map(|line| match line {
            Line::End(end) => Some(end),
            _ => None,
        })
    }

    fn status(&self) -> &str {
        self.end().map_or("running", |end| &end.status)
    }

    /// The number of steps that changed something. Before the end it is the
    /// number of lines of steps that succeeded, because such a step has a
    /// line only if it changed something.
    fn changed(&self) -> u64 {
        match self.end() {
            Some(end) => end.steps.changed,
            None => {
                let changed =
                    |line: &&Line| matches!(line, Line::Step(step) if step.status == "success");
                self.lines.iter().filter(changed).count() as u64
            }
        }
    }
}

/// A time in UTC in a form that sorts: the seconds, then the fraction without
/// the zeros at its end, because the number of its digits is not fixed.
/// `None` if the text is no such time.
fn moment(time: &str) -> Option<(&str, &str)> {
    let time = time.strip_suffix('Z')?;
    let (seconds, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let valid = has_form(seconds, "0000-00-00T00:00:00")
        && !fraction.is_empty()
        && fraction.bytes().all(|b| b.is_ascii_digit());
    valid.then_some((seconds, fraction.trim_end_matches('0')))
}

/// One line for each record, in columns.
fn list(records: &[(String, Record)]) -> String {
    let mut rows = vec![
        [
            "ID", "STARTED", "USER", "MACHINE", "ENTRY", "STATUS", "CHANGED",
        ]
        .map(str::to_owned),
    ];
    rows.extend(records.iter().map(|(id, record)| {
        [
            id.clone(),
            one_line(&record.start.started),
            one_line(&record.start.user),
            one_line(&record.start.machine),
            one_line(&record.start.program.entry),
            one_line(record.status()),
            record.changed().to_string(),
        ]
    }));
    let width = |column: usize| {
        rows.iter()
            .map(|row| row[column].chars().count())
            .max()
            .unwrap_or(0)
    };
    let widths: Vec<usize> = (0..rows[0].len()).map(width).collect();
    let mut out = String::new();
    for row in &rows {
        let mut line = String::new();
        for (cell, &width) in row.iter().zip(&widths) {
            let _ = write!(line, "{cell:width$}  ");
        }
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out
}

/// One record: the facts of its first line, its other lines, and its end.
fn show(id: &str, record: &Record) -> String {
    let start = &record.start;
    let mut out = String::new();
    fact(&mut out, "id", id);
    fact(&mut out, "started", &start.started);
    fact(&mut out, "user", &start.user);
    fact(&mut out, "machine", &start.machine);
    fact(&mut out, "entry", &start.program.entry);
    for (path, digest) in &start.program.files {
        fact(&mut out, "file", &format!("{path} sha256:{digest}"));
    }
    for (name, value) in &start.args {
        fact(&mut out, "arg", &format!("{name} = {value}"));
    }
    let selection: Vec<_> = [("--tags", &start.tags), ("--skip-tags", &start.skip_tags)]
        .into_iter()
        .filter(|(_, tags)| !tags.is_empty())
        .map(|(option, tags)| format!("{option}={}", tags.join(",")))
        .collect();
    if !selection.is_empty() {
        fact(&mut out, "tags", &selection.join(" "));
    }
    for line in &record.lines {
        match line {
            Line::Step(step) => fact(&mut out, "step", &self::step(step)),
            Line::Handler(handler) => fact(
                &mut out,
                "handler",
                &format!(
                    "{}  pending  {} at {} on {}",
                    handler.time, handler.name, handler.at, handler.machine
                ),
            ),
            Line::Host(host) => {
                let error = host.error.as_ref();
                let error = error.map_or(String::new(), |e| format!(": {}", failure(e)));
                let line = format!("{}  {}  {}{error}", host.time, host.outcome, host.name);
                fact(&mut out, "host", &line);
            }
            Line::End(end) => self::end(&mut out, end),
        }
    }
    if record.end().is_none() {
        fact(&mut out, "status", record.status());
    }
    out
}

/// A line of the text of [`show`].
fn fact(out: &mut String, name: &str, value: &str) {
    let _ = writeln!(out, "{name:<9}{}", one_line(value));
}

fn step(step: &Step) -> String {
    let outcome = match (step.status.as_str(), step.changed) {
        ("success", Some(_)) => "changed",
        ("success", None) => "changed?",
        ("failed", Some(true)) => "failed, changed",
        (status, _) => status,
    };
    let mut out = format!("{}  {outcome}  {}", step.time, step.operation);
    match (&step.key, step.index) {
        (Some(key), _) => out += &format!("[{key:?}]"),
        (None, Some(index)) => out += &format!("[{index}]"),
        (None, None) => {}
    }
    if let Some(module) = &step.module {
        out += &format!(" {module}");
    }
    out += &format!(" at {}", step.at);
    if let Some(machine) = &step.machine {
        out += &format!(" on {machine}");
    }
    if let Some(title) = &step.title {
        out += &format!(": {title}");
    }
    if let Some(error) = &step.error {
        out += &format!(": {}", failure(error));
    }
    out
}

fn end(out: &mut String, end: &End) {
    let Counts {
        ok,
        changed,
        failed,
        skipped,
    } = end.steps;
    fact(out, "ended", &end.ended);
    let status = format!("{}, exit status {}", end.status, end.exit_status);
    fact(out, "status", &status);
    let steps = format!("{ok} ok, {changed} changed, {failed} failed, {skipped} skipped");
    fact(out, "steps", &steps);
    if let Some(error) = &end.error {
        fact(out, "error", &failure(error));
        for frame in &error.frames {
            fact(out, "frame", frame);
        }
    }
}

fn failure(error: &Error) -> String {
    let mut out = error.code.clone();
    if let Some(at) = &error.at {
        out += &format!(" at {at}");
    }
    if let Some(inside) = &error.inside {
        out += &format!(" inside {inside}");
    }
    if let Some(message) = &error.message {
        out += &format!(": {message}");
    }
    out
}
