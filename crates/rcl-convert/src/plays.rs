//! The plays of a playbook as one scenario, for a use of the playbook as the
//! entry (tool.md, section "Files of Ansible as the entry"). Each play is a
//! module, and the scenario runs them in their order.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::become_user::Ask;
use crate::flush::Waiting;
use crate::play::{Found, Play, Reason};
use crate::roles::{Give, Module, Project, Take};
use crate::source::{self, File, Item, Param, Prop, Step, TypeField, Value};
use crate::typed::{Absent, Field, Ty};
use crate::{Error, Hosts, Kind, Line, Playbook, Use, disk, holds_tasks, hosts, yaml};

/// What the plays of a playbook became.
#[derive(Default)]
pub(crate) struct Joined {
    /// The module of each play, and where the play runs.
    pub plays: Vec<(PathBuf, Hosts)>,
    /// Public argument file for an explicitly local run.
    pub local_arguments: Option<String>,
    /// What the steps of all plays need.
    pub asks: Vec<Ask>,
    /// The types that the plays can agree on, for another conversion. It is
    /// empty if they agree.
    pub types: HashMap<String, Ty>,
}

/// The hosts `localhost`, or its addresses, for which a playbook has plays
/// among others. The conversion reports what is wrong with the file.
pub(crate) fn local_hosts(file: &Path) -> BTreeSet<String> {
    fn read(file: &Path, depth: usize, count: &mut usize, out: &mut BTreeSet<String>) {
        let text = disk::text(file).unwrap_or_default();
        let Ok(mut doc) = yaml::parse(&text) else {
            return;
        };
        crate::by_system::rename_imports(&mut doc);
        for node in doc.items().unwrap_or_default() {
            if let Some(other) = node.get("import_playbook") {
                let dir = file.parent().unwrap_or(Path::new(""));
                if let Some(name) = other.text().filter(|_| depth < 16) {
                    read(&dir.join(name.trim()), depth + 1, count, out);
                }
                continue;
            }
            *count += 1;
            let entries = hosts("", node).entries.unwrap_or_default();
            if entries.iter().all(|name| crate::is_here(name)) {
                out.extend(entries);
            }
        }
    }
    let mut out = BTreeSet::new();
    let mut count = 0;
    read(file, 0, &mut count, &mut out);
    if count < 2 {
        out.clear();
    }
    out
}

/// The variables that the tasks of the earlier plays give a host. Ansible
/// keeps them for the whole run.
#[derive(Debug, Clone, Default)]
pub(crate) struct Facts {
    /// Those of `set_fact` and `register`. They win over `include_vars`.
    pub set: HashSet<String>,
    /// Those of `include_vars`.
    pub included: HashSet<String>,
}

impl Facts {
    /// Whether one of them is the value of a read of `name`. `included`: an
    /// own `include_vars` stands before the read.
    fn reaches(&self, name: &str, included: bool) -> bool {
        self.set.contains(name) || !included && self.included.contains(name)
    }

    pub(crate) fn add(&mut self, other: &Facts) {
        self.set.extend(other.set.iter().cloned());
        self.included.extend(other.included.iter().cloned());
    }
}

/// The variables that a file of tasks changes, with the modules that it
/// invokes. What its caller computed from one of them before is an old value
/// then, and Ansible computes it again for every task.
#[derive(Debug, Clone, Default)]
pub(crate) struct Changes {
    pub facts: Facts,
    /// The `vars` of the roles, which all tasks of the role have.
    pub vars: HashSet<String>,
    /// Those that have another value only inside a task, a block, a loop, an
    /// include or a role: its `vars`, and the name of a loop. Each has the
    /// words of what is inside.
    pub inside: HashMap<String, HashSet<String>>,
    /// Those that the `vars` of a task, a block, an import or a dependency
    /// give. In Ansible the value of `set_fact` and `register` wins over
    /// them, but not over the `vars` of `include_role` and `include_tasks`.
    pub weak: HashSet<String>,
    /// Those in the `vars` of an `include_role` in a file of the role itself.
    /// Only the parameters of this role win over them.
    pub within: HashSet<String>,
    /// The parameters of the roles on which a role depends. Only the `vars` of
    /// an include around it win over them.
    pub params: HashSet<String>,
    pub setters: Setters,
}

