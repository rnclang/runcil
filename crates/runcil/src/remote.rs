//! `runcil run --remote`, `runcil attach` and `runcil cancel` (tool.md of
//! rnclang/rnclang, section "A run on a remote machine").
//!
//! The program of the scenario runs on the other machine and belongs to it.
//! This tool copies it there, starts it once, and shows the bytes of its
//! report. After a lost connection it asks for the bytes behind the last one
//! that it has.

mod call;
mod screen;
pub mod signals;

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{IsTerminal, Write as _};
use std::os::fd::AsFd as _;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use rcl_project::Manifest;
use rcl_toolchain::Target;
use sha2::{Digest, Sha256};

use crate::print::{message, progress};
use crate::secrets::{self, Moving};
use crate::{Failure, status};
use call::{Broken, Call, Host, quote};
use screen::Screen;

const WHO: &str = include_str!("remote/who.sh");
const COMMON: &str = include_str!("remote/common.sh");
const PROBE: &str = include_str!("remote/probe.sh");
const UPLOAD: &str = include_str!("remote/upload.sh");
const START: &str = include_str!("remote/start.sh");
const ATTACH: &str = include_str!("remote/attach.sh");
const CANCEL: &str = include_str!("remote/cancel.sh");

/// The seconds between the tries to connect again. The last one repeats.
const DELAYS: [u64; 4] = [1, 2, 5, 10];

/// How often the copy of a program is continued without a new byte on the
/// machine.
const COPIES: usize = 5;

/// A machine with the directory of the runs on it.
pub struct Place {
    host: Host,
    /// `--remote-dir`.
    dir: Option<String>,
}

/// A program for the machine.
pub struct Program<'a> {
    pub bytes: &'a [u8],
    pub args: Args<'a>,
}

/// The command line of a program on another machine.
#[derive(Default)]
pub struct Args<'a> {
    /// The arguments of the run.
    pub words: Vec<Word>,
    /// More arguments of the check of the command line: the options that name
    /// secrets, whose values this tool obtains.
    pub check: Vec<&'a str>,
    /// The files that the arguments name.
    pub files: Vec<Copied>,
    /// The place among the files of an inventory that this tool read. The
    /// program gets it open.
    pub inventory: Option<usize>,
    /// Whether the program gets values of secrets.
    pub secrets: bool,
    /// Whether the terminal of this tool shows no colors.
    pub no_color: bool,
    /// Whether the program prints a text, such as its help, and runs nothing.
    pub prints: bool,
    /// The variables of this tool that hold secrets. No process of the
    /// scenario gets them (secrets.md, section 8).
    pub hidden: Vec<OsString>,
}

/// An argument of the program.
pub enum Word {
    Text(String),
    /// An option, with `=`, whose value is the path of a file on the machine.
    File(&'static str, usize),
}

/// A file of this computer that the program reads on the machine.
pub struct Copied {
    /// The path as the command line has it.
    pub path: String,
    pub text: String,
}

impl Copied {
    /// The path below the directory of the run. The name stays, because its
    /// end says what the file is.
    fn place(&self, index: usize) -> String {
        let name = Path::new(&self.path).file_name();
        let name = name.map_or("file".into(), |n| n.to_string_lossy());
        format!("files/{index}/{name}")
    }
}

/// Without its comments. A machine reads a script byte by byte.
fn stripped(script: &str) -> String {
    let lines = script.lines();
    lines
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(|line| [line, "\n"])
        .collect()
}

/// The time for a person.
fn elapsed(time: Duration) -> String {
    match time.as_secs() {
        s @ 0..60 => format!("{s} s"),
        s @ 60..3600 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{} h {} min", s / 3600, s / 60 % 60),
    }
}

impl Place {
    /// The machine of `--remote` or of the argument `host`.
    pub fn new(host: &str, dir: Option<&str>) -> Result<Place, Failure> {
        if dir == Some("") {
            return Err(Failure::Usage("--remote-dir needs a path".to_owned()));
        }
        Ok(Place {
            host: Host::new(host)?,
            dir: dir.map(str::to_owned),
        })
    }

    /// Whether it is the machine of the tool.
    pub fn local(&self) -> bool {
        self.host.local()
    }

