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
mod disk;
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

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
pub struct Error {
    /// The file and the line, if the error has a place in the input.
    pub place: Option<(String, usize)>,
    /// What is wrong.
    pub text: String,
}

impl Error {
    fn new(text: impl Into<String>) -> Error {
        Error {
            place: None,
            text: text.into(),
        }
    }

    fn at(file: &str, line: usize, text: impl Into<String>) -> Error {
        Error {
            place: Some((file.to_owned(), line)),
            text: text.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((file, line)) = &self.place {
            write!(f, "{file}:{line}: ")?;
        }
        f.write_str(&self.text)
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
    /// Where the lines of the files come from, for a conversion by
    /// [`module`].
    pub origins: HashMap<PathBuf, Vec<Origin>>,
}

/// The place of the input from which the lines of a file come, from a line up
/// to that of the next origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// The first of the lines, counted from 1.
    pub line: u32,
    /// The file of the input.
    pub file: Arc<str>,
    /// The line in that file.
    pub at: u32,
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
        let text =
            std::fs::read_to_string(path).map_err(|e| Error::new(format!("{shown}: {e}")))?;
        if vaults::is_sealed(&text) {
            return Err(Error::new(format!(
                "{shown}: the file is under a vault, and nothing decrypts it here: convert a copy of it in plain text"
            )));
        }
        if text.starts_with("#!") {
            return Err(Error::new(format!(
                "{shown}: a program that writes an inventory is not run: convert its output"
            )));
        }
        if is_inventory(path, &text) {
            inventories.push((path, text));
        } else if holds_tasks(path, &text, 0)? {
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
    for (path, text) in &playbooks {
        if inventories.is_empty() {
            variable_files(&project, path);
        }
        playbook(&project, path, text, false)?;
    }
    // One module serves a file and all that include it. The types of its
    // parameters come from the values there, so these go first.
    while !tasks.is_empty() {
        let free = |path: &&PathBuf| {
            let mut others = tasks.iter().filter(|other| *other != path);
            !others.any(|other| roles::includes_file(&project, other, path))
        };
        let next = tasks.iter().position(free).unwrap_or(0);
        roles::convert_tasks(&project, tasks.remove(next))?;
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

/// A role or a file of tasks as a module in memory.
#[derive(Debug)]
pub struct Module {
    /// The files. The first is the module itself.
    pub files: Vec<(PathBuf, Vec<u8>)>,
    /// Where the lines of the files come from.
    pub origins: HashMap<PathBuf, Vec<Origin>>,
    /// The report.
    pub report: Vec<Line>,
    /// The files of the project from which the module was made. One that could
    /// not be read is empty here.
    pub read: Vec<(PathBuf, Vec<u8>)>,
    /// The files outside of the project that the input names.
    pub outside: Vec<PathBuf>,
}

/// Limits on the bytes that a conversion for an import reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct Limits {
    /// The largest size of one file.
    pub file: u64,
    /// The largest size of all files together.
    pub project: u64,
}

/// Converts the role or the file of tasks `path` for an import. All paths are
/// relative to `root`, the directory of the project without links in its path.
/// A file above the limits is not read.
pub fn module(root: &Path, path: &str, limits: Limits) -> Result<Module, Error> {
    let (out, root) = disk::below(root, limits, || {
        let project = Project::traced();
        let path = Path::new(path);
        if disk::is_dir(path) {
            roles::convert_role(&project, path, Path::new(""))?;
        } else {
            let text = disk::text(path).map_err(|e| Error::new(e.to_string()))?;
            // Such a list is no file of tasks, so the error stands at the import.
            if !holds_tasks(path, &text, 0).map_err(|e| Error::new(e.to_string()))? {
                yaml::parse(&text)
                    .map_err(|e| Error::at(&path.to_string_lossy(), e.line, e.message))?;
                return Err(Error::new("the file is no list of tasks"));
            }
            roles::convert_tasks(&project, path)?;
        }
        project.finish()
    });
    let Conversion {
        mut files,
        report,
        origins,
    } = out?;
    // The module itself is written after the modules that it imports, and it
    // stands at the top.
    let top = |(p, _): &(PathBuf, Vec<u8>)| {
        p.parent() == Some(Path::new("")) && p.extension().is_some_and(|e| e == "rcl")
    };
    let entry = files.iter().rposition(top);
    let entry = files.remove(entry.ok_or_else(|| Error::new("the input gives no module"))?);
    files.insert(0, entry);
    Ok(Module {
        files,
        origins,
        report,
        read: root.read,
        outside: root.outside,
    })
}

/// Whether the file `path` with this text is a list of tasks and not of plays.
/// A list that has both, or neither, is an error.
fn holds_tasks(path: &Path, text: &str, depth: usize) -> Result<bool, Error> {
    const PLAY: [&str; 7] = [
        "hosts",
        "import_playbook",
        "tasks",
        "pre_tasks",
        "post_tasks",
        "roles",
        "handlers",
    ];
    // The conversion of a playbook reports an error of the syntax, and a file
    // that is no list of mappings.
    let Ok(doc) = yaml::parse(text) else {
        return Ok(false);
    };
    let Some(entries) = doc.items() else {
        return Ok(false);
    };
    if entries.iter().any(|node| node.entries().is_none()) {
        return Ok(false);
    }
    let value = |node: &yaml::Node, names: &[&str]| {
        let mut entries = node.entries().unwrap_or_default().iter();
        let found = entries.find(|(key, _)| {
            let key = key.text().unwrap_or_default();
            names.contains(&key.strip_prefix("ansible.builtin.").unwrap_or(key))
        });
        found.map(|(_, value)| value.clone())
    };
    let play = |node: &&yaml::Node| value(node, &PLAY).is_some();
    let include = |node: &yaml::Node| value(node, &["include"]);
    let task = |node: &&yaml::Node| {
        let empty = node.entries().is_none_or(<[_]>::is_empty);
        !empty && !play(node) && include(node).is_none()
    };
    let error = |line, text| Error::at(&path.to_string_lossy(), line, text);
    match (entries.iter().find(task), entries.iter().find(play)) {
        (Some(task), Some(play)) => Err(error(
            task.line,
            format!(
                "the file has a task here and a play in line {}: a file holds plays or tasks",
                play.line
            ),
        )),
        (Some(_), None) => Ok(true),
        (None, Some(_)) => Ok(false),
        (None, None) => {
            // Before Ansible 2.16, include names a playbook or a file of tasks.
            let Some(name) = entries.iter().find_map(include) else {
                let text = "the list has neither plays nor tasks";
                return Err(error(doc.line, text.into()));
            };
            let name = name.text().unwrap_or_default();
            let name = name.split_whitespace().next().unwrap_or_default();
            let file = path.parent().unwrap_or(Path::new("")).join(name);
            // A file can include itself.
            let text = disk::text(&file).ok().filter(|_| depth < 16);
            Ok(text.is_some_and(|text| holds_tasks(&file, &text, depth + 1).unwrap_or(false)))
        }
    }
}

/// Whether an entry of a playbook imports another playbook.
fn imports(node: &yaml::Node) -> bool {
    node.get("import_playbook").is_some()
}

/// Converts the playbook that `node` imports into scenarios of its own.
fn import(project: &Project, shown: &str, dir: &Path, node: &yaml::Node) -> Result<(), Error> {
    let value = node.get("import_playbook");
    let name = value.and_then(yaml::Node::text).unwrap_or_default();
    let mut line = Line {
        file: shown.to_owned(),
        line: node.line,
        kind: Kind::NotConverted,
        text: String::new(),
    };
    let other = node.entries().unwrap_or_default().iter().find(|(k, _)| {
        let key = k.text().unwrap_or_default();
        !matches!(key, "import_playbook" | "name")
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
        let text =
            std::fs::read_to_string(&path).map_err(|e| Error::new(format!("{shown}: {e}")))?;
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
    let mut doc = yaml::parse(text).map_err(|e| Error::at(&shown, e.line, e.message))?;
    by_system::rename_imports(&mut doc);
    project.spread(&mut doc, path, &[]);
    let Some(plays) = doc.items() else {
        return Err(Error::at(&shown, doc.line, "a playbook is a list of plays"));
    };
    if let Some(bad) = plays.iter().find(|p| p.entries().is_none()) {
        return Err(Error::at(&shown, bad.line, "a play is a mapping"));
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