/// The files whose tasks set each variable.
pub(crate) type Setters = HashMap<String, BTreeSet<String>>;

fn add_setters(all: &mut Setters, other: &Setters) {
    for (name, files) in other {
        let all = all.entry(name.clone()).or_default();
        all.extend(files.iter().cloned());
    }
}

/// What the tasks around the first run of a role set.
#[derive(Debug, Clone, Default)]
pub(crate) struct Around {
    pub before: Setters,
    pub since: Setters,
}

/// The roles that ran, by their directories.
pub(crate) type Runs = HashMap<PathBuf, Around>;

impl Changes {
    pub(crate) fn add(&mut self, other: &Changes) {
        self.facts.add(&other.facts);
        self.vars.extend(other.vars.iter().cloned());
        self.weak.extend(other.weak.iter().cloned());
        self.within.extend(other.within.iter().cloned());
        self.params.extend(other.params.iter().cloned());
        for (name, words) in &other.inside {
            self.hides(name, words);
        }
        add_setters(&mut self.setters, &other.setters);
    }

    /// Notes that `name` has another value for a part with these words.
    pub(crate) fn hides(&mut self, name: &str, words: &HashSet<String>) {
        let all = self.inside.entry(name.to_owned()).or_default();
        all.extend(words.iter().cloned());
    }

    fn everywhere(&self, name: &str) -> bool {
        self.facts.reaches(name, false) || self.vars.contains(name)
    }

    /// Whether `name` gets a value here that a fact of the caller replaces.
    pub(crate) fn yields(&self, name: &str) -> bool {
        self.facts.included.contains(name) || self.vars.contains(name) || self.weak.contains(name)
    }

    /// Whether a task gives `name` a value that a later read gets.
    /// `included`: an own `include_vars` stands before the read.
    pub(crate) fn sets(&self, name: &str, included: bool) -> bool {
        self.facts.reaches(name, included)
    }

    /// Whether some task has another value of `name`.
    pub(crate) fn has(&self, name: &str) -> bool {
        self.everywhere(name) || self.inside.contains_key(name)
    }

    /// Whether a task that reads `reader` can have another value of `name`.
    pub(crate) fn reach(&self, name: &str, reader: &str) -> bool {
        self.everywhere(name) || self.inside.get(name).is_some_and(|w| w.contains(reader))
    }
}

/// The variables that a play or a module reads where none of its own tasks
/// has set them for certain. In Ansible such a read gets the value from an
/// earlier play. `true`: its own `include_vars` gave each of these reads a
/// value, which only `set_fact` and `register` win over.
pub(crate) type Early = HashMap<String, bool>;

