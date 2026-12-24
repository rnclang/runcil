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
mod become_user;
mod by_system;
mod comment;
mod expr;
mod flush;
mod inventory;
mod jinja;
mod line;
mod listeners;
mod lists;
mod modules;
mod options;
mod play;
mod results;
mod roles;
mod source;
mod sources;
mod system_vars;
mod template;
mod typed;
mod undefined;
mod uses;
mod value;
mod vaults;
pub mod yaml;

use std::fmt;
use std::path::{Path, PathBuf};

use roles::Project;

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

/// Converts the playbooks, the roles, the files of tasks and the inventories
/// that `paths` name.
pub fn convert(paths: &[PathBuf]) -> Result<Conversion, Error> {
    let project = Project::default();
    let mut playbooks = Vec::new();
    let mut tasks = Vec::new();
    let mut inventories = Vec::new();
    for path in paths {
        let shown = path.to_string_lossy().into_owned();
        project.read(&shown);
        if path.is_dir() {
            continue;
        }
        let text = std::fs::read_to_string(path).map_err(|e| Error(format!("{shown}: {e}")))?;
        if vaults::is_sealed(&text) {
            return Err(Error(format!(
                "{shown}: the file is under a vault, and nothing decrypts it here: convert a copy of it in plain text"
            )));
        }
        if text.starts_with("#!") {
            return Err(Error(format!(
                "{shown}: a program that writes an inventory is not run: convert its output"
            )));
        }
        if is_inventory(path, &text) {
            inventories.push((path, text));
        } else if holds_tasks(&shown, &text)? {
            tasks.push(path);
        } else {
            playbooks.push((path, text));
        }
    }
    // The variables of an inventory decide which defaults of a role need a
    // parameter, so they are read first.
    let mut dirs: Vec<PathBuf> = Vec::new();
    for (path, _) in &playbooks {
        let dir = path.parent().unwrap_or(Path::new("."));
        if !dirs.iter().any(|d| d == dir) {
            dirs.push(dir.to_path_buf());
        }
    }
    for (path, text) in &inventories {
        inventory::convert(&project, path, text, &dirs)?;
    }
    for path in paths.iter().filter(|p| p.is_dir()) {
        // One role stands at the top of the result, and next to other
        // inputs each role has a directory.
        let out = if paths.len() == 1 {
            PathBuf::new()
        } else {
            roles::place(path)
        };
        roles::convert_role(&project, path, &out)?;
    }
    for path in tasks {
        roles::convert_tasks(&project, path)?;
    }
    for (path, text) in &playbooks {
        if inventories.is_empty() {
            variable_files(&project, path);
        }
        playbook(&project, path, text, false)?;
    }
    project.finish()
}

/// Notes that the variables next to a playbook belong to its inventory.
fn variable_files(project: &Project, path: &Path) {
    let dir = path.parent().unwrap_or(Path::new("."));
    let found: Vec<&str> = ["group_vars", "host_vars"]
        .into_iter()
        .filter(|name| dir.join(name).is_dir())
        .collect();
    if !found.is_empty() {
        project.report(&mut vec![Line {
            file: path.to_string_lossy().into_owned(),
            line: 1,
            kind: Kind::Note,
            text: format!(
                "{} next to the playbook is not read: name the inventory in the same command, and its file gets the variables",
                found.join(" and ")
            ),
        }]);
    }
}

/// Whether a file is an inventory: a file of YAML that holds groups, or a
/// file with another ending. A playbook is a list.
fn is_inventory(path: &Path, text: &str) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some("yml" | "yaml" | "json") => inventory::holds_groups(text),
        // A playbook can lack the ending.
        None => !yaml::parse(text).is_ok_and(|doc| {
            let plays = doc.items().unwrap_or_default();
            plays.iter().any(|p| p.entries().is_some())
        }),
        Some(_) => true,
    }
}