    /// The script `body` with its functions and the variables `values`.
    fn script(&self, values: &[(&str, &str)], functions: &str, body: &str) -> String {
        let who = stripped(WHO);
        let mut script = format!("rr_dir={}\n", quote(self.dir.as_deref().unwrap_or("")));
        // The shell of this machine starts in the directory of the tool.
        script += if self.local() {
            "rr_home=$PWD\n"
        } else {
            "rr_home=\n"
        };
        for (name, value) in values {
            let _ = writeln!(script, "{name}={}", quote(value));
        }
        let _ = writeln!(script, "rr_functions={}", quote(&who));
        script + &who + &stripped(COMMON) + functions + &stripped(body)
    }

    /// An error of the machine or of the connection.
    fn failed(&self, text: &str) -> Failure {
        Failure::Input(format!("{}: {text}", self.host.name))
    }

    /// An error before the run has started.
    fn broken(&self, broken: Broken) -> Failure {
        match broken {
            Broken::Lost(why) => self.failed(&format!("the connection failed: {why}")),
            Broken::Signal => Failure::Error("a signal ended the command".to_owned()),
        }
    }

    /// The next line of `call`. A line `fail` is an error of the machine.
    fn answer(&self, call: &mut Call) -> Result<Result<(String, String), Broken>, Failure> {
        let line = match call.line() {
            Ok(line) => line,
            Err(broken) => return Ok(Err(broken)),
        };
        let (word, rest) = line.split_once(' ').unwrap_or((&line, ""));
        match word {
            "fail" => Err(self.failed(rest)),
            _ => Ok(Ok((word.to_owned(), rest.to_owned()))),
        }
    }

    /// A call before the run has started.
    fn call(&self, script: &str, large: bool) -> Result<Call, Failure> {
        self.host.call(script, large, &[]).map_err(Failure::Input)
    }

    fn strange(&self, word: &str) -> Failure {
        self.failed(&format!("the answer {word:?} is not known"))
    }

    /// Asks the machine what it is, and whether it can hold a run.
    pub fn target(&self) -> Result<Target, Failure> {
        let script = self.script(&[], "", PROBE);
        let mut call = self.call(&script, false)?;
        call.finish();
        let (word, system) = self.answer(&mut call)?.map_err(|b| self.broken(b))?;
        if word != "system" {
            return Err(self.strange(&word));
        }
        let name = match system.as_str() {
            "Linux x86_64" => "linux/amd64",
            "Linux aarch64" | "Linux arm64" => "linux/arm64",
            "Darwin x86_64" => "darwin/amd64",
            "Darwin arm64" => "darwin/arm64",
            _ => {
                return Err(self.failed(&format!("runcil builds no programs for {system}")));
            }
        };
        Target::parse(name).map_err(|e| Failure::Error(e.0))
    }

    /// Copies the program to the machine, unless it is there.
    fn upload(&self, program: &[u8], digest: &str, id: &str, show: bool) -> Result<(), Failure> {
        let size = program.len().to_string();
        let sum = format!("{} {size}", checksum(program));
        let values = [
            ("rr_digest", digest),
            ("rr_bytes", &size),
            ("rr_sum", &sum),
            ("rr_id", id),
        ];
        let script = self.script(&values, "", UPLOAD);
        let show = show && std::io::stderr().is_terminal();
        let mut best = None;
        let mut stuck = 0;
        loop {
            let mut call = self.call(&script, true)?;
            let result = self.copy(&mut call, program, &mut best, &mut stuck, show);
            if show {
                progress("");
            }
            let why = match result? {
                Ok(true) => return Ok(()),
                Ok(false) => "the copy of the program is not complete".to_owned(),
                Err(Broken::Lost(why)) => why,
                Err(broken) => return Err(self.broken(broken)),
            };
            stuck += 1;
            // Without one good connection there is nothing to go on with.
            if stuck >= COPIES || best.is_none() && stuck > 1 {
                return Err(self.broken(Broken::Lost(why)));
            }
            std::thread::sleep(Duration::from_secs(DELAYS[stuck.min(DELAYS.len()) - 1]));
        }
    }