impl Play<'_> {
    /// Notes that tasks set variables after the roles that ran before them.
    pub(crate) fn sets_since(&mut self, setters: &Setters) {
        for around in self.runs.values_mut() {
            add_setters(&mut around.since, setters);
        }
    }

    /// Notes that the roles `dirs` ran in `module`. `earlier` has what was set
    /// before it. Only the first run of a role counts.
    pub(crate) fn first_runs<'d>(
        &mut self,
        dirs: impl Iterator<Item = &'d PathBuf>,
        module: &Module,
        earlier: &Setters,
    ) {
        for dir in dirs {
            self.runs.entry(dir.clone()).or_insert_with(|| {
                let mut around = module.runs.get(dir).cloned().unwrap_or_default();
                add_setters(&mut around.before, earlier);
                around
            });
        }
    }

    /// Notes that something reads `name` here, and with it the variables in
    /// its value.
    pub(crate) fn read_early(&mut self, name: &str) {
        for name in self.reached(vec![name.to_owned()]) {
            self.direct.insert(name.clone());
            self.read_before(&name, false);
            self.read_late(name);
        }
    }

    /// Notes a read in a handler. Ansible evaluates it when the handler runs,
    /// after the tasks that follow. What the handler sets itself is no such
    /// value.
    pub(crate) fn read_late(&mut self, name: String) {
        let item = self.st.item.as_ref().is_some_and(|(n, _)| *n == name);
        let own = item || self.st.scopes.last().is_some_and(|s| s.contains_key(&name));
        if self.in_handler && !own {
            self.late.insert(name);
        }
    }

    /// The error for a task or a module that sets one of `names` while the
    /// handlers of a role wait that read it. The module of the role has the
    /// value of the time when it was invoked. `setters` has the files of
    /// the module that sets them.
    pub(crate) fn not_awaited<'n>(
        &self,
        mut names: impl Iterator<Item = &'n String>,
        setters: &Setters,
    ) -> Result<(), Reason> {
        let waits = |name: &&String| {
            let mut waiting = self.st.notified.iter().flat_map(Waiting::late);
            waiting.any(|late| late.waits_for(name, setters))
        };
        match names.find(waits) {
            Some(name) => Err(format!(
                "a handler of a role before it reads {name}, and Ansible runs the handler later, with the value from here: give one of the variables {name} another name, or run the handler before with flush_handlers"
            )),
            None => Ok(()),
        }
    }

    /// An error if a task before `module` set a variable that the module, or
    /// one inside it, gives another value in `vars` or with `include_vars`.
    /// There the value of the task wins in Ansible, and a module cannot tell
    /// that its parameter is one. `before` has what the modules and the plays
    /// before it set.
    pub(crate) fn overrules(&self, module: &Module, before: &Facts) -> Result<(), Reason> {
        let fact = |name: &str| match self.lookup(name) {
            Some(Found::Bound(b)) => b.fact && !self.st.included.contains(&b.ident),
            Some(Found::Hidden(_)) => before.reaches(name, true),
            _ => false,
        };
        // include_vars wins over the vars of a task, and over no others.
        let included = |name: &str| match self.lookup(name) {
            Some(Found::Bound(b)) => b.fact && self.st.included.contains(&b.ident),
            Some(Found::Hidden(_)) => before.included.contains(name),
            _ => false,
        };
        let mut names: Vec<&String> = module.early.keys().collect();
        names.sort();
        let changes = &module.changes;
        let lost = |name: &&String| {
            changes.yields(name) && fact(name) || changes.weak.contains(*name) && included(name)
        };
        match names.into_iter().find(lost) {
            Some(name) => Err(format!(
                "a task before {} sets {name}, and {name} has another value in vars or include_vars there: in Ansible the value of the task wins. Give one of them another name",
                module.name
            )),
            None => Ok(()),
        }
    }

    /// Whether the role `module` reads `name` where Ansible has the value of a
    /// task that ran before the role. `before` has what the modules and the
    /// plays before it set.
    pub(crate) fn loses(&self, name: &str, module: &Module, before: &Facts) -> bool {
        let Some(included) = module.early.get(name) else {
            return false;
        };
        match self.lookup(name) {
            Some(Found::Bound(b)) => b.fact && !(*included && self.st.included.contains(&b.ident)),
            Some(Found::Hidden(_)) => before.reaches(name, *included),
            _ => false,
        }
    }

    /// Notes a read of `name` here for [`Early`].
    pub(crate) fn read_before(&mut self, name: &str, included: bool) {
        let item = self.st.item.as_ref().is_some_and(|(n, _)| n == name);
        // What reads a variable without a form in Runcil is reported there.
        if item || self.st.hidden.contains_key(name) {
            return;
        }
        let own = match self.lookup(name) {
            Some(Found::Bound(b)) if b.fact && !b.partly => {
                if !matches!(b.absent, Absent::Undefined(_)) && !self.st.included.contains(&b.ident)
                {
                    return;
                }
                self.st.included.contains(&b.ident)
            }
            _ => false,
        };
        let steady =
            matches!(self.lookup(name), Some(Found::Bound(b)) if self.st.steady.contains(&b.ident));
        if !steady {
            self.stale.insert(name.to_owned());
        }
        let all = self.early.entry(name.to_owned()).or_insert(true);
        *all &= included || own;
    }
}

/// A play that was converted.
#[derive(Default)]
pub(crate) struct Done {
    pub asks: Vec<Ask>,
    /// What the play takes from outside, with the declarations of its own file.
    pub takes: Vec<(Take, Option<Param>)>,
    /// The variables that the play reads before a task of it sets them.
    pub early: Early,
    /// The play has a step.
    pub steps: bool,
}

impl Done {
    /// Includes parameters embedded from roles. A role that sets the
    /// variable itself takes no value from its caller.
    pub(crate) fn parameters(&self) -> impl Iterator<Item = &(Take, Option<Param>)> {
        self.takes
            .iter()
            .filter(|(take, _)| take.give != Give::Nothing || take.default.is_none())
    }