/// Whether a file is a list of tasks and not of plays. A play has hosts or
/// imports a playbook. A file that holds both is an error.
fn holds_tasks(shown: &str, text: &str) -> Result<bool, Error> {
    // The conversion reports an error of the syntax.
    let Ok(doc) = yaml::parse(text) else {
        return Ok(false);
    };
    let entries = doc.items().unwrap_or_default();
    let play = |node: &yaml::Node| {
        let key = |k: &yaml::Node| {
            let name = k.text().unwrap_or_default();
            matches!(
                name.strip_prefix("ansible.builtin.").unwrap_or(name),
                "hosts" | "import_playbook" | "include"
            )
        };
        let keys = node.entries().unwrap_or_default();
        keys.is_empty() || keys.iter().any(|(k, _)| key(k))
    };
    // A play without hosts has the keys of a play.
    let task = |node: &&yaml::Node| {
        !play(node) && node.get("tasks").is_none() && node.get("roles").is_none()
    };
    let Some(first) = entries.iter().find(task) else {
        return Ok(false);
    };
    match entries.iter().find(|n| n.get("hosts").is_some()) {
        Some(other) => Err(Error(format!(
            "{shown}:{}: the file has a task here and a play in line {}: a file holds plays or tasks",
            first.line, other.line
        ))),
        None => Ok(true),
    }
}

/// Whether an entry of a playbook imports another playbook.
fn imports(node: &yaml::Node) -> bool {
    node.get("import_playbook").is_some() || node.get("include").is_some()
}

/// Converts the playbook that `node` imports into scenarios of its own.
fn import(project: &Project, shown: &str, dir: &Path, node: &yaml::Node) -> Result<(), Error> {
    let value = node.get("import_playbook").or(node.get("include"));
    let name = value.and_then(yaml::Node::text).unwrap_or_default();
    let mut line = Line {
        file: shown.to_owned(),
        line: node.line,
        kind: Kind::NotConverted,
        text: String::new(),
    };
    let other = node.entries().unwrap_or_default().iter().find(|(k, _)| {
        let key = k.text().unwrap_or_default();
        !matches!(key, "import_playbook" | "include" | "name")
    });
    let path = dir.join(name);
    if let Some((key, _)) = other {
        line.text = format!(
            "{} on import_playbook is not converted: write it into the playbook {name}",
            key.text().unwrap_or_default()
        );
    } else if name.contains("{{") {
        line.text = "import_playbook with a computed name is not converted".to_owned();
    } else if !path.is_file() {
        line.text = format!("the playbook {name} is not next to this one");
    } else {
        line.kind = Kind::Note;
        line.text = format!(
            "the playbook {name} became scenarios of its own: run them in the order of this playbook"
        );
        project.report(&mut vec![line]);
        let shown = path.to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).map_err(|e| Error(format!("{shown}: {e}")))?;
        return playbook(project, &path, &text, true);
    }
    project.report(&mut vec![line]);
    Ok(())
}

/// Converts one playbook, the text of the file `path`. `imported` says that
/// another playbook names it.
fn playbook(project: &Project, path: &Path, text: &str, imported: bool) -> Result<(), Error> {
    let shown = path.to_string_lossy();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "playbook".to_owned());
    let Some(stem) = project.playbook(path, &stem, imported) else {
        return Ok(());
    };
    let dir = path.parent().unwrap_or(Path::new("."));
    project.read(&shown);
    let mut doc =
        yaml::parse(text).map_err(|e| Error(format!("{shown}:{}: {}", e.line, e.message)))?;
    project.spread(&mut doc, path, &[]);
    let Some(plays) = doc.items() else {
        return Err(Error(format!(
            "{shown}:{}: a playbook is a list of plays",
            doc.line
        )));
    };
    if let Some(bad) = plays.iter().find(|p| p.entries().is_none()) {
        return Err(Error(format!("{shown}:{}: a play is a mapping", bad.line)));
    }
    let input = play::Input::new(&shown, text);
    let total = input.lines.len() + 1;
    let count = plays.iter().filter(|p| !imports(p)).count();
    let mut number = 0;
    for (i, node) in plays.iter().enumerate() {
        if imports(node) {
            import(project, &shown, dir, node)?;
            continue;
        }
        let end = plays.get(i + 1).map_or(total, |n| n.line);
        let mut play = play::Play::new(project, input.clone(), dir, Path::new(""));
        let file = play.play(node, end);
        project.report(&mut play.st.lines);
        let Some(file) = file else { continue };
        number += 1;
        let name = if count == 1 {
            format!("{stem}.rcl")
        } else {
            format!("{stem}-{number}.rcl")
        };
        for (path, bytes) in play.st.resources.drain(..) {
            project.add(path, bytes)?;
        }
        project.write(Path::new(&name), &file)?;
    }
    Ok(())
}