    /// One try of [`Place::upload`]. Gives whether the machine has the whole
    /// program. `best` is the largest number of bytes that it had, once it has
    /// answered, and `stuck` starts again when there are more.
    fn copy(
        &self,
        call: &mut Call,
        program: &[u8],
        best: &mut Option<usize>,
        stuck: &mut usize,
        show: bool,
    ) -> Result<Result<bool, Broken>, Failure> {
        let from = match self.answer(call)? {
            Err(broken) => return Ok(Err(broken)),
            Ok((word, _)) if word == "there" => return Ok(Ok(true)),
            Ok((word, rest)) if word == "from" => rest.parse().unwrap_or(0),
            Ok((word, _)) => return Err(self.strange(&word)),
        };
        if best.is_none_or(|best| from > best) {
            *best = Some(from);
            *stuck = 0;
        }
        let mut done = from;
        for piece in program[from.min(program.len())..].chunks(64 << 10) {
            if show {
                let megabytes = |n: usize| n as f64 / 1e6;
                progress(&format!(
                    "Copying the program to {}: {:.1} of {:.1} MB",
                    self.host.name,
                    megabytes(done),
                    megabytes(program.len())
                ));
            }
            if call.send(piece).is_err() {
                break;
            }
            done += piece.len();
        }
        call.finish();
        match self.answer(call)? {
            Err(broken) => Ok(Err(broken)),
            Ok((word, _)) => match word.as_str() {
                "there" => Ok(Ok(true)),
                "short" | "damaged" => Ok(Ok(false)),
                _ => Err(self.strange(&word)),
            },
        }
    }

    /// Runs `program` on the machine and shows its report to the end.
    /// `secrets` gives the values of the secrets as the text of one JSON
    /// object, once the program has checked its command line.
    pub fn run(
        &self,
        program: &Program<'_>,
        show: bool,
        secrets: &dyn Fn() -> Result<String, Failure>,
    ) -> Result<u8, Failure> {
        let digest = hex(&Sha256::digest(program.bytes));
        let id = uuid()?;
        self.upload(program.bytes, &digest, &id, show)?;
        let functions = program.args.functions(&id);
        let flag = |on: bool| if on { "1" } else { "" };
        let script = |watch: &Watch<'_>| {
            let from = watch.at.to_string();
            let values = [
                ("rr_id", &*id),
                ("rr_digest", &digest),
                ("rr_from", &from),
                ("rr_secrets", flag(program.args.secrets)),
                ("rr_plain", flag(program.args.no_color)),
                ("rr_prints", flag(program.args.prints)),
            ];
            match may_start(watch.started, watch.sent, SystemTime::now()) {
                true => self.script(&values, &functions, START),
                false => self.script(&values, "", ATTACH),
            }
        };
        let mut watch = Watch::new(self, Some(id.clone()));
        watch.files = &program.args.files;
        watch.secrets = program.args.secrets.then_some(secrets);
        watch.hidden = &program.args.hidden;
        watch.screen.says_nothing(!show);
        watch.follow(&script)
    }

    /// Shows the run `id`, or the newest one, from its beginning.
    fn attach(&self, id: Option<&str>) -> Result<u8, Failure> {
        let script = |watch: &Watch<'_>| {
            let from = watch.at.to_string();
            let id = watch.id.as_deref().unwrap_or("");
            self.script(&[("rr_id", id), ("rr_from", &from)], "", ATTACH)
        };
        Watch::new(self, id.map(str::to_owned)).follow(&script)
    }

    /// Asks the run `id` to end.
    fn cancel(&self, id: &str) -> Result<u8, Failure> {
        let script = self.script(&[("rr_id", id)], "", CANCEL);
        let mut call = self.call(&script, false)?;
        call.finish();
        let (word, _) = self.answer(&mut call)?.map_err(|b| self.broken(b))?;
        match word.as_str() {
            "ended" => message(&format!("runcil: the run {id} has ended already")),
            "canceled" => message(&format!(
                "runcil: the run {id} is asked to end. {} shows its end",
                self.command("attach", id)
            )),
            _ => return Err(self.strange(&word)),
        }
        Ok(status::OK)
    }

    /// The command line of `attach` or `cancel` for a person.
    fn command(&self, command: &str, id: &str) -> String {
        let word = |text: &str| {
            let safe = |c: char| c.is_ascii_alphanumeric() || "@%_+=:,./-".contains(c);
            match text.chars().all(safe) {
                true => text.to_owned(),
                false => quote(text),
            }
        };
        let dir = self.dir.as_deref();
        let dir = dir.map_or(String::new(), |d| format!("--remote-dir={} ", word(d)));
        format!("runcil {command} {dir}{} {id}", word(&self.host.name))
    }
}