    /// The variables that the play reads and gets from an earlier play in
    /// Ansible. `before` has those that the tasks of the earlier plays set.
    pub(crate) fn lost(&self, before: &Facts) -> Vec<&String> {
        let takes = self.parameters().map(|(take, _)| take);
        let names = takes.map(|take| (&take.name, &false));
        let read = self.early.iter().chain(names);
        let read = read.filter(|(name, included)| before.reaches(name, **included));
        let mut lost: Vec<&String> = read.map(|(name, _)| name).collect();
        lost.sort();
        lost.dedup();
        lost
    }
}

/// The line of the report about such a variable.
pub(crate) fn unseen(name: &str) -> String {
    format!(
        "the play reads {name}, which a task of an earlier play sets: a play does not see the variables of another one"
    )
}

/// The plays of a playbook and of those that it imports, in their order.
struct Reading<'a> {
    project: &'a Project,
    books: Vec<Playbook>,
    /// The plays: the playbook and the index there.
    plays: Vec<(usize, usize)>,
    /// The playbooks that are being read.
    open: Vec<PathBuf>,
    refused: &'a mut Vec<Line>,
}

fn refusal(file: &str, line: usize, text: impl Into<String>) -> Line {
    Line {
        file: file.to_owned(),
        line,
        kind: Kind::NotConverted,
        text: text.into(),
    }
}

/// Whether variables of hosts or groups stand next to the playbook.
pub(crate) fn has_variables(playbook: &Path) -> bool {
    let dir = playbook.parent().unwrap_or(Path::new("."));
    ["group_vars", "host_vars"]
        .iter()
        .any(|name| disk::is_dir(dir.join(name)))
}

impl Reading<'_> {
    fn read(&mut self, path: &Path, text: &str, vars: Option<&yaml::Node>) -> Result<(), Error> {
        let real = disk::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        self.open.push(real);
        let book = Playbook::read(self.project, path, text, self.books.is_empty(), vars)?;
        let index = self.books.len();
        let entries = book.plays.clone();
        let shown = book.shown.clone();
        self.books.push(book);
        for (i, node) in entries.iter().enumerate() {
            if crate::imports(node) {
                if let Err(reason) = self.import(path, node)? {
                    self.refused.push(refusal(&shown, node.line, reason));
                }
            } else if node.get("hosts").is_none() {
                self.refused.push(self.books[index].without_hosts(node));
            } else {
                self.plays.push((index, i));
            }
        }
        self.open.pop();
        Ok(())
    }

    /// Reads the playbook that `node` of the playbook `from` names, or gives
    /// the reason why its plays cannot stand here.
    fn import(&mut self, from: &Path, node: &yaml::Node) -> Result<Result<(), String>, Error> {
        let value = node.get("import_playbook");
        let name = value.and_then(yaml::Node::text).unwrap_or_default().trim();
        if let Err(reason) = crate::var_files::import_options(node, name) {
            return Ok(Err(reason));
        }
        if name.contains("{{") {
            let text = "import_playbook with a computed name is not converted";
            return Ok(Err(text.into()));
        }
        let path = from.parent().unwrap_or(Path::new("")).join(name);
        if name.is_empty() || !disk::is_file(&path) {
            return Ok(Err(format!(
                "the playbook {name:?} is not next to this one"
            )));
        }
        let real = disk::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if self.open.contains(&real) {
            return Ok(Err(format!("the playbook {name} imports itself")));
        }
        let dir = from.parent().unwrap_or(Path::new(""));
        if let Some(reason) = crate::other_collection(dir, &path, name) {
            return Ok(Err(reason));
        }
        let entry = &self.open[0];
        if real.parent() != entry.parent() && (has_variables(&real) || has_variables(entry)) {
            return Ok(Err(format!(
                "the playbook {name} is in another directory, and each of them has its own group_vars and host_vars in Ansible"
            )));
        }
        let shown = path.to_string_lossy().into_owned();
        let text = disk::text(&path).map_err(|e| Error::new(format!("{shown}: {e}")))?;
        let doc = yaml::parse(&text).map_err(|e| Error::at(&shown, e.line, e.message))?;
        let plays = doc.items().unwrap_or_default();
        let playbook = !plays.is_empty() && plays.iter().all(|p| p.entries().is_some());
        if !playbook || holds_tasks(&path, &text, 0)? {
            return Ok(Err(format!("the file {name} is no playbook")));
        }
        self.read(&path, &text, node.get("vars")).map(Ok)
    }
}

