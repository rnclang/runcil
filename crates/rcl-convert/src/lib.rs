//! Converts Ansible playbooks into Runcil source, for `runcil convert`
//! (spec/tool.md, section "convert", and design/ansible.md, section 3, of
//! rnclang/rnclang).
//!
//! The converter reads its input as data. It evaluates no expression, runs
//! no program and uses no code of Ansible. A play becomes a scenario file
//! and a task a step, in the order of the source. What it cannot convert
//! becomes a step `fail` with the text of the input above it, and a line of
//! the report. docs/convert.md lists what is converted and how.

mod accounts;
mod apt_source;
mod args;
mod arithmetic;
mod become_user;
mod by_system;
mod comment;
mod compose;
mod databases;
mod deb822;
mod disk;
mod expr;
mod find;
mod flush;
mod integers;
mod inventory;
mod jinja;
mod legacy_vars;
mod line;
mod linux_stat;
mod listeners;
mod lists;
mod local;
mod local_action;
mod modules;
mod notified_loop;
mod options;
mod over;
mod package_manager;
mod passwd;
mod play;
mod plays;
mod published;
mod recurse;
mod repeated;
mod results;
mod roles;
mod rollout;
mod sets;
mod sops;
mod source;
mod sources;
mod subelements;
mod system_text;
mod system_vars;
mod template;
mod throttle;
mod tls;
mod tree;
mod typed;
mod undefined;
mod uses;
mod value;
mod var_files;
mod vaults;
pub mod yaml;

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use become_user::Elevation;
pub use disk::RoleDirs;
pub use over::{Given, Inventory, Selected, Sudo, Why, Without};
use roles::Project;
pub use sops::sops_bindings;

/// The kind of a line of the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Something was not converted. The command ends with the status 1.
    NotConverted,
    /// A note about the result, such as a variable that became a parameter.
    Note,
    /// A note of a run on this machine about the variables next to the
    /// playbook, which no other command reads.
    OfRun,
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