impl<'a> Args<'a> {
    /// The command line `args` for the program with `interface` on another
    /// machine. The files that it names come from this computer. `inventory` is the
    /// text of one that this tool read, and `show` is whether the report is
    /// for a person.
    pub fn new(
        interface: &secrets::Interface,
        manifest: &Manifest,
        args: &[&'a str],
        inventory: Option<String>,
        show: bool,
    ) -> Result<Args<'a>, Failure> {
        let moved = secrets::moved(interface, manifest, args);
        let terminal = show && std::io::stderr().is_terminal();
        let mut out = Args {
            check: moved.secrets,
            secrets: moved.asks,
            prints: moved.prints,
            hidden: moved.hidden,
            no_color: std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
            ..Args::default()
        };
        if !moved.progress {
            let form = if terminal { "terminal" } else { "lines" };
            out.words.push(Word::Text(format!("--progress={form}")));
        }
        let mut read = inventory;
        for word in moved.rest {
            let (option, path) = match word {
                Moving::Text(text) => {
                    out.words.push(Word::Text(text.to_owned()));
                    continue;
                }
                Moving::File(option, path) => (option, path),
            };
            let index = out.files.len();
            let own = option == "--inventory=" && read.is_some();
            let text = match read.take_if(|_| own) {
                Some(text) => {
                    out.inventory = Some(index);
                    text
                }
                None => {
                    out.words.push(Word::File(option, index));
                    match (path, option) {
                        ("-", "--inventory=") => std::io::read_to_string(std::io::stdin()),
                        _ => std::fs::read_to_string(path),
                    }
                    .map_err(|e| Failure::Input(format!("{path} cannot be read: {e}")))?
                }
            };
            if text.contains('\0') {
                return Err(Failure::Input(format!("{path} is no text")));
            }
            let path = path.to_owned();
            out.files.push(Copied { path, text });
        }
        Ok(out)
    }

    /// The functions `rr_files` and `rr_program` of start.sh.
    fn functions(&self, id: &str) -> String {
        let mut text = "rr_files() {\n\t:".to_owned();
        for (index, file) in self.files.iter().enumerate() {
            let place = file.place(index);
            let _ = write!(
                text,
                " &&\n\tmkdir -p \"$rr_run\"/files/{index} &&\n\tprintf %s {} >\"$rr_run\"/{}",
                quote(&file.text),
                quote(&place)
            );
        }
        let _ = write!(text, "\n}}\nrr_program() {{\n\t\"$@\" --runcil:run={id}");
        if self.secrets {
            text.push_str(" --secrets-fd=3");
        }
        if self.inventory.is_some() {
            text.push_str(" --runcil:inventory=4");
        }
        for word in &self.words {
            let _ = match word {
                Word::Text(word) => write!(text, " {}", quote(word)),
                Word::File(option, index) => {
                    let place = self.files[*index].place(*index);
                    write!(text, " {option}\"$rr_run\"/{}", quote(&place))
                }
            };
        }
        if let Some(index) = self.inventory {
            let place = self.files[index].place(index);
            let _ = write!(text, " 4<\"$rr_run\"/{}", quote(&place));
        }
        text.push_str("\n}\nrr_check() {\n\trr_program \"$@\"");
        for word in &self.check {
            let _ = write!(text, " {}", quote(word));
        }
        text.push_str("\n}\n");
        text
    }
}

/// How a run ended.
enum End {
    /// With this exit status of its program.
    Status(String),
    /// Something ended the program.
    Gone,
}