/// Converts the plays of the playbook `path`. `refused` gets the entries of
/// the playbook that no run can have.
pub(crate) fn join(
    project: &Project,
    path: &Path,
    text: &str,
    use_: Use<'_>,
    refused: &mut Vec<Line>,
    local: Option<&crate::inventory::Local>,
) -> Result<Joined, Error> {
    let mut reading = Reading {
        project,
        books: Vec::new(),
        plays: Vec::new(),
        open: Vec::new(),
        refused,
    };
    reading.read(path, text, None)?;
    let Reading { books, plays, .. } = reading;
    project.enters(path.parent().unwrap_or(Path::new("")));
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = PathBuf::from(format!("{stem}.rcl"));
    let mut out = Joined::default();
    if plays.is_empty() {
        project.write(&name, &File::default())?;
        return Ok(out);
    }
    let places: Vec<Hosts> = plays
        .iter()
        .map(|(book, i)| hosts(&books[*book].shown, &books[*book].plays[*i]))
        .collect();
    let here = |hosts: &Hosts| project.is_run() && hosts.local;
    if !matches!(use_, Use::Over(_) | Use::Local(_)) && !places.iter().all(here) {
        crate::variable_files(project, path);
    }
    let several = plays.len() > 1;
    if local.is_some() && (several || books.len() != 1) {
        return Err(Error::new(
            "--allow-local-inventory needs one play without imports",
        ));
    }
    let mut entry = Entry::default();
    for (number, ((book, i), mut hosts)) in (1..).zip(plays.iter().zip(places)) {
        let book = &books[*book];
        let file = if several {
            PathBuf::from(format!("{stem}-{number}.rcl"))
        } else {
            name.clone()
        };
        let before = project.facts();
        let mut done = book.play(project, *i, &file, books.len() == 1)?;
        if let Some(args) = local {
            out.local_arguments = Some(args.arguments(project, Some(&done))?);
            hosts.local = true;
        }
        if several && done.steps {
            // sudo of the hosts does not reach a play on this machine.
            done.asks
                .iter_mut()
                .for_each(|ask| ask.local |= hosts.local);
            let line = book.plays[*i].line;
            let place = Place {
                file: &file,
                shown: &book.shown,
                line,
                local: hosts.local && matches!(use_, Use::Over(_)),
            };
            for reason in entry.add(&place, &done, &before) {
                refused.push(refusal(&book.shown, line, reason));
            }
        }
        out.asks.append(&mut done.asks);
        // A play that only gathers facts does nothing here.
        if done.steps || !several {
            out.plays.push((file, hosts));
        }
    }
    if several {
        out.types = std::mem::take(&mut entry.types);
        let file = entry.file(project, &books[0], refused);
        project.write(&name, &file)?;
    }
    Ok(out)
}

/// The place of a play.
struct Place<'a> {
    /// The module.
    file: &'a Path,
    /// The playbook, and the line of the play there.
    shown: &'a str,
    line: usize,
    /// The step needs the session `local`.
    local: bool,
}

/// An option of the scenario.
struct Choice {
    take: Take,
    /// The declaration in the file of the play, if it has one of its own.
    param: Option<Param>,
    /// A play has no default for it.
    required: bool,
    /// The names of the options of the same play.
    names: Vec<String>,
    /// The playbook, and the line of the play there.
    place: (String, usize),
}

/// The step of a play.
struct Call {
    path: String,
    mark: String,
    local: bool,
    /// The parameters that get the option with their name.
    given: Vec<String>,
    /// The parameter for the host of the run.
    host: Option<String>,
    secrets: Vec<String>,
}

/// The scenario that runs the plays.
#[derive(Default)]
struct Entry {
    options: Vec<Choice>,
    calls: Vec<Call>,
    /// See [`Joined::types`].
    types: HashMap<String, Ty>,
}

