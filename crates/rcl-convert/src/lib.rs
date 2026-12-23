//! Converts Ansible playbooks into Runcil source, for `runcil convert`
//! (spec/tool.md, section "convert", and design/ansible.md, section 3, of
//! rnclang/rnclang).
//!
//! The converter reads its input as data. It evaluates no expression, runs
//! no program and uses no code of Ansible. A play becomes a scenario file
//! and a task a step, in the order of the source. What it cannot convert
//! becomes a step `fail` with the text of the input above it, and a line of
//! the report. docs/convert.md lists what is converted and how.

mod args;
mod expr;
mod jinja;
mod modules;
mod options;
mod play;
mod source;
mod template;
mod typed;
mod uses;
mod value;
pub mod yaml;

use std::fmt;
use std::path::{Path, PathBuf};

/// The kind of a line of the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Something was not converted. The command ends with the status 1.
    NotConverted,
    /// A note about the result, such as a variable that became a parameter.
    Note,
}

/// A line of the report: a place of the input and what happened there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// The path of the input file.
    pub file: String,
    /// The line, counted from 1.
    pub line: usize,
    /// Not converted, or a note.
    pub kind: Kind,
    /// The reason or the note.
    pub text: String,
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            Kind::NotConverted => "not converted",
            Kind::Note => "note",
        };
        write!(f, "{}:{}: {kind}: {}", self.file, self.line, self.text)
    }
}

/// An error of the input: the command converts nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a conversion gives: the files to write below the output directory,
/// and the report.
#[derive(Debug, Default)]
pub struct Conversion {
    /// The files: a path relative to the output directory and the bytes.
    pub files: Vec<(PathBuf, Vec<u8>)>,
    /// The lines of the report, in the order of the inputs and their lines.
    pub report: Vec<Line>,
}

impl Conversion {
    /// Whether a line reports something that was not converted.
    pub fn incomplete(&self) -> bool {
        self.report.iter().any(|l| l.kind == Kind::NotConverted)
    }
}

/// Converts the playbooks that `paths` name.
pub fn convert(paths: &[PathBuf]) -> Result<Conversion, Error> {
    let mut out = Conversion::default();
    for path in paths {
        let shown = path.to_string_lossy().into_owned();
        if path.is_dir() {
            return Err(Error(format!("{shown}: roles are not converted yet")));
        }
        let text = std::fs::read_to_string(path).map_err(|e| Error(format!("{shown}: {e}")))?;
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "playbook".to_owned());
        let dir = path.parent().unwrap_or(Path::new("."));
        playbook(&shown, &stem, dir, &text, &mut out)?;
    }
    let mut names: Vec<&PathBuf> = out.files.iter().map(|(p, _)| p).collect();
    names.sort();
    if let Some(w) = names.windows(2).find(|w| w[0] == w[1]) {
        return Err(Error(format!(
            "two inputs give the file {}: convert them into different directories",
            w[0].display()
        )));
    }
    Ok(out)
}

/// Converts one playbook, the text of the file `shown`.
pub fn playbook(
    shown: &str,
    stem: &str,
    dir: &Path,
    text: &str,
    out: &mut Conversion,
) -> Result<(), Error> {
    let doc = yaml::parse(text).map_err(|e| Error(format!("{shown}:{}: {}", e.line, e.message)))?;
    let Some(plays) = doc.items() else {
        return Err(Error(format!(
            "{shown}:{}: a playbook is a list of plays",
            doc.line
        )));
    };
    if let Some(bad) = plays.iter().find(|p| p.entries().is_none()) {
        return Err(Error(format!("{shown}:{}: a play is a mapping", bad.line)));
    }
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len() + 1;
    let count = plays
        .iter()
        .filter(|p| p.get("import_playbook").is_none() && p.get("include").is_none())
        .count();
    let mut number = 0;
    let mut report = Vec::new();
    for (i, node) in plays.iter().enumerate() {
        let end = plays.get(i + 1).map_or(total, |n| n.line);
        let mut play = play::Play::new(shown, dir, &lines);
        let file = play.play(node, end);
        report.append(&mut play.st.lines);
        for (path, bytes) in play.st.resources.drain(..) {
            match out.files.iter().find(|(p, _)| *p == path) {
                None => out.files.push((path, bytes)),
                Some((_, same)) if *same == bytes => {}
                Some(_) => {
                    return Err(Error(format!(
                        "{shown}: two inputs copy different files as {}: convert them into different directories",
                        path.display()
                    )));
                }
            }
        }
        let Some(file) = file else { continue };
        number += 1;
        let name = if count == 1 {
            format!("{stem}.rcl")
        } else {
            format!("{stem}-{number}.rcl")
        };
        let source = file.text();
        let formatted = rcl_fmt::format(&name, source.as_bytes()).map_err(|diags| {
            let first = diags.first().map(|d| d.to_string()).unwrap_or_default();
            Error(format!(
                "{shown}: the converter wrote source that does not parse ({first}); please report it:\n{source}"
            ))
        })?;
        out.files
            .push((PathBuf::from(name), formatted.into_bytes()));
    }
    report.sort_by_key(|l| l.line);
    out.report.append(&mut report);
    Ok(())
}