/// Whether a call may start the run. The report of a run that ended long ago
/// can be gone, and a start would run the scenario again. If the connection
/// was lost during the start, the machine knows for a day whether the run has
/// started. The clock of the system also counts the time in which this
/// computer sleeps.
fn may_start(started: bool, sent: Option<SystemTime>, now: SystemTime) -> bool {
    const DAY: Duration = Duration::from_secs(86_400);
    let recent = |sent| now.duration_since(sent).is_ok_and(|time| time < DAY);
    !started && sent.is_none_or(recent)
}

/// A run that this tool shows.
struct Watch<'a> {
    place: &'a Place,
    /// The id, once it is known.
    id: Option<String>,
    files: &'a [Copied],
    /// Gives the secrets once.
    secrets: Option<&'a dyn Fn() -> Result<String, Failure>>,
    /// Variables that no process of the scenario gets.
    hidden: &'a [OsString],
    /// The secrets, in one line.
    line: Option<String>,
    /// The directory of the run on the machine.
    dir: String,
    /// When this tool first sent the last line that the start needs.
    sent: Option<SystemTime>,
    /// Whether the machine said that the run has started.
    started: bool,
    /// The number of bytes of the report that this tool has.
    at: u64,
    /// When the last of them came.
    last: Instant,
    /// Since when the connection is lost, and why.
    lost: Option<(Instant, String)>,
    /// The number of tries since the last answer.
    tries: usize,
    screen: Screen<signals::Ends<std::io::Stderr>>,
    /// The output of the scenario.
    output: Vec<u8>,
}