impl Entry {
    /// Adds a play, and gives the reasons why it cannot stand behind the
    /// others. `before` has the variables that their tasks set.
    fn add(&mut self, place: &Place<'_>, done: &Done, before: &Facts) -> Vec<String> {
        let takes = || done.parameters();
        let lost = done.lost(before);
        let mut out: Vec<String> = lost.iter().map(|name| unseen(name)).collect();
        let mut call = Call {
            path: format!("./{}", place.file.to_string_lossy()),
            mark: source::mark(place.shown, place.line),
            local: place.local,
            given: Vec::new(),
            host: None,
            secrets: Vec::new(),
        };
        let idents: Vec<String> = takes().map(|(take, _)| take.ident.clone()).collect();
        for (take, param) in takes().filter(|(take, _)| !lost.contains(&&take.name)) {
            if let Err(reason) = self.option(place, take, param.as_ref(), &idents) {
                out.push(reason);
                continue;
            }
            match take.give {
                Give::Host => call.host = Some(take.ident.clone()),
                Give::Secret => call.secrets.push(take.ident.clone()),
                Give::Value
                | Give::Omitted
                | Give::Manager
                | Give::KernelRelease
                | Give::SystemId(..)
                | Give::Nothing => call.given.push(take.ident.clone()),
            }
        }
        self.calls.push(call);
        out
    }

    /// Adds an option, or brings the one of an earlier play together with it.
    fn option(
        &mut self,
        place: &Place<'_>,
        take: &Take,
        param: Option<&Param>,
        idents: &[String],
    ) -> Result<(), String> {
        let host = take.give == Give::Host;
        let default = match host {
            true => param.is_some_and(|p| p.default.is_some()),
            false => take.default.is_some() || take.nullable || take.computed,
        };
        let same = |c: &&mut Choice| c.take.name == take.name || c.take.ident == take.ident;
        let Some(first) = self.options.iter_mut().find(same) else {
            self.options.push(Choice {
                take: take.clone(),
                param: param.cloned(),
                required: !default,
                names: idents.to_vec(),
                place: (place.shown.to_owned(), place.line),
            });
            return Ok(());
        };
        let name = &take.name;
        if first.take.name != *name || first.take.ident != take.ident && !host {
            return Err(format!(
                "the variable {name} is the option {} here, and an earlier play has the option {} for the variable {}: give one of them another name",
                take.ident, first.take.ident, first.take.name
            ));
        }
        let secret = take.give == Give::Secret;
        if secret != (first.take.give == Give::Secret) {
            let (here, there) = match secret {
                true => ("a secret", "none"),
                false => ("no secret", "one"),
            };
            return Err(format!(
                "the variable {name} is {here} in this play and {there} in an earlier one"
            ));
        }
        if first.take.ty != take.ty {
            let known = self.types.get(name).unwrap_or(&first.take.ty);
            if let Some(ty) = agreement(known, &take.ty) {
                self.types.insert(name.clone(), ty);
            }
            return Err(format!(
                "the play needs {} for the variable {name}, and an earlier play needs {}: one option has one type",
                shown(&take.ty),
                shown(&first.take.ty)
            ));
        }
        first.required |= !default;
        if first.take.nullable && !take.nullable {
            first.take = take.clone();
            first.param = param.cloned();
            first.names = idents.to_vec();
        }
        Ok(())
    }