impl Line {
    /// Whether something was not converted here.
    pub fn is_gap(&self) -> bool {
        self.kind == Kind::NotConverted
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            Kind::NotConverted => "not converted",
            Kind::Note | Kind::OfRun => "note",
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

/// Convert command-line paths inside a project. The project root bounds
/// the files a playbook can read. Use [`convert_with_roles`] to give it
/// extra directories of roles.
///
/// # Errors
///
/// An input is outside the root, cannot be read, or cannot be converted.
pub fn convert_in(root: &Path, paths: &[PathBuf], limits: Limits) -> Result<Conversion, Error> {
    convert_with_roles(root, paths, limits, &[], &[])
}

/// Like [`convert_in`], with explicit role search directories and the
/// collections of the project.
///
/// # Errors
///
/// As for [`convert_in`], also if a directory is invalid.
pub fn convert_with_roles(
    root: &Path,
    paths: &[PathBuf],
    limits: Limits,
    role_dirs: &[PathBuf],
    collections: &[PathBuf],
) -> Result<Conversion, Error> {
    let dir = root
        .canonicalize()
        .map_err(|e| Error::new(format!("{}: {e}", root.display())))?;
    if !dir.is_dir() {
        return Err(Error::new(format!(
            "{}: expected a project directory",
            root.display()
        )));
    }
    let roles = RoleDirs::new(&dir, role_dirs, collections, limits.file)
        .map_err(|e| Error::new(e.to_string()))?;
    let (result, reads) = disk::below(&dir, Some(root), &roles, limits, || {
        for path in paths {
            if !disk::inside(path) {
                return Err(Error::new(format!(
                    "{}: input outside the project",
                    path.display()
                )));
            }
        }
        convert(paths)
    });
    if let Some(path) = reads.outside.first() {
        return Err(Error::new(format!(
            "{}: file outside the project",
            path.display()
        )));
    }
    if let Some((path, reason)) = reads.failed {
        return Err(Error::new(format!("{}: {reason}", path.display())));
    }
    result
}

/// Converts the playbooks, the roles, the files of tasks and the inventories
/// that `paths` name.
pub fn convert(paths: &[PathBuf]) -> Result<Conversion, Error> {
    let done = published::settle(|names| converted(paths, names), |out| gaps(&out.report));
    done.map(|(conversion, _)| conversion)
}

/// One attempt, in which the modules publish `names`. It also gives the names
/// that a file outside of their module reads.
fn converted(
    paths: &[PathBuf],
    names: &published::Names,
) -> Result<(Conversion, published::Names), Error> {
    let project = Project::default();
    project.publish(names);
    let mut playbooks = Vec::new();
    let mut tasks = Vec::new();
    let mut inventories = Vec::new();
    for path in paths {
        let shown = path.to_string_lossy().into_owned();
        project.read(&shown);
        if path.is_dir() {
            continue;
        }
        let text = disk::text(path).map_err(|e| Error::new(format!("{shown}: {e}")))?;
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
        } else if let Some(count) = play_count(path, &text, 0)? {
            project.reserve_playbook(path, count);
            playbooks.push((path, text));
        } else {
            tasks.push(path);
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
    let mut local = None;
    let paired = paths.len() == 2 && playbooks.len() == 1;
    for (path, text) in &inventories {
        if let Some(args) = inventory::convert(&project, path, text, &dirs, paired)? {
            if paths.len() != 1 + playbooks.len() || playbooks.len() > 1 {
                return Err(Error::new(
                    "convert a local inventory alone or with one playbook".to_owned(),
                ));
            }
            if playbooks.is_empty() {
                args.export(&project, None)?;
            }
            local = Some(args);
        }
    }
    // A selected role can depend on handlers declared by its caller.
    // Read the one playbook first, regardless of command-line order.
    let mut role_inputs = paths.iter().filter(|p| p.is_dir());
    let selected = if paths.len() == 2 && playbooks.len() == 1 {
        role_inputs.next()
    } else {
        None
    };
    for path in role_inputs {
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
        playbook(
            &project,
            path,
            text,
            None,
            paths.len() == 1 || local.is_some(),
            local.as_ref(),
            &mut Vec::new(),
        )?;
    }
    if let Some(dir) = selected
        && !project.exported_role(dir)
    {
        roles::convert_role(&project, dir, &roles::place(dir))?;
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
    if local.is_some() {
        project.connect_on_use.set(false);
    }
    let wanted = project.wanted();
    Ok((project.finish()?, wanted))
}

/// The number of lines about something that was not converted.
fn gaps(report: &[Line]) -> usize {
    report.iter().filter(|line| line.is_gap()).count()
}

/// Notes that the variables next to a playbook belong to its inventory.
fn variable_files(project: &Project, path: &Path) {
    let dir = path.parent().unwrap_or(Path::new("."));
    let found: Vec<&str> = ["group_vars", "host_vars"]
        .into_iter()
        .filter(|name| disk::is_dir(dir.join(name)))
        .collect();
    if !found.is_empty() {
        project.report(&mut vec![Line {
            file: path.to_string_lossy().into_owned(),
            line: 1,
            kind: Kind::Note,
            text: format!(
                "the files of {} next to the playbook are not read: {}",
                found.join(" and "),
                if project.is_traced() {
                    "only runcil run reads the variables of its hosts"
                } else {
                    "name the inventory in the same command, and its file gets the variables"
                }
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

/// How a file of Ansible is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use<'a> {
    /// A scenario imports it.
    Import,
    /// It is the entry of a command, so it can be a playbook too.
    Entry,
    /// It is the entry of a run on this machine. A play that works here gets
    /// the variables that Ansible gives to `localhost`.
    Run,
    /// It is the entry of a run over the hosts of this inventory.
    Over(&'a Given),
    /// The caller explicitly permits one host to run on this machine.
    Local(&'a Given),
}

/// Where the play of a playbook runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hosts {
    /// The entries of `hosts`, or `None` where they are not literal.
    pub entries: Option<Vec<String>>,
    /// The file and the line of `hosts`.
    pub file: String,
    /// See `file`.
    pub line: usize,
    /// The play runs on the machine of the tool.
    pub local: bool,
}

/// A role, a file of tasks or a playbook as a module in memory.
#[derive(Debug)]
pub struct Module {
    /// The files. The first is the module itself.
    pub files: Vec<(PathBuf, Vec<u8>)>,
    /// Where the lines of the files come from.
    pub origins: HashMap<PathBuf, Vec<Origin>>,
    /// The report.
    pub report: Vec<Line>,
    /// The entries of a playbook that a run cannot have next to its play.
    pub refused: Vec<Line>,
    /// The scenario of each play, and where the play runs, for a playbook. One
    /// play is the module itself.
    pub plays: Vec<(PathBuf, Hosts)>,
    /// Which steps work through `sudo`.
    pub sudo: Sudo,
    /// The inventory of the run, or why no run can have it. Its files have the
    /// paths for the working directory.
    pub inventory: Option<Result<Inventory, Error>>,
    /// Public arguments for a single explicitly local host.
    pub local_arguments: Option<String>,
    /// The files of the project from which the module was made. One that could
    /// not be read is empty here.
    pub read: Vec<(PathBuf, Vec<u8>)>,
    /// The files outside of the project that the input names.
    pub outside: Vec<PathBuf>,
}

/// Limits on the bytes that a conversion in memory reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct Limits {
    /// The largest size of one file.
    pub file: u64,
    /// The largest size of all files together.
    pub project: u64,
}

/// Converts the role, the file of tasks or, for an entry, the playbook `path`.
/// All paths are relative to `root`, the directory of the project without links
/// in its path. A file above the limits is not read. An error with a place is
/// one of the syntax of YAML.
pub fn module(root: &Path, path: &str, limits: Limits, use_: Use<'_>) -> Result<Module, Error> {
    module_with_roles(root, path, limits, use_, &RoleDirs::default())
}

/// As [`module`], with the role directories of this project.
///
/// # Errors
///
/// As for [`module`].
pub fn module_with_roles(
    root: &Path,
    path: &str,
    limits: Limits,
    use_: Use<'_>,
    roles: &RoleDirs,
) -> Result<Module, Error> {
    let ((first, types), names) = published::settle(
        |names| {
            let (module, types, wanted) =
                attempt(root, path, limits, use_, roles, HashMap::new(), names)?;
            Ok(((module, types), wanted))
        },
        |(module, _)| gaps(&module.report),
    )?;
    if types.is_empty() {
        return Ok(first);
    }
    // A play that says nothing about a variable takes the type of another one.
    let (second, ..) = attempt(root, path, limits, use_, roles, types, &names)?;
    let better =
        second.refused.len() < first.refused.len() && gaps(&second.report) <= gaps(&first.report);
    Ok(if better { second } else { first })
}

/// Converts the file. `types` has types for variables of several plays, and
/// the result those that the plays can agree on.
fn attempt(
    root: &Path,
    path: &str,
    limits: Limits,
    use_: Use<'_>,
    roles: &RoleDirs,
    types: HashMap<String, typed::Ty>,
    names: &published::Names,
) -> Result<(Module, HashMap<String, typed::Ty>, published::Names), Error> {
    let mut refused = Vec::new();
    let mut joined = plays::Joined::default();
    let mut sudo = Sudo::default();
    let project = Project::traced(use_ == Use::Run);
    project.agree(types);
    project.publish(names);
    let mut wanted = published::Names::new();
    // The variables of the hosts decide the types of the parameters, so they
    // are read first. The files need not be in the project.
    let inventory = if let Use::Over(given) = use_ {
        let file = root.join(path);
        let dir = file.parent().filter(|_| is_playbook(&file));
        let dirs: Vec<PathBuf> = dir.map(Path::to_owned).into_iter().collect();
        Some(given.read(&project, &dirs, &plays::local_hosts(&file)))
    } else {
        None
    };
    let local = if let Use::Local(given) = use_ {
        let file = root.join(path);
        if !is_playbook(&file) {
            return Err(Error::new("--allow-local-inventory needs a playbook"));
        }
        let dirs: Vec<_> = file.parent().map(Path::to_owned).into_iter().collect();
        Some(given.local(&project, &dirs)?)
    } else {
        None
    };
    let (out, root) = disk::below(root, None, roles, limits, || {
        let path = Path::new(path);
        if disk::is_dir(path) {
            let asks = roles::convert_role(&project, path, Path::new(""))?;
            sudo = become_user::sudo(&asks, &Elevation::default());
            wanted = project.wanted();
            return project.finish();
        }
        let text = disk::text(path).map_err(|e| Error::new(e.to_string()))?;
        // Such a list is no file of tasks, so the error stands at the import.
        if holds_tasks(path, &text, 0).map_err(|e| Error::new(e.to_string()))? {
            let asks = roles::convert_tasks(&project, path)?;
            sudo = become_user::sudo(&asks, &Elevation::default());
            wanted = project.wanted();
            return project.finish();
        }
        let doc = yaml::parse(&text)
            .map_err(|e| Error::at(&path.to_string_lossy(), e.line, e.message))?;
        if use_ == Use::Import {
            return Err(Error::new("the file is no list of tasks"));
        }
        let plays = doc.items().unwrap_or_default();
        if plays.is_empty() || plays.iter().any(|p| p.entries().is_none()) {
            return Err(Error::new(
                "the file is no playbook and no list of tasks of Ansible",
            ));
        }
        if let Some(args) = &local {
            args.check(&path.to_string_lossy(), plays)?;
        }
        joined = plays::join(&project, path, &text, use_, &mut refused, local.as_ref())?;
        sudo = become_user::sudo(&joined.asks, &Elevation::outside());
        wanted = project.wanted();
        project.finish()
    });
    let Conversion {
        mut files,
        report,
        origins,
    } = out?;
    if local.is_some() && joined.local_arguments.is_none() {
        return Err(Error::new("--allow-local-inventory needs a single play"));
    }
    // The module itself is written after the modules that it imports, and it
    // stands at the top.
    let top = |(p, _): &(PathBuf, Vec<u8>)| {
        p.parent() == Some(Path::new("")) && p.extension().is_some_and(|e| e == "rcl")
    };
    let entry = files.iter().rposition(top);
    let entry = files.remove(entry.ok_or_else(|| Error::new("the input gives no module"))?);
    files.insert(0, entry);
    let module = Module {
        files,
        origins,
        report,
        refused,
        plays: joined.plays,
        local_arguments: joined.local_arguments,
        sudo,
        inventory,
        read: root.read,
        outside: root.outside,
    };
    Ok((module, joined.types, wanted))
}

/// Whether the file `path` with this text is a list of tasks and not of plays.
/// A list that has both, or neither, is an error.
fn holds_tasks(path: &Path, text: &str, depth: usize) -> Result<bool, Error> {
    Ok(play_count(path, text, depth)?.is_none())
}

/// A task list has no play count. Imports have their own scenario names,
/// so a playbook made entirely of imports has zero plays here.
fn play_count(path: &Path, text: &str, depth: usize) -> Result<Option<usize>, Error> {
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
        return Ok(Some(0));
    };
    let Some(entries) = doc.items() else {
        return Ok(Some(0));
    };
    if entries.iter().any(|node| node.entries().is_none()) {
        return Ok(Some(0));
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
        (Some(_), None) => Ok(None),
        (None, Some(_)) => Ok(Some(
            entries
                .iter()
                .filter(|n| value(n, &["include", "import_playbook"]).is_none())
                .count(),
        )),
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
            let tasks =
                text.is_some_and(|text| holds_tasks(&file, &text, depth + 1).unwrap_or(false));
            Ok((!tasks).then_some(0))
        }
    }
}

/// Whether the file is a list of plays.
fn is_playbook(file: &Path) -> bool {
    disk::text(file).is_ok_and(|text| {
        let list = yaml::parse(&text).is_ok_and(|doc| doc.items().is_some());
        list && holds_tasks(file, &text, 0).is_ok_and(|tasks| !tasks)
    })
}

/// Whether the host is the machine of the tool.
pub(crate) fn is_here(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// Where the play `node` of the file `shown` runs.
pub(crate) fn hosts(shown: &str, node: &yaml::Node) -> Hosts {
    let value = node.get("hosts");
    let entries = value.map(args::Arg::of).and_then(|hosts| match &hosts {
        args::Arg::List(items) => {
            let items = items.iter().map(|i| i.literal_text().map(host_entries));
            Some(items.collect::<Option<Vec<_>>>()?.concat())
        }
        hosts => hosts.literal_text().map(host_entries),
    });
    let connection = node.get("connection").and_then(yaml::Node::text);
    let here = |entries: &Vec<String>| !entries.is_empty() && entries.iter().all(|e| is_here(e));
    Hosts {
        local: connection == Some("local") || entries.as_ref().is_some_and(here),
        entries,
        file: shown.to_owned(),
        line: value.map_or(node.line, |v| v.line),
    }
}

/// The entries of a text of `hosts`, which `,` or `:` separate.
fn host_entries(text: &str) -> Vec<String> {
    let text = text.trim();
    let address = text.parse::<std::net::Ipv6Addr>().is_ok();
    let separator = if text.contains(',') { ',' } else { ':' };
    let entries = text.split(|c: char| !address && c == separator);
    let entries = entries.map(str::trim).filter(|e| !e.is_empty());
    entries.map(str::to_owned).collect()
}

/// Whether an entry of a playbook imports another playbook.
fn imports(node: &yaml::Node) -> bool {
    node.get("import_playbook").is_some()
}

/// Why a playbook cannot be imported from another collection, or from none.
/// Ansible has one collection for all short names of a run. An import of a
/// playbook in a collection changes it for the plays that follow.
pub(crate) fn other_collection(from: &Path, path: &Path, name: &str) -> Option<String> {
    let own = path.parent().unwrap_or(Path::new(""));
    let [here, there] = [from, own].map(disk::collection_of_book);
    (here != there).then(|| {
        format!(
            "the playbook {name} and this one are not in the same collection, and Ansible looks for the short names of all plays in one of them: run the two playbooks one after the other"
        )
    })
}

/// Converts the playbook that `node` imports into scenarios of its own.
fn import(
    project: &Project,
    shown: &str,
    dir: &Path,
    node: &yaml::Node,
    open: &mut Vec<PathBuf>,
) -> Result<(), Error> {
    let value = node.get("import_playbook");
    let name = value.and_then(yaml::Node::text).unwrap_or_default();
    let mut line = Line {
        file: shown.to_owned(),
        line: node.line,
        kind: Kind::NotConverted,
        text: String::new(),
    };
    let path = dir.join(name);
    if let Err(reason) = var_files::import_options(node, name) {
        line.text = reason;
    } else if name.contains("{{") {
        line.text = "import_playbook with a computed name is not converted".to_owned();
    } else if !disk::is_file(&path) {
        line.text = format!("the playbook {name} is not next to this one");
    } else if open.contains(&roles::key(&path)) {
        line.text = format!("the playbook {name} imports itself");
    } else if let Some(reason) = other_collection(dir, &path, name) {
        line.text = reason;
    } else {
        line.kind = Kind::Note;
        line.text = format!(
            "the playbook {name} became scenarios of its own: run them in the order of this playbook"
        );
        project.report(&mut vec![line]);
        let own = path.parent().unwrap_or(Path::new(""));
        if own != dir && plays::has_variables(&path) && !project.knows_variables(own) {
            project.report(&mut vec![Line {
                file: shown.to_owned(),
                line: node.line,
                kind: Kind::NotConverted,
                text: format!(
                    "the group_vars and host_vars next to the playbook {name} are not read: move them next to this one or to the inventory"
                ),
            }]);
        }
        let shown = path.to_string_lossy().into_owned();
        let text = disk::text(&path).map_err(|e| Error::new(format!("{shown}: {e}")))?;
        return playbook(project, &path, &text, Some(node), false, None, open);
    }
    project.report(&mut vec![line]);
    Ok(())
}

/// A playbook that was read.
struct Playbook {
    /// Its path for messages.
    shown: String,
    dir: PathBuf,
    input: play::Input,
    /// The line behind the last one.
    end: usize,
    plays: Vec<yaml::Node>,
}

impl Playbook {
    fn read(
        project: &Project,
        path: &Path,
        text: &str,
        sole: bool,
        vars: Option<&yaml::Node>,
    ) -> Result<Playbook, Error> {
        let shown = path.to_string_lossy().into_owned();
        project.read(&shown);
        let doc = yaml::noting(text).map_err(|e| Error::at(&shown, e.line, e.message))?;
        let (mut doc, keys) = doc;
        project.repeated(&shown, &keys);
        by_system::rename_imports(&mut doc);
        project.spread(&mut doc, path, &[]);
        let Some(plays) = doc.items() else {
            return Err(Error::at(&shown, doc.line, "a playbook is a list of plays"));
        };
        if let Some(bad) = plays.iter().find(|p| p.entries().is_none()) {
            return Err(Error::at(&shown, bad.line, "a play is a mapping"));
        }
        let input = play::Input::new(&shown, text);
        let mut plays = plays.to_vec();
        let dir = path.parent().unwrap_or(Path::new("."));
        for play in &mut plays {
            if let Some(vars) = vars {
                var_files::inherit(play, vars).map_err(|why| Error::at(&shown, play.line, why))?;
            }
            // An import has its own option set. Resolving a variable file
            // here would consume the key before import_options sees it.
            if !imports(play) {
                var_files::resolve(play, dir);
            }
        }
        if sole
            && let [play] = plays.as_mut_slice()
            && !imports(play)
        {
            sops::prepare(project, play, dir);
        }
        Ok(Playbook {
            dir: dir.to_owned(),
            end: input.lines.len() + 1,
            plays,
            input,
            shown,
        })
    }

    /// The line of the report about a play without the key `hosts`.
    fn without_hosts(&self, play: &yaml::Node) -> Line {
        Line {
            file: self.shown.clone(),
            line: play.line,
            kind: Kind::NotConverted,
            text: "the play has no hosts, and Ansible does not run such a play".to_owned(),
        }
    }

    /// Converts the play with this index into the scenario `name`, and gives
    /// what its steps need.
    fn play(
        &self,
        project: &Project,
        index: usize,
        name: &Path,
        single: bool,
    ) -> Result<plays::Done, Error> {
        let end = self.plays.get(index + 1).map_or(self.end, |n| n.line);
        let hosts = hosts(&self.shown, &self.plays[index]);
        let rollout = project
            .order
            .get()
            .filter(|_| single && self.plays.len() == 1)
            .and_then(|order| order.select(&self.plays[index], &hosts));
        let one_local_host = matches!(hosts.entries.as_deref(), Some([name]) if is_here(name));
        if !hosts.local && rollout.is_none() && !project.is_traced() {
            project.connect_on_use.set(true);
        }
        project.runs_on(hosts);
        let mut play = play::Play::new(project, self.input.clone(), &self.dir, Path::new(""));
        play.outer.sources.book = Some(self.dir.clone());
        play.outer.sources.one_local_host = one_local_host;
        play.outer.sources.one_host_batch = rollout.is_some();
        let file = play.play(&self.plays[index], end);
        project.report(&mut play.st.lines);
        let mut done = play.done(&self.plays[index]);
        if let Some(file) = file {
            for (path, bytes) in play.st.embedded.drain(..) {
                project.add(path, bytes)?;
            }
            if let Some(rollout) = rollout {
                rollout.write(
                    project,
                    name,
                    &file,
                    &done,
                    &self.shown,
                    !play.protects.is_empty(),
                )?;
            } else {
                project.write(name, &file)?;
            }
            done.steps = file.has_steps();
            for (take, param) in &mut done.takes {
                *param = file.params.iter().find(|p| p.name == take.ident).cloned();
            }
        }
        Ok(done)
    }
}

/// Converts one playbook, the text of the file `path`. `imported` says that
/// another playbook names it.
fn playbook(
    project: &Project,
    path: &Path,
    text: &str,
    imported: Option<&yaml::Node>,
    sole: bool,
    local: Option<&inventory::Local>,
    open: &mut Vec<PathBuf>,
) -> Result<(), Error> {
    let scoped = imported.is_some_and(|n| n.get("vars").is_some());
    if !scoped && !project.first_playbook(path) {
        return Ok(());
    }
    if imported.is_none() {
        project.begins();
    }
    open.push(roles::key(path));
    let input = Playbook::read(
        project,
        path,
        text,
        sole,
        imported.and_then(|n| n.get("vars")),
    )?;
    if let Some(args) = local {
        args.check(&input.shown, &input.plays)?;
    }
    let count = input.plays.iter().filter(|p| !imports(p)).count();
    let mut names = project.playbook_names(path, scoped, count).into_iter();
    for (i, node) in input.plays.iter().enumerate() {
        if imports(node) {
            import(project, &input.shown, &input.dir, node, open)?;
            continue;
        }
        if node.get("hosts").is_none() {
            project.report(&mut vec![input.without_hosts(node)]);
        }
        let name = names.next().expect("a name for each non-import play");
        if scoped {
            project.report(&mut vec![Line {
                file: input.shown.clone(),
                line: node.line,
                kind: Kind::Note,
                text: format!("this play with the imported variables became {name}"),
            }]);
        }
        let before = project.facts();
        let done = input.play(project, i, Path::new(&name), imported.is_none())?;
        if let Some(args) = local {
            args.export(project, Some(&done))?;
        }
        let lost = done.lost(&before).into_iter().map(|name| Line {
            file: input.shown.clone(),
            line: node.line,
            kind: Kind::NotConverted,
            text: plays::unseen(name),
        });
        project.report(&mut lost.collect());
    }
    open.pop();
    Ok(())
}