impl<'a> Watch<'a> {
    fn new(place: &'a Place, id: Option<String>) -> Watch<'a> {
        Watch {
            place,
            id,
            files: &[],
            secrets: None,
            hidden: &[],
            line: None,
            dir: String::new(),
            sent: None,
            started: false,
            at: 0,
            last: Instant::now(),
            lost: None,
            tries: 0,
            screen: Screen::stderr(),
            output: Vec::new(),
        }
    }

    /// Calls the machine with `script` until the run has ended.
    fn follow(&mut self, script: &dyn Fn(&Watch<'_>) -> String) -> Result<u8, Failure> {
        loop {
            let call = self.place.host.call(&script(self), false, self.hidden);
            let broken = match call {
                Ok(mut call) => match self.listen(&mut call)? {
                    Ok(end) => return self.end(end),
                    Err(broken) => broken,
                },
                Err(why) if self.sent.is_some() || self.started => Broken::Lost(why),
                Err(why) => return Err(Failure::Input(why)),
            };
            match broken {
                Broken::Lost(why) if self.sent.is_some() || self.started => self.wait(why)?,
                Broken::Signal if self.sent.is_some() || self.started => return Err(self.left()),
                broken => return Err(self.place.broken(broken)),
            }
        }
    }

    /// Takes the answers of one call.
    fn listen(&mut self, call: &mut Call) -> Result<Result<End, Broken>, Failure> {
        loop {
            let (word, rest) = match self.place.answer(call)? {
                Ok(answer) => answer,
                Err(broken) => return Ok(Err(broken)),
            };
            self.tries = 0;
            if let Some((since, _)) = self.lost.take() {
                let time = elapsed(since.elapsed());
                self.screen.say(&format!(
                    "connected to {} again after {time}",
                    self.place.host.name
                ));
            }
            let count = || rest.parse::<u64>().map_err(|_| self.place.strange(&word));
            let mut bytes = Vec::new();
            match word.as_str() {
                "alive" => {}
                "dir" => self.dir = rest,
                "refused" => {
                    let (code, size) = rest.split_once(' ').unwrap_or(("", ""));
                    let size = size.parse().unwrap_or(0);
                    if let Err(broken) = call.bytes(size, &mut |b| bytes.extend_from_slice(b)) {
                        return Ok(Err(broken));
                    }
                    return Err(self.refused(code, &String::from_utf8_lossy(&bytes)));
                }
                "ready" => {
                    if self.line.is_none() {
                        let line = self.secrets.map_or(Ok(String::new()), |secrets| secrets());
                        self.line = Some(line? + "\n");
                    }
                    signals::hold();
                    self.sent.get_or_insert_with(SystemTime::now);
                    let _ = call.send(self.line.as_deref().unwrap_or("").as_bytes());
                    call.finish();
                }
                "started" | "run" => {
                    signals::hold();
                    call.finish();
                    self.started = true;
                    // Nothing needs them any more.
                    self.line = None;
                    if word == "run" {
                        self.id = Some(rest);
                    }
                }
                "report" => {
                    let count = count()?;
                    let (at, screen) = (&mut self.at, &mut self.screen);
                    let result = call.bytes(count, &mut |bytes| {
                        *at += bytes.len() as u64;
                        screen.report(bytes);
                    });
                    self.last = Instant::now();
                    if let Err(broken) = result {
                        return Ok(Err(broken));
                    }
                }
                "output" => {
                    let result = call.bytes(count()?, &mut |b| bytes.extend_from_slice(b));
                    if let Err(broken) = result {
                        return Ok(Err(broken));
                    }
                    self.output = bytes;
                }
                "status" => return Ok(Ok(End::Status(rest))),
                "gone" => return Ok(Ok(End::Gone)),
                _ => return Err(self.place.strange(&word)),
            }
        }
    }

    /// The error of the program about its command line. It names the files on
    /// the machine, and a person knows those of this computer.
    fn refused(&self, code: &str, text: &str) -> Failure {
        let mut text = text.trim_end().to_owned();
        for (index, file) in self.files.iter().enumerate() {
            text = text.replace(&format!("{}/{}", self.dir, file.place(index)), &file.path);
        }
        match code {
            "2" => Failure::Refused(text),
            _ => self.place.failed(&format!(
                "the program does not run there (status {code}): {text}"
            )),
        }
    }

    /// Says that the connection is lost, and waits before the next try.
    fn wait(&mut self, why: String) -> Result<(), Failure> {
        // The lines before are warnings and details of ssh.
        let why = why.lines().last().unwrap_or_default().to_owned();
        let since = match &self.lost {
            Some((since, before)) if *before == why => *since,
            Some((since, _)) => {
                let text = format!("no connection to {} yet: {why}", self.place.host.name);
                self.screen.say(&text);
                *since
            }
            None => {
                let text = format!(
                    "the connection to {} is lost, and the run goes on there. The last part of \
                     the report came {} ago. Trying again: {why}",
                    self.place.host.name,
                    elapsed(self.last.elapsed())
                );
                self.screen.say(&text);
                Instant::now()
            }
        };
        self.lost = Some((since, why));
        let end = Instant::now() + Duration::from_secs(DELAYS[self.tries.min(DELAYS.len() - 1)]);
        self.tries += 1;
        while Instant::now() < end {
            if signals::came() {
                return Err(self.left());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// What a person has to know when this tool ends before the run.
    fn left(&mut self) -> Failure {
        signals::release();
        self.screen.end();
        let host = self.place.host.at();
        let id = self.id.as_deref().unwrap_or("");
        let what = match self.started {
            true => "The run goes on",
            false => "The connection was lost during the start, so the run can go on",
        };
        Failure::Error(format!(
            "{what} {host}.\n  To see it:    {}\n  To cancel it: {}",
            self.place.command("attach", id),
            self.place.command("cancel", id)
        ))
    }

    fn end(&mut self, end: End) -> Result<u8, Failure> {
        self.screen.end();
        let End::Status(code) = end else {
            return Err(Failure::Error(format!(
                "the run {} is gone: something ended its program, or the machine was \
                 restarted. Nobody knows how far it came",
                self.place.host.at()
            )));
        };
        // Without the buffer of the library, which would be written at the end
        // of this process also after a signal.
        let out = std::io::stdout().as_fd().try_clone_to_owned()?;
        match signals::Ends(File::from(out)).write_all(&self.output) {
            Err(_) if signals::came() => {
                signals::release();
                return Err(Failure::Error(format!(
                    "The run {} has ended, and its output is not complete here.\n  \
                     To see it: {}",
                    self.place.host.at(),
                    self.place
                        .command("attach", self.id.as_deref().unwrap_or(""))
                )));
            }
            Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => return Err(e.into()),
            _ => {}
        }
        match code.parse::<u8>() {
            Ok(code @ 0..=6) => Ok(code),
            Ok(code @ 129..) => Err(Failure::Error(format!(
                "the signal {} ended the run {}. Nobody knows how far it came",
                code - 128,
                self.place.host.at()
            ))),
            _ => Err(Failure::Error(format!(
                "the program {} ended with the status {code}",
                self.place.host.at()
            ))),
        }
    }
}

/// `runcil attach`.
pub fn attach(args: &[&str]) -> Result<u8, Failure> {
    let (place, id) = arguments("attach", args)?;
    place.attach(id)
}

/// `runcil cancel`.
pub fn cancel(args: &[&str]) -> Result<u8, Failure> {
    match arguments("cancel", args)? {
        (place, Some(id)) => place.cancel(id),
        _ => Err(Failure::Usage("cancel needs the id of a run".to_owned())),
    }
}

/// The machine and the id of a run in the command line of `command`.
fn arguments<'a>(command: &str, args: &[&'a str]) -> Result<(Place, Option<&'a str>), Failure> {
    let mut dir = None;
    let mut words = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.split_once('=') {
            _ if !arg.starts_with('-') => words.push(*arg),
            Some(("--remote-dir", value)) => dir = Some(value),
            None if *arg == "--remote-dir" => {
                let value = rest.next().copied();
                dir = Some(value.ok_or_else(|| Failure::Usage(format!("{arg} needs a value")))?);
            }
            _ => {
                return Err(Failure::Usage(format!(
                    "unknown option {arg:?} of {command}"
                )));
            }
        }
    }
    let (host, id) = match words[..] {
        [host] => (host, None),
        [host, id] => (host, Some(id)),
        [] => return Err(Failure::Usage(format!("{command} needs a machine"))),
        _ => {
            return Err(Failure::Usage(format!(
                "{command} takes a machine and an id"
            )));
        }
    };
    if let Some(id) = id
        && !is_uuid(id)
    {
        return Err(Failure::Input(format!("{id:?} is not the id of a run")));
    }
    Ok((Place::new(host, dir)?, id))
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => matches!(b, b'0'..=b'9' | b'a'..=b'f'),
        })
}