    /// The file. A play takes its own default where an option is not given, so
    /// the defaults here are for the help.
    fn file(self, project: &Project, book: &Playbook, refused: &mut Vec<Line>) -> File {
        let mut writer = Play::new(project, book.input.clone(), &book.dir, Path::new(""));
        let idents: Vec<String> = self.options.iter().map(|c| c.take.ident.clone()).collect();
        writer.st.used.extend(idents.iter().cloned());
        let mut file = File {
            doc: vec![format!("The plays of {}, in their order.", book.shown)],
            from: book.shown.clone(),
            ..File::default()
        };
        let mut host = None;
        for option in self.options {
            let Take {
                name, ident, ty, ..
            } = &option.take;
            let mut doc = option.take.doc.clone();
            if option.take.give == Give::Host {
                host = Some(ident.clone());
                let param = option.param.filter(|_| !option.required);
                file.params.push(Param {
                    doc: vec!["The host of the inventory, in a run over an inventory.".into()],
                    name: ident.clone(),
                    ty: "Host".into(),
                    default: param.and_then(|p| p.default),
                    secret: false,
                });
                continue;
            }
            let secret = option.take.give == Give::Secret;
            let text = match writer.type_text(ty, name) {
                Ok(text) => text,
                Err(reason) => {
                    let (shown, line) = &option.place;
                    let reason = format!("the variable {name}: {reason}");
                    refused.push(refusal(shown, *line, reason));
                    continue;
                }
            };
            let nullable = option.take.nullable;
            let default = (!option.required && !secret).then(|| {
                let own = option.take.default.clone();
                let own = own.or(nullable.then(|| "null".to_owned()));
                let own = own.filter(|text| option.take.constant || stands(text, &option.names));
                own.unwrap_or_else(|| {
                    if !doc.is_empty() {
                        doc.push(String::new());
                    }
                    doc.push("The play computes the default from other values.".into());
                    filler(&text, &writer.st.file.types)
                })
            });
            file.params.push(Param {
                doc,
                name: ident.clone(),
                ty: if nullable { format!("{text}?") } else { text },
                default,
                secret,
            });
            file.names.insert(ident.clone(), option.place);
        }
        file.types = std::mem::take(&mut writer.st.file.types);
        let taken = |name: &String| {
            idents.contains(name) || file.types.iter().any(|(other, _)| other == name)
        };
        let mut prefix = "play".to_owned();
        while (1..=self.calls.len()).any(|n| taken(&format!("{prefix}{n}"))) {
            prefix.push('_');
        }
        for (number, call) in (1..).zip(self.calls) {
            let alias = format!("{prefix}{number}");
            file.imports.push((call.path, alias.clone()));
            let mut step = Step::new(&alias, None);
            step.comments.push(call.mark);
            step.session = call.local.then(|| "local".to_owned());
            if !call.given.is_empty() {
                step.props.push(Prop {
                    key: format!("forward args only [{}]", call.given.join(", ")),
                    value: Value::Bare,
                });
            }
            if let Some((own, host)) = call.host.zip(host.as_ref()) {
                step.prop(&own, host.clone());
            }
            if !call.secrets.is_empty() {
                let secrets = call.secrets.iter();
                step.props.push(Prop {
                    key: "using".to_owned(),
                    value: Value::Block(secrets.map(|s| Prop::expr(s, s.clone())).collect()),
                });
            }
            file.steps.push(Item::Step(step));
        }
        file
    }
}

/// A type for a person.
fn shown(ty: &Ty) -> String {
    match ty {
        Ty::Str => "a text".into(),
        Ty::Int => "an integer".into(),
        Ty::Float => "a number".into(),
        Ty::Bool => "a Boolean".into(),
        Ty::List(item) => match item.as_ref() {
            Ty::Str => "a list of texts".into(),
            Ty::Int => "a list of integers".into(),
            Ty::Record(_) | Ty::Map(_) => "a list of mappings".into(),
            _ => "a list".into(),
        },
        Ty::Empty => "a list".into(),
        Ty::Record(fields) => {
            let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
            format!("a mapping with {}", names.join(", "))
        }
        Ty::Map(_) => "a mapping with any keys".into(),
        _ => "another value".into(),
    }
}

/// The type that two plays can have for one variable. A text is also the type
/// of a variable about which a play says nothing.
fn agreement(a: &Ty, b: &Ty) -> Option<Ty> {
    match (a, b) {
        (a, b) if a == b => Some(a.clone()),
        (Ty::Str, other) | (other, Ty::Str) => Some(other.clone()),
        (Ty::Empty, list @ Ty::List(_)) | (list @ Ty::List(_), Ty::Empty) => Some(list.clone()),
        (Ty::List(a), Ty::List(b)) => Some(Ty::List(Box::new(agreement(a, b)?))),
        (Ty::Map(a), Ty::Map(b)) => Some(Ty::Map(Box::new(agreement(a, b)?))),
        (Ty::Record(_), map @ Ty::Map(_)) | (map @ Ty::Map(_), Ty::Record(_)) => Some(map.clone()),
        (Ty::Record(a), Ty::Record(b)) => {
            let twin = |list: &[Field], name: &str| list.iter().find(|f| f.name == name).cloned();
            let mut fields = Vec::new();
            for field in a {
                fields.push(match twin(b, &field.name) {
                    Some(other) => Field {
                        name: field.name.clone(),
                        ty: agreement(&field.ty, &other.ty)?,
                        optional: field.optional && other.optional,
                    },
                    None => field.clone(),
                });
            }
            fields.extend(b.iter().filter(|f| twin(a, &f.name).is_none()).cloned());
            Some(Ty::Record(fields))
        }
        _ => None,
    }
}

/// Whether the default of a play means the same in another file: it names
/// options of the play, which are options there too, and functions.
fn stands(text: &str, names: &[String]) -> bool {
    const WORDS: [&str; 12] = [
        "true", "false", "null", "if", "else", "and", "or", "not", "in", "for", "when", "match",
    ];
    let mut rest = text;
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        if !(c.is_ascii_alphabetic() || c == '_') {
            before = c;
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
        let (word, after) = rest.split_at(end.unwrap_or(rest.len()));
        rest = after;
        let known = names.iter().any(|n| n == word) || WORDS.contains(&word);
        // A word of a text is none of the code, and one with a dollar sign is.
        let code = before == '$' || !inside_text(&text[..text.len() - after.len() - word.len()]);
        // The name of a function, or a key.
        let other = before != '$' && after.starts_with(['(', ':']);
        if code && !known && before != '.' && !other {
            return false;
        }
        before = word.chars().next_back().unwrap_or(' ');
    }
    true
}

/// Whether the end of `text` is inside a string.
fn inside_text(text: &str) -> bool {
    let mut quote = None;
    let mut depth = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            // Nothing is an escape in single quotes.
            (Some('"'), '\\') => {
                chars.next();
            }
            (Some('"'), '$') if chars.peek() == Some(&'$') => {
                chars.next();
            }
            (Some('"'), '$') if chars.peek() == Some(&'(') => {
                chars.next();
                depth.push(quote.take());
            }
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth.push(None),
            (None, ')') => quote = depth.pop().flatten(),
            _ => {}
        }
    }
    quote.is_some()
}

/// A value of the type `ty`, which no play gets.
fn filler(ty: &str, types: &[(String, Vec<TypeField>)]) -> String {
    match ty {
        "string" => "\"\"".into(),
        "int" => "0".into(),
        "float" => "0.0".into(),
        "bool" => "false".into(),
        _ if ty.ends_with('?') || ty == "any" => "null".into(),
        _ if ty.starts_with("list[") => "[]".into(),
        _ if ty.starts_with("map[") => "{}".into(),
        _ => {
            let fields = types.iter().find(|(name, _)| name == ty);
            let fields = fields
                .map(|(_, fields)| fields.as_slice())
                .unwrap_or_default();
            let fields: Vec<String> = fields
                .iter()
                .filter(|(.., optional)| !optional)
                .map(|(name, ty, _)| format!("{name}: {}", filler(ty, types)))
                .collect();
            format!("{ty} {{{}}}", fields.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{agreement, stands};
    use crate::typed::Ty;

    #[test]
    fn a_default_stands_in_another_file_if_it_names_options_only() {
        let names = ["base".to_owned(), "port".to_owned()];
        for text in [
            "\"/srv/app\"",
            "\"$base/x\"",
            "\"$(base + \"/x\")/User\"",
            "[port, 2]",
            "if port == 1 then",
            "len(base)",
            "[{name: base, uid: 1}]",
            "\"$$(other)\"",
        ] {
            let ok = !text.contains("then");
            assert_eq!(stands(text, &names), ok, "{text}");
        }
        for text in [
            "User {name: \"x\"}",
            "\"$other/x\"",
            "semver.parse(base)",
            r"'C:\' + other",
        ] {
            assert!(!stands(text, &names), "{text}");
        }
    }

    #[test]
    fn a_text_gives_way_to_another_type() {
        assert_eq!(agreement(&Ty::Str, &Ty::Int), Some(Ty::Int));
        assert_eq!(agreement(&Ty::Bool, &Ty::Int), None);
        let list = |ty| Ty::List(Box::new(ty));
        assert_eq!(
            agreement(&list(Ty::Str), &list(Ty::Int)),
            Some(list(Ty::Int))
        );
    }
}