/// A random UUID of version 4 in lower case, as the id of a run (language.md,
/// section 6.4).
fn uuid() -> Result<String, Failure> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut bytes))
        .map_err(|e| Failure::Error(format!("/dev/urandom: {e}")))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let text = hex(&bytes);
    let parts = [
        &text[..8],
        &text[8..12],
        &text[12..16],
        &text[16..20],
        &text[20..],
    ];
    Ok(parts.join("-"))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, b| {
        let _ = write!(text, "{b:02x}");
        text
    })
}

/// The checksum that the program `cksum` of POSIX prints.
fn checksum(bytes: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|i| {
        (0..8).fold((i as u32) << 24, |crc, _| {
            (crc << 1) ^ if crc >> 31 == 1 { 0x04c1_1db7 } else { 0 }
        })
    });
    let step = |crc: u32, b: u8| (crc << 8) ^ table[(crc >> 24) as usize ^ usize::from(b)];
    let mut crc = bytes.iter().fold(0, |crc, b| step(crc, *b));
    let mut length = bytes.len();
    while length > 0 {
        crc = step(crc, length as u8);
        length >>= 8;
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checksum_is_the_one_of_posix() {
        // From the program cksum.
        assert_eq!(checksum(b""), 4_294_967_295);
        assert_eq!(checksum(b"123456789"), 930_766_865);
    }

    #[test]
    fn a_run_starts_only_while_the_machine_remembers_it() {
        let now = SystemTime::now();
        let ago = |hours: u64| Some(now - Duration::from_secs(hours * 3600));
        let later = Some(now + Duration::from_secs(3600));
        for (started, sent, want) in [
            (false, None, true),
            (false, ago(23), true),
            (false, ago(25), false),
            // Somebody has set the clock back.
            (false, later, false),
            (true, ago(0), false),
        ] {
            assert_eq!(may_start(started, sent, now), want, "{started} {sent:?}");
        }
    }

    #[test]
    fn an_id_is_a_uuid() {
        let (a, b) = (uuid().ok().unwrap(), uuid().ok().unwrap());
        assert!(is_uuid(&a) && is_uuid(&b) && a != b, "{a} {b}");
        assert!(!is_uuid("../../../../etc/passwd-aaaaaaaaaaaaaa"));
    }
}
