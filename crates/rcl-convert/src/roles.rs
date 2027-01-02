//! Roles and files of tasks. Each becomes a module of its own, which the
//! scenario of a play or another module imports and invokes. A module sees
//! only its parameters, so this module also decides what each one takes and
//! what its callers give.

mod imported;
pub(crate) mod precedence;
mod shared;
mod variables;

use variables::Variables;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use crate::args::{Arg, Args};
use crate::become_user::{Ask, Elevation};
use crate::by_system;
use crate::disk;
use crate::flush::{DEFER, Flushing, Waiting};
use crate::listeners::{Call, Listener, drained, lost, portable};
use crate::modules::{GENERAL, builtin_name};
use crate::play::{Binding, Found, Inherit, Input, Play, Reason, ident, names_in, param_ident};
use crate::source::{File, Item, Param, Prop, Step, Value, without_marks};
use crate::typed::{Absent, Given, Ty, Typed};
use crate::value::Scalar;
use crate::vaults::{PREFIX, SEALED, is_sealed};
use crate::yaml::{self, Kind, Node};
use crate::{Conversion, Error, Line, Origin};

/// What the files of one conversion share.
#[derive(Default)]
pub struct Project {
    shared: RefCell<Shared>,
    /// Available for one playbook paired with its original inventory.
    pub(crate) order: OnceCell<crate::rollout::Order>,
    /// Also includes empty groups, even when the host order is unknown.
    pub(crate) inventory_groups: OnceCell<HashSet<String>>,
    /// Only a play that reads the inventory login can take it as local data.
    pub(crate) reads_login: Cell<bool>,
    /// An exported play that runs under the inventory wrapper controls
    /// the first remote operation, including the initial gathering step.
    pub(crate) connect_on_use: Cell<bool>,
    pub(crate) sops: RefCell<Option<crate::sops::Inputs>>,
    pub(crate) names: RefCell<crate::published::Exchange>,
}

/// The file that makes the output directory a project.
const PROJECT: &str =
    "# The modules of the roles import each other, so this directory is a project.\nlanguage: 1\n";

#[derive(Default)]
struct Shared {
    out: Conversion,
    /// The directory of the entry playbook, if its imports join it.
    entry: Option<PathBuf>,
    /// The files of the input in the order in which they were read.
    inputs: Vec<String>,
    /// The templates and the files of `@embed` by their paths, also
    /// those of a file that is not finished: the bytes, and the file of the
    /// input if the lines keep their origins.
    claims: HashMap<PathBuf, (Vec<u8>, Option<PathBuf>)>,
    /// The scenarios and the modules of the result.
    sources: HashSet<PathBuf>,
    /// The modules by the role or the file of tasks that they come from. A
    /// role has several if a name in it means something else for a caller.
    modules: HashMap<PathBuf, Vec<Rc<Module>>>,
    /// A named entry runs as a role. A direct task import of the very
    /// same file must not reuse the role's defaults and handlers.
    named_roles: HashMap<PathBuf, Vec<Rc<Module>>>,
    /// The roles by the directories of the result that have their files, in
    /// small letters: some disks do not tell them apart.
    homes: HashMap<String, PathBuf>,
    /// Portable names for absolute playbook-relative inputs, in encounter order.
    source_ids: HashMap<PathBuf, usize>,
    /// The roles and the files of tasks that are being converted.
    open: Vec<PathBuf>,
    /// A playbook without import variables can reuse its first conversion.
    playbooks: HashSet<PathBuf>,
    /// Explicit inputs keep their stems, even if an import comes first.
    playbook_inputs: HashSet<PathBuf>,
    /// Scenario files reserved for inputs or assigned to imports.
    playbook_names: HashSet<String>,
    /// The tags by their symbols.
    tags: HashMap<String, String>,
    /// The variables that the inventories of the input set. The type is that
    /// of all their values, if they have one.
    known: HashMap<String, Option<Ty>>,
    /// The values that the hosts of the inventories have for them.
    hosts_have: HashMap<String, Vec<HostValue>>,
    /// The keys of the variables of the inventories, by the variables. A
    /// parameter for one has this name, and nothing else of a file has it.
    keys: BTreeMap<String, String>,
    /// Whether the hosts of an inventory have the group `all`.
    all_group: bool,
    /// The variables that the inventories set and that hold a value under
    /// `!vault`: those that are one, or why a part of a value cannot be given.
    vaulted: HashMap<String, Option<Reason>>,
    /// The files that are under a vault as a whole.
    sealed: Vec<String>,
    /// The files of repositories that tasks name, with their repositories.
    repositories: Vec<(String, String)>,
    /// The first file that is not YAML.
    error: Option<Error>,
    /// Whether the origins of the lines are wanted.
    traced: bool,
    /// Whether the module runs on this machine.
    run: bool,
    /// Where the play that is being converted runs.
    hosts: crate::Hosts,
    /// The types on which the plays of a playbook agree, by the variables.
    agreed: HashMap<String, Ty>,
    /// The variables that the tasks which were read set.
    facts: crate::plays::Facts,
    /// The directories whose group_vars and host_vars went into an inventory.
    with_variables: Vec<PathBuf>,
}

impl Project {
    /// Whether the result is a module in memory. A tool uses it at once, and
    /// no person reads it.
    pub fn is_traced(&self) -> bool {
        self.shared.borrow().traced
    }

    /// Whether the module runs on this machine, right after the conversion.
    pub fn is_run(&self) -> bool {
        self.shared.borrow().run
    }

    /// Notes types for variables of several plays.
    pub fn agree(&self, types: HashMap<String, Ty>) {
        self.shared.borrow_mut().agreed = types;
    }

    /// The variables that the tasks set which were read up to now.
    pub(crate) fn facts(&self) -> crate::plays::Facts {
        self.shared.borrow().facts.clone()
    }

    /// Notes that an inventory has the variables of these directories.
    pub(crate) fn has_variables(&self, dirs: &[PathBuf]) {
        let real = dirs.iter().map(|dir| real_dir(dir));
        self.shared.borrow_mut().with_variables.extend(real);
    }

    /// Whether an inventory has the variables of the directory.
    pub(crate) fn knows_variables(&self, dir: &Path) -> bool {
        self.shared.borrow().with_variables.contains(&real_dir(dir))
    }

    /// Notes variables that tasks set.
    pub(crate) fn sets(&self, facts: &crate::plays::Facts) {
        self.shared.borrow_mut().facts.add(facts);
    }

    /// Another playbook begins, which gets nothing from the one before.
    pub(crate) fn begins(&self) {
        self.shared.borrow_mut().facts = crate::plays::Facts::default();
    }

    /// Notes the directory of the entry playbook, whose plays and those of
    /// its imports become one scenario.
    pub(crate) fn enters(&self, dir: &Path) {
        self.shared.borrow_mut().entry = Some(key(dir));
    }

    /// Whether the directory of a playbook is another one than that of the
    /// entry playbook.
    pub(crate) fn is_elsewhere(&self, dir: &Path) -> bool {
        let entry = self.shared.borrow().entry.clone();
        entry.is_some_and(|entry| entry != key(dir))
    }

    /// Notes where the next play runs.
    pub fn runs_on(&self, hosts: crate::Hosts) {
        self.shared.borrow_mut().hosts = hosts;
    }

    /// Whether the play that is being converted works on the machine of the
    /// tool.
    pub fn is_here(&self) -> bool {
        self.shared.borrow().hosts.local
    }

    /// The name of the host of a run on this machine, if the play names it.
    /// Ansible gives it that name, whatever it is.
    pub fn host(&self) -> Option<String> {
        let shared = self.shared.borrow();
        let mut entries = shared.hosts.entries.iter().flatten();
        let name = entries.next().filter(|name| crate::is_here(name));
        name.filter(|_| shared.run).cloned()
    }

    /// A project for a module in memory, whose lines keep their origins. `run`
    /// says that the module runs on this machine.
    pub fn traced(run: bool) -> Project {
        let project = Project::default();
        let mut shared = project.shared.borrow_mut();
        shared.traced = true;
        shared.run = run;
        drop(shared);
        project
    }

    /// The files and the report, or the error of an input that cannot be read.
    pub fn finish(self) -> Result<Conversion, Error> {
        let Shared {
            mut out,
            inputs,
            error,
            ..
        } = self.shared.into_inner();
        if let Some(e) = error {
            return Err(e);
        }
        let place = |file: &str| inputs.iter().position(|i| i == file);
        out.report
            .sort_by_key(|l| (place(&l.file).unwrap_or(usize::MAX), l.line));
        // A file that became several modules says the same in each.
        let mut said = HashSet::new();
        out.report
            .retain(|l| said.insert((l.file.clone(), l.line, l.text.clone())));
        // These hold for every such task, so the first place is enough.
        for text in GENERAL {
            let mut seen = false;
            out.report
                .retain(|l| l.text != text || !std::mem::replace(&mut seen, true));
        }
        // The module of a role that runs another role imports a file above its
        // own directory, which only a project may do.
        let name = PathBuf::from("runcil.yaml");
        let above = |bytes: &[u8]| {
            let mut lines = bytes.split(|b| *b == b'\n');
            lines.any(|l| l.starts_with(b"import \"../"))
        };
        let project = if self.connect_on_use.get() {
            Some(
                "# Let the first remote step open SSH, as in the playbook.\nlanguage: 1\ninventory:\n  connect: lazy\n",
            )
        } else {
            out.files
                .iter()
                .any(|(_, bytes)| above(bytes))
                .then_some(PROJECT)
        };
        if let Some(project) = project {
            if out.files.iter().any(|(path, _)| *path == name) {
                return Err(Error::new("an output file is already named runcil.yaml"));
            }
            out.files.push((name, project.into()));
        }
        Ok(out)
    }

    /// Puts one task for each file in the place of an include whose file the
    /// system chooses.
    pub fn spread(&self, node: &mut Node, path: &Path, dirs: &[PathBuf]) {
        let mut notes = Vec::new();
        if let Err((line, reason)) = crate::legacy_vars::expand(node, &mut notes) {
            self.fail(Error::at(&path.to_string_lossy(), line, reason));
            return;
        }
        crate::local_action::expand(node, &mut notes);
        let mut lines = Vec::new();
        by_system::rename_include(node, &mut lines);
        let text = "include is read as import_tasks, as Ansible before 2.16 does for a literal file: later versions do not have it";
        notes.extend(lines.into_iter().map(|line| (line, text.to_owned())));
        let here = path.parent().unwrap_or(Path::new("")).to_owned();
        let dirs = [&[here], dirs].concat();
        by_system::spread(node, &dirs, &mut notes);
        let report = &mut self.shared.borrow_mut().out.report;
        for (line, text) in notes {
            let note = Line {
                file: path.to_string_lossy().into_owned(),
                line,
                kind: crate::Kind::Note,
                text,
            };
            // A file can be read more than once.
            if !report.contains(&note) {
                report.push(note);
            }
        }
    }

    /// A file of tasks. `dirs` are the directories where its includes look for
    /// files, after the directory of the file.
    pub fn load_tasks(&self, path: &Path, dirs: &[PathBuf]) -> Option<(Input, Node)> {
        let (input, mut node) = self.load(path)?;
        self.spread(&mut node, path, dirs);
        if let Some(inputs) = self.sops.borrow().as_ref() {
            inputs.expand(&mut node);
        }
        Some((input, node))
    }

    /// Adds the lines of a file to the report.
    pub fn report(&self, lines: &mut Vec<Line>) {
        self.shared.borrow_mut().out.report.append(lines);
    }

    /// Notes the keys that occur twice in a file, once for each place: a file
    /// is read more than once.
    pub(crate) fn repeated(&self, shown: &str, keys: &[yaml::Repeated]) {
        let report = &mut self.shared.borrow_mut().out.report;
        for key in keys {
            let text = format!(
                "the key {:?} occurs twice in this mapping: its last value counts, as in Ansible",
                key.key
            );
            let same = |l: &Line| l.line == key.line && l.file == shown && l.text == text;
            if !report.iter().any(same) {
                report.push(Line {
                    file: shown.to_owned(),
                    line: key.line,
                    kind: crate::Kind::Note,
                    text,
                });
            }
        }
    }

    /// Adds a file of the result. Two parts of the input can give the same
    /// file, and not two different ones.
    pub fn add(&self, path: PathBuf, bytes: Vec<u8>) -> Result<(), Error> {
        let mut shared = self.shared.borrow_mut();
        match shared.out.files.iter().find(|(p, _)| *p == path) {
            None => {
                shared.out.files.push((path, bytes));
                Ok(())
            }
            Some((_, same)) if *same == bytes => Ok(()),
            Some(_) => Err(Error::new(format!(
                "two inputs give different files with the name {}: convert them into different directories",
                path.display()
            ))),
        }
    }

    /// Adds a source file, in its canonical text, with the files that belong
    /// to it.
    pub fn write(&self, path: &Path, file: &File) -> Result<(), Error> {
        let source = file.text(None);
        let name = path.to_string_lossy();
        let format = |source: &str| {
            rcl_fmt::format(&name, source.as_bytes()).map_err(|diags| {
                let first = diags.first().map(|d| d.to_string()).unwrap_or_default();
                Error::new(format!(
                    "{name}: the converter wrote source that does not parse ({first}); please report it:\n{source}"
                ))
            })
        };
        let formatted = format(&source)?;
        if self.shared.borrow().traced {
            // The marks go through the formatter as comments that nothing in
            // the source has.
            let mut mark = String::from("#@");
            while source.contains(&mark) {
                mark.push('@');
            }
            let (text, origins) =
                without_marks(&format(&file.text(Some(&mark)))?, &mark, &file.from);
            debug_assert_eq!(text, formatted, "the marks change the source");
            let shared = &mut self.shared.borrow_mut().out;
            shared.origins.insert(path.to_owned(), origins);
        }
        self.add(path.to_owned(), formatted.into_bytes())
    }

    /// Notes the input file from which a file of the result comes, with the
    /// lines there of the first lines of the result.
    pub fn origin(&self, path: PathBuf, from: &Path, lines: &[usize]) {
        let mut shared = self.shared.borrow_mut();
        if shared.traced {
            let from: std::sync::Arc<str> = from.to_string_lossy().into();
            let origins = (1..).zip(lines).map(|(line, at)| Origin {
                line,
                file: from.clone(),
                at: *at as u32,
            });
            shared.out.origins.insert(path, origins.collect());
        }
    }

    /// Whether the result can have the file `path` with these bytes, and no
    /// other file takes the name later. `from` is the file of the input for a
    /// template: if the lines keep their origins, each of these needs a file.
    pub fn claim(&self, path: &Path, bytes: &[u8], from: Option<&Path>) -> bool {
        let mut shared = self.shared.borrow_mut();
        let from = from.filter(|_| shared.traced).map(key);
        match shared.claims.get(path) {
            Some((same, source)) => same == bytes && *source == from,
            None => {
                let claim = (bytes.to_vec(), from);
                shared.claims.insert(path.to_owned(), claim);
                true
            }
        }
    }

    /// Use a portable, collision-checked output name for a selected input.
    pub(crate) fn asset_name(&self, file: &Path) -> String {
        let mut shared = self.shared.borrow_mut();
        let next = shared.source_ids.len() + 1;
        let id = shared.source_ids.entry(key(file)).or_insert(next);
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        format!("sources/{id}/{name}")
    }

    /// The directory of the result for the module and the files of the role in
    /// `dir`: `out`, or `out` with a number if it has those of another role.
    fn home(&self, out: PathBuf, dir: &Path) -> PathBuf {
        let (role, homes) = (key(dir), &mut self.shared.borrow_mut().homes);
        let mut path = out.clone();
        let mut n = 1;
        loop {
            let name = path.to_string_lossy().to_lowercase();
            if homes.entry(name).or_insert_with(|| role.clone()) == &role {
                return path;
            }
            n += 1;
            path.as_mut_os_string().clear();
            path.push(format!("{}_{n}", out.display()));
        }
    }

    /// The name of a new source file in `dir`: `base`, or `base` with a
    /// number.
    pub fn source(&self, dir: &Path, base: &str) -> PathBuf {
        let mut shared = self.shared.borrow_mut();
        let mut path = dir.join(format!("{base}.rcl"));
        let mut n = 1;
        while !shared.sources.insert(path.clone()) {
            n += 1;
            path = dir.join(format!("{base}_{n}.rcl"));
        }
        path
    }

    /// Reads a file of YAML. An error of its syntax ends the conversion.
    pub fn load(&self, path: &Path) -> Option<(Input, Node)> {
        let shown = path.to_string_lossy().into_owned();
        let text = match String::from_utf8(disk::read(path).ok()?) {
            Ok(text) => text,
            Err(e) => {
                let good = &e.as_bytes()[..e.utf8_error().valid_up_to()];
                let line = good.iter().filter(|b| **b == b'\n').count() + 1;
                self.fail(Error::at(&shown, line, "the file is not UTF-8"));
                return None;
            }
        };
        self.read(&shown);
        if is_sealed(&text) && self.seal(&shown) {
            self.report(&mut vec![Line {
                file: shown.clone(),
                line: 1,
                kind: crate::Kind::NotConverted,
                text: SEALED.into(),
            }]);
        }
        match yaml::noting(&text) {
            Ok((node, keys)) => {
                self.repeated(&shown, &keys);
                Some((Input::new(&shown, &text), node))
            }
            Err(e) => {
                let error = Error::at(&shown, e.line, e.message);
                self.shared.borrow_mut().error.get_or_insert(error);
                None
            }
        }
    }

    /// Notes a variable that an inventory sets, with the type of the value.
    pub fn set_by_inventory(&self, name: &str, ty: Option<Ty>) {
        let known = &mut self.shared.borrow_mut().known;
        let ty = match known.get(name) {
            None => ty,
            Some(before) => before.as_ref().zip(ty).and_then(|(a, b)| a.common(&b)),
        };
        known.insert(name.to_owned(), ty);
    }

    /// Remembers the value that a host has for a variable. `names` are those
    /// of the host and its groups. A `local` host gets a file of arguments,
    /// where a number can stand for a text.
    pub(crate) fn host_has(&self, name: &str, value: &Arg, names: &BTreeSet<String>, local: bool) {
        let value = HostValue {
            ty: Ty::of(value),
            null: value.yaml_type() == Some("NoneType"),
            plain: Plain::of(value),
            names: names.clone(),
            local,
        };
        let mut shared = self.shared.borrow_mut();
        let values = shared.hosts_have.entry(name.to_owned()).or_default();
        values.push(value);
    }

    /// Gives each variable of an inventory a key that no other one has, and
    /// says which one. A variable whose name is that of a parameter keeps it.
    pub fn set_keys<'a>(&self, names: impl Iterator<Item = &'a str>) -> BTreeMap<String, String> {
        let keys = &mut self.shared.borrow_mut().keys;
        let mut names: Vec<&str> = names.collect();
        names.sort_by_key(|name| (param_ident(name) != *name, name.to_owned()));
        for name in names {
            if keys.contains_key(name) {
                continue;
            }
            let base = param_ident(name);
            let mut key = base.clone();
            let mut n = 1;
            while keys.values().any(|k| *k == key) {
                n += 1;
                key = format!("{base}_{n}");
            }
            keys.insert(name.to_owned(), key);
        }
        keys.clone()
    }

    /// The key of the variable `name` in the inventories.
    pub fn key(&self, name: &str) -> Option<String> {
        self.shared.borrow().keys.get(name).cloned()
    }

    /// Whether a variable of an inventory has this key.
    pub fn is_key(&self, key: &str) -> bool {
        self.shared.borrow().keys.values().any(|k| k == key)
    }

    /// Notes that the hosts of an inventory have the group `all`, which is not
    /// in `group_names`.
    pub fn set_all_group(&self) {
        self.shared.borrow_mut().all_group = true;
    }

    pub fn has_all_group(&self) -> bool {
        self.shared.borrow().all_group
    }

    /// Notes a variable of an inventory with a value under `!vault`.
    pub fn set_by_vault(&self, name: &str, part: Option<Reason>) {
        let vaulted = &mut self.shared.borrow_mut().vaulted;
        vaulted.insert(name.to_owned(), part);
    }

    /// Notes a file that is under a vault as a whole. The names of its
    /// variables are not known. Says whether the file is a new one.
    pub fn seal(&self, shown: &str) -> bool {
        let sealed = &mut self.shared.borrow_mut().sealed;
        let new = !sealed.iter().any(|s| s == shown);
        if new {
            sealed.push(shown.to_owned());
        }
        new
    }

    /// Notes the repository of the file `name`. Says whether another task has
    /// another repository for it.
    pub fn repository(&self, name: &str, repo: &str) -> bool {
        let known = &mut self.shared.borrow_mut().repositories;
        let other = known.iter().any(|(n, r)| n == name && r != repo);
        if !other {
            known.push((name.to_owned(), repo.to_owned()));
        }
        other
    }

    /// Whether the value of a variable that the input does not show is a
    /// secret: an inventory has it under `!vault`, or a file is under a vault
    /// and the name starts with `vault_`.
    pub fn is_vaulted(&self, name: &str) -> bool {
        let shared = self.shared.borrow();
        match shared.vaulted.get(name) {
            Some(part) => part.is_none(),
            None => {
                !shared.sealed.is_empty()
                    && name.starts_with(PREFIX)
                    && !shared.known.contains_key(name)
            }
        }
    }

    /// Why the inventories have a variable that no parameter can take.
    fn vaulted_part(&self, name: &str) -> Option<Reason> {
        self.shared.borrow().vaulted.get(name).cloned().flatten()
    }

    /// The files under a vault that can set a variable, as a hint for the
    /// report.
    pub fn sealed(&self) -> Option<String> {
        let sealed = &self.shared.borrow().sealed;
        (!sealed.is_empty()).then(|| sealed.join(" or "))
    }

    /// The type of the values that the inventories, or the other plays of the
    /// playbook, have for a variable.
    pub fn inventory_type(&self, name: &str) -> Option<Ty> {
        let shared = self.shared.borrow();
        let agreed = shared.agreed.get(name).cloned();
        agreed.or_else(|| shared.known.get(name).cloned().flatten())
    }

    /// Whether an inventory of the input sets the variable.
    pub fn in_inventory(&self, name: &str) -> bool {
        self.shared.borrow().known.contains_key(name)
    }

    /// Remembers the order of the files for the report.
    pub fn read(&self, shown: &str) {
        let mut shared = self.shared.borrow_mut();
        if !shared.inputs.iter().any(|i| i == shown) {
            shared.inputs.push(shown.to_owned());
        }
    }

    /// Runs `f`, which reads files before their turn in the report.
    pub(crate) fn ahead<T>(&self, f: impl FnOnce() -> T) -> T {
        let count = self.shared.borrow().inputs.len();
        let out = f();
        self.shared.borrow_mut().inputs.truncate(count);
        out
    }

    /// As `ahead`, for files that may never have a turn: an error in one
    /// counts only when something uses the file.
    pub(crate) fn aside<T>(&self, f: impl FnOnce() -> T) -> T {
        let error = self.shared.borrow_mut().error.take();
        let out = self.ahead(f);
        self.shared.borrow_mut().error = error;
        out
    }

    fn playbook_stem(path: &Path) -> String {
        path.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "playbook".to_owned())
    }

    fn scenario_names(stem: &str, count: usize) -> Vec<String> {
        if count == 1 {
            return vec![format!("{stem}.rcl")];
        }
        (1..=count).map(|i| format!("{stem}-{i}.rcl")).collect()
    }

    /// Reserve every explicit input before expanding any import, including
    /// the numbered files of a playbook that contains several plays.
    pub fn reserve_playbook(&self, path: &Path, count: usize) {
        let mut shared = self.shared.borrow_mut();
        shared.playbook_inputs.insert(key(path));
        let stem = Self::playbook_stem(path);
        shared
            .playbook_names
            .extend(Self::scenario_names(&stem, count));
    }

    /// Convert a playbook with no imported variables once per source.
    pub fn first_playbook(&self, path: &Path) -> bool {
        self.shared.borrow_mut().playbooks.insert(key(path))
    }

    /// Assign all plays of an import together. A suffix belongs to the
    /// common stem, before any individual play number.
    pub fn playbook_names(&self, path: &Path, scoped: bool, count: usize) -> Vec<String> {
        let mut shared = self.shared.borrow_mut();
        let reserved = !scoped && shared.playbook_inputs.contains(&key(path));
        let stem = Self::playbook_stem(path);
        let mut names = Self::scenario_names(&stem, count);
        let mut n = 1;
        while !reserved
            && names
                .iter()
                .any(|name| shared.playbook_names.contains(name))
        {
            n += 1;
            names = Self::scenario_names(&format!("{stem}_{n}"), count);
        }
        shared.playbook_names.extend(names.iter().cloned());
        names
    }

    pub(crate) fn fail(&self, error: Error) {
        self.shared.borrow_mut().error.get_or_insert(error);
    }

    /// The files of a directory. An error ends the conversion.
    pub(crate) fn or_fail(&self, files: Result<Vec<PathBuf>, Error>) -> Vec<PathBuf> {
        files.unwrap_or_else(|error| {
            self.fail(error);
            Vec::new()
        })
    }

    /// The first tag of the input that got the name `symbol`: `tag`, or one of
    /// an earlier place.
    pub(crate) fn tag(&self, symbol: &str, tag: &str) -> String {
        let mut shared = self.shared.borrow_mut();
        let known = shared.tags.entry(symbol.to_owned());
        known.or_insert_with(|| tag.to_owned()).clone()
    }

    /// Only the module of this directory can satisfy a selected role.
    /// Two inputs can have the same last path component.
    pub(crate) fn exported_role(&self, dir: &Path) -> bool {
        self.module(&key(dir)).is_some_and(|module| module.role)
    }

    fn module(&self, key: &Path) -> Option<Rc<Module>> {
        self.shared.borrow().modules.get(key)?.last().cloned()
    }

    /// Puts `module` at the end of the modules of its role or file.
    fn take(&self, module: &Rc<Module>) {
        let shared = &mut *self.shared.borrow_mut();
        for all in [&mut shared.modules, &mut shared.named_roles] {
            let Some(made) = all.get_mut(&module.key) else {
                continue;
            };
            if let Some(at) = made.iter().position(|m| Rc::ptr_eq(m, module)) {
                let last = made.remove(at);
                made.push(last);
            }
        }
    }

    /// The modules of the role or the file `key`, the last one first. `named`
    /// is for an entry of a role that `tasks_from` names.
    fn modules(&self, key: &Path, named: bool) -> Vec<Rc<Module>> {
        let shared = self.shared.borrow();
        let all = match named {
            true => &shared.named_roles,
            false => &shared.modules,
        };
        let all = all.get(key).map(Vec::as_slice).unwrap_or_default();
        all.iter().rev().cloned().collect()
    }

    /// Notes that the role or the file `key` is being converted. `false` if
    /// it is already: it includes itself.
    fn open(&self, key: &Path) -> bool {
        let mut shared = self.shared.borrow_mut();
        if shared.open.iter().any(|k| k == key) {
            return false;
        }
        shared.open.push(key.to_owned());
        true
    }

    fn close(&self) {
        self.shared.borrow_mut().open.pop();
    }
}

/// How the caller of a module gives a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Give {
    /// The value of the variable.
    Value,
    /// The value, if there is one: only `default(omit)` reads it.
    Omitted,
    /// A secret, through `using`.
    Secret,
    /// The host of the run.
    Host,
    /// The package manager observed by the calling play.
    Manager,
    /// The release of the kernel running at the start of the play.
    KernelRelease,
    /// The OS identifier for a name used in text.
    SystemId(crate::system_text::SystemName),
    /// Nothing: the role itself sets the variable.
    Nothing,
}

/// The variables that a value of a role reads, also through its other values,
/// each with the shape of its own value there if that is a constant.
pub(crate) type Reads = Vec<(String, Option<String>)>;

/// The role that has a default for a variable.
#[derive(Debug, Clone)]
pub(crate) struct DefaultOf {
    dir: PathBuf,
    /// The shape of the default, if it reads no other variable.
    shape: Option<String>,
    /// See [`Reads`].
    reads: Reads,
}

/// Whether Ansible has another value for the variable in each role.
fn names_role(name: &str) -> bool {
    matches!(name, "role_name" | "ansible_role_name")
}

/// A parameter of a module.
#[derive(Debug, Clone)]
pub struct Take {
    /// The variable of Ansible.
    pub name: String,
    /// The name in the module.
    pub ident: String,
    /// The type.
    pub ty: Ty,
    /// The original YAML type of the default, if the input gives a plain value.
    pub default_yaml_type: Option<&'static str>,
    /// The YAML type on which a filter, a type test or a JSON body depends.
    pub checked_type: Option<&'static str>,
    /// The default of the module.
    pub default: Option<String>,
    /// The default means the same in another file: it reads no parameter and
    /// names no type.
    pub constant: bool,
    /// The parameter can be null: the variable can be undefined.
    pub nullable: bool,
    /// The role has a default behind the null, which its caller does not see.
    pub computed: bool,
    /// The default comes from the filter `default`: without a caller that
    /// gives a value, the variable has none in Ansible.
    pub assumed: bool,
    /// The default is that of a role in the module. Only a value from outside
    /// replaces it, and not the default of another role.
    pub inherited: bool,
    /// The role that the default comes from.
    pub(crate) origin: Option<DefaultOf>,
    /// Ansible shows this default only to the role: `include_role` runs it.
    pub private: bool,
    /// How the caller gives it.
    pub give: Give,
    /// The texts that the input has for it.
    pub given: Given,
    /// Its documentation.
    pub doc: Vec<String>,
}

/// A role declaration that Ansible can skip on a later call. A path and
/// a short name can refer to the same directory and still run separately.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RoleInvocation {
    dir: PathBuf,
    name: String,
    arguments: String,
}

/// A Boolean or a number that a parameter for a text can get.
#[derive(Debug, Clone, Copy)]
struct Plain {
    boolean: bool,
    /// It is known to be true, as its text is.
    holds: bool,
}

/// What a host of the inventory has for a variable.
#[derive(Debug, Clone)]
struct HostValue {
    ty: Option<Ty>,
    null: bool,
    plain: Option<Plain>,
    /// The host and its groups.
    names: BTreeSet<String>,
    local: bool,
}

/// The hosts and groups that `hosts` of a play names.
#[derive(Debug, Clone, Default)]
pub(crate) struct Targets {
    /// A host has one of these names, if there are any.
    some: Vec<String>,
    /// It has each name after `&`, and none after `!`.
    every: Vec<String>,
    none: Vec<String>,
}

impl Targets {
    /// The targets of `hosts`, or nothing for a pattern or a template. Then
    /// each host of the inventory can be meant.
    pub(crate) fn of(hosts: &Arg) -> Targets {
        let items = match hosts {
            Arg::List(items) => items.iter().map(Arg::literal_text).collect(),
            one => one.literal_text().map(|text| vec![text]),
        };
        let plain = |name: &str| {
            let sign = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
            !name.is_empty() && name.chars().all(sign)
        };
        let mut out = Targets::default();
        let items: Vec<&str> = items.unwrap_or_else(|| vec!["*"]);
        // With a comma in a text, Ansible reads a colon as a part of a name.
        let terms = items.iter().flat_map(|text| {
            let sign = if text.contains(',') { ',' } else { ':' };
            text.split(sign)
                .map(str::trim)
                .filter(|term| !term.is_empty())
        });
        for term in terms {
            let (names, name) = match term.split_at_checked(1) {
                Some(("!", name)) => (&mut out.none, name),
                Some(("&", name)) => (&mut out.every, name),
                _ => (&mut out.some, term),
            };
            if !plain(name) {
                return Targets::default();
            }
            names.push(name.to_owned());
        }
        out
    }

    /// Whether a host with these names is one of them.
    fn has(&self, names: &BTreeSet<String>) -> bool {
        let named = |name: &String| names.contains(name);
        (self.some.is_empty() || self.some.iter().any(named))
            && self.every.iter().all(named)
            && !self.none.iter().any(named)
    }
}

impl Plain {
    fn of(value: &Arg) -> Option<Plain> {
        Plain::typed(&Ty::of(value)?, value.literal_text()?)
    }

    /// The value with this code or text.
    fn typed(ty: &Ty, text: &str) -> Option<Plain> {
        let boolean = *ty == Ty::Bool;
        let holds = match ty {
            Ty::Bool => text.eq_ignore_ascii_case("true"),
            Ty::Int | Ty::Float => text.parse::<f64>().is_ok_and(|n| n != 0.0),
            _ => return None,
        };
        Some(Plain { boolean, holds })
    }
}

/// A module that the converter wrote.
pub struct Module {
    sources: Option<SourceScope>,
    /// The path below the output directory.
    pub path: PathBuf,
    /// The name of the role or of the file of tasks.
    pub name: String,
    /// The parameters.
    pub takes: Vec<Take>,
    /// Type requirements of nested modules for names this module does not set.
    inherited_type_checks: Vec<(String, &'static str)>,
    /// The variables that it sets.
    pub sets: Vec<String>,
    /// See [`crate::plays::Early`].
    pub(crate) early: crate::plays::Early,
    /// See [`Play::stale`].
    stale: HashSet<String>,
    /// See [`Play::compared`].
    compared: HashSet<String>,
    /// See [`Play::weighed`].
    weighed: HashSet<String>,
    /// See [`Play::nonzero`].
    nonzero: HashSet<String>,
    /// The roles whose handlers the caller runs, each with its name.
    waits: BTreeMap<PathBuf, String>,
    /// See [`Play::inner_values`].
    inner_values: HashSet<String>,
    /// See [`Play::protects`].
    protects: BTreeSet<String>,
    /// See [`crate::plays::Changes`].
    pub(crate) changes: crate::plays::Changes,
    /// What was set around the first run of each role in it.
    pub(crate) runs: crate::plays::Runs,
    /// See [`Play::direct`].
    direct: HashSet<String>,
    /// See [`Play::shadowed`].
    shadowed: HashMap<String, BTreeSet<String>>,
    /// See [`Play::guarded`].
    guarded: HashSet<String>,
    /// The variables that the modules in it set, also where they are given.
    pub(crate) nested: BTreeSet<String>,
    /// The names in the `vars` of the role.
    pub(crate) vars: Vec<String>,
    /// The variables of the role and of those on which it depends. Its caller
    /// can give them to the whole play.
    exports: precedence::Published,
    /// The variables that it gives to the whole play itself.
    published: precedence::Published,
    /// Those of them that it sets also where its caller gives them.
    pub(crate) replaces: Vec<String>,
    /// Its defaults that are values, because they read a secret.
    pub(crate) fixed: Vec<String>,
    /// It comes from a role, with defaults of its own.
    pub role: bool,
    /// The names of its handlers, each with the text of the handler.
    pub handlers: Vec<(String, String)>,
    /// The roles that it runs, itself included.
    pub(crate) ran: Vec<RoleInvocation>,
    /// The role or the file that it comes from.
    key: PathBuf,
    /// The directory of the role or of the playbook.
    dir: PathBuf,
    /// The modules that it invokes, by the role or the file, also those of the
    /// modules in it.
    inner: HashMap<PathBuf, Rc<Module>>,
    /// What its caller knew: see [`Outer::known`].
    known: String,
    /// The `become` and `become_user` around the place for which it was
    /// converted.
    pub(crate) run: Elevation,
    /// Its steps, also those of the modules that it invokes, by the user that
    /// they need.
    pub(crate) asks: Vec<Ask>,
    /// What its tasks and those of these modules notify.
    pub(crate) calls: Vec<Call>,
    /// Roles that declare or notify handlers in this module.
    pub(crate) role_handlers: crate::listeners::RoleHandlers,
    /// The defaults of roles in it that its caller cannot replace.
    pub(crate) kept: Vec<String>,
    /// The roles that it calls, also those of the modules in it. Another
    /// playbook can have another role with such a name.
    pub(crate) finds: Vec<Find>,
    /// It has a source file that another calling role could replace.
    by_caller: bool,
    /// The caller determines which file modes are available.
    caller_modes: BTreeSet<String>,
    /// The variables that choose one of its source files.
    pub(crate) chosen: Vec<Chosen>,
    /// The names that it reads as facts, with the modules that it invokes.
    pub(crate) observed: BTreeSet<String>,
    /// The defaults that became secrets for the caller for which it was
    /// converted.
    pub(crate) sealed: Vec<String>,
    /// The variables that it needs, because the caller for which it was
    /// converted has them, and that a filter `default` or a test in it reads.
    /// A caller without them gets another module.
    relied: Vec<String>,
    /// All variables that such a filter or test reads, each with whether the
    /// caller for which the module was converted could not give it.
    asked: Vec<(String, bool)>,
    /// A task of it, or of a module that it invokes, is not converted.
    pub(crate) gaps: bool,
    /// It has a step, so it can be invoked.
    pub steps: bool,
    /// Tags of its steps and of the modules it invokes.
    step_tags: crate::play::StepTags,
    /// It can fail after it has notified handlers that are lost then.
    pub(crate) loses: bool,
    /// It can fail after a module inside gave it handlers. They are lost if
    /// the scope that would run them fails too.
    pub(crate) passes: bool,
    /// It has `flush_handlers`, or invokes a module that has it.
    pub flushes: bool,
    /// It has notified handlers at its end, of its own or of a role inside, and
    /// no `flush_handlers` stands there. The scope around it runs them.
    pub gives: bool,
    /// Handlers the next role can notify after this role's flush.
    pub(crate) offers: Rc<[crate::flush::Known]>,
    /// The values that it gives to its caller.
    pub(crate) outputs: Vec<crate::published::Output>,
    /// Those of its names that are results of tasks.
    pub(crate) results: HashSet<String>,
    /// The variables that the handlers read which it gives to its caller.
    pub(crate) late: Vec<crate::flush::Late>,
}

impl std::fmt::Debug for Module {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the module {}", self.path.display())
    }
}

/// A variable of the caller of a module.
#[derive(Debug, Clone)]
pub struct Hint {
    given: Given,
    ty: Ty,
    nullable: bool,
    secret: bool,
}

/// A variable in the name of a source file.
#[derive(Debug, Clone)]
pub(crate) struct Chosen {
    pub(crate) name: String,
    /// The values for which the module has a file.
    pub(crate) known: Vec<String>,
    /// The name of the file as the task writes it.
    pub(crate) text: String,
    /// Where the task looks for it.
    pub(crate) folder: &'static str,
    pub(crate) dirs: Vec<PathBuf>,
}

impl Chosen {
    /// Whether the role has a file for `value` that the module does not have.
    fn lacks(&self, value: &str) -> bool {
        !self.known.iter().any(|known| known == value)
            && crate::sources::filled(&self.text, &self.name, value).is_some_and(|file| {
                let found = crate::sources::selected_source(&self.dirs, self.folder, &file, false);
                !matches!(found, Ok(None))
            })
    }
}

/// Only a module that chose a source by the calling playbook or role
/// needs to be converted again when that context changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SourceScope {
    /// The directory of the play that made this call.
    pub(crate) book: Option<PathBuf>,
    /// Whether this play names exactly one loopback host.
    pub(crate) one_local_host: bool,
    /// A complete play runs once for each batch of one remote host.
    pub(crate) one_host_batch: bool,
    /// A short name can designate different roles in different directories.
    pub(crate) role: Option<(String, PathBuf)>,
    /// The directories of the roles that call this one, the nearest first.
    /// Ansible looks for the files of a task there too.
    pub(crate) callers: Vec<PathBuf>,
}

impl Outer {
    /// What decides how a module is converted. Another caller with the same
    /// knowledge can take the module.
    fn known(&self, project: &Project) -> String {
        let hints: BTreeMap<_, _> = self.hints.iter().collect();
        let open: BTreeMap<_, _> = self.open.iter().collect();
        let foreign: BTreeMap<_, _> = self.foreign.iter().collect();
        let wins: BTreeSet<_> = self.wins.iter().collect();
        // A handler of the role before can be copied into the module.
        let previous = self.previous.iter().map(|h| (&h.name, shape(&h.node)));
        let previous: Vec<_> = previous.collect();
        let (run, here) = (&self.run, project.is_here());
        format!("{hints:?} {open:?} {foreign:?} {wins:?} {previous:?} {run:?} {here}")
    }
}

impl SourceScope {
    fn in_role(&self, name: &str, dir: &Path) -> Self {
        Self {
            book: self.book.clone(),
            one_local_host: self.one_local_host,
            one_host_batch: self.one_host_batch,
            role: Some((name.to_owned(), dir.to_owned())),
            callers: (self.role.iter().map(|(_, dir)| dir))
                .chain(&self.callers)
                .cloned()
                .collect(),
        }
    }

    fn accepts(&self, module: &Module) -> bool {
        module.sources.as_ref().is_none_or(|bound| {
            bound.book == self.book
                && bound.one_local_host == self.one_local_host
                && bound.one_host_batch == self.one_host_batch
                && bound.role == self.role
                && (!module.by_caller || bound.callers == self.callers)
        })
    }
}

/// A role that a module found by its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Find {
    name: String,
    /// The caller depends on it.
    needed: bool,
    /// The directories of the role that calls it. A file of tasks has those of
    /// its caller.
    dirs: Option<Vec<PathBuf>>,
    /// Its directory, or nothing if there is no such role.
    dir: Option<PathBuf>,
}

/// Whether a module can be used for a call.
type Fits<'f, P> = &'f dyn Fn(&P, &Module) -> bool;

/// What the caller of a module knows about the variables that it reads.
#[derive(Debug, Clone, Default)]
pub struct Outer {
    /// The caller that determines fixed file names.
    pub(crate) sources: SourceScope,
    /// The variables that it can give.
    hints: HashMap<String, Hint>,
    /// The types of those that can have no value there.
    open: HashMap<String, Ty>,
    /// The variables that it cannot give, and why.
    foreign: HashMap<String, Reason>,
    /// The words of the roles that the module runs.
    below: HashSet<String>,
    /// The variables that win over the default of a role, also those that only
    /// a role inside the module reads.
    wins: HashSet<String>,
    /// The `become` and `become_user` around the module.
    pub(crate) run: Elevation,
    /// The handlers of the play and of all its roles.
    pub(crate) listeners: Rc<[Listener]>,
    /// Literal handlers flushed by the preceding static role.
    pub(crate) previous: Rc<[crate::flush::Known]>,
}

/// The files of a role.
pub(crate) struct Role {
    pub name: String,
    pub dir: PathBuf,
    /// The named entry and the files it includes, or empty for the default entry.
    selected: Vec<PathBuf>,
    /// Files included by the default tasks or handlers, with any extension.
    shared: Vec<PathBuf>,
    defaults: Variables,
    vars: Variables,
    pub handlers: Option<(Input, Node)>,
    tasks: Option<(Input, Node)>,
    meta: Option<(Input, Node)>,
}

/// The directories where the tasks of the role in `dir` look for files.
fn task_dirs(dir: &Path) -> [PathBuf; 2] {
    [dir.join("tasks"), dir.to_owned()]
}

/// The files that `src` can name below the directory of the playbook, where an
/// expression such as a loop item gives a part of the name.
fn named_below(book: &Path, src: &str) -> Vec<PathBuf> {
    let anchor = src.strip_prefix("{{").and_then(|s| s.split_once("}}/"));
    let Some(rest) = anchor.filter(|(name, _)| name.trim() == "playbook_dir") else {
        return Vec::new();
    };
    // Only the directory that the text names, and not the whole project.
    let Some((literal, _)) = rest.1.split_once("{{") else {
        return Vec::new();
    };
    let name = &rest.1[literal.rfind('/').map_or(0, |at| at + 1)..];
    let dir = match literal.rsplit_once('/') {
        Some((dir, _)) => book.join(dir),
        None => book.to_owned(),
    };
    let dir = if dir.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        dir
    };
    if !disk::inside_project(&dir, book) {
        return Vec::new();
    }
    let mut files = if name.split("}}").skip(1).any(|part| part.contains('/')) {
        files_below(&dir)
    } else {
        // The rest of the name has no directory of its own, but the value of
        // the expression can have one. Beside the playbook that would be the
        // whole project.
        let beside = !literal.contains('/');
        let mut files = files_below_to(&dir, if beside { 1 } else { usize::MAX });
        files.sort();
        files
    };
    files.retain(|file| {
        let below = file.strip_prefix(&dir).map(|f| f.to_string_lossy());
        below.is_ok_and(|below| crate::sources::can_be(name, &below))
    });
    files
}

/// Adds the words of a role that can be names of variables.
fn words_of_role(role: &Role, caller: &Play<'_>, read: &mut HashSet<String>) {
    // A caller can override a default even when the role passes it only
    // to another role. Its name matters as much as the names it reads.
    let mut definitions = |node: &Node| {
        for (key, value) in node.entries().unwrap_or_default() {
            read.extend(key.text().map(str::to_owned));
            read.extend(crate::play::names_read(&Arg::of(value)));
        }
    };
    for (_, node) in role.value_files() {
        definitions(node);
    }

    // A template can also come from the directory of the playbook.
    let book = caller.outer.sources.book.as_deref();
    let mut texts = Vec::new();
    for path in role.task_files() {
        let Some(text) = disk::words(&path) else {
            continue;
        };
        let includes = text.contains("include_vars");
        if book.is_none() && !includes {
            continue;
        }
        let Ok(tasks) = crate::yaml::parse(&text) else {
            continue;
        };
        // An include can select a file outside the main variables.
        if includes {
            let input = Input::new(&path.to_string_lossy(), &text);
            let mut play = Play::new(caller.project, input, &role.dir, &caller.out);
            play.tasks_dir = Some(role.dir.join("tasks"));
            for (_, node) in caller.project.aside(|| play.included_vars(&tasks)) {
                definitions(&node);
            }
        }
        let Some(dir) = book else { continue };
        for src in template_names(&tasks) {
            if let Some(("playbook_dir", rest)) = crate::sources::anchored(&Arg::string(&src))
                && let Some(file) = disk::local_file(dir, Path::new(rest))
            {
                texts.extend(disk::words(file));
            } else {
                texts.extend(named_below(dir, &src).iter().filter_map(disk::words));
            }
        }
    }
    for text in texts {
        let mut words = Vec::new();
        names_in(&text, &mut words);
        read.extend(words);
    }
    let parts = ["templates", "meta"];
    let inputs = parts
        .iter()
        .flat_map(|part| files_below(&role.dir.join(part)));
    for path in role.task_sources(|_| true).chain(inputs) {
        if let Some(text) = disk::words(path) {
            let mut words = Vec::new();
            names_in(&text, &mut words);
            read.extend(words);
        }
    }
}

/// An explicit tasks_from tries the exact name before the usual extensions.
/// A task entry belongs to the role, even if a larger project was selected.
fn task_entry(dir: &Path, arg: &Arg) -> Result<PathBuf, Reason> {
    let bad = "tasks_from is not converted: give a fixed file below the role's tasks directory";
    let Arg::Scalar {
        value: Scalar::Str(name),
        ..
    } = arg
    else {
        return Err(bad.into());
    };
    if name.contains(['\\', '\0', '\n', '\r'])
        || name.split('/').any(|part| matches!(part, "" | "." | ".."))
        || Path::new(name)
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(bad.into());
    }
    for extension in ["", ".yml", ".yaml", ".json"] {
        let file = Path::new("tasks").join(format!("{name}{extension}"));
        let path = dir.join(&file);
        if disk::is_file(&path) {
            disk::local_file(dir, &file).ok_or(bad)?;
            return Ok(path);
        }
    }
    Err(format!(
        "tasks_from is not converted: the role has no task file {name}"
    ))
}

/// A call followed while looking up handlers and variables. Keep the task
/// selector here too, so looking ahead never substitutes another entry.
#[derive(Clone)]
pub(crate) struct RoleCall {
    name: String,
    selector: Option<Arg>,
    /// Another role depends on it.
    needed: bool,
}

impl RoleCall {
    pub(crate) fn main(name: String) -> Self {
        Self {
            name,
            selector: None,
            needed: false,
        }
    }

    /// A role that another one depends on.
    pub(crate) fn needed(name: String) -> Self {
        Self {
            needed: true,
            ..Self::main(name)
        }
    }

    pub(crate) fn follow(
        &self,
        play: &Play<'_>,
        dirs: &[PathBuf],
        seen: &mut HashSet<PathBuf>,
    ) -> Option<Role> {
        let book = play.outer.sources.book.as_deref();
        let dir = find_role(&self.name, dirs, book, self.needed, "").ok()?;
        let entry = self
            .selector
            .as_ref()
            .map(|arg| task_entry(&dir, arg))
            .transpose()
            .ok()?;
        if !seen.insert(key(entry.as_deref().unwrap_or(&dir))) {
            return None;
        }
        Role::load_from(play.project, &self.name, &dir, entry.as_deref())
    }
}

fn main_file(dir: &Path, part: &str) -> Option<PathBuf> {
    ["main.yml", "main.yaml", "main"]
        .iter()
        .map(|f| dir.join(part).join(f))
        .find(|p| disk::is_file(p))
}

impl Role {
    /// The variables that `value` reads, also through other values of the role.
    fn reads_of_value(&self, value: &Node) -> Reads {
        let own = |name: &str| {
            let files = self.vars.files().chain(self.defaults.files());
            files.filter_map(|(_, node)| node.get(name)).next()
        };
        let mut out = Reads::new();
        let mut todo = crate::play::names_read(&Arg::of(value));
        while let Some(name) = todo.pop() {
            if out.iter().any(|(known, _)| *known == name) {
                continue;
            }
            let value = own(&name);
            if let Some(value) = value {
                todo.extend(crate::play::names_read(&Arg::of(value)));
            }
            out.push((name, value.and_then(constant_shape)));
        }
        out.sort();
        out
    }

    /// Reads the role in `dir`, or `None` if the directory holds no role.
    pub fn load(project: &Project, name: &str, dir: &Path) -> Option<Role> {
        Self::load_from(project, name, dir, None)
    }

    fn load_from(project: &Project, name: &str, dir: &Path, entry: Option<&Path>) -> Option<Role> {
        let main = |part: &str| {
            let (input, node) = project.load(&main_file(dir, part)?)?;
            // The report has a file under a vault already.
            let sealed = input.lines.first().is_some_and(|l| is_sealed(l));
            let mapping = node.is_null() || node.entries().is_some();
            if part != "handlers" && !sealed && !mapping {
                project.fail(Error::at(
                    &input.path,
                    node.line,
                    "the file holds no mapping",
                ));
                return None;
            }
            Some((input, node))
        };
        let mut role = Role {
            name: name.to_owned(),
            dir: dir.to_owned(),
            defaults: Variables::load(project, &dir.join("defaults")),
            vars: Variables::load(project, &dir.join("vars")),
            handlers: main("handlers"),
            selected: Vec::new(),
            shared: Vec::new(),
            tasks: match entry {
                Some(path) => Some(project.load_tasks(path, &task_dirs(dir))?),
                None => main_file(dir, "tasks")
                    .and_then(|path| project.load_tasks(&path, &task_dirs(dir))),
            },
            meta: main("meta"),
        };
        let files = |(input, node): &(Input, Node)| {
            let mut play = Play::new(project, input.clone(), dir, Path::new(""));
            play.tasks_dir = Some(dir.join("tasks"));
            play.with_includes(input, node)
                .into_iter()
                .map(|(i, _)| PathBuf::from(&*i.path))
        };
        if entry.is_some() {
            role.selected = role.tasks.iter().flat_map(files).collect();
        }
        // The caller that decides which defaults the role can see also
        // needs the files that tasks and handlers include.
        role.shared = project.ahead(|| {
            let tasks = role.tasks.iter().filter(|_| entry.is_none());
            tasks
                .chain(&role.handlers)
                .flat_map(|part| files(part).skip(1))
                .collect()
        });
        let parts = ["defaults", "vars", "handlers", "tasks", "meta"];
        parts
            .iter()
            .any(|p| disk::is_dir(dir.join(p)))
            .then_some(role)
    }

    fn task_sources(&self, scan: impl Fn(&Path) -> bool) -> impl Iterator<Item = PathBuf> {
        let tasks = if !self.selected.is_empty() {
            self.selected.clone()
        } else {
            files_below(&self.dir.join("tasks"))
        };
        // Each pass chooses which files to scan. An explicit include always
        // counts, but a second spelling must not count the same setter twice.
        let mut seen = HashSet::new();
        tasks
            .into_iter()
            .chain(files_below(&self.dir.join("handlers")))
            .filter(move |path| scan(path))
            .chain(self.shared.iter().cloned())
            .filter(move |path| self.shared.is_empty() || seen.insert(key(path)))
    }

    fn task_files(&self) -> impl Iterator<Item = PathBuf> {
        self.task_sources(|path| is_yaml(path) || self.selected.iter().any(|p| p == path))
            .filter(|path| !disk::is_denied(path))
    }

    fn validates_arguments(&self) -> bool {
        let meta = self
            .meta
            .as_ref()
            .and_then(|(_, node)| node.get("argument_specs"));
        let dir = self.dir.join("meta");
        meta.is_some()
            || [
                "argument_specs.yml",
                "argument_specs.yaml",
                "argument_specs.json",
            ]
            .iter()
            .any(|name| disk::is_file(dir.join(name)))
    }

    fn value_files(&self) -> impl Iterator<Item = &(Input, Node)> {
        self.defaults.files().chain(self.vars.files())
    }

    fn parts(&self) -> impl Iterator<Item = &(Input, Node)> {
        self.tasks
            .iter()
            .chain(&self.handlers)
            .chain(self.value_files())
            .chain(&self.meta)
    }
}

/// The key of a role or of a file in the project.
pub(crate) fn key(path: &Path) -> PathBuf {
    disk::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The directory of the role `name`. `dirs` are the directories for roles in
/// the caller and around it, and `book` is that of the playbook. Ansible goes
/// through `roles` of the playbook, the configured directories, for a role
/// that another one needs (`needed`) the directory around the caller, and then
/// the directory of the playbook. A sibling of the caller is a place for a
/// dependency, not an implicit search path for a task in the playbook.
/// Only an entry without a playbook can search the project's `roles` last.
/// `place` describes a missing role.
pub(crate) fn find_role(
    name: &str,
    dirs: &[PathBuf],
    book: Option<&Path>,
    needed: bool,
    place: &str,
) -> Result<PathBuf, Reason> {
    if name == PLAYBOOK_ROLE {
        let Some(dir) = book.filter(|_| !needed) else {
            return Err("only a play can name its own directory as a role".into());
        };
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        if !disk::inside_project(dir, dir) || main_file(dir, "tasks").is_none() {
            return Err(
                "a role at playbook_dir needs tasks/main.yml in the directory of the play".into(),
            );
        }
        return Ok(dir.to_owned());
    }
    let rel = Path::new(name);
    let plain = rel
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    if plain
        && let Some(found) = disk::collection_role(name, dirs, book)
            .map_err(|error| format!("the role {name}: {error}"))?
    {
        return Ok(found);
    }
    let configured = disk::configured_roles();
    let explicit = plain && !configured.is_empty();
    let around = match needed.then(|| linked(dirs)).flatten() {
        Some(dir) => vec![dir],
        None => searched(dirs).to_vec(),
    };
    let first = match book {
        Some(dir) => Some(dir.join("roles")),
        // A role on its own stands in the directory for roles.
        None => around.first().cloned(),
    };
    let beside = if needed || book.is_none() {
        &around[..]
    } else {
        &[]
    };
    let searched = (first.into_iter().chain(configured))
        .chain(beside.iter().cloned())
        .chain(book.map(Path::to_owned))
        .chain(disk::project_roles().filter(|_| book.is_none() && plain && !explicit));
    let found = searched
        .filter_map(|dir| {
            if plain {
                disk::named_role(&dir.join(rel), explicit).transpose()
            } else if rel.starts_with("..") {
                disk::parent_role(&dir, rel).transpose()
            } else {
                None
            }
        })
        .next()
        .transpose()
        .map_err(|error| format!("the role {name}: {error}"))?;
    let found = found.ok_or_else(|| {
        if plain && book.is_some_and(|book| disk::can_add_project_roles(book, beside)) {
            format!("the role {name} is missing from the playbook's search path: if it is in the project's top-level roles/ directory, use --role-dir roles")
        } else if explicit {
            format!("the role {name} is missing from the role search directories: add its directory with --role-dir")
        } else {
            format!("the role {name} is not {place}")
        }
    })?;
    // Ansible runs it as a role without a collection, which finds other roles
    // and has another name.
    let around = book.and_then(disk::collection_of_book);
    if let Some(collection) = disk::collection_of(&found).filter(|c| around.as_ref() != Some(c)) {
        return Err(format!(
            "the role {name} stands in the collection {collection}, and this call does not name it as one of its roles: use the full name, which starts with {collection}"
        ));
    }
    Ok(found)
}

/// The directory around the calling role, if the role is a link to another
/// place: Ansible looks for its dependencies there.
fn linked(dirs: &[PathBuf]) -> Option<PathBuf> {
    let [inner, beside] = dirs else {
        return None;
    };
    let role = key(inner.parent()?);
    let other = role.parent().filter(|dir| *dir != key(beside))?;
    Some(disk::relative(other))
}

/// Those of the directories for roles in which Ansible looks for one. The
/// directory `roles` in a role stands first to name the role that calls, and
/// Ansible does not look there. That of a playbook stands next to it.
fn searched(dirs: &[PathBuf]) -> &[PathBuf] {
    match dirs {
        [inner, rest @ ..] if rest.first().is_some_and(|d| inner.parent() != Some(d)) => rest,
        _ => dirs,
    }
}

/// The directory for roles in a role, which names it, and the one where it
/// finds other roles.
pub(crate) fn dirs_of(role: &Path) -> Vec<PathBuf> {
    let beside = match role == Path::new(".") {
        true => Some(Path::new("..")),
        false => role.parent(),
    };
    [Some(role.join("roles")), beside.map(Path::to_owned)]
        .into_iter()
        .flatten()
        .collect()
}

/// The names of the roles that `role` depends on.
fn dependencies(role: &Role) -> Vec<String> {
    let list = role
        .meta
        .as_ref()
        .and_then(|(_, m)| m.get("dependencies")?.items());
    role_names(list.unwrap_or_default())
}

/// A reference to the current play's directory, independent of its basename.
pub(crate) const PLAYBOOK_ROLE: &str = "{{ playbook_dir }}";

/// Keep the parameter playbook_dir free for reads of the role's name.
fn role_ident(name: &str) -> String {
    if name == PLAYBOOK_ROLE {
        "playbook_role".into()
    } else {
        ident(name)
    }
}

/// Discovery of defaults and handlers must see the same role as the call.
fn listed_role(n: &Node) -> Result<String, Reason> {
    match crate::value::scalar(n) {
        Some(Scalar::Template(text)) => {
            let name = text.strip_prefix("{{").and_then(|s| s.strip_suffix("}}"));
            if name.map(str::trim) == Some("playbook_dir") {
                Ok(PLAYBOOK_ROLE.to_owned())
            } else {
                Err(format!("the role {text} needs a fixed name"))
            }
        }
        // An !unsafe scalar with braces names a literal directory.
        Some(Scalar::Str(name)) if name != PLAYBOOK_ROLE => Ok(name),
        _ => Err("the role needs a fixed string name".into()),
    }
}

/// The statically known names in a list of roles.
pub(crate) fn role_names(list: &[Node]) -> Vec<String> {
    list.iter()
        .filter_map(|n| listed_role(n.get("role").or(n.get("name")).unwrap_or(n)).ok())
        .collect()
}

/// The local name of a role without a caller. Keep the name of a link.
pub(crate) fn name_of(dir: &Path) -> String {
    let part = |dir: &Path| Some(dir.file_name()?.to_string_lossy().into_owned());
    part(dir).or_else(|| part(&key(dir))).unwrap_or_default()
}

/// The line and the reason why the metadata of a role changes what its short
/// names mean: it names a given collection that is not that of the role.
/// Ansible looks into that of the playbook anyway.
fn other_collections(role: &Role, book: Option<&Path>) -> Option<(usize, Reason)> {
    let (_, meta) = role.meta.as_ref()?;
    let list = meta.get("collections")?;
    let names = list.items().unwrap_or_else(|| std::slice::from_ref(list));
    let own = disk::collection_of(&role.dir);
    let other = names.iter().filter_map(Node::text);
    let around = book.and_then(disk::collection_of_book);
    let known = [own.as_deref(), around.as_deref()];
    let mut other = other.filter(|name| disk::is_collection(name) && !known.contains(&Some(name)));
    other.next().map(|other| {
        let reason = format!(
            "the role {} names the collection {other} in its metadata, and Ansible looks there for its short names too: use full names in the role, and leave the collection out of the metadata",
            role.name
        );
        (list.line, reason)
    })
}

/// The collection of the project that holds the role in `dir`, and the name of
/// the role there: the last part of a full name, and a short name as it is.
pub(crate) fn name_in_collection(called: &str, dir: &Path) -> Option<(String, String)> {
    // A path names the directory of a role and no collection.
    let collection = disk::collection_of(dir).filter(|_| !called.starts_with(".."))?;
    let name = match disk::full_name(called) {
        Some((_, rest)) => rest.rsplit('.').next().unwrap_or(rest),
        None => called,
    };
    Some((collection, name.to_owned()))
}

impl Play<'_> {
    /// Ansible supplies the identity of this role. A value of the play,
    /// task or role must not stand in for the controller's directory.
    pub(crate) fn check_role_directory(&self) -> Result<(), Reason> {
        let name = "playbook_dir";
        let replaced = match self.lookup(name) {
            None => false,
            Some(Found::Bound(b)) => !self.st.takes.iter().any(|t| {
                t.name == name && t.ident == b.ident && t.default.is_none() && !t.nullable
            }),
            Some(_) => true,
        };
        if replaced || self.project.in_inventory(name) {
            return Err(
                "a variable shadows playbook_dir of the role: use another variable name".into(),
            );
        }
        Ok(())
    }

    /// `role_name`, or `ansible_role_name` if `full`, in the role of this file.
    pub(crate) fn role_name(&mut self, full: bool) -> String {
        // A module that embeds this value belongs to the calling name.
        self.scoped_source = true;
        let local;
        let (called, dir) = match &self.outer.sources.role {
            Some((called, dir)) => (called, dir),
            None => {
                local = name_of(&self.dir);
                (&local, &self.dir)
            }
        };
        match name_in_collection(called, dir) {
            Some((collection, name)) if full => format!("{collection}.{name}"),
            Some((_, name)) => name,
            None => called.clone(),
        }
    }

    /// An error if a module of the collection around this file has the short
    /// name `module`.
    pub(crate) fn not_hidden(&self, module: &str) -> Result<(), Reason> {
        if module.contains('.') {
            return Ok(());
        }
        let book = self.outer.sources.book.as_deref();
        match disk::collection_module(module, &self.role_dirs, book) {
            Ok(None) => Ok(()),
            Ok(Some(collection)) => Err(format!(
                "the collection {collection} has a module {module} of its own, which Ansible runs here: write ansible.builtin.{module} for the other one"
            )),
            Err(error) => Err(format!("the plugins of the collection: {error}")),
        }
    }
}

/// Whether Ansible runs the role with this [`key`] every time that a play names
/// it.
fn duplicates(project: &Project, key: &Path) -> bool {
    let role = Role::load(project, "", &disk::relative(key));
    role.and_then(|r| r.meta)
        .and_then(|(_, m)| m.get("allow_duplicates").map(is_true))
        .unwrap_or(false)
}

fn untexted_reason(name: &str) -> Reason {
    format!(
        "the inventory gives {name} a Boolean or a number, and the role that reads it has a text as the default: write a text in the inventory, or a default of this type in the role"
    )
}

/// The type of a value that reads no variable, and of a list of such values.
fn plain_type(value: &Arg) -> Option<Ty> {
    match value {
        Arg::Scalar { value, .. } => match value {
            Scalar::Int(_) => Some(Ty::Int),
            Scalar::Bool(_) => Some(Ty::Bool),
            Scalar::Float(_) => Some(Ty::Float),
            Scalar::Str(_) => Some(Ty::Str),
            _ => None,
        },
        Arg::List(items) => {
            let mut types = items.iter().map(plain_type);
            let first = types.next().unwrap_or(Some(Ty::Empty))?;
            let element = types.try_fold(first, |all, ty| all.common(&ty?))?;
            Some(match element {
                Ty::Empty => Ty::Empty,
                element => Ty::List(Box::new(element)),
            })
        }
        Arg::Map(_) => None,
    }
}

/// Whether a parameter of the type `take` accepts a value of the type `ty`.
pub(crate) fn fits(take: &Ty, ty: &Ty) -> bool {
    ty == take
        || (*ty == Ty::Empty && matches!(take, Ty::List(_)))
        || *take == Ty::Any
        || take.common(ty).as_ref() == Some(take)
}

/// The names in `vars` of a task or of an entry of `roles`.
fn own_names(node: &Node) -> Vec<String> {
    node.get("vars")
        .and_then(Node::entries)
        .unwrap_or_default()
        .iter()
        .filter_map(|(k, _)| k.text().map(str::to_owned))
        .collect()
}

/// The files below `dir`, in the order of their names.
pub(crate) fn files_below(dir: &Path) -> Vec<PathBuf> {
    files_below_to(dir, usize::MAX)
}

/// The files in `depth` levels of directories, of which `dir` is the first.
fn files_below_to(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![(dir.to_owned(), depth)];
    while let Some((dir, depth)) = todo.pop() {
        for entry in disk::read_dir(&dir).into_iter().flatten().flatten() {
            let path = dir.join(entry.file_name());
            // A link to a directory could lead back here.
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if depth > 1 {
                    todo.push((path, depth - 1));
                }
            } else if disk::is_file(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn is_yaml(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("yml" | "yaml")
    )
}

/// The words in the strings below `node` that can be names of variables,
/// without the keys of mappings.
pub(crate) fn words_of(node: &Node, out: &mut HashSet<String>) {
    match &node.kind {
        Kind::Scalar(s) => {
            let mut words = Vec::new();
            names_in(&s.text, &mut words);
            out.extend(words);
        }
        Kind::Seq(items) => items.iter().for_each(|n| words_of(n, out)),
        Kind::Map(entries) => entries.iter().for_each(|(_, v)| words_of(v, out)),
    }
}

/// The lists of tasks in a block.
const PARTS: [&str; 3] = ["block", "rescue", "always"];

/// Whether a task of `list` has the keyword `key` with a value that `test`
/// accepts.
fn has(list: &Node, key: &str, test: &dyn Fn(&Node) -> bool) -> bool {
    list.items().unwrap_or_default().iter().any(|task| {
        task.get(key).is_some_and(test)
            || PARTS
                .iter()
                .any(|p| task.get(p).is_some_and(|inner| has(inner, key, test)))
    })
}

/// Whether a task of the files has `become: false` on the host. On this machine
/// a step runs without the session of its module.
fn leaves_become(files: &[(Input, Node)]) -> bool {
    fn search(list: &Node) -> bool {
        list.items().unwrap_or_default().iter().any(|task| {
            let local = task.get("delegate_to").and_then(Node::text) == Some("localhost");
            task.get("become").is_some_and(|b| !is_true(b)) && !local
                || PARTS.iter().any(|p| task.get(p).is_some_and(search))
        })
    }
    files.iter().any(|(_, list)| search(list))
}

/// A path from the directory `from` to the file `to`, both below the output
/// directory.
fn relative(from: &Path, to: &Path) -> String {
    let from: Vec<Component<'_>> = from.components().collect();
    let to: Vec<Component<'_>> = to.components().collect();
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut out = if same == from.len() {
        "./".to_owned()
    } else {
        "../".repeat(from.len() - same)
    };
    let rest: Vec<_> = to[same..]
        .iter()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    out.push_str(&rest.join("/"));
    out
}

/// The names that a property of an invocation has: an argument with such a
/// name is written with `args`.
const PROPERTIES: [&str; 20] = [
    "title",
    "sensitive",
    "when",
    "each",
    "concurrency",
    "maxFailures",
    "sharedLimit",
    "policy",
    "args",
    "env",
    "using",
    "notify",
    "deferHandlers",
    "output",
    "outputs",
    "always",
    "on",
    "values",
    "forward",
    "steps",
];

/// The first words of the operations of the prelude. A module with such an
/// alias would hide them in its file.
const OPERATIONS: [&str; 24] = [
    "exec",
    "sh",
    "probe",
    "file",
    "directory",
    "link",
    "fs",
    "package",
    "service",
    "systemd",
    "user",
    "net",
    "http",
    "facts",
    "message",
    "fail",
    "sleep",
    "reboot",
    "wait",
    "temp",
    "copy",
    "local",
    "sudo",
    "target",
];

/// The directory of the result for the role in `dir`, among other inputs.
pub fn place(dir: &Path) -> PathBuf {
    let name = key(dir);
    let name = name.file_name().map(|n| n.to_string_lossy().into_owned());
    Path::new("roles").join(ident(&name.unwrap_or_default()))
}

/// Converts the role in `dir` as an input of the command line: its module
/// stands in `out`.
pub(crate) fn convert_role(project: &Project, dir: &Path, out: &Path) -> Result<Vec<Ask>, Error> {
    let shown = dir.to_string_lossy().into_owned();
    // The name is that of the directory, also for the path `.`.
    let name = key(dir)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "role".into());
    let Some(role) = Role::load(project, &name, dir) else {
        return Err(Error::new(format!(
            "{shown}: the directory holds no role: it has no tasks, handlers, defaults, vars or meta. Name an inventory by its file"
        )));
    };
    if let Some((line, text)) = other_collections(&role, None)
        && let Some((input, _)) = &role.meta
    {
        project.report(&mut vec![crate::Line {
            file: input.path.to_string(),
            line,
            kind: crate::Kind::NotConverted,
            text,
        }]);
    }
    let out = project.home(out.to_owned(), dir);
    Ok(module_of(project, &role, Outer::default(), &out)
        .asks
        .clone())
}

/// Converts the file of tasks `path` as an input of the command line. Its
/// module stands at the top of the result.
pub(crate) fn convert_tasks(project: &Project, path: &Path) -> Result<Vec<Ask>, Error> {
    let dir = path.parent().unwrap_or(Path::new("."));
    // An error of the syntax ends the conversion.
    let Some((input, list)) = project.load_tasks(path, &[]) else {
        return Ok(Vec::new());
    };
    let mut p = Play::new(project, input.clone(), dir, Path::new(""));
    p.read_play(&list);
    let files = p.with_includes(&input, &list);
    let outer = Outer {
        listeners: p.listeners(Vec::new(), Vec::new(), &files),
        ..Outer::default()
    };
    let key = key(path);
    // A playbook or another file of tasks in the same command has it.
    if let Some(module) = project.module(&key) {
        return Ok(module.asks.clone());
    }
    project.open(&key);
    let module = p.make_tasks(&key, &files, outer, String::new());
    project.close();
    Ok(module.asks.clone())
}

/// Whether the file of tasks `path` includes the file `other`, also through
/// another one.
pub fn includes_file(project: &Project, path: &Path, other: &Path) -> bool {
    let dir = path.parent().unwrap_or(Path::new("."));
    let Some((input, list)) = project.load_tasks(path, &[]) else {
        return false;
    };
    let mut p = Play::new(project, input.clone(), dir, Path::new(""));
    let files = p.with_includes(&input, &list);
    let mut files = files[1..].iter().map(|(input, _)| Path::new(&*input.path));
    files.any(|file| key(file) == key(other))
}

/// The module of a role. The caller made sure that the role does not depend
/// on itself.
fn module_of(project: &Project, role: &Role, outer: Outer, out: &Path) -> Rc<Module> {
    let base = role_ident(&role.name);
    let path = project.source(out, &base);
    let empty = Input::new(&role.dir.to_string_lossy(), "");
    let input = role.parts().next().map_or(empty, |(i, _)| i.clone());
    let mut p = Play::new(project, input, &role.dir, out);
    p.known = outer.known(project);
    p.withheld = outer.foreign.keys().cloned().collect();
    p.outer = outer;
    p.st.gathering = crate::play::FactSource::FromCaller;
    p.outer.sources = p.outer.sources.in_role(&role.name, &role.dir);
    p.role = Some(key(&role.dir));
    p.tasks_dir = Some(role.dir.join("tasks"));
    p.entry = role.selected.first().map(|path| key(path));
    p.role_dirs = dirs_of(&role.dir);
    p.role_vars = role.vars.names().map(str::to_owned).collect();
    let values = role.defaults.entries().chain(role.vars.entries());
    let reads = values.filter_map(|(_, name, value)| {
        let reads = role.reads_of_value(value);
        (!reads.is_empty()).then(|| Some((name.text()?.to_owned(), reads)))?
    });
    p.role_reads = reads.collect();
    for name in role.defaults.names() {
        if name == "ansible_facts" || crate::expr::is_fact(name) {
            let reason = format!(
                "{name} is a default of the role {} and the name of a fact, and a gathered fact wins over a default: give the default another name",
                role.name
            );
            p.clash.insert(name.to_owned(), reason);
        } else if crate::expr::host_variable(name) {
            let reason = format!(
                "{name} is a default of the role {} and the host supplies it too. Give the default another name",
                role.name
            );
            p.clash.insert(name.to_owned(), reason);
        }
    }
    for (_, values) in role.value_files() {
        p.read_types(Some(values));
    }
    let mut read = HashSet::new();
    let mut sets = Vec::new();
    let tasks = role
        .task_files()
        .filter_map(|path| project.load_tasks(&path, &task_dirs(&role.dir)));
    let values = role.value_files().chain(&role.meta);
    for (input, node) in tasks.chain(values.cloned()) {
        crate::play::names_registered(&node, &mut p.st.result_names);
        let words = p.reading(&input, |p| {
            p.sets(&node, &mut sets);
            p.read_uses(&node);
            p.read_words(&node)
        });
        read.extend(words);
    }
    let vars = role.value_files();
    let vars: Vec<&Node> = vars.map(|(_, node)| node).collect();
    p.flow_types(&vars);
    for path in files_below(&role.dir.join("templates")) {
        if let Some(text) = disk::words(path) {
            let mut words = Vec::new();
            names_in(&text, &mut words);
            read.extend(words);
        }
    }
    if p.outer.listeners.is_empty() {
        let own = p.listeners_of(role);
        p.outer.listeners = p.listeners(own, roles_of(project, role), &[]);
    }
    p.st.task_names.extend(sets.iter().cloned());
    // A role that a task of this one runs sees the defaults of this one.
    let inner = role
        .defaults
        .names()
        .filter(|name| p.outer.below.contains(*name));
    read.extend(inner.map(str::to_owned));
    let file = p.role(role, &read);
    p.exports = p.exports(role);
    let own = |take: &&mut Take| take.default.is_some() && !take.assumed && take.origin.is_none();
    for take in p.st.takes.iter_mut().filter(own) {
        let value = role
            .defaults
            .files()
            .find_map(|(_, node)| node.get(&take.name));
        take.origin = value.map(|value| DefaultOf {
            dir: key(&role.dir),
            shape: constant_shape(value),
            reads: role.reads_of_value(value),
        });
    }
    let vars: Vec<String> = role.vars.names().map(str::to_owned).collect();
    sets.extend(vars.iter().cloned());
    let handlers = role
        .handlers
        .iter()
        .flat_map(|(_, list)| list.items().unwrap_or_default())
        .map(|h| {
            let name = h.get("name").and_then(Node::text).unwrap_or_default();
            (name.to_owned(), shape(h))
        })
        .collect();
    let done = close(
        p,
        file,
        path,
        (
            role.name.clone(),
            key(role.selected.first().unwrap_or(&role.dir)),
        ),
        (sets, vars),
        Some(handlers),
    );
    let mut shared = project.shared.borrow_mut();
    if let Some(path) = role.selected.first() {
        let named = shared.named_roles.entry(key(path)).or_default();
        named.push(Rc::clone(&done));
    } else {
        let modules = shared.modules.entry(key(&role.dir)).or_default();
        modules.push(Rc::clone(&done));
    }
    done
}

/// Writes the file of a unit and gives the module. `sets` has the names that
/// the unit sets, and those of them that are the `vars` of the role.
fn close(
    mut p: Play<'_>,
    mut file: File,
    path: PathBuf,
    (name, key): (String, PathBuf),
    (sets, vars): (Vec<String>, Vec<String>),
    handlers: Option<Vec<(String, String)>>,
) -> Rc<Module> {
    let published = std::mem::take(&mut p.published);
    let exports = std::mem::take(&mut p.exports);
    p.project.report(&mut p.st.lines);
    for (file, bytes) in p.st.embedded.drain(..) {
        if let Err(e) = p.project.add(p.out.join(file), bytes) {
            p.project.fail(e);
        }
    }
    let steps = file.has_steps();
    let outputs = p.outputs(&path, &sets);
    p.note_results(&sets);
    let given = outputs.iter().map(|o| (o.field.clone(), o.code.clone()));
    file.outputs = given.collect();
    if let Err(e) = p.project.write(&path, &file) {
        p.project.fail(e);
    }
    // `sets` has a name once for each task that sets it.
    let count = |name: &String| sets.iter().filter(|n| *n == name).count();
    let left = |name: &String| p.st.left.iter().filter(|(n, ..)| n == name).count();
    let replaces = sets.iter().filter(|n| left(n) < count(n));
    let replaces = replaces.cloned().collect();
    let gives = !p.st.notified.is_empty() && !p.st.flushed_last;
    let mut late: Vec<crate::flush::Late> = Vec::new();
    for waiting in p.st.notified.iter().filter(|_| gives) {
        let own = matches!(waiting, Waiting::Own(_)).then(|| crate::flush::Late {
            role: name.clone(),
            names: p.late.clone(),
            setters: own_setters(&p.changes.setters, &p.dir),
        });
        for one in own.iter().chain(waiting.late()) {
            if !late.contains(one) {
                late.push(one.clone());
            }
        }
    }
    let needs = |take: &&Take| {
        let value = matches!(take.give, Give::Value) && !take.nullable;
        value && take.default.is_none() && p.asked.contains(&take.name)
    };
    let relied = p.st.takes.iter().filter(needs);
    let relied = relied.map(|take| take.name.clone()).collect();
    // The module has its own value for these, whatever its caller has.
    let settled = |name: &String| {
        let mut takes = p.st.takes.iter();
        vars.contains(name) || takes.any(|t| t.name == *name && t.default.is_some() && !t.assumed)
    };
    let asked = p.asked.iter().filter(|name| !settled(name));
    let asked = asked.map(|name| (name.clone(), p.withheld.contains(name)));
    let asked = asked.collect();
    let passes = p.st.passes || crate::play::fails_later(&file.steps, true);
    let loses = p.st.loses || crate::play::fails_later(&file.steps, false) || passes && !gives;
    let offers = if handlers.is_some() && p.st.flushes && !gives {
        p.handlers
            .iter()
            .filter(|h| portable(h) && !p.outer.previous.iter().any(|a| a.name == h.name))
            .cloned()
            .collect()
    } else {
        Rc::default()
    };
    let role = handlers.is_some();
    let mut waits = std::mem::take(&mut p.waits);
    let own = |waiting: &Waiting| matches!(waiting, Waiting::Own(_));
    if role && p.st.notified.iter().any(own) {
        waits.insert(key.clone(), name.clone());
    }
    Rc::new(Module {
        sources: p.scoped_source.then(|| p.outer.sources.clone()),
        path,
        name,
        takes: std::mem::take(&mut p.st.takes),
        inherited_type_checks: std::mem::take(&mut p.st.inherited_type_checks),
        replaces,
        sets,
        early: std::mem::take(&mut p.early),
        protects: std::mem::take(&mut p.protects),
        waits: if gives { waits } else { BTreeMap::new() },
        inner_values: std::mem::take(&mut p.inner_values),
        compared: std::mem::take(&mut p.compared),
        weighed: std::mem::take(&mut p.weighed),
        nonzero: std::mem::take(&mut p.nonzero),
        stale: std::mem::take(&mut p.stale),
        changes: p.changed(&vars),
        runs: std::mem::take(&mut p.runs),
        direct: std::mem::take(&mut p.direct),
        shadowed: std::mem::take(&mut p.shadowed),
        guarded: std::mem::take(&mut p.guarded),
        nested: std::mem::take(&mut p.nested),
        vars,
        fixed: std::mem::take(&mut p.st.fixed),
        role,
        handlers: handlers.unwrap_or_default(),
        ran: std::mem::take(&mut p.st.ran),
        key,
        dir: crate::roles::key(&p.dir),
        exports,
        published,
        inner: std::mem::take(&mut p.st.took),
        known: std::mem::take(&mut p.known),
        run: std::mem::take(&mut p.outer.run),
        asks: std::mem::take(&mut p.asks),
        calls: std::mem::take(&mut p.calls),
        role_handlers: std::mem::take(&mut p.st.role_handlers),
        kept: std::mem::take(&mut p.kept),
        finds: {
            let mut finds = std::mem::take(&mut p.finds);
            for find in finds.iter_mut().filter(|_| role) {
                find.dirs.get_or_insert_with(|| p.role_dirs.clone());
            }
            finds
        },
        by_caller: p.by_caller,
        caller_modes: std::mem::take(&mut p.caller_modes),
        chosen: std::mem::take(&mut p.chosen),
        observed: std::mem::take(&mut p.observed),
        sealed: std::mem::take(&mut p.sealed),
        relied,
        asked,
        gaps: p.st.gaps > 0,
        step_tags: std::mem::take(&mut p.st.step_tags),
        loses,
        passes,
        flushes: p.st.flushes,
        gives,
        offers,
        steps,
        outputs,
        results: std::mem::take(&mut p.results),
        late,
    })
}

/// The directory without links, or as it is if it cannot be read.
fn real_dir(dir: &Path) -> PathBuf {
    let dir = match dir == Path::new("") {
        true => Path::new("."),
        false => dir,
    };
    disk::canonicalize(dir).unwrap_or_else(|_| dir.to_owned())
}

impl Module {
    /// Whether a condition in the module can take another branch for a value
    /// than for its text.
    fn tests(&self, name: &str, value: Plain) -> bool {
        self.compared.contains(name) || self.weighed.contains(name) && !value.holds
    }

    /// An error if a second run of the module in a loop reads what the first
    /// one has set. Each item gets the value of the caller here.
    fn starts_anew(&self) -> Result<(), Reason> {
        let stale = |(name, _): &(&String, &bool)| self.stale.contains(*name);
        let mut read: Vec<_> = self.early.iter().filter(stale).collect();
        read.sort();
        let again = |(name, included): &(&String, &bool)| self.changes.sets(name, **included);
        match read.into_iter().find(again) {
            Some((name, _)) => Err(format!(
                "{} reads {name} before it sets it, and stands in a loop: in Ansible the next item gets the value of the last one. Set {name} at the start of the tasks, or write the loop inside of them",
                self.name
            )),
            None => Ok(()),
        }
    }

    /// The variables that its tasks, or those of a module in it, set also
    /// where the caller gives them.
    fn sets_anyway(&self) -> impl Iterator<Item = &String> {
        let own = self.replaces.iter();
        let own = own.filter(|name| self.changes.facts.set.contains(*name));
        own.chain(&self.nested)
    }
}

/// What the tasks in the directory of a role set, without the other files.
fn own_setters(all: &crate::plays::Setters, dir: &Path) -> crate::plays::Setters {
    let own = |file: &&String| Path::new(file).starts_with(dir.join("tasks"));
    let files = all.iter().map(|(name, files)| {
        let files: BTreeSet<String> = files.iter().filter(own).cloned().collect();
        (name.clone(), files)
    });
    files.filter(|(_, files)| !files.is_empty()).collect()
}

/// Whether `public: true` gives the defaults of an included role to the
/// tasks after it.
fn exposes(node: &Node) -> bool {
    public(node).is_some_and(is_true)
}

/// The argument `public` of a task that runs a role.
fn public(node: &Node) -> Option<&Node> {
    let runs = |key: &str| {
        matches!(
            crate::modules::short_name(key),
            Some("import_role" | "include_role")
        )
    };
    let mut entries = node.entries().unwrap_or_default().iter();
    let (_, args) = entries.find(|(key, _)| key.text().is_some_and(runs))?;
    args.get("public")
        .or_else(|| node.get("args")?.get("public"))
}

/// Whether the task keeps the defaults of the role from the play.
fn hides(node: &Node) -> bool {
    public(node).is_some_and(is_false)
}

/// The name of the element in the loop of this task.
fn loop_name(node: &Node) -> Option<String> {
    if !crate::play::LOOPS.iter().any(|key| node.get(key).is_some()) {
        return None;
    }
    let name = node.get("loop_control").and_then(|c| c.get("loop_var"));
    Some(name.and_then(Node::text).unwrap_or("item").to_owned())
}

/// Ansible selects a dynamic include before it sees the tasks below it.
/// A tag in the generated module can also select a task on its own.
fn check_include_tags(
    node: &Node,
    inh: &Inherit,
    tags: &crate::play::StepTags,
) -> Result<(), Reason> {
    if !inh.hook
        && !inh.handler
        && crate::play::evaluated_once(node)
        && !inh.tags.iter().any(|tag| tag == "always")
        && let Some((tag, (file, line))) = tags.iter().find(|(tag, _)| !inh.tags.contains(tag))
    {
        let selection = match tag.as_str() {
            "always" => "--tags can select a task tagged always for any requested tag".to_owned(),
            "never" => "--tags never explicitly selects a task".to_owned(),
            _ => format!("--tags {tag} can select a task"),
        };
        return Err(format!(
            "{selection} while Ansible skips this dynamic include ({file}:{line})"
        ));
    }
    Ok(())
}

impl Play<'_> {
    /// The words of the tasks below `node`, and of the templates and the files
    /// of variables that they name.
    pub(crate) fn file_words(&self, node: &Node) -> HashSet<String> {
        let mut out = HashSet::new();
        words_of(node, &mut out);
        out.extend(self.template_words(node));
        for (_, vars) in self.included_vars(node) {
            words_of(&vars, &mut out);
        }
        out
    }

    /// The words of the templates that the tasks below `node` name.
    pub(crate) fn template_words(&self, node: &Node) -> Vec<String> {
        let mut out = Vec::new();
        for src in template_names(node) {
            for text in template_texts(self, &self.search(), &src) {
                names_in(&text, &mut out);
            }
        }
        out
    }

    /// Remembers the words of the file that is being read, and gives them.
    fn read_words(&mut self, node: &Node) -> HashSet<String> {
        let path = self.input.path.to_string();
        let words = self.file_words(node);
        self.counts.insert(path.clone(), self.counted(node));
        self.words.insert(path, words.clone());
        words
    }

    /// Collects the uses of variables below `node`, a part of this file.
    fn read_uses(&mut self, node: &Node) {
        let mut uses = std::mem::take(&mut self.uses);
        let dirs = self.search();
        let files = crate::uses::Files {
            template: &|src| template_texts(self, &dirs, src),
            part: &|name| disk::words(crate::play::template_file(&dirs, name)?),
            tasks: &|name| {
                let (_, node) = self.load_tasks(&self.find_tasks(name)?)?;
                Some(node)
            },
            known: &self.literals,
        };
        crate::uses::collect(node, &files, &mut uses);
        for (_, vars) in self.included_vars(node) {
            crate::uses::collect(&vars, &files, &mut uses);
        }
        self.uses = uses;
    }

    /// Gives the types of the mappings in `vars` to the variables that stand
    /// in their values.
    fn flow_types(&mut self, vars: &[&Node]) {
        crate::uses::flow(vars, &self.literals, &mut self.uses);
    }

    /// Remembers the types of the plain values in `vars`.
    fn read_types(&mut self, vars: Option<&Node>) {
        for (k, v) in vars.and_then(Node::entries).unwrap_or_default() {
            let ty = match Arg::of(v).scalar() {
                Some(Scalar::Str(_)) => Ty::Str,
                Some(Scalar::Int(_)) => Ty::Int,
                Some(Scalar::Bool(_)) => Ty::Bool,
                _ => continue,
            };
            let name = k.text().unwrap_or_default().to_owned();
            self.literals.insert(name, ty);
        }
    }

    /// Notes the roles that give their defaults to the whole play `node`: those
    /// in `roles` and those of `import_role`, also in the files that
    /// `import_tasks` brings into the play and in these roles. Ansible reads
    /// them before the play starts, so neither their place nor a condition
    /// matters. What an include brings counts only when it runs.
    pub(crate) fn note_exposed(&mut self, node: &Node) {
        // The report has the files in the order of the conversion.
        let inputs = self.project.shared.borrow().inputs.clone();
        let list = node.get("roles").and_then(Node::items);
        let listed = role_names(list.unwrap_or_default()).into_iter();
        // The roles, each with whether the play does not get its defaults.
        let mut todo: Vec<(RoleCall, Vec<PathBuf>, bool)> = listed
            .map(|name| (RoleCall::main(name), self.role_dirs.clone(), false))
            .collect();
        // The files of tasks, each with the directories for its roles and the
        // directory of the role that it belongs to.
        let start = (self.input.clone(), node.clone());
        let mut nodes = vec![(start, self.role_dirs.clone(), None::<PathBuf>)];
        let mut files = HashSet::new();
        let mut seen = [HashSet::new(), HashSet::new()];
        loop {
            while let Some(((input, node), dirs, role)) = nodes.pop() {
                for task in tasks_in(&node) {
                    let call = imported_role(task);
                    todo.extend(call.map(|call| (call, dirs.clone(), hides(task))));
                    let Some(name) = imported_file(task) else {
                        continue;
                    };
                    let path = match &role {
                        // Next to the file that names it, then in the role.
                        Some(tasks) => (Path::new(&*input.path).parent().into_iter())
                            .chain([tasks.as_path()])
                            .map(|dir| dir.join(name))
                            .find(|path| disk::is_file(path)),
                        None => self.reading(&input, |p| p.find_tasks(name)),
                    };
                    let file = path.filter(|path| files.insert(path.clone()));
                    let file = file.and_then(|path| self.project.load(&path));
                    nodes.extend(file.map(|file| (file, dirs.clone(), role.clone())));
                }
            }
            let Some((call, dirs, hidden)) = todo.pop() else {
                break;
            };
            let Some(role) = call.follow(self, &dirs, &mut seen[usize::from(hidden)]) else {
                continue;
            };
            for (_, name, value) in role.defaults.entries().filter(|_| !hidden) {
                let name = name.text().unwrap_or_default().to_owned();
                let roles = self.exposed.entry(name).or_default();
                roles.insert(key(&role.dir), (role.name.clone(), constant_shape(value)));
            }
            let dirs = dirs_of(&role.dir);
            let needs = dependencies(&role).into_iter().map(RoleCall::needed);
            todo.extend(needs.map(|call| (call, dirs.clone(), hidden)));
            let tasks = Some(role.dir.join("tasks"));
            nodes.extend(role.tasks.map(|file| (file, dirs, tasks)));
        }
        self.project.shared.borrow_mut().inputs = inputs;
        // A read before the parameter exists has the default in Ansible.
        for (name, roles) in &self.exposed {
            if let Some((role, _)) = roles.values().next()
                && !self.project.in_inventory(name)
            {
                let foreign = self.outer.foreign.entry(name.clone());
                foreign.or_insert_with(|| default_of(name, role));
            }
        }
    }

    /// Decides what a read in the play gets where a parameter has the default
    /// of a role that came with `module`. If an import gives the same default
    /// to the play, it is that. If the play has the default of another role, or
    /// one that only a run can tell, the read is reported.
    fn settle_defaults(&mut self, module: &Module) {
        for given in module.takes.iter().filter(|take| take.default.is_some()) {
            let Some(Found::Bound(b)) = self.lookup(&given.name) else {
                continue;
            };
            let same = |take: &&Take| take.ident == b.ident && take.inherited && !take.assumed;
            let Some(take) = self.st.takes.iter().find(same) else {
                continue;
            };
            let Some(origin) = take.origin.as_ref().filter(|_| !b.fact) else {
                continue;
            };
            let other = match self.exposed.get(&take.name) {
                Some(roles) => {
                    let mut others = roles.iter().filter(|(dir, _)| **dir != origin.dir);
                    let other = others.find(|(_, (_, s))| s.is_none() || *s != origin.shape);
                    other.map(|(_, (role, _))| role.clone())
                }
                // The file has a task with `public: true`.
                None if !module.role && given.inherited && !given.private && take.private => {
                    let name = origin.dir.file_name().unwrap_or_default();
                    Some(name.to_string_lossy().into_owned())
                }
                None => continue,
            };
            // The value can read a variable for which another role has the last
            // default.
            let read = || {
                origin.reads.iter().find_map(|(name, shape)| {
                    let mut roles = self.exposed.get(name)?.iter();
                    let other = roles.find(|(dir, (_, other))| {
                        **dir != origin.dir && (other.is_none() || other != shape)
                    });
                    let (_, (role, _)) = other?;
                    Some(format!(
                        "the default of {} reads {name}, for which the role {role} has another default, and Ansible gives both to the whole play: write {} into the vars of the play",
                        take.name, take.name
                    ))
                })
            };
            let other = other.map(|role| default_of(&take.name, &role));
            if let Some(reason) = other.or_else(read) {
                self.unsure.entry(b.ident).or_insert(reason);
            } else if take.private {
                self.st.assumed.remove(&b.ident);
                let mut takes = self.st.takes.iter_mut();
                if let Some(take) = takes.find(|take| take.ident == b.ident) {
                    take.private = false;
                }
            }
        }
    }

    /// Collects the words and the uses of variables in the play `node` and in
    /// the files of tasks that it includes.
    pub(crate) fn read_play(&mut self, node: &Node) {
        self.read_types(node.get("vars"));
        self.read_words(node);
        self.read_uses(node);
        let mut todo = vec![(self.input.clone(), node.clone())];
        while let Some((input, node)) = todo.pop() {
            for name in includes(&node) {
                let Some(path) = self.reading(&input, |p| p.find_tasks(&name)) else {
                    continue;
                };
                if self.words.contains_key(&*path.to_string_lossy()) {
                    continue;
                }
                if let Some((input, node)) = self.load_tasks(&path) {
                    self.reading(&input, |p| {
                        p.read_uses(&node);
                        p.read_words(&node);
                    });
                    todo.push((input, node));
                }
            }
        }
        if let Some(vars) = node.get("vars") {
            self.flow_types(&[vars]);
        }
    }

    /// The names that the tasks of the play set, also in its files and its
    /// roles. A value that reads one of them is evaluated where a task uses it.
    /// The second set has the results of tasks among them.
    pub(crate) fn set_by_tasks(&mut self, node: &Node) -> (HashSet<String>, HashSet<String>) {
        fn add((set, included): (Vec<String>, Vec<String>), names: &mut HashSet<String>) {
            names.extend(set);
            names.extend(included);
        }
        let (mut names, mut results) = (HashSet::new(), HashSet::new());
        let (mut files, mut calls) = (HashSet::new(), roles_of_play(node));
        let sections = ["pre_tasks", "tasks", "post_tasks", "handlers"];
        let mut todo: VecDeque<_> = sections
            .iter()
            .filter_map(|key| Some((self.input.clone(), node.get(key)?.clone())))
            .collect();
        while let Some((input, node)) = todo.pop_front() {
            add(self.reading(&input, |p| p.names_below(&node)), &mut names);
            crate::play::names_registered(&node, &mut results);
            calls.extend(run_roles(&node));
            for name in includes(&node) {
                let path = self.reading(&input, |p| p.find_tasks(&name));
                if let Some(path) = path.filter(|path| files.insert(path.clone())) {
                    todo.extend(self.load_tasks(&path));
                }
            }
        }
        let mut todo: VecDeque<_> = calls
            .into_iter()
            .map(|call| (call, self.role_dirs.clone()))
            .collect();
        let mut seen = HashSet::new();
        while let Some((call, dirs)) = todo.pop_front() {
            let Some(role) = call.follow(self, &dirs, &mut seen) else {
                continue;
            };
            for path in role.task_files() {
                if let Some((input, node)) = self.project.load_tasks(&path, &task_dirs(&role.dir)) {
                    add(self.reading(&input, |p| p.names_below(&node)), &mut names);
                }
            }
            let dirs = dirs_of(&role.dir);
            let calls = roles_of(self.project, &role).into_iter();
            todo.extend(calls.map(|call| (call, dirs.clone())));
        }
        (names, results)
    }

    /// The steps for a task that includes a role or a file of tasks.
    #[allow(clippy::too_many_arguments, reason = "the parts of one task")]
    pub(crate) fn include(
        &mut self,
        node: &Node,
        module: &str,
        args: &mut Args,
        inh: &Inherit,
        title: Option<String>,
        when: &Typed,
        each: Option<String>,
    ) -> Result<Vec<Item>, Reason> {
        for key in [
            "register",
            "notify",
            "until",
            "retries",
            "failed_when",
            "changed_when",
            "delegate_to",
        ] {
            // An assertion works on no machine.
            if key == "delegate_to" && self.only_asserts(node) {
                continue;
            }
            if node.get(key).is_some() {
                return Err(format!(
                    "{key} on {module} is not converted: write it on the tasks"
                ));
            }
        }
        if inh.local && !self.only_asserts(node) {
            return Err(format!(
                "delegate_to of the block around {module} is not converted: write it on the tasks"
            ));
        }
        let role = module.ends_with("_role");
        let dynamic = module.starts_with("include");
        if !dynamic && each.is_some() {
            return Err(format!("Ansible does not accept a loop on {module}"));
        }
        let mut inh = inh.clone();
        self.condition_reads(node, &mut inh);
        let inh = &inh;
        for key in [
            "become",
            "become_user",
            "become_method",
            "environment",
            "ignore_errors",
        ] {
            if dynamic && node.get(key).is_some() {
                return Err(format!(
                    "{key} on {module} is not converted: Ansible does not give it to the tasks of the file. Write it on them, or use import instead of include"
                ));
            }
        }
        if dynamic && args.get(&["apply"]).is_some() && !crate::play::applies_tags(node) {
            return Err(format!(
                "apply is converted only with the tags that the {module} has itself: write the other keywords on the tasks"
            ));
        }
        let name = match args.free.take() {
            Some(text) => Some(Arg::string(text.trim())),
            None => args.get(if role { &["name", "role"] } else { &["file"] }),
        };
        let name = name
            .as_ref()
            .and_then(Arg::literal_text)
            .ok_or_else(|| {
                format!("{module} with a computed name is not converted: name each case in a task of its own")
            })?
            .to_owned();
        if !role {
            args.finish()?;
            self.same_file(&name, module == "import_tasks")?;
            return self.task_file(&name, inh, node, title, when, each);
        }
        if name == PLAYBOOK_ROLE {
            return Err("only the list of roles of a play can name playbook_dir".into());
        }
        let selected = args.get(&["tasks_from"]);
        for key in ["vars_from", "defaults_from", "handlers_from"] {
            if let Some(a) = args.get(&[key])
                && !matches!(a.literal_text(), Some("main" | "main.yml" | "main.yaml"))
            {
                return Err(format!(
                    "{key} is not converted: the role uses its main file for this part"
                ));
            }
        }
        if selected.is_none() {
            // The names of the role are reported where a task reads them later.
            args.ignore(&["public", "allow_duplicates", "rolespec_validate"]);
        }
        args.finish()?;
        let dir = self.role_dir(&name, false)?;
        let entry = selected
            .as_ref()
            .map(|arg| task_entry(&dir, arg))
            .transpose()?;
        self.role_step(
            &name,
            &dir,
            entry.as_deref(),
            &own_names(node),
            inh,
            node,
            title,
            when,
            each,
        )
    }

    /// The file of a role. `read` holds the words of its files.
    fn role(&mut self, role: &Role, read: &HashSet<String>) -> File {
        let mut file = File::default();
        let about = role
            .meta
            .as_ref()
            .and_then(|(_, m)| m.get("galaxy_info")?.get("description")?.text())
            .map(str::trim)
            .filter(|t| !t.is_empty());
        file.doc.push(match about {
            Some(text) => text.to_owned(),
            None => format!("The role {}", role.name),
        });
        file.doc.push(String::new());
        file.doc.push(if role.name == PLAYBOOK_ROLE {
            "Converted from the role in the directory of the playbook.".into()
        } else {
            format!("Converted from the role {}.", role.dir.display())
        });
        for part in ["handlers", "tasks", "meta"] {
            if part == "tasks" && !role.selected.is_empty() {
                continue;
            }
            let dir = role.dir.join(part).join("main");
            if disk::is_dir(&dir) {
                // A place is in a file.
                let first = files_below(&dir).into_iter().next();
                let place = first.map_or(self.input.clone(), |file| {
                    Input::new(&file.to_string_lossy(), "")
                });
                self.reading(&place, |p| p.report(
                    1,
                    format!("the directory {part}/main of the role is not converted: put its files into {part}/main.yml"),
                ));
            }
        }
        let in_vars: Vec<_> = role.vars.names().map(str::to_owned).collect();
        let mut own: Vec<_> = role.defaults.names().map(str::to_owned).collect();
        own.extend(in_vars.iter().cloned());
        let mut others: Vec<_> = dependencies(role)
            .into_iter()
            .map(RoleCall::needed)
            .collect();
        let mut files: Vec<(Input, Node)> = role.vars.files().cloned().collect();
        for path in role.task_files() {
            if let Some((i, n)) = self.project.load(&path) {
                others.extend(imported_roles(&n));
                files.extend(self.reading(&i, |p| p.included_vars(&n)));
            }
        }
        let shared = self.share(others, &own);
        for (input, vars) in &files {
            for (k, _) in vars.entries().unwrap_or_default() {
                let name = k.text().unwrap_or_default().to_owned();
                let reason = format!(
                    "{name} is a value of {}, and the default of a parameter reads only other parameters",
                    input.path
                );
                self.st.hidden.insert(name, reason);
            }
        }
        let mut steps = Vec::new();
        // Its dependencies and its tasks.
        let mut own = Vec::new();
        let mut waiting = None;
        let values = self.role_defaults(&role.defaults, read, &in_vars);
        if !values.is_empty() {
            steps.push(Item::Values(Vec::new(), values));
        }
        self.st.hidden.clear();
        let shared = shared
            .into_iter()
            .filter(|(n, _)| !in_vars.contains(n))
            .collect::<HashMap<_, _>>();
        self.st.hidden.extend(shared);
        if !role.vars.is_empty() {
            let taken = self.st.takes.len();
            let values = self.convert_vars(role.vars.values());
            // The role sets them itself, whatever its caller has.
            for take in &mut self.st.takes[taken..] {
                if in_vars.contains(&take.name) && take.give == Give::Value {
                    take.give = Give::Nothing;
                }
            }
            if !values.is_empty() {
                steps.push(Item::Values(Vec::new(), values));
            }
        }
        if let Some((_, tasks)) = &role.tasks {
            self.previous_handlers(tasks);
        }
        let handler_nodes: Vec<Node> = role
            .handlers
            .as_ref()
            .and_then(|(_, h)| h.items())
            .map(<[Node]>::to_vec)
            .unwrap_or_default();
        if let Some((input, _)) = &role.handlers {
            self.reading(input, |p| {
                let end = p.input.lines.len() + 1;
                p.name_handlers(&handler_nodes, end);
            });
        }
        let inh = Inherit::default();
        if let Some((input, meta)) = &role.meta
            && let Some(list) = meta.get("dependencies")
        {
            own = self.reading(input, |p| {
                let end = p.input.lines.len() + 1;
                p.role_list(list, end, &inh, true)
            });
            waiting = self.segment.take();
        }
        if let Some((input, tasks)) = &role.tasks {
            own = self.reading(input, |p| {
                let end = p.input.lines.len() + 1;
                p.tasks_after(own, waiting, Some(tasks), end, &Inherit::to_the_end())
            });
        }
        steps.extend(own);
        let handlers = self.file_handlers();
        self.finish(&mut file, steps, 0, handlers, false);
        file
    }

    /// The defaults of a role as parameters with defaults. The result has
    /// those that read a secret.
    fn role_defaults(
        &mut self,
        defaults: &Variables,
        read: &HashSet<String>,
        in_vars: &[String],
    ) -> Vec<(String, Value)> {
        let mut wanted = Vec::new();
        for (input, k, v) in defaults.entries() {
            let name = k.text().unwrap_or_default();
            let use_default = self.reading(input, |p| {
                p.use_role_default(k.line, name, read.contains(name), in_vars)
            });
            if use_default {
                wanted.push((input.clone(), k.line, name.to_owned(), Arg::of(v)));
            }
        }
        self.defaults = true;
        let values = self.convert_vars(wanted);
        self.defaults = false;
        values
    }

    /// Decide in the defining file, even when other files use this name.
    fn use_role_default(
        &mut self,
        line: usize,
        name: &str,
        read: bool,
        in_vars: &[String],
    ) -> bool {
        if in_vars.iter().any(|n| n == name) {
            self.note(
                line,
                format!("the vars of the role set {name} too, and win: the default is left out"),
            );
        } else if !read {
            self.note(
                line,
                format!("no file of the role reads the default {name}: it is left out"),
            );
        } else if self.project.is_vaulted(name) {
            self.vaulted(name, line);
        } else if self.outer.hints.get(name).is_some_and(|h| h.secret) {
            let b = self.secret(name, line);
            self.sealed.push(name.to_owned());
            self.note(line, format!(
                "{name} became the secret {}, because it has the value of one where the role runs: the default is left out",
                b.ident
            ));
        } else {
            return true;
        }
        false
    }

    /// Runs `f` where `input` is the file that is read.
    pub(crate) fn reading<T>(&mut self, input: &Input, f: impl FnOnce(&mut Self) -> T) -> T {
        let before = std::mem::replace(&mut self.input, input.clone());
        let out = f(self);
        self.input = before;
        out
    }

    /// The comment lines right above the line of a default, as its
    /// documentation. Lines that look like YAML are examples and no text.
    pub(crate) fn comment_above(&self, line: usize) -> Vec<String> {
        let mut out = Vec::new();
        for l in self.input.lines[..line.saturating_sub(1)].iter().rev() {
            let Some(text) = l.strip_prefix('#') else {
                break;
            };
            out.push(text.trim().trim_matches('#').trim().to_owned());
        }
        out.reverse();
        let yaml = |l: &String| {
            l.starts_with("- ")
                || l.split_once(':')
                    .is_some_and(|(k, _)| !k.is_empty() && !k.contains(' '))
        };
        while out.last().is_some_and(String::is_empty) {
            out.pop();
        }
        while out.first().is_some_and(String::is_empty) {
            out.remove(0);
        }
        if out.iter().any(yaml) || out.iter().any(|l| l.starts_with("---")) {
            return Vec::new();
        }
        out
    }

    /// What the caller of this module knows about `name`, where the module
    /// itself does not define it.
    pub(crate) fn hinted(&mut self, name: &str, line: usize) -> Option<Result<Binding, Reason>> {
        let given = self.given_outside(name, line);
        if given.is_some() && (name == "ansible_facts" || crate::expr::is_fact(name)) {
            // Without the variable, the caller reads the gathered fact or
            // dictionary. A module that takes an override cannot serve both.
            self.asked.insert(name.to_owned());
        }
        if given.is_none() && self.project.is_vaulted(name) {
            return Some(Ok(self.vaulted(name, line)));
        }
        given
    }

    /// Declares `name` as the caller of this module has it, if it has it.
    pub(crate) fn given_outside(
        &mut self,
        name: &str,
        line: usize,
    ) -> Option<Result<Binding, Reason>> {
        let hint = self.outer.hints.get(name).cloned()?;
        if crate::expr::host_variable(name) {
            // This argument overrides a host field. A caller that reads the
            // field directly needs its own instance, even for a secret default.
            self.asked.insert(name.to_owned());
        }
        if !hint.secret {
            let b = self.parameter(name, hint.ty, None, hint.nullable, line);
            self.gives(name, hint.given.clone());
            return Some(b.map(|mut b| {
                b.given = hint.given.open();
                b
            }));
        }
        Some(Ok(self.secret(name, line)))
    }

    /// The reason if the caller of this module or an inventory cannot give
    /// `name`.
    pub(crate) fn foreign(&self, name: &str) -> Option<Reason> {
        let outer = self.outer.foreign.get(name).or(self.under.get(name));
        outer.cloned().or_else(|| {
            let given = self.outer.hints.contains_key(name);
            (!given).then(|| self.project.vaulted_part(name)).flatten()
        })
    }

    /// Declares a secret for a variable that the inventory has under `!vault`.
    fn vaulted(&mut self, name: &str, line: usize) -> Binding {
        let b = self.secret(name, line);
        let seen = self.project.shared.borrow().vaulted.contains_key(name);
        let sops = self
            .project
            .sops
            .borrow()
            .as_ref()
            .and_then(|i| i.sources.get(name).cloned());
        let why = match (sops, self.project.sealed()) {
            (Some(source), _) => format!("supply the field {source} of the SOPS input"),
            (None, Some(files)) if !seen => {
                format!("it can be a value of {files}, which is under a vault")
            }
            _ => "the inventory has it under a vault".to_owned(),
        };
        self.note(
            line,
            format!("the variable {name} became the secret {}: {why}", b.ident),
        );
        b
    }

    /// The type that the caller of this module or an inventory has for
    /// `name`.
    pub(crate) fn hint(&self, name: &str) -> Option<Ty> {
        let outer = self.outer.hints.get(name).map(|h| h.ty.clone());
        outer.or_else(|| self.project.inventory_type(name))
    }

    /// The type of `name` in the inventory, or in the caller of this module if
    /// the variable can have no value there.
    pub(crate) fn possible_type(&self, name: &str) -> Option<Ty> {
        let inventory = self.project.inventory_type(name);
        inventory.or_else(|| self.outer.open.get(name).cloned())
    }

    /// The texts that the caller of this module has for `name`.
    pub(crate) fn hint_given(&self, name: &str) -> Given {
        let hint = self.outer.hints.get(name);
        hint.map(|h| h.given.clone()).unwrap_or_default()
    }

    /// Declares a secret of the file.
    pub(crate) fn secret(&mut self, name: &str, line: usize) -> Binding {
        let ident = self.param_name(name, line);
        let doc = self
            .project
            .sops
            .borrow()
            .as_ref()
            .and_then(|i| i.sources.get(name))
            .map(|field| format!("Supply SOPS field {field}."))
            .into_iter()
            .collect::<Vec<_>>();
        self.st.file.params.push(Param {
            doc: doc.clone(),
            name: ident.clone(),
            ty: "string".into(),
            default: None,
            secret: true,
        });
        self.st.takes.push(Take {
            name: name.to_owned(),
            ident: ident.clone(),
            ty: Ty::Str,
            default_yaml_type: None,
            checked_type: None,
            default: None,
            nullable: false,
            constant: false,
            computed: false,
            assumed: false,
            inherited: false,
            origin: None,
            private: false,
            given: Given::default(),
            give: Give::Secret,
            doc,
        });
        let binding = Binding::secret(ident);
        self.st.scopes[0].insert(name.to_owned(), binding.clone());
        binding
    }

    /// The words that can be names of variables in the roles `names`, each
    /// with the directories where it is, and in the roles that these run.
    pub(crate) fn words_below(
        &self,
        names: Vec<(RoleCall, Vec<PathBuf>)>,
        read: &mut HashSet<String>,
    ) {
        let mut todo = names;
        let mut seen = HashSet::new();
        while let Some((call, dirs)) = todo.pop() {
            self.project.ahead(|| {
                if let Some(role) = call.follow(self, &dirs, &mut seen) {
                    words_of_role(&role, self, read);
                    let next = roles_of(self.project, &role);
                    todo.extend(next.into_iter().map(|call| (call, dirs_of(&role.dir))));
                }
            });
        }
    }

    /// The words in the roles `names` and in those that they run, each without
    /// the variables of the role itself: its own default or value wins there.
    fn lent_below(&self, names: Vec<(RoleCall, Vec<PathBuf>)>) -> HashSet<String> {
        let mut todo = names;
        let mut seen = HashSet::new();
        let mut out = HashSet::new();
        while let Some((call, dirs)) = todo.pop() {
            self.project.ahead(|| {
                if let Some(role) = call.follow(self, &dirs, &mut seen) {
                    let mut words = HashSet::new();
                    words_of_role(&role, self, &mut words);
                    for name in role.defaults.names().chain(role.vars.names()) {
                        words.remove(name);
                    }
                    out.extend(words);
                    let next = roles_of(self.project, &role);
                    todo.extend(next.into_iter().map(|call| (call, dirs_of(&role.dir))));
                }
            });
        }
        out
    }

    /// Whether `name` has a value here that wins over the default of a role.
    fn wins(&self, name: &str) -> bool {
        match self.lookup(name) {
            None => self.outer.wins.contains(name),
            Some(Found::Hidden(_) | Found::Value(_)) => true,
            // The default of a role that the play runs is not such a value.
            Some(Found::Bound(b)) => {
                let own = self.st.takes.iter().find(|t| t.ident == b.ident);
                let default = own.is_some_and(|t| t.default.is_some());
                !default || self.st.local.contains(&b.ident) || self.outer.wins.contains(name)
            }
        }
    }

    /// What this file knows about the variables in `read`, for a module.
    /// `below` are the words of the roles that the module runs.
    fn known_to(
        &mut self,
        read: &HashSet<String>,
        below: &HashSet<String>,
        inh: &Inherit,
        line: usize,
    ) -> Outer {
        let mut outer = Outer {
            sources: self.outer.sources.clone(),
            run: inh.elevation.within(&self.outer.run),
            listeners: Rc::clone(&self.outer.listeners),
            ..Outer::default()
        };
        let all = read.union(below);
        outer.wins = all.filter(|name| self.wins(name)).cloned().collect();
        // A role further inside also sees the defaults around it, and those
        // that other roles give to the whole play.
        let given = |n: &String| {
            self.outer.hints.contains_key(n)
                || self.outer.foreign.contains_key(n)
                || self.outer.open.contains_key(n)
        };
        let passed = |n: &&String| {
            outer.wins.contains(*n)
                || self.exposed.contains_key(*n)
                || self.has_default_for(n)
                || given(n)
        };
        let inner = below.difference(read).filter(passed);
        let inner: Vec<&String> = inner.collect();
        for name in read.iter().chain(inner) {
            if let Some(reason) = self.clash.get(name) {
                outer.foreign.insert(name.clone(), reason.clone());
                continue;
            }
            let hint = match self.lookup(name) {
                None => {
                    if let Some(h) = self.outer.hints.get(name) {
                        outer.hints.insert(name.clone(), h.clone());
                    } else if let Some(r) = self.outer.foreign.get(name).or(self.under.get(name)) {
                        outer.foreign.insert(name.clone(), r.clone());
                    } else if let Some(ty) = self.outer.open.get(name) {
                        outer.open.insert(name.clone(), ty.clone());
                    }
                    continue;
                }
                Some(Found::Hidden(reason)) => Err(reason),
                Some(Found::Bound(b)) if let Some(reason) = self.unsure.get(&b.ident) => {
                    Err(reason.clone())
                }
                // The module decides what it does without a value.
                Some(Found::Bound(b)) if self.can_miss(&b.ident) => {
                    outer.open.insert(name.clone(), b.ty);
                    continue;
                }
                Some(Found::Bound(b)) => {
                    let t = self.bound(&b);
                    Ok(t)
                }
                Some(Found::Value(v)) => {
                    let before = self.st.clone();
                    let t = self.arg(&v, None, line);
                    self.st = before;
                    t
                }
            };
            let hint = hint.and_then(|t| match t.ty {
                Ty::Str
                | Ty::Int
                | Ty::Bool
                | Ty::Float
                | Ty::Any
                | Ty::Empty
                | Ty::List(_)
                | Ty::Map(_)
                | Ty::Record(_)
                | Ty::Decision => Ok(Hint {
                    given: t.given,
                    nullable: matches!(t.absent, Absent::Undefined(_)),
                    secret: t.secret,
                    ty: t.ty,
                }),
                _ => Err(format!(
                    "{name} is the result of a step of {}, and a module gets only values",
                    self.input.path
                )),
            });
            match hint {
                Ok(h) => outer.hints.insert(name.clone(), h).map(|_| ()),
                Err(r) => outer.foreign.insert(name.clone(), r).map(|_| ()),
            };
        }
        outer
    }

    /// The steps for a list of roles: `roles` of a play or `dependencies` of
    /// a role.
    pub(crate) fn role_list(
        &mut self,
        list: &Node,
        end: usize,
        inh: &Inherit,
        dependencies: bool,
    ) -> Vec<Item> {
        let Some(entries) = list.items() else {
            if list.is_null() {
                return Vec::new();
            }
            return vec![self.not_converted(list, end, "the roles are not a list".into())];
        };
        if !dependencies && let Some(items) = self.shared_queue(entries, inh) {
            return items;
        }
        let mut out = Vec::new();
        let mut segment = None;
        let mut previous = Rc::default();
        for (i, node) in entries.iter().enumerate() {
            let plain = !dependencies
                && (node.text().is_some()
                    || node.entries().is_some_and(|pairs| {
                        pairs.len() == 1 && matches!(pairs[0].0.text(), Some("role" | "name"))
                    }));
            if plain {
                self.st.previous = std::mem::take(&mut previous);
            } else {
                previous = Rc::default();
            }
            let next = entries.get(i + 1).map_or(end, |n| n.line);
            let mut inh = inh.clone();
            self.tags(node, &mut inh);
            let before = self.st.clone();
            let hushed = self.hush(node, &inh);
            let (start, result) = self.step_after(&mut segment, &mut out, |p| {
                p.role_entry(node, &inh, dependencies)
            });
            match result {
                Ok(items) => {
                    if plain
                        && !items.is_empty()
                        && let Some(call) = self.st.ran.last()
                        && let Some(module) = self.st.took.get(&call.dir)
                    {
                        previous = Rc::clone(&module.offers);
                    }
                    out.extend(items);
                }
                Err(reason) => {
                    self.st = before;
                    let item = self.not_converted(node, next, reason);
                    out.push(self.guarded(item, node, &inh));
                }
            }
            self.st.previous = Rc::default();
            self.hushed = hushed;
            if self.st.notified.len() > start.notified {
                segment.get_or_insert(start);
            }
            self.come_from(&mut out, node.line);
        }
        self.segment = segment;
        out
    }

    fn role_entry(
        &mut self,
        node: &Node,
        inh: &Inherit,
        dependency: bool,
    ) -> Result<Vec<Item>, Reason> {
        const KEYS: [&str; 11] = [
            "role",
            "name",
            "when",
            "tags",
            "vars",
            "become",
            "become_user",
            "become_method",
            "environment",
            "ignore_errors",
            "no_log",
        ];
        self.st.quiet = false;
        self.st.expansions = 0;
        self.st.open.clear();
        let mut inh = inh.clone();
        let mut params: Vec<(String, Arg)> = Vec::new();
        let name = match node.text() {
            Some(_) => listed_role(node)?,
            None => {
                let entries = node.entries().ok_or("the role is no name and no mapping")?;
                for (k, v) in entries {
                    let key = k.text().unwrap_or_default();
                    if KEYS.contains(&key) {
                        continue;
                    }
                    if key == "run_once" {
                        self.per_host(v)?;
                        continue;
                    }
                    if crate::play::is_keyword(key) {
                        return Err(crate::play::keyword_reason(key));
                    }
                    if dependency && matches!(key, "src" | "scm" | "version") {
                        return Err("a role that Ansible Galaxy installs is not converted: install it next to the role".into());
                    }
                    // Every other key is a variable for the role.
                    let value = Arg::of(v);
                    match crate::local::connection(key, &value, self.project.is_here()) {
                        None => params.push((key.to_owned(), value)),
                        Some(lost) => lost?,
                    }
                }
                inh.vars.extend(params.iter().cloned());
                let name = node.get("role").or(node.get("name"));
                listed_role(name.ok_or("the role has no name")?)?
            }
        };
        let when = self.include_keywords(node, &mut inh)?;
        // A parameter wins over the same name in `vars`.
        let again = own_names(node);
        params.retain(|(name, _)| again.contains(name));
        inh.vars.extend(params);
        self.st.vars.clone_from(&inh.vars);
        let role = self.role_dir(&name, dependency)?;
        let given = RoleInvocation {
            dir: key(&role),
            name: name_in_collection(&name, &role).map_or_else(|| name.clone(), |(_, short)| short),
            arguments: shape(node),
        };
        if self.st.ran.contains(&given) && !duplicates(self.project, &role) {
            if self.imports_role(&name, &role) {
                return Err(format!(
                    "the role {name} stands here again with the same variables: Ansible leaves out its tasks, and runs the roles again that it imports. Write import_role here in its place"
                ));
            }
            self.note(
                node.line,
                format!(
                    "the role {name} stands here again with the same variables: Ansible runs it once, and so does the scenario"
                ),
            );
            return Ok(Vec::new());
        }
        let names: Vec<String> = node
            .entries()
            .unwrap_or_default()
            .iter()
            .filter_map(|(k, _)| k.text())
            .filter(|k| !KEYS.contains(k))
            .map(str::to_owned)
            .chain(own_names(node))
            .collect();
        self.changes.weak.extend(own_names(node));
        if dependency {
            self.changes.params.extend(names.iter().cloned());
        }
        let out = self.role_step(&name, &role, None, &names, &inh, node, None, &when, None)?;
        if let Some(last) = self.st.notified.last_mut()
            && let Waiting::Included(_, _, late) = last
        {
            *last = Waiting::Role(std::mem::take(late));
        }
        self.st.ran.push(given);
        Ok(out)
    }

    /// Adds the names that the condition of a role or of an import reads.
    /// Ansible evaluates it for each task inside.
    fn condition_reads(&self, node: &Node, inh: &mut Inherit) {
        if let Some(w) = node
            .get("when")
            .filter(|_| !crate::play::evaluated_once(node))
        {
            let mut words = Vec::new();
            crate::play::condition_words(&Arg::of(w), &mut words);
            inh.reads.extend(self.reached(words));
        }
    }

    /// Reads the keywords of a role or of an include, and gives its condition.
    pub(crate) fn include_keywords(
        &mut self,
        node: &Node,
        inh: &mut Inherit,
    ) -> Result<Typed, Reason> {
        if let Some(v) = node.get("vars") {
            let here = self.project.is_here();
            let vars = crate::play::own_vars(v, &inh.reads, here)?;
            inh.vars.extend(self.winning(node, vars));
        }
        self.st.vars = inh.vars.clone();
        self.st.known.clone_from(&inh.known);
        if node.entries().is_some() {
            self.keywords(node, inh)?;
        }
        let mut when = inh.when.clone();
        if let Some(w) = node.get("when") {
            let own = self.cond(&Arg::of(w), node.line)?;
            self.st.known.extend_from_slice(&own.yes);
            when.push(own);
            self.condition_reads(node, inh);
        }
        Ok(crate::options::joined_and(&when))
    }

    /// The directory of the role `name`, on which the caller depends if it is
    /// `needed`.
    fn role_dir(&mut self, name: &str, needed: bool) -> Result<PathBuf, Reason> {
        let book = self.outer.sources.book.as_deref();
        let place = if self.tasks_dir.is_none() {
            "in roles/ next to the playbook: put it there and convert again"
        } else if book.is_some() && !needed {
            "in the playbook's search path: add its directory with --role-dir"
        } else {
            "next to this role: put it there and convert again"
        };
        let found = find_role(name, &self.role_dirs, book, needed, place);
        self.finds_role(Find {
            name: name.to_owned(),
            needed,
            dirs: None,
            dir: found.as_deref().ok().map(key),
        });
        found
    }

    fn finds_role(&mut self, find: Find) {
        if !self.finds.contains(&find) {
            self.finds.push(find);
        }
    }

    /// Whether the names in the module mean the same roles here.
    fn finds_same(&self, module: &Module) -> bool {
        let book = self.outer.sources.book.as_deref();
        module.finds.iter().all(|find| {
            let dirs = find.dirs.as_ref().unwrap_or(&self.role_dirs);
            let found = find_role(&find.name, dirs, book, find.needed, "");
            found.as_deref().ok().map(key) == find.dir
        })
    }

    /// An invocation checks every successful notification again. A failed
    /// one is already a `fail` step in the module. Rebuild it when the
    /// declaration that caused the failure changes or can now be copied.
    fn can_reuse(&self, module: &Module) -> bool {
        self.finds_same(module)
            && self.has_files_of(module)
            && module.calls.iter().all(|call| {
                call.reported.as_ref().is_none_or(|reason| {
                    drained(&self.outer.listeners, &self.st.previous, &call.name).is_none()
                        && lost(&self.outer.listeners, call.role.as_deref(), &call.name).as_ref()
                            == Some(reason)
                })
            })
    }

    /// The invocation of the module of a role.
    #[allow(clippy::too_many_arguments, reason = "the parts of one step")]
    fn role_step(
        &mut self,
        name: &str,
        dir: &Path,
        entry: Option<&Path>,
        names: &[String],
        inh: &Inherit,
        node: &Node,
        title: Option<String>,
        when: &Typed,
        each: Option<String>,
    ) -> Result<Vec<Item>, Reason> {
        if name == PLAYBOOK_ROLE {
            self.check_role_directory()?;
        }
        if let Some(arg) = names.iter().find(|n| {
            matches!(n.as_str(), "role_name" | "ansible_role_name")
                || name == PLAYBOOK_ROLE && matches!(n.as_str(), "playbook_dir" | "role_path")
        }) {
            return Err(format!(
                "Ansible supplies {arg} for the role {name} and ignores this argument: use another variable name"
            ));
        }
        if !inh.env.is_empty() {
            return Err(format!(
                "the environment does not reach the steps of the module {name}: write it into the role"
            ));
        }
        if inh.ignore_errors.is_some() {
            return Err(format!(
                "ignore_errors on a role is not converted: Ansible goes on after each task that fails, and the module {name} stops at the first"
            ));
        }
        let key = key(entry.unwrap_or(dir));
        let before = self.set_before();
        let made = self.project.modules(&key, entry.is_some());
        let scope = self.outer.sources.in_role(name, dir);
        let fits =
            |p: &Self, m: &Module| scope.accepts(m) && p.can_reuse(m) && p.has_values_for(m, names);
        let module = match made.first().filter(|m| self.same_modes(m) && fits(self, m)) {
            Some(m) => Rc::clone(m),
            None if made.len() >= MODULES => return Err(too_many(name)),
            None => {
                if !self.project.open(&key) {
                    return Err(format!("the role {name} depends on itself"));
                }
                let made = self.make_role(name, dir, entry, inh, node.line, (&made, &fits));
                self.project.close();
                made?
            }
        };
        self.knows_the_same(&module)?;
        self.keeps_around(&module, names, inh)?;
        self.take(&module);
        let earlier = self.changes.setters.clone();
        let ran = self.runs.clone();
        self.takes_changes(&module, crate::play::include_of(node).is_none());
        self.keeps_awaited(&module, inh, node.line)?;
        self.check_yaml_types(&module, node.line)?;
        self.check_inventory_types(&module)?;
        self.st
            .role_handlers
            .include(&module, Some(dir), node, inh, when)?;
        let runs = Self::always_runs(inh, when, each.is_some());
        if !module.steps && module.flushes {
            return Err(format!(
                "the role {name} has only flush_handlers: write meta: flush_handlers in its place"
            ));
        }
        if !module.steps && (module.outputs.is_empty() || !runs) {
            let text = match module.sets.is_empty() {
                true => format!("the role {name} has no tasks, so nothing invokes its module"),
                false => format!(
                    "the role {name} only sets variables, so nothing invokes its module, and nothing outside of it reads them"
                ),
            };
            self.note(node.line, text);
            self.keeps(&module, runs);
            self.publishes(&module, node, runs);
            return Ok(Vec::new());
        }
        if let Some(name) = module.vars.iter().find(|n| self.loses(n, &module, &before)) {
            return Err(format!(
                "the role {} has {name} in its vars, and a task before it sets {name}: in Ansible the value of the task wins. Give one of them another name",
                module.name
            ));
        }
        self.overrules(&module, &before)?;
        self.repeats(&module, &ran, each.is_some())?;
        // Of several handlers with one name, Ansible runs the last one of
        // the play, also for the tasks of another role.
        for (handler, text) in &module.handlers {
            let other = self
                .known_handlers
                .iter()
                .find(|(n, t)| n == handler && t != text);
            if other.is_some() && !handler.is_empty() {
                return Err(format!(
                    "the handler {handler:?} of the role {name} has another meaning elsewhere in the play, and Ansible runs only the last one with a name: give one of them another name"
                ));
            }
        }
        let looped = each.is_some();
        let step = self.invoke(&module, names, inh, node, title, when, each)?;
        self.publishes(&module, node, runs);
        self.note_last_call(&module, names, looped, node.line);
        if !module.handlers.is_empty() {
            self.known_handlers.extend(module.handlers.iter().cloned());
        }
        self.first_runs(std::iter::once(&key), &module, &earlier);
        let what = format!("the role {name}");
        self.has_run(&module, &what, &earlier, looped, node.line);
        Ok(vec![Item::Step(step)])
    }

    /// Notes the roles that ran in `module`, and those that ran again.
    fn has_run(
        &mut self,
        module: &Module,
        what: &str,
        earlier: &crate::plays::Setters,
        looped: bool,
        line: usize,
    ) {
        let again: Vec<String> = self
            .again(module, looped)
            .filter_map(|dir| Some(dir.file_name()?.to_string_lossy().into_owned()))
            .collect();
        if !again.is_empty() {
            self.note(
                line,
                format!(
                    "{what} runs {} again: Ansible runs a role once in a play with the same variables",
                    again.join(", ")
                ),
            );
        }
        self.first_runs(module.ran.iter().map(|r| &r.dir), module, earlier);
        for role in &module.ran {
            if !self.st.ran.contains(role) {
                self.st.ran.push(role.clone());
            }
        }
    }

    /// The roles inside `module` that ran before with the same variables, or
    /// that run for each item of a loop. Ansible does not run them again, and
    /// the module does.
    fn again<'m>(&'m self, module: &'m Module, looped: bool) -> impl Iterator<Item = &'m PathBuf> {
        let ran = module.ran.iter();
        let ran = ran.filter(move |r| looped || self.st.ran.contains(r));
        ran.map(|r| &r.dir)
            .filter(|dir| !duplicates(self.project, dir))
    }

    /// An error if such a role gives a variable its value back that a task of
    /// another file has replaced, or if the results of its tasks are read:
    /// they are those of the second run. `ran` has what was set around the
    /// first runs, without this module.
    fn repeats(
        &self,
        module: &Module,
        ran: &crate::plays::Runs,
        looped: bool,
    ) -> Result<(), Reason> {
        for dir in self.again(module, looped) {
            let inner = module.inner.get(dir).map(Rc::as_ref);
            let Some(role) = inner.or((module.key == *dir).then_some(module)) else {
                continue;
            };
            let mut names: Vec<_> = role.changes.setters.iter().collect();
            names.sort();
            // What was set before its first run did not replace its value.
            let other = |(name, files): &(&String, &BTreeSet<String>)| {
                let since = ran.get(dir).and_then(|around| around.since.get(*name));
                let inside = module.runs.get(dir);
                let inside = inside.and_then(|around| around.before.get(*name));
                // The next item comes after all tasks of the module.
                let item = module.changes.setters.get(*name).filter(|_| looped);
                let mut all = since.into_iter().chain(inside).chain(item).flatten();
                all.any(|file| !files.contains(file))
            };
            let replaced = names.into_iter().find(other).map(|(name, _)| name);
            let read = role.outputs.iter().find_map(|o| o.of_a_run());
            if let Some(name) = replaced.or(read) {
                return Err(format!(
                    "{} runs {} again, which sets {name} again: Ansible runs a role once in a play with the same variables, and {name} keeps its value there",
                    module.name, role.name
                ));
            }
        }
        Ok(())
    }

    /// Whether the module was converted for a caller that has the same
    /// variables as this one, where that decides what the module reads: a
    /// value or its own default, a value or a fact, a value of another type.
    /// `names` are given here.
    fn has_values_for(&self, module: &Module, names: &[String]) -> bool {
        let given = |name: &String| names.contains(name) || self.has_outside(name);
        let secret = |name: &String| {
            let bound = matches!(self.lookup(name), Some(Found::Bound(b)) if b.secret);
            bound || self.outer.wins.contains(name)
        };
        let typed = |take: &&Take| matches!(take.give, Give::Value | Give::Omitted);
        // A role inside asks for it, and this file has a default.
        let lent = |name: &String| {
            module.asked.iter().any(|(asked, _)| asked == name) && self.has_default_for(name)
        };
        !module.kept.iter().any(|name| self.wins(name) || lent(name))
            && !module.observed.iter().any(given)
            && module.sealed.iter().all(secret)
            && module.relied.iter().all(|name| self.always_has(name))
            && (module.asked.iter()).all(|(name, out)| self.cannot_give(name) == *out)
            && (module.takes.iter())
                .filter(|t| t.assumed || t.nullable)
                .all(|t| !self.has_default_for(&t.name))
            && module
                .takes
                .iter()
                .filter(typed)
                .all(|t| self.has_type_for(module, t))
    }

    /// Whether this file has `name` as a default. `forward args` leaves it out,
    /// and a module without the variable would take its own fallback.
    fn has_default_for(&self, name: &str) -> bool {
        let Some(Found::Bound(b)) = self.lookup(name) else {
            return false;
        };
        let mut takes = self.st.takes.iter();
        takes.any(|t| t.ident == b.ident && t.default.is_some() && !t.assumed && !t.private)
    }

    /// Whether `name` has a value here in every run.
    fn always_has(&self, name: &str) -> bool {
        match self.lookup(name) {
            Some(Found::Bound(b)) => {
                let absent = self.bound(&b).absent;
                !self.can_miss(&b.ident) && !matches!(absent, Absent::Undefined(_))
            }
            Some(Found::Value(_) | Found::Hidden(_)) => true,
            None => match self.outer.hints.get(name) {
                Some(hint) => !hint.nullable,
                None => self.outer.foreign.contains_key(name),
            },
        }
    }

    /// Whether `name` has a value in Ansible that this file cannot give.
    fn cannot_give(&self, name: &str) -> bool {
        self.clash.contains_key(name)
            || match self.lookup(name) {
                Some(Found::Hidden(_)) => true,
                Some(_) => false,
                None => {
                    !self.outer.hints.contains_key(name)
                        && (self.outer.foreign.contains_key(name) || self.under.contains_key(name))
                }
            }
    }

    /// Whether the value that this file has for a parameter can have its type.
    fn has_type_for(&self, module: &Module, take: &Take) -> bool {
        let ty = match self.lookup(&take.name) {
            Some(Found::Bound(b)) => b.ty,
            Some(Found::Value(v)) if let Some(ty) = plain_type(&v) => ty,
            Some(_) => return true,
            None => match self.outer.hints.get(&take.name) {
                Some(hint) => hint.ty.clone(),
                None => return true,
            },
        };
        // `"5"` is not `5` in a comparison, and a text holds both.
        // Another module has the same type, if the role has a default.
        let fixed = take.default.is_some() && !take.assumed;
        let value = match self.lookup(&take.name) {
            Some(Found::Value(v)) => Plain::of(&v),
            Some(Found::Bound(b)) => Plain::typed(&ty, "").map(|value| Plain {
                holds: b.given.holds,
                ..value
            }),
            _ => Plain::typed(&ty, ""),
        };
        let tests = !fixed && value.is_some_and(|value| module.tests(&take.name, value));
        let text = take.ty == Ty::Str && ty.is_scalar() && !tests;
        let map = matches!((&take.ty, &ty), (Ty::Map(_), Ty::Record(_)));
        text || map || fits(&take.ty, &ty)
    }

    /// Whether `name` has a value here or around this file.
    pub(crate) fn has_outside(&self, name: &str) -> bool {
        self.lookup(name).is_some()
            || self.outer.hints.contains_key(name)
            || self.outer.foreign.contains_key(name)
            || self.under.contains_key(name)
    }

    /// Whether `module` has a source file for each value that this call gives
    /// to a variable in the name of one. It was made for another call.
    fn has_files_of(&self, module: &Module) -> bool {
        module.chosen.iter().all(|chosen| {
            let name = &chosen.name;
            let texts = match self.lookup(name) {
                Some(Found::Value(v)) => {
                    // A computed argument has no literal text. Recheck it
                    // with the values of this call before choosing a module.
                    let Some(text) = v.literal_text() else {
                        return false;
                    };
                    vec![text.to_owned()]
                }
                Some(Found::Bound(b)) => b.known.map_or(b.given.texts, |text| vec![text]),
                Some(Found::Hidden(_)) | None => {
                    let hint = self.outer.hints.get(name);
                    hint.map(|h| h.given.texts.clone()).unwrap_or_default()
                }
            };
            let mut texts = texts.iter();
            // The module stops for a value without a file, if it gets there.
            texts.all(|text| text.contains('\0') || !chosen.lacks(text))
        })
    }

    /// Notes that a call takes `module`, which is the last one then.
    fn take(&mut self, module: &Rc<Module>) {
        self.project.take(module);
        let inner = module.inner.iter();
        let inner = inner.map(|(key, module)| (key.clone(), Rc::clone(module)));
        self.st.took.extend(inner);
        self.st.took.insert(module.key.clone(), Rc::clone(module));
    }

    /// The common case is a play that supplies one record of permissions
    /// and calls the role with many different paths. Only the record has
    /// to match. For a nested call, compare the complete context instead.
    fn same_modes(&self, module: &Module) -> bool {
        if module.caller_modes.is_empty() {
            return true;
        }
        if module.inner.values().any(|m| !m.caller_modes.is_empty()) {
            return false;
        }
        module.caller_modes.iter().all(|name| {
            let Some(Found::Bound(b)) = self.lookup(name) else {
                return false;
            };
            if b.secret || !b.given.all {
                return false;
            }
            let record = b.given.open();
            module
                .takes
                .iter()
                .any(|t| t.name == *name && t.given == record)
        })
    }

    /// A module made for a caller with the same inputs.
    fn older(
        &self,
        made: &[Rc<Module>],
        known: impl FnOnce() -> String,
        fits: Fits<'_, Self>,
    ) -> Option<Rc<Module>> {
        // The most recent module may have skipped the fast path.
        let skip = usize::from(made.first()?.caller_modes.is_empty());
        let older = made.get(skip..).filter(|older| !older.is_empty())?;
        let known = known();
        let module = older.iter().find(|m| m.known == known && fits(self, m))?;
        // A new module would have taken the ones inside it again.
        for inner in module.inner.values() {
            self.project.take(inner);
        }
        Some(Rc::clone(module))
    }

    /// What decides how a file of tasks with these `words` is converted: the
    /// caller also says how the variables are used.
    fn known_in(&self, outer: &Outer, words: &HashSet<String>) -> String {
        let root = |name: &str| {
            name.split(['.', '['])
                .next()
                .is_some_and(|n| words.contains(n))
        };
        let uses: BTreeMap<_, _> = self.uses.iter().filter(|(name, _)| root(name)).collect();
        format!("{} {uses:?}", outer.known(self.project))
    }

    fn make_role(
        &mut self,
        name: &str,
        dir: &Path,
        entry: Option<&Path>,
        inh: &Inherit,
        line: usize,
        (made, fits): (&[Rc<Module>], Fits<'_, Self>),
    ) -> Result<Rc<Module>, Reason> {
        let role = Role::load_from(self.project, name, dir, entry)
            .ok_or_else(|| format!("the directory {} holds no role", dir.display()))?;
        let book = self.outer.sources.book.as_deref();
        if let Some((_, reason)) = other_collections(&role, book) {
            return Err(reason);
        }
        if entry.is_some() && role.validates_arguments() {
            return Err("tasks_from with role argument validation is not converted".into());
        }
        let mut read = HashSet::new();
        words_of_role(&role, self, &mut read);
        let mut below = HashSet::new();
        let names = roles_of(self.project, &role).into_iter();
        let names: Vec<_> = names.map(|name| (name, dirs_of(dir))).collect();
        let lent = self.lent_below(names.clone());
        self.words_below(names, &mut below);
        let mut outer = self.known_to(&read, &below, inh, line);
        outer.previous = Rc::clone(&self.st.previous);
        outer.below = lent;
        if let Some(module) = self.older(made, || outer.known(self.project), fits) {
            return Ok(module);
        }
        let out = Path::new("roles").join(role_ident(name));
        let out = self.project.home(out, dir);
        Ok(module_of(self.project, &role, outer, &out))
    }

    /// An unconditional static import with a flush shares the caller's
    /// queue. Start its list with the same segment, including the scope
    /// from before the first notification. A guarded import, a dynamic
    /// include or a file with other options takes the ordinary task path.
    pub(crate) fn flush_import(
        &mut self,
        node: &Node,
        inh: &Inherit,
        out: &mut Vec<Item>,
        segment: &mut Option<crate::flush::Segment>,
    ) -> bool {
        if segment.is_none()
            || inh.handler
            || inh.hook
            || inh.conditional
            || !inh.when.is_empty()
            || inh.local
            || inh.hidden
            || inh.on_request()
        {
            return false;
        }
        let Some(entries) = node.entries() else {
            return false;
        };
        let mut file = None;
        let mut name = None;
        for (k, v) in entries {
            match k.text() {
                Some("name")
                    if name.is_none()
                        && v.text().is_some()
                        && Arg::of(v).literal_text().is_some() =>
                {
                    name = v.text()
                }
                Some(key)
                    if builtin_name(key) == "import_tasks"
                        && file.is_none()
                        && Arg::of(v).literal_text().is_some() =>
                {
                    file = v.text()
                }
                _ => return false,
            }
        }
        let Some(path) = file.and_then(|f| self.find_tasks(f.trim())) else {
            return false;
        };
        let Some((input, list)) = self.load_tasks(&path) else {
            return false;
        };
        if !list.items().is_some_and(|tasks| {
            tasks
                .iter()
                .any(|t| crate::flush::meta_of(t) == Some("flush_handlers"))
        }) {
            return false;
        }
        if !self.project.open(&key(&path)) {
            return false;
        }
        let about = name
            .map(str::to_owned)
            .unwrap_or_else(|| format!("The tasks of {}", input.path));
        out.push(Item::Comment(vec![about]));
        *out = self.reading(&input, |p| {
            let end = p.input.lines.len() + 1;
            p.tasks_after(std::mem::take(out), segment.take(), Some(&list), end, inh)
        });
        *segment = self.segment.take();
        self.project.close();
        true
    }

    /// The steps for `include_tasks` and `import_tasks`.
    #[allow(clippy::too_many_arguments, reason = "the parts of one step")]
    pub(crate) fn task_file(
        &mut self,
        file: &str,
        inh: &Inherit,
        node: &Node,
        title: Option<String>,
        when: &Typed,
        each: Option<String>,
    ) -> Result<Vec<Item>, Reason> {
        let path = self
            .find_tasks(file)
            .ok_or_else(|| format!("the file {file} is not next to {}", self.input.path))?;
        let Some((input, list)) = self.load_tasks(&path) else {
            return Err(format!("the file {file} cannot be read"));
        };
        if list.items().is_none() {
            if list.is_null() {
                return Ok(Vec::new());
            }
            return Err(format!("the file {file} is not a list of tasks"));
        }
        let key = key(&path);
        if !self.project.open(&key) {
            return Err(format!("the file {file} includes itself"));
        }
        let files = self.with_includes(&input, &list);
        let out = match self.kept_inside(&key, &files, inh, node) {
            // A module cannot do it: the tasks stand in this file.
            Some(reason) if each.is_some() => {
                Err(format!("a loop over {file} is not converted: {reason}"))
            }
            Some(_) => self.in_place(&input, &list, inh, node, title),
            None => self.tasks_module(&key, &files, inh, node, title, when, each),
        };
        self.project.close();
        out
    }

    /// An error if Ansible can take another file of tasks than this conversion,
    /// where a file of a role names it that does not stand directly in `tasks/`
    /// or `handlers/`. An include looks there first in the role, and an import
    /// in `tasks/` of the working directory, which often is that of the
    /// playbook, or in `handlers/` there. Measured with ansible-core 2.22.1.
    fn same_file(&mut self, name: &str, import: bool) -> Result<(), Reason> {
        let book = self.outer.sources.book.as_ref();
        let (Some(tasks), Some(book)) = (&self.tasks_dir, book) else {
            return Ok(());
        };
        let file = Path::new(&*self.input.path);
        let beside = file.parent().unwrap_or(Path::new(""));
        let (place, home) = (key(beside), key(&self.dir.join("handlers")));
        let handlers = place.starts_with(&home);
        // What the role itself runs has no such order.
        let main = file.file_stem().is_some_and(|stem| stem == "main")
            || self.entry.as_ref() == Some(&key(file));
        if (place == home || place == key(tasks)) && (main || !import) {
            return Ok(());
        }
        // Another playbook has other files beside it.
        self.scoped_source = true;
        let part = if handlers { "handlers" } else { "tasks" };
        let (listed, own) = (book.join(part).join(name), book.join(name));
        let beside = beside.join(name);
        let places = match import {
            true => vec![listed, beside, own, self.dir.join(part).join(name)],
            false => vec![
                self.dir.join(part).join(name),
                tasks.join(name),
                listed,
                self.dir.join(name),
                own,
                beside,
            ],
        };
        let found = self.find_tasks(name).map(|path| key(&path));
        match places.into_iter().find(|path| disk::is_file(path)) {
            Some(first) if found != Some(key(&first)) => Err(format!(
                "Ansible can take {} for {name} here, depending on the directory in which it is started, and not the file beside this one or in the role: give one of them another name",
                first.display()
            )),
            _ => Ok(()),
        }
    }

    /// Whether a task only checks conditions: it is an `assert`, or imports a
    /// file with nothing else.
    pub(crate) fn only_asserts(&self, node: &Node) -> bool {
        let module = |node: &Node, name: &str| {
            node.entries()?
                .iter()
                .find_map(|(k, v)| (builtin_name(k.text()?) == name).then(|| v.clone()))
        };
        if module(node, "assert").is_some() {
            return true;
        }
        let Some(import) = module(node, "import_tasks") else {
            return false;
        };
        import
            .text()
            .or(import.get("file").and_then(Node::text))
            .and_then(|name| self.find_tasks(name.trim()))
            .and_then(|path| self.load_tasks(&path))
            .is_some_and(|(_, list)| {
                let tasks = list.items().unwrap_or_default();
                !tasks.is_empty() && tasks.iter().all(|t| module(t, "assert").is_some())
            })
    }

    /// A file of tasks and the files that it includes.
    pub(crate) fn with_includes(&mut self, input: &Input, list: &Node) -> Vec<(Input, Node)> {
        let mut out = vec![(input.clone(), list.clone())];
        let mut seen = HashSet::from([key(Path::new(&*input.path))]);
        let mut at = 0;
        while at < out.len() {
            let (input, node) = out[at].clone();
            at += 1;
            for name in includes(&node) {
                let Some(path) = self.reading(&input, |p| p.find_tasks(&name)) else {
                    continue;
                };
                if !seen.insert(key(&path)) {
                    continue;
                }
                out.extend(self.load_tasks(&path));
            }
        }
        out
    }

    /// A file of tasks. Its includes look for files where `find_tasks` does.
    pub(crate) fn load_tasks(&self, path: &Path) -> Option<(Input, Node)> {
        let mut dirs: Vec<PathBuf> = self.tasks_dir.iter().cloned().collect();
        dirs.push(self.dir.clone());
        self.project.load_tasks(path, &dirs)
    }

    /// The file of tasks `name`: next to the file that includes it, among the
    /// tasks of the role, or next to the playbook.
    pub(crate) fn find_tasks(&self, name: &str) -> Option<PathBuf> {
        let rel = Path::new(name);
        if rel.is_absolute() {
            return None;
        }
        let here = Path::new(&*self.input.path).parent().map(Path::to_path_buf);
        here.into_iter()
            .chain(self.tasks_dir.clone())
            .chain([self.dir.clone()])
            .map(|d| d.join(rel))
            .find(|p| disk::is_file(p))
    }

    /// The directories where the tasks of this file find templates and other
    /// files: first the role, or first the directory of the file.
    pub(crate) fn search(&self) -> Vec<PathBuf> {
        let here = Path::new(&*self.input.path).parent().map(Path::to_path_buf);
        let mut out: Vec<PathBuf> = here.into_iter().collect();
        if self.tasks_dir.is_some() {
            out.insert(0, self.dir.clone());
        } else {
            out.push(self.dir.clone());
        }
        out.dedup();
        out
    }

    /// Why the tasks of a file have to stand in this one: a module keeps its
    /// names and does not see the handlers and the results of its caller.
    fn kept_inside(
        &mut self,
        key: &Path,
        files: &[(Input, Node)],
        inh: &Inherit,
        node: &Node,
    ) -> Option<Reason> {
        let any = |key: &str, test: &dyn Fn(&Node) -> bool| {
            files.iter().any(|(_, list)| has(list, key, test))
        };
        if any("notify", &|_| true) {
            return Some("a task notifies a handler, which a module does not see".into());
        }
        if ["meta", "ansible.builtin.meta", "ansible.legacy.meta"]
            .iter()
            .any(|key| any(key, &crate::flush::flushes))
        {
            return Some("a task runs the handlers, which a module does not see".into());
        }
        if !inh.env.is_empty() || inh.ignore_errors.is_some() {
            return Some("its tasks take the environment or ignore_errors of the include".into());
        }
        let run = inh.elevation.within(&self.outer.run);
        if run.on == Some(true) && leaves_become(files) {
            return Some("a task has become: false".into());
        }
        if run.is_another_than_root() && any("become_user", &|_| true) {
            return Some("a task has become_user, and the file runs as another user".into());
        }
        let done = self.project.module(key);
        if done.is_some_and(|m| m.misplaced(&run).is_some()) {
            return Some("its module was converted for another user".into());
        }
        let never = |tags: &Node| {
            crate::play::tags_of(tags)
                .iter()
                .any(|t| t.as_deref() == Ok("never"))
        };
        if !inh.handler {
            // The tasks get the tags of the include in their own lists.
            if (inh.hook || !inh.tags.is_empty()) && any("tags", &never) {
                return Some("a task has the tag never, and its other tags open it too".into());
            }
            if (inh.hook || inh.on_request()) && any("tags", &|_| true) {
                return Some("a task has a tag of its own, which opens the include".into());
            }
        }
        let mut sets = Vec::new();
        let mut words = HashSet::new();
        for (input, list) in files {
            words.extend(self.reading(input, |p| {
                p.sets(list, &mut sets);
                p.file_words(list)
            }));
        }
        let others = |name: &String| {
            inh.reads.contains(name)
                || self.words.iter().any(|(path, words)| {
                    words.contains(name) && files.iter().all(|(input, _)| *path != *input.path)
                })
        };
        if let Some(name) = sets.iter().find(|n| others(n)) {
            return Some(format!("it sets {name}, which other tasks read"));
        }
        // A name that the file sets and nothing else knows is its own.
        words.retain(|n| !sets.contains(n) || self.lookup(n).is_some());
        let outer = self.known_to(&words, &HashSet::new(), inh, node.line);
        let mut foreign: Vec<(String, Reason)> = outer.foreign.into_iter().collect();
        foreign.sort();
        foreign.into_iter().next().map(|(_, reason)| reason)
    }

    /// The tasks of a file as steps of this one.
    fn in_place(
        &mut self,
        input: &Input,
        list: &Node,
        inh: &Inherit,
        node: &Node,
        title: Option<String>,
    ) -> Result<Vec<Item>, Reason> {
        let mut sets = Vec::new();
        self.reading(input, |p| p.sets(list, &mut sets));
        self.settled(&own_names(node), &sets, &input.path)?;
        self.keeps_given(sets.iter(), &input.path)?;
        let mut placed = self.placed.clone();
        if crate::play::evaluated_once(node) {
            placed.extend(own_names(node));
            placed.extend(loop_name(node));
        }
        let mut inner = inh.clone();
        if let Some(w) = node.get("when") {
            // The caller read the condition too, so what it tells is known
            // by now, and the condition would leave it out.
            self.st.known.clone_from(&inh.known);
            let c = self.cond(&Arg::of(w), node.line)?;
            inner.known.extend_from_slice(&c.yes);
            inner.when.push(c);
            inner.conditional = true;
        }
        let name = node.get("name").and_then(Node::text);
        let about = match (title, name) {
            (Some(_), Some(name)) => name.to_owned(),
            _ => format!("The tasks of {}", input.path),
        };
        let mut out = vec![Item::Comment(vec![about])];
        let outer = std::mem::replace(&mut self.placed, placed);
        // A tag inside can also occur earlier in the calling file.
        let earlier = std::mem::take(&mut self.st.step_tags);
        out.extend(self.reading(input, |p| {
            let end = p.input.lines.len() + 1;
            p.tasks(Some(list), end, &inner)
        }));
        self.placed = outer;
        let selection = check_include_tags(node, inh, &self.st.step_tags);
        self.st.step_tags.extend(earlier);
        selection?;
        Ok(out)
    }

    /// The invocation of the module of a file of tasks.
    #[allow(clippy::too_many_arguments, reason = "the parts of one step")]
    fn tasks_module(
        &mut self,
        key: &Path,
        files: &[(Input, Node)],
        inh: &Inherit,
        node: &Node,
        title: Option<String>,
        when: &Typed,
        each: Option<String>,
    ) -> Result<Vec<Item>, Reason> {
        let made = self.project.modules(key, false);
        // The file finds its sources in the directory of the role or of the
        // playbook that includes it.
        let fits = |p: &Self, m: &Module| {
            m.dir == crate::roles::key(&p.dir)
                && p.outer.sources.accepts(m)
                && p.can_reuse(m)
                && p.has_values_for(m, &own_names(node))
        };
        let module = match made.first().filter(|m| self.same_modes(m) && fits(self, m)) {
            Some(m) => Rc::clone(m),
            None if made.len() >= MODULES => return Err(too_many(&files[0].0.path)),
            None => {
                let mut words = HashSet::new();
                let mut names = Vec::new();
                for (input, list) in files {
                    words.extend(self.reading(input, |p| p.file_words(list)));
                    let roles = run_roles(list).into_iter();
                    names.extend(roles.map(|name| (name, self.role_dirs.clone())));
                }
                let mut below = HashSet::new();
                self.words_below(names, &mut below);
                let outer = self.known_to(&words, &below, inh, node.line);
                let known = self.known_in(&outer, &words);
                match self.older(&made, || known.clone(), &fits) {
                    Some(module) => module,
                    None => self.make_tasks(key, files, outer, known),
                }
            }
        };
        self.knows_the_same(&module)?;
        // The vars of an import are as weak as those of a block.
        let given = match crate::play::evaluated_once(node) {
            true => own_names(node),
            false => Vec::new(),
        };
        self.keeps_around(&module, &given, inh)?;
        self.take(&module);
        let before = self.set_before();
        let earlier = self.changes.setters.clone();
        let ran = self.runs.clone();
        self.takes_changes(&module, false);
        self.keeps_awaited(&module, inh, node.line)?;
        self.check_yaml_types(&module, node.line)?;
        self.check_inventory_types(&module)?;
        self.st
            .role_handlers
            .include(&module, None, node, inh, when)?;
        self.overrules(&module, &before)?;
        self.repeats(&module, &ran, each.is_some())?;
        let runs = Self::always_runs(inh, when, each.is_some());
        if !module.steps && (module.outputs.is_empty() || !runs) {
            self.keeps(&module, runs);
            self.publishes(&module, node, runs);
            return Ok(Vec::new());
        }
        let looped = each.is_some();
        let step = self.invoke(&module, &own_names(node), inh, node, title, when, each)?;
        self.publishes(&module, node, runs);
        self.note_last_call(&module, &own_names(node), looped, node.line);
        self.has_run(&module, &module.name, &earlier, looped, node.line);
        Ok(vec![Item::Step(step)])
    }

    fn make_tasks(
        &mut self,
        key: &Path,
        files: &[(Input, Node)],
        outer: Outer,
        known: String,
    ) -> Rc<Module> {
        let (input, list) = &files[0];
        let stem = Path::new(&*input.path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "tasks".into());
        let path = self.project.source(&self.out, &ident(&stem));
        let mut p = Play::new(self.project, input.clone(), &self.dir, &self.out);
        p.known = known;
        p.withheld = outer.foreign.keys().cloned().collect();
        p.outer = outer;
        p.st.gathering = crate::play::FactSource::FromCaller;
        p.uses.clone_from(&self.uses);
        p.words.clone_from(&self.words);
        p.counts.clone_from(&self.counts);
        p.tasks_dir.clone_from(&self.tasks_dir);
        p.role_dirs.clone_from(&self.role_dirs);
        p.role.clone_from(&self.role);
        let mut file = File {
            doc: vec![
                format!("The tasks of {stem}"),
                String::new(),
                format!("Converted from {}.", input.path),
            ],
            ..File::default()
        };
        let end = input.lines.len() + 1;
        let steps = p.tasks(Some(list), end, &Inherit::default());
        p.finish(&mut file, steps, 0, Vec::new(), false);
        let mut sets = Vec::new();
        for (input, list) in files {
            p.reading(input, |p| p.sets(list, &mut sets));
        }
        let names = (stem, key.to_owned());
        let done = close(p, file, path, names, (sets, Vec::new()), None);
        self.project
            .shared
            .borrow_mut()
            .modules
            .entry(key.to_owned())
            .or_default()
            .push(Rc::clone(&done));
        done
    }

    /// Hides the variables that a module sets, itself or in the modules that it
    /// invokes: no value of this file is that of the module. `runs` says that
    /// the module can publish them here.
    fn keeps(&mut self, module: &Module, runs: bool) {
        self.results.extend(module.results.iter().cloned());
        let facts = &module.changes.facts;
        let names: BTreeSet<&String> = module
            .sets
            .iter()
            .chain(&facts.set)
            .chain(&facts.included)
            .collect();
        for name in names {
            let reason = format!(
                "{name} is set inside the module {}, which keeps its names",
                module.name
            );
            if runs {
                let result = module.results.contains(name);
                self.project.offers(&reason, &module.path, name, result);
            }
            self.st.hidden.insert(name.clone(), reason);
        }
    }

    /// Notes what the tasks of a module change.
    /// Takes over what the tasks of `module` change. `needed` says that this
    /// role depends on it.
    fn takes_changes(&mut self, module: &Module, needed: bool) {
        self.scoped_source |= module.sources.is_some();
        self.by_caller |= module.by_caller;
        self.caller_modes
            .extend(module.caller_modes.iter().cloned());
        for find in &module.finds {
            self.finds_role(find.clone());
        }
        self.project.sets(&module.changes.facts);
        let within = self.changes.within.clone();
        self.changes.add(&module.changes);
        if module.role {
            self.changes.within = within;
        }
        // The parameters of this role also win over those of a dependency in
        // a role that a task of it calls.
        if !needed {
            let params = module.changes.params.iter().cloned();
            self.changes.within.extend(params);
        }
        self.sets_since(&module.changes.setters);
        self.nested.extend(module.sets_anyway().cloned());
        // A variable that the call gives has its value from there.
        let through = |p: &Self, names: &HashSet<String>| -> Vec<String> {
            let names = names.iter().filter(|name| p.passes_through(name));
            names.cloned().collect()
        };
        self.compared.extend(through(self, &module.compared));
        self.weighed.extend(through(self, &module.weighed));
        self.nonzero.extend(through(self, &module.nonzero));
        let inner = module.inner_values.iter().chain(module.exports.keys());
        self.inner_values.extend(inner.cloned());
        self.asked
            .extend(module.asked.iter().map(|(name, _)| name.clone()));
    }

    /// An error if the module sets what a handler reads that still waits.
    fn keeps_awaited(&mut self, module: &Module, inh: &Inherit, line: usize) -> Result<(), Reason> {
        if inh.handler {
            return Ok(());
        }
        let facts = &module.changes.facts;
        let setters = &module.changes.setters;
        self.not_awaited(facts.set.iter().chain(&facts.included), setters)?;
        let mut waiting = self.st.notified.iter().flat_map(Waiting::late);
        let found = waiting.find_map(|late| {
            let name = late.names.iter().find(|n| facts.set.contains(*n))?;
            Some((late.role.clone(), name.clone()))
        });
        if let Some((role, name)) = found {
            self.note(
                line,
                format!(
                    "a handler of {role} reads {name}, which each call of {role} sets: the handler has the value of the last call that notified it, and in Ansible that of the last call"
                ),
            );
        }
        Ok(())
    }

    /// An error if one of the names `sets` is a variable of an include whose
    /// tasks stand here: the variable of the include wins in Ansible.
    fn keeps_given<'n>(
        &self,
        mut sets: impl Iterator<Item = &'n String>,
        what: &str,
    ) -> Result<(), Reason> {
        match sets.find(|name| self.placed.contains(name)) {
            Some(name) => Err(format!(
                "{name} is given to the tasks of this file and also set in {what}: give one of them another name"
            )),
            None => Ok(()),
        }
    }

    /// The changes of this file, for its module. `vars` are the names in the
    /// `vars` of the role.
    fn changed(&mut self, vars: &[String]) -> crate::plays::Changes {
        let mut changes = std::mem::take(&mut self.changes);
        for words in changes.inside.values_mut() {
            let all = self.reached(words.drain().collect());
            words.extend(all);
        }
        changes.vars.extend(vars.iter().cloned());
        changes
    }

    /// An error if the tasks of the module read a default that this file has,
    /// and a role in the module has another one. In Ansible each gets its own,
    /// and the module has one parameter for both. `names` are given to it.
    fn has_one_value(&mut self, module: &Module, names: &[String]) -> Result<(), Reason> {
        for take in module.takes.iter().filter(|t| !names.contains(&t.name)) {
            let name = &take.name;
            // A default of the role itself, and not of one in it.
            let of_role = take.default.is_some() && !take.assumed && !take.inherited;
            let own = module.role && of_role;
            let direct = !own && module.direct.contains(name);
            let mut defaults = module.shadowed.get(name).cloned().unwrap_or_default();
            if own && let Some(default) = &take.default {
                // The same text can read another value in each role.
                defaults = BTreeSet::from([match take.constant {
                    true => default.clone(),
                    false => format!("{}: {default}", module.path.display()),
                }]);
            }
            // A read with a default of its own cannot tell the default that the
            // caller has from no value, so an equal one is no help.
            let guarded = !own && module.guarded.contains(name);
            if (guarded || direct)
                && !defaults.is_empty()
                && let Some(Found::Bound(b)) = self.lookup(name)
                && !b.fact
                // A value of group_vars or host_vars wins over every default.
                && !self.st.local.contains(&b.ident)
                && (!guarded && take.inherited || !self.can_miss(&b.ident))
                && self.st.takes.iter().any(|t| {
                    // Equal defaults are one value.
                    let other =
                        |default| guarded || !t.constant || defaults.iter().any(|d| d != default);
                    t.ident == b.ident && t.default.as_ref().is_some_and(other)
                })
            {
                return Err(format!(
                    "the tasks of {} read {name}, and a role in it has a default for it: in Ansible the tasks get the value from here, and the role its own. Give one of the variables {name} another name",
                    module.name
                ));
            }
            if direct {
                self.direct.insert(name.clone());
            }
            if guarded {
                self.guarded.insert(name.clone());
            }
            if !defaults.is_empty() {
                let all = self.shadowed.entry(name.clone()).or_default();
                all.extend(defaults);
            }
        }
        Ok(())
    }

    /// Whether a role that `module` is has a default for `name`, and not the
    /// one that this file has.
    fn has_other_default(&self, module: &Module, name: &str) -> bool {
        if !module.role || !precedence::has_default(&module.exports, name) {
            return false;
        }
        let Some(Found::Bound(b)) = self.lookup(name) else {
            return true;
        };
        let here = self.st.takes.iter().find(|t| t.ident == b.ident);
        let here = here.and_then(|t| t.default.as_ref());
        let mut takes = module.takes.iter();
        !takes.any(|t| t.name == name && t.constant && t.default.as_ref() == here)
    }

    /// An error if a default of another role that this file gives to `module`
    /// reads a variable with another value there. Ansible evaluates a default
    /// where a task uses it.
    fn same_default(&self, module: &Module, take: &Take) -> Result<(), Reason> {
        let Some(Found::Bound(b)) = self.lookup(&take.name).filter(|_| module.role) else {
            return Ok(());
        };
        let own = self.st.takes.iter().find(|t| t.ident == b.ident);
        let here = || {
            let of_role = self.has_default_for(&take.name) || self.role_vars.contains(&take.name);
            self.role_reads.get(&take.name).filter(|_| of_role)
        };
        let origin = own.and_then(|own| own.origin.as_ref()).map(|o| &o.reads);
        let Some(reads) = origin.or_else(here) else {
            return Ok(());
        };
        if b.fact || module.exports.contains_key(&take.name) {
            return Ok(());
        }
        let other = |(name, shape): &&(String, Option<String>)| {
            let given = self.st.vars.iter().any(|(given, _)| given == name);
            let inner = precedence::differs(&module.exports, name, shape.as_deref())
                || module.shadowed.contains_key(name);
            let inner = inner || module.inner_values.contains(name);
            let set = module.changes.reach(name, &take.name);
            names_role(name) || given || set || inner && !self.wins(name)
        };
        match reads.iter().find(other) {
            Some((name, _)) => Err(format!(
                "the value of {} in its role reads {name}, which has another value in {}: Ansible evaluates it there. Give {} a value in the vars of the play",
                take.name, module.name, take.name
            )),
            None => Ok(()),
        }
    }

    /// An error if the default of a role that the play has for `b` reads a
    /// variable with another value at this place.
    pub(crate) fn same_here(&self, name: &str, b: &crate::play::Binding) -> Result<(), Reason> {
        let own = self.st.takes.iter().find(|t| t.ident == b.ident);
        let Some(origin) = own.and_then(|own| own.origin.as_ref()).filter(|_| !b.fact) else {
            return Ok(());
        };
        let other = |(name, _): &&(String, Option<String>)| {
            let fact = matches!(self.lookup(name), Some(Found::Bound(b)) if b.fact);
            let set = self.changes.facts.set.contains(name);
            let item = self.st.item.as_ref().is_some_and(|(item, _)| item == name);
            // The loop of a template does not reach the default.
            fact && !self.has_local(name)
                || set
                || item
                || self.st.vars.iter().any(|(given, _)| given == name)
        };
        match origin.reads.iter().find(other) {
            Some((read, _)) => Err(format!(
                "the default of {name} reads {read}, which has another value here: Ansible evaluates the default where a task uses it. Give {name} a value in the vars of the play"
            )),
            None => Ok(()),
        }
    }

    /// An error if a value that this file gives to `module` reads a variable
    /// with another value inside of it.
    fn stays(&self, module: &Module) -> Result<(), Reason> {
        for take in &module.takes {
            let given = matches!(take.give, Give::Value | Give::Omitted)
                && matches!(
                    self.lookup(&take.name),
                    Some(Found::Value(_) | Found::Bound(_))
                );
            if !given {
                continue;
            }
            self.same_default(module, take)?;
            let read = self.reached(vec![take.name.clone()]);
            let mut read = read.iter().filter(|n| **n != take.name);
            let named = |n: &String| {
                let of_role = self.role_reads.get(n).into_iter().flatten();
                names_role(n) || of_role.into_iter().any(|(n, _)| names_role(n))
            };
            if module.role && read.clone().any(named) {
                return Err(format!(
                    "the value of {} reads the name of the role, which Ansible takes from {} there: write the name",
                    take.name, module.name
                ));
            }
            // Ansible reads the default of the role there, and not the one of
            // this file or of the expression.
            let none = |n: &String| match self.lookup(n) {
                None => true,
                Some(Found::Bound(b)) => self.can_miss(&b.ident),
                Some(_) => false,
            };
            let other = |n: &&String| {
                let inner = module.shadowed.contains_key(*n) && none(n);
                !self.wins(n) && (inner || self.has_other_default(module, n))
            };
            if let Some(name) = read.clone().find(other) {
                return Err(format!(
                    "the value of {} reads {name}, which is a default of a role in {}: Ansible takes this one there. Give {name} a value in the vars of the play",
                    take.name, module.name
                ));
            }
            if let Some(name) = read.find(|n| module.changes.reach(n, &take.name)) {
                return Err(format!(
                    "the value of {} reads {name}, which has another value inside {}: Ansible evaluates it again for every task. Give one of the variables {name} another name",
                    take.name, module.name
                ));
            }
        }
        Ok(())
    }

    /// The step that invokes a module, with the arguments that this file has.
    #[allow(clippy::too_many_arguments, reason = "the parts of one step")]
    fn invoke(
        &mut self,
        module: &Module,
        names: &[String],
        inh: &Inherit,
        node: &Node,
        title: Option<String>,
        when: &Typed,
        each: Option<String>,
    ) -> Result<Step, Reason> {
        let line = node.line;
        if let Some(reason) = module.misplaced(&inh.elevation.within(&self.outer.run)) {
            return Err(reason);
        }
        for call in module.calls.iter().filter(|c| c.reported.is_none()) {
            if let Some(action) = &call.copied {
                // A cached module may be invoked in a different play. Check
                // the declaration and the queue again at each invocation.
                if !module.flushes
                    || module.gives
                    || drained(&self.outer.listeners, &self.st.previous, &call.name).as_ref()
                        != Some(action)
                {
                    return Err(format!(
                        "the handler {:?} needs separate flushes in adjacent roles",
                        call.name
                    ));
                }
            } else if let Some(reason) =
                lost(&self.outer.listeners, call.role.as_deref(), &call.name)
            {
                let what = format!("a task of {}: {reason}", module.name);
                // The failure stands in this module now, and holds only for
                // a play with these handlers.
                self.calls.push(Call {
                    reported: Some(reason),
                    ..call.clone()
                });
                return Err(what);
            }
        }
        for (name, included) in &module.early {
            let stale = module.stale.contains(name) || self.stale.contains(name);
            self.read_before(name, *included);
            if !stale {
                self.stale.remove(name);
            }
            self.read_late(name.clone());
        }
        self.settled(names, &module.replaces, &module.name)?;
        self.keeps_given(module.sets_anyway(), &module.name)?;
        self.keeps_strong(module, names, node)?;
        // A module inside it sets the name, and the given value wins there.
        // So does the name of a loop, also over the tasks of the module.
        let item = each.as_ref().and_then(|_| loop_name(node));
        if each.is_some() {
            module.starts_anew()?;
        }
        let mut inner = module.nested.iter().filter(|name| names.contains(name));
        let mut all = module
            .sets_anyway()
            .filter(|name| Some(*name) == item.as_ref());
        if let Some(name) = inner.next().or_else(|| all.next()) {
            return Err(format!(
                "{name} is given to {} and also set by a task inside it: give one of them another name",
                module.name
            ));
        }
        if let Some(name) = module
            .fixed
            .iter()
            .find(|n| self.lookup(n).is_some() || self.outer.hints.contains_key(*n))
        {
            return Err(format!(
                "{name} has a value here, and the module {} computes it from a secret: declare a secret for it in the module and give it",
                module.name
            ));
        }
        // The module was converted for a caller without a value for them.
        let given = |name: &&String| names.contains(name) || self.has_outside(name);
        if let Some(name) = module.observed.iter().find(given) {
            return Err(format!(
                "{name} has a value here, and the module {} was converted without one: give the variable another name",
                module.name
            ));
        }
        self.observed.extend(module.observed.iter().cloned());
        if let Some(name) = module.kept.iter().find(|n| self.wins(n)) {
            return Err(format!(
                "{name} has a value here, and a role inside the module {} was converted without one: declare a parameter for it in the module and give it to that role",
                module.name
            ));
        }
        for name in &module.kept {
            if !self.kept.contains(name) {
                self.kept.push(name.clone());
            }
        }
        self.module_tags(module, inh, node)?;
        if let Some(name) = inh.reads.iter().find(|n| module.changes.has(n)) {
            return Err(format!(
                "{} sets {name}, which the condition of the step reads: Ansible evaluates the condition again for every task",
                module.name
            ));
        }
        self.stays(module)?;
        self.has_one_value(module, names)?;
        // The module has these values of the names, and nothing around it.
        let read: HashSet<String> = module.takes.iter().map(|t| t.name.clone()).collect();
        for name in names.iter().chain(&item) {
            self.changes.hides(name, &read);
        }
        let alias = self.module_alias(module);
        let free = |take: &Take| {
            !self.st.used.contains(&take.ident)
                && !self.st.loops.contains(&take.ident)
                && match take.give {
                    Give::Nothing => true,
                    Give::Secret | Give::Manager | Give::KernelRelease | Give::SystemId(..) => {
                        false
                    }
                    Give::Host => self.st.host.is_none(),
                    Give::Value | Give::Omitted => self.lookup(&take.name).is_none(),
                }
        };
        let embed = module.role && !module.takes.is_empty() && module.takes.iter().all(free);
        if embed {
            self.embed(&alias, module, line);
        }
        // The defaults of an included role are its own. A read here gets only
        // a value from outside, like that of a filter. Those of an imported
        // role belong to the whole play.
        let own = module.takes.iter().filter(|take| {
            let default = take.default.is_some() && !take.assumed;
            module.role
                && default
                && self
                    .st
                    .takes
                    .iter()
                    .any(|t| t.ident == take.ident && t.inherited)
        });
        let own: Vec<String> = own.map(|take| take.ident.clone()).collect();
        let exposed = exposes(node) || !crate::play::evaluated_once(node) && !hides(node);
        for take in self.st.takes.iter_mut() {
            if !own.contains(&take.ident) {
                continue;
            }
            // The default of a role inside this one stays private.
            let inner = module
                .takes
                .iter()
                .any(|t| t.ident == take.ident && t.private);
            if exposed && !inner {
                take.private = false;
                self.st.assumed.remove(&take.ident);
            } else if embed {
                take.private = true;
                self.st.assumed.insert(take.ident.clone());
            }
        }
        let mut given = Vec::new();
        let mut using = Vec::new();
        // The parameters that `forward` can take from this file.
        let mut forward = embed;
        let mut rest = Vec::new();
        for take in module.takes.iter().filter(|_| !embed) {
            match take.give {
                Give::Nothing if let Some(default) = &take.default => {
                    // `forward` must not bring the value of the caller.
                    if self.lookup(&take.name).is_some() {
                        given.push((take.ident.clone(), default.clone()));
                    }
                }
                Give::Nothing => {
                    if self.lookup(&take.name).is_some() {
                        return Err(format!(
                            "the value of {} in the vars of the role {} is not converted",
                            take.name, module.name
                        ));
                    }
                    rest.push(take);
                }
                Give::Manager => {
                    let value = self.package_manager(line)?;
                    given.push((take.ident.clone(), value.code));
                }
                Give::KernelRelease => {
                    let value = self.kernel_release()?;
                    given.push((take.ident.clone(), value.code));
                }
                Give::SystemId(field) => {
                    given.push((take.ident.clone(), self.system_id(field)?));
                }
                Give::Host => {
                    let host = self.host(line);
                    given.push((take.ident.clone(), host));
                }
                Give::Secret => {
                    let b = match self.lookup(&take.name) {
                        Some(Found::Bound(b)) if b.secret => b,
                        None if module.sealed.contains(&take.name)
                            && !self.outer.wins.contains(&take.name) =>
                        {
                            return Err(format!(
                                "{} is a secret for the role {} in another place, and here Ansible takes the default of the role: give it a value here too",
                                take.name, module.name
                            ));
                        }
                        None => {
                            if module.sealed.contains(&take.name) {
                                self.sealed.push(take.name.clone());
                            }
                            self.secret(&take.name, line)
                        }
                        _ => {
                            return Err(format!(
                                "the module {} takes {} as a secret, and the value here is none",
                                module.name, take.name
                            ));
                        }
                    };
                    using.push(Prop::expr(&take.ident, b.ident));
                }
                Give::Value | Give::Omitted => {
                    match self.lookup(&take.name) {
                        Some(Found::Hidden(reason)) => {
                            self.project.wants(&reason);
                            return Err(reason);
                        }
                        Some(Found::Value(v)) => {
                            self.typed = true;
                            // Keep records intact when the role reads fields of each map
                            // value. Only a flat mapping can turn scalar values into text.
                            let records =
                                matches!(&take.ty, Ty::Map(t) if matches!(**t, Ty::Record(_)));
                            let texts = std::mem::replace(&mut self.texts, !records);
                            let t = self.arg(&v, Some(&take.ty), line);
                            self.texts = texts;
                            self.typed = false;
                            let code = self.fitting(module, take, t?)?;
                            given.push((take.ident.clone(), code));
                        }
                        Some(Found::Bound(b)) => {
                            let t = self.bound(&b);
                            // `forward args` leaves out a default of this file,
                            // and the module would take its own fallback.
                            if (take.assumed || take.nullable) && self.has_default_for(&take.name) {
                                let code = self.fitting(module, take, t)?;
                                given.push((take.ident.clone(), code));
                                continue;
                            }
                            // The module has an answer of its own for a value that
                            // the caller of this file does not give.
                            let optional = take.nullable
                                || take.default.is_some()
                                || take.give == Give::Omitted;
                            let mut takes = self.st.takes.iter();
                            let own = takes.any(|t| t.ident == b.ident && t.default.is_some());
                            // A value of group_vars or host_vars is no default.
                            let local = self.st.local.contains(&b.ident);
                            // `forward args` does the same for a role.
                            let inherited =
                                take.inherited && !module.role && !b.fact && own && !local;
                            if (inherited || self.can_miss(&b.ident)) && optional {
                                if !fits(&take.ty, &b.ty) {
                                    return Err(format!(
                                        "{} has another type in the module {}",
                                        take.name, module.name
                                    ));
                                }
                                let code = format!("args.{}", b.ident);
                                given.push((take.ident.clone(), code));
                                continue;
                            }
                            if self.st.omitted.contains(&b.ident) {
                                return Err(format!(
                                    "{} can be undefined there, and the module {} needs it",
                                    take.name, module.name
                                ));
                            }
                            // A parameter of this file with the same type.
                            let own = self.st.takes.iter().find(|t| t.ident == b.ident);
                            // `forward args` would leave out its default.
                            let local = module.role && local;
                            let fits = own.filter(|_| !local).is_some_and(|o| {
                                o.ident == take.ident
                                    && o.ty == take.ty
                                    && !b.fact
                                    && (take.nullable || t.absent == Absent::Never && !o.nullable)
                                    && (!module.role
                                        || take.default.is_some()
                                        || o.default.is_none())
                            });
                            if fits {
                                forward = true;
                            } else if let Some(o) = own
                                && module.role
                                && !local
                                && o.default.is_some()
                                && take.default.is_some()
                                && o.default != take.default
                            {
                                return Err(format!(
                                    "{} has a default here and another one in the role {}, with different types: Ansible takes that of the role",
                                    take.name, module.name
                                ));
                            } else {
                                let code = self.fitting(module, take, t)?;
                                given.push((take.ident.clone(), code));
                            }
                        }
                        None => rest.push(take),
                    }
                }
            }
        }
        let mut kept = Vec::new();
        let mut left = Vec::new();
        let (mut computed, mut typed) = (Vec::new(), Vec::new());
        for take in rest {
            if let Some(default) = take.default.as_ref().filter(|_| module.role) {
                let inventory = self.project.in_inventory(&take.name);
                if !inventory && !self.outer.wins.contains(&take.name) {
                    kept.push(take.name.as_str());
                    if take.constant || stands_alone(default) {
                        let key = match PROPERTIES.contains(&take.ident.as_str()) {
                            true => format!("args.{}", take.ident),
                            false => take.ident.clone(),
                        };
                        left.push((take.ident.clone(), key, default.clone()));
                        typed.push((take.name.clone(), take.ty.clone()));
                    } else {
                        computed.push((take.name.clone(), module.name.clone()));
                    }
                } else if take.constant {
                    // `forward args` gives it only if somebody outside does.
                    let default = Some(default.clone());
                    self.parameter(&take.name, take.ty.clone(), default, false, line)?;
                    self.gives(&take.name, take.given.clone());
                    forward = true;
                } else {
                    self.report(
                        line,
                        format!(
                            "{} {}, and its default in the role {} reads other variables: declare a parameter for it and give it to the role",
                            if inventory { "the inventory sets" } else { "the caller of this file has a value for" },
                            take.name, module.name
                        ),
                    );
                }
                continue;
            }
            let default = if take.nullable {
                None
            } else {
                take.default.clone()
            };
            let b = self.parameter(&take.name, take.ty.clone(), default, take.nullable, line)?;
            self.gives(&take.name, take.given.clone());
            if take.assumed {
                self.assume(&b.ident);
            }
            if take.inherited
                && let Some(t) = self.st.takes.last_mut()
            {
                t.inherited = true;
                t.origin.clone_from(&take.origin);
                t.private = take.private;
            }
            if take.private {
                self.st.assumed.insert(b.ident.clone());
            }
            if take.give == Give::Omitted {
                self.st.omitted.insert(b.ident.clone());
                if let Some(t) = self.st.takes.last_mut() {
                    t.give = Give::Omitted;
                }
                given.push((take.ident.clone(), format!("args.{}", b.ident)));
            } else if !module.role && (take.assumed || take.inherited) {
                // `forward params` would give the default as a value.
                given.push((take.ident.clone(), format!("args.{}", b.ident)));
            } else if b.ident == take.ident {
                forward = true;
            } else {
                given.push((take.ident.clone(), b.ident));
            }
        }
        if !kept.is_empty() {
            self.kept.extend(kept.iter().map(|name| (*name).to_owned()));
            self.note(
                line,
                format!(
                    "these defaults of the role {} are not parameters here: {}. Declare one and give it to the role to set it from outside",
                    module.name,
                    kept.join(", ")
                ),
            );
        }
        self.settle_defaults(module);
        let runs = Self::always_runs(inh, when, each.is_some());
        let hidden = self.protect_call(module, inh, line);
        self.keeps(module, runs);
        let mut step = Step::new(&alias, None);
        if runs {
            self.receives(module, &mut step, hidden);
        }
        step.session = self.seat(inh, line)?;
        self.ask_for(module, inh);
        self.st.gaps += usize::from(module.gaps);
        for call in &module.calls {
            if !self.calls.contains(call) {
                self.calls.push(call.clone());
            }
        }
        if !inh.hook {
            step.tags = inh.own_tags();
        }
        if let Some(t) = title {
            step.prop("title", t);
        }
        if when.constant() != Some(true) {
            step.prop("when", when.code.clone());
        }
        if let Some(e) = each {
            step.prop("each", e);
        }
        let what = match module.role {
            true => format!("the role {}", module.name),
            false => format!("the file of tasks {}", module.name),
        };
        // The handlers of a role in rescue or always run at the end of it.
        self.st.loses |= module.loses || module.passes && inh.hook;
        self.st.passes |= module.passes;
        if module.flushes {
            self.st.flushes = true;
            if !self.st.notified.is_empty() {
                let name = what.clone();
                self.st.flushing.push(Flushing { name, line });
            }
        }
        if module.gives {
            step.prop(DEFER, "true");
            if inh.hook {
                self.note(
                    line,
                    format!(
                        "the handlers of {what} run at the end of rescue or always of the block, and Ansible runs them after the tasks of the play"
                    ),
                );
            } else if !inh.handler {
                // The value of a variable can read others. A parameter of
                // the role wins over what a later task sets.
                let weak = match crate::play::evaluated_once(node) {
                    true => Vec::new(),
                    false => own_names(node),
                };
                let given = |name: &String| names.contains(name) && !weak.contains(name);
                let late = module.late.iter().map(|late| {
                    let read = self.reached(late.names.iter().cloned().collect());
                    crate::flush::Late {
                        role: late.role.clone(),
                        names: read.into_iter().filter(|name| !given(name)).collect(),
                        setters: late.setters.clone(),
                    }
                });
                let late = late.collect();
                self.st.notified.push(Waiting::Included(what, None, late));
                self.order_note(line);
            }
        }
        step.left = left;
        // Without `forward args` the role never gets null for its default.
        if forward {
            self.computed_in.extend(computed);
            for (name, ty) in typed {
                let before = self.left.insert(name.clone(), ty.clone());
                if before.is_some_and(|before| before != ty) {
                    self.mixed.insert(name);
                }
            }
        }
        if forward {
            step.props.push(Prop {
                key: if module.role {
                    "forward args".into()
                } else {
                    "forward params".into()
                },
                value: Value::Bare,
            });
        }
        // The fields of `args` stand together.
        let property = |(name, _): &(String, String)| PROPERTIES.contains(&name.as_str());
        let (named, plain): (Vec<_>, Vec<_>) = given.into_iter().partition(property);
        for (name, value) in plain {
            step.prop(&name, value);
        }
        for (name, value) in named {
            step.prop(&format!("args.{name}"), value);
        }
        if !using.is_empty() {
            step.props.push(Prop {
                key: "using".into(),
                value: Value::Block(using),
            });
        }
        if hidden {
            step.prop("sensitive", "true");
        }
        Ok(step)
    }

    /// Reports the tags that mean something else around a module: it is one
    /// text for every place that invokes it, so its steps cannot carry the
    /// tags of one of them.
    fn module_tags(&mut self, module: &Module, inh: &Inherit, node: &Node) -> Result<(), Reason> {
        if inh.handler {
            return Ok(());
        }
        let name = &module.name;
        if inh.hook && module.step_tags.contains_key("never") {
            return Err(format!(
                "a task of {name} has the tag never, and every step of a module runs inside rescue or always of a block"
            ));
        }
        let keys = node.entries().unwrap_or_default().iter();
        let line = keys
            .filter(|(k, _)| k.text() == Some("tags"))
            .map(|(k, _)| k.line)
            .next()
            .unwrap_or(node.line);
        if inh.hook && !module.step_tags.is_empty() {
            self.report(
                line,
                format!("the tags in {name} select nothing here: the steps of rescue and always run with their block"),
            );
        } else if inh.on_request() && !module.step_tags.is_empty() {
            self.report(
                line,
                format!("a tag of a task in {name} does not open the module, as it does in Ansible: only the tags in the list with never do. Write never on the tasks of {name}"),
            );
        } else if !inh.tags.is_empty() && module.step_tags.contains_key("never") {
            self.report(
                line,
                format!(
                    "a task of {name} has the tag never, and {} selects it too in Ansible: here only a tag in the list with never does. Write the tags on the task itself",
                    inh.tags.join(", ")
                ),
            );
        }
        check_include_tags(node, inh, &module.step_tags)?;
        for (tag, origin) in &module.step_tags {
            self.st
                .step_tags
                .entry(tag.clone())
                .or_insert_with(|| origin.clone());
        }
        Ok(())
    }

    /// An error if a variable that the task gives to `what` is also set by a
    /// task. Which one wins depends on the kind of the include in Ansible.
    fn settled(&self, names: &[String], sets: &[String], what: &str) -> Result<(), Reason> {
        for name in names {
            let fact = self.st.hidden.contains_key(name)
                || self
                    .st
                    .scopes
                    .iter()
                    .any(|s| s.get(name).is_some_and(|b| b.fact));
            if fact || sets.contains(name) {
                return Err(format!(
                    "{name} is given to {what} and also set by a task or by the vars of a role: give one of them another name"
                ));
            }
        }
        Ok(())
    }

    /// Notes the variables that the roles `names`, and the roles that they
    /// depend on, give to the whole play or role: Ansible makes their defaults
    /// and their vars visible everywhere. `own` are the variables that this
    /// file defines itself. The result are the names in the vars of the roles.
    pub(crate) fn share(&mut self, names: Vec<RoleCall>, own: &[String]) -> Vec<(String, Reason)> {
        let mut vars: Vec<(String, Reason)> = Vec::new();
        let mut given: HashMap<String, (String, String)> = HashMap::new();
        let mut seen = HashSet::new();
        let mut todo: VecDeque<_> = names
            .into_iter()
            .map(|n| (n, self.role_dirs.clone()))
            .collect();
        let mut shared = HashSet::new();
        while let Some((call, dirs)) = todo.pop_front() {
            let Some(role) = call.follow(self, &dirs, &mut seen) else {
                continue;
            };
            if !shared.insert(key(&role.dir)) {
                continue;
            }
            let name = &role.name;
            let entries = |part: &Variables| -> Vec<(String, String)> {
                part.entries()
                    .filter_map(|(_, k, v)| Some((k.text()?.to_owned(), value_shape(v))))
                    .collect()
            };
            for (var, _) in entries(&role.vars) {
                let reason = format!(
                    "{var} is set in the vars of the role {name}, which Ansible gives to the whole play: write it into the vars of the play"
                );
                self.outer.foreign.insert(var.clone(), reason.clone());
                vars.push((var, reason));
            }
            for (var, value) in entries(&role.defaults) {
                if own.contains(&var) || vars.iter().any(|(n, _)| *n == var) {
                    continue;
                }
                if let Some((other, same)) = given.get(&var) {
                    if *same != value {
                        let reason = format!(
                            "the roles {other} and {name} have different defaults for {var}, and Ansible gives the last one to the whole play: write it into the vars of the play"
                        );
                        self.clash.insert(var, reason);
                    }
                    continue;
                }
                let reason = default_of(&var, name);
                self.outer.foreign.insert(var.clone(), reason);
                given.insert(var, (name.clone(), value));
            }
            let dirs = dirs_of(&role.dir);
            todo.extend(
                dependencies(&role)
                    .into_iter()
                    .map(|n| (RoleCall::needed(n), dirs.clone())),
            );
        }
        vars
    }

    /// Check every call before dropping a role that only asserted a type
    /// or adapting a number to a parameter that takes a string.
    fn check_yaml_types(&mut self, module: &Module, line: usize) -> Result<(), Reason> {
        let parameters = module
            .takes
            .iter()
            .filter(|take| take.give != Give::Nothing)
            .filter_map(|take| take.checked_type.map(|ty| (&take.name, ty)));
        let inherited = module
            .inherited_type_checks
            .iter()
            .map(|(name, ty)| (name, *ty));
        for (name, expected) in parameters.chain(inherited) {
            let actual = match self.lookup(name) {
                Some(found) => self.checked_yaml_type(found, line)?,
                None if !self.project.in_inventory(name) => {
                    // This call can use the nested default. A caller of this
                    // module can still override it, even if it has no steps.
                    let check = (name.clone(), expected);
                    if !self.st.inherited_type_checks.contains(&check) {
                        self.st.inherited_type_checks.push(check);
                    }
                    continue;
                }
                None => None,
            };
            if actual.is_none() {
                return Err(format!(
                    "the module {} checks the type of {name}, so its caller needs a plain YAML value of type {expected}",
                    module.name
                ));
            }
            if actual != Some(expected) {
                return Err(format!(
                    "the module {} takes {name} with another type than the value here: its type check assumes {expected}",
                    module.name
                ));
            }
        }
        Ok(())
    }

    /// An error if the inventory gives a parameter of the module a value of
    /// another type, and a run would stop or take another branch for it.
    fn check_inventory_types(&self, module: &Module) -> Result<(), Reason> {
        let gives =
            |take: &&Take| take.ty.is_scalar() && matches!(take.give, Give::Value | Give::Omitted);
        for take in module.takes.iter().filter(gives) {
            let name = &take.name;
            for value in self.host_values(name) {
                let text = take.ty == Ty::Str;
                match value.plain {
                    // A file of arguments takes a number for a text.
                    Some(plain) if text => {
                        if !value.local || plain.boolean || module.tests(name, plain) {
                            return Err(untexted_reason(name));
                        }
                    }
                    _ if value.null && take.nullable => {}
                    _ if value.ty.as_ref().is_some_and(|ty| fits(&take.ty, ty)) => {
                        if module.nonzero.contains(name) && value.plain.is_some_and(|p| !p.holds) {
                            return Err(format!(
                                "the inventory gives {name} 0 or false, and the module {} gives it to a role that takes a text: a condition in that role can differ",
                                module.name
                            ));
                        }
                    }
                    _ => {
                        return Err(format!(
                            "the inventory gives {name} a value of another type than the default that the module {} has for it",
                            module.name
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Whether `name` has the same value inside of a module that this file
    /// invokes, and the caller of this file can give it.
    fn passes_through(&self, name: &str) -> bool {
        match self.lookup(name) {
            None => true,
            Some(Found::Bound(b)) => {
                let own = self.st.takes.iter().any(|take| take.ident == b.ident);
                own && !self.st.local.contains(&b.ident)
            }
            Some(_) => false,
        }
    }

    /// What the hosts of this play have for `name`, if the inventory gives
    /// it its value here.
    fn host_values(&self, name: &str) -> Vec<HostValue> {
        let Some(targets) = self.targets.as_ref().filter(|_| self.passes_through(name)) else {
            return Vec::new();
        };
        let meant = |value: &&HostValue| targets.has(&value.names);
        let shared = self.project.shared.borrow();
        let values = shared.hosts_have.get(name).into_iter().flatten();
        values.filter(meant).cloned().collect()
    }

    /// Remembers that a condition reads a text. With `any`, it compares it,
    /// and else only an empty one counts.
    pub(crate) fn reads_text(&mut self, text: &Given, any: bool) -> Result<(), Reason> {
        let params = text.params();
        for name in self.names_of(params.iter().map(String::as_str)) {
            let differs = |plain: Plain| any || !plain.holds;
            let mut values = self.host_values(&name).into_iter();
            if values.any(|value| value.plain.is_some_and(differs)) {
                return Err(untexted_reason(&name));
            }
            match any {
                true => self.compared.insert(name),
                false => self.weighed.insert(name),
            };
        }
        Ok(())
    }

    /// Whether the value `t` of a Boolean or a number is true in every run.
    /// A parameter of this file is, if each caller gives it such a value.
    fn holds(&mut self, t: &Typed) -> bool {
        let literal = |ty: &Ty, code: &str| Plain::typed(ty, code).is_some_and(|p| p.holds);
        if t.given.holds || literal(&t.ty, &t.code) {
            return true;
        }
        let own = self.st.takes.iter().find(|take| take.ident == t.code);
        let Some(take) = own.filter(|take| !self.st.local.contains(&take.ident)) else {
            return false;
        };
        let default = take.default.as_deref();
        if take.nullable || default.is_some_and(|code| !literal(&take.ty, code)) {
            return false;
        }
        let name = take.name.clone();
        let falsy = |value: HostValue| value.plain.is_some_and(|plain| !plain.holds);
        if self.host_values(&name).into_iter().any(falsy) {
            return false;
        }
        self.nonzero.insert(name);
        true
    }

    /// The source of a value for a parameter of a module.
    fn fitting(&mut self, module: &Module, take: &Take, t: Typed) -> Result<String, Reason> {
        let name = &take.name;
        if t.secret {
            return Err(format!(
                "{name} is a secret, and the module {} takes it as a parameter",
                module.name
            ));
        }
        match &t.absent {
            Absent::Never => {}
            Absent::Undefined(_) if take.nullable && !t.code.contains('.') => {}
            _ => {
                return Err(format!(
                    "{name} can be undefined there, and the module {} needs it",
                    module.name
                ));
            }
        }
        if let (Ty::Map(element), Ty::Record(fields)) = (&take.ty, &t.ty) {
            return self.entries_of(&t, fields, element).ok_or_else(|| {
                format!(
                    "the module {} takes {name} as a map of values of one type, and the values here have another",
                    module.name
                )
            });
        }
        if take.ty == Ty::Str && t.ty == Ty::Str {
            // The name can be another one here than in the module.
            if module.compared.contains(name) {
                self.reads_text(&t.given, true)?;
            }
            if module.weighed.contains(name) {
                self.reads_text(&t.given, false)?;
            }
        }
        if fits(&take.ty, &t.ty) {
            if module.nonzero.contains(name) && !self.holds(&t) {
                return Err(format!(
                    "the module {} gives {name} to a role that takes a text, and a condition in it can differ for 0 or false: give it a text",
                    module.name
                ));
            }
            return Ok(t.code);
        }
        if take.ty == Ty::Str && t.ty.is_scalar() {
            let value = Plain::typed(&t.ty, &t.code).map(|value| Plain {
                // Only a module that weighs the text asks its callers.
                holds: module.weighed.contains(name) && self.holds(&t),
                ..value
            });
            if value.is_some_and(|value| module.tests(name, value)) {
                return Err(format!(
                    "the module {} takes {name} as a text, and a condition in it depends on the type of the value here: give it a text, or give the role a default of this type",
                    module.name
                ));
            }
            return Ok(Typed::joined(t.into_parts()?).code);
        }
        Err(format!(
            "the module {} takes {name} with another type than the value here",
            module.name
        ))
    }

    /// The entries of a mapping whose keys the input gives, as the value of a
    /// map.
    fn entries_of(
        &self,
        t: &Typed,
        fields: &[crate::typed::Field],
        element: &Ty,
    ) -> Option<String> {
        let mut codes = Vec::new();
        for f in fields {
            if f.optional {
                return None;
            }
            let key = if crate::value::is_name(&f.name) {
                f.name.clone()
            } else {
                crate::source::string(&f.name)
            };
            let code = if crate::value::is_name(&f.name) {
                format!("{}.{key}", t.at(crate::typed::level::ATOM))
            } else {
                format!("{}[{key}]", t.at(crate::typed::level::ATOM))
            };
            let value = Typed::new(code, f.ty.clone(), crate::typed::level::ATOM);
            let value = if f.ty == *element || element.common(&f.ty).as_ref() == Some(element) {
                value.code
            } else if *element == Ty::Str && f.ty.is_scalar() {
                Typed::joined(value.into_parts().ok()?).code
            } else {
                return None;
            };
            codes.push(format!("{key}: {value}"));
        }
        Some(format!("{{{}}}", codes.join(", ")))
    }

    /// Takes the parameters of the module of a role over into this file.
    fn embed(&mut self, alias: &str, module: &Module, line: usize) {
        self.st.file.embeds.push(format!("{alias}.Params"));
        let mut needed = Vec::new();
        for take in &module.takes {
            self.st.used.insert(take.ident.clone());
            self.st.takes.push(Take {
                inherited: take.default.is_some() && !take.assumed,
                ..take.clone()
            });
            match take.give {
                Give::Host => self.st.host = Some(take.ident.clone()),
                Give::Omitted => {
                    self.st.omitted.insert(take.ident.clone());
                }
                Give::Value
                | Give::Secret
                | Give::Manager
                | Give::KernelRelease
                | Give::SystemId(..)
                | Give::Nothing => {}
            }
            if !matches!(take.give, Give::Value | Give::Omitted) {
                continue;
            }
            let binding = Binding::of(take);
            if take.assumed || take.private {
                self.st.assumed.insert(take.ident.clone());
            }
            if take.computed {
                self.st.inside.insert(binding.ident.clone());
            }
            self.st.scopes[0].insert(take.name.clone(), binding);
            if take.default.is_none() && !take.nullable {
                needed.push(take.name.as_str());
            }
        }
        if !needed.is_empty() {
            self.note(
                line,
                format!(
                    "the role gives no default for {}: the scenario needs a value",
                    needed.join(", ")
                ),
            );
        }
    }

    /// The alias of a module in this file.
    fn module_alias(&mut self, module: &Module) -> String {
        let path = relative(&self.out, &module.path);
        if let Some((_, alias)) = self.st.file.imports.iter().find(|(p, _)| *p == path) {
            return alias.clone();
        }
        let mut base = role_ident(&module.name);
        if OPERATIONS.contains(&base.as_str())
            || self.st.used.contains(&base)
            || self.st.loops.contains(&base)
            || self.project.is_key(&base)
        {
            base = format!("{base}_{}", if module.role { "role" } else { "tasks" });
        }
        let mut alias = self.free_ident(&base);
        while self.st.loops.contains(&alias) {
            alias = self.free_ident(&base);
        }
        self.st.file.imports.push((path, alias.clone()));
        alias
    }
}

/// The variables and the keywords of an entry of `roles`, without its name:
/// Ansible runs a role once for each set of them.
pub(crate) fn shape(node: &Node) -> String {
    let mut out = String::new();
    for (k, v) in node.entries().unwrap_or_default() {
        if !matches!(k.text(), Some("role" | "name")) {
            out.push_str(k.text().unwrap_or_default());
            out.push(':');
            write_shape(v, &mut out);
            out.push(';');
        }
    }
    out
}

/// The shape of a value that reads no variable.
fn constant_shape(node: &Node) -> Option<String> {
    Some(value_shape(node)).filter(|shape| !shape.contains("{{") && !shape.contains("{%"))
}

/// The text of a value, by which two values are the same.
fn value_shape(node: &Node) -> String {
    let mut out = String::new();
    write_shape(node, &mut out);
    out
}

fn write_shape(node: &Node, out: &mut String) {
    match &node.kind {
        Kind::Scalar(s) => out.push_str(&format!("{s:?}")),
        Kind::Seq(items) => {
            out.push('[');
            for item in items {
                write_shape(item, out);
                out.push(',');
            }
            out.push(']');
        }
        Kind::Map(entries) => {
            out.push('{');
            for (k, v) in entries {
                out.push_str(&format!("{:?}:", k.text()));
                write_shape(v, out);
                out.push(';');
            }
            out.push('}');
        }
    }
}

/// The literal files of tasks that the tasks below `node` include.
pub(crate) fn includes(node: &Node) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![node];
    while let Some(n) = todo.pop() {
        todo.extend(n.items().unwrap_or_default());
        for (k, v) in n.entries().unwrap_or_default() {
            let key = k.text().unwrap_or_default();
            if matches!(builtin_name(key), "include_tasks" | "import_tasks") {
                let file = v.text().or_else(|| v.get("file").and_then(Node::text));
                out.extend(file.map(str::to_owned));
            }
            todo.push(v);
        }
    }
    out
}

/// The literal roles that `import_role` below `node` names.
fn imported_roles(node: &Node) -> Vec<RoleCall> {
    roles_in(node, &["import_role"])
}

/// A role or a file of tasks gets no more modules than this. Callers that each
/// know other variables can double their number at every level.
const MODULES: usize = 64;

fn too_many(name: &str) -> Reason {
    format!(
        "{name} is called with too many different sets of variables: give it all of them in each call, or write them into the vars of the play"
    )
}

/// Whether the expression `code` reads no name, so that it means the same in
/// another file.
fn stands_alone(code: &str) -> bool {
    let mut chars = code.chars().peekable();
    let mut word = String::new();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
            continue;
        }
        let literal = matches!(&*word, "" | "true" | "false" | "null")
            || word.starts_with(|c: char| c.is_ascii_digit());
        if !literal {
            return false;
        }
        word.clear();
        match c {
            '\'' => while chars.next().is_some_and(|c| c != '\'') {},
            '"' => loop {
                match chars.next() {
                    Some('"') | None => break,
                    Some('\\') => drop(chars.next()),
                    // `$$` is a dollar sign, and another `$` an insertion.
                    Some('$') if chars.next() != Some('$') => return false,
                    Some(_) => {}
                }
            },
            _ => {}
        }
    }
    matches!(&*word, "" | "true" | "false" | "null")
        || word.starts_with(|c: char| c.is_ascii_digit())
}

/// Why the play cannot read a default that it has in Ansible.
fn default_of(name: &str, role: &str) -> Reason {
    format!(
        "{name} is a default of the role {role}, which Ansible gives to the whole play: write it into the vars of the play"
    )
}

/// The tasks in a play, a list of tasks or a block, with those in its blocks.
/// The values of variables and the arguments of modules are no tasks.
/// Ansible refuses an `import_role` in handlers.
fn tasks_in(node: &Node) -> Vec<&Node> {
    let lists = [
        "pre_tasks",
        "tasks",
        "post_tasks",
        "block",
        "rescue",
        "always",
    ];
    let mut out = Vec::new();
    let mut todo = vec![node];
    while let Some(n) = todo.pop() {
        todo.extend(n.items().unwrap_or_default());
        todo.extend(lists.iter().filter_map(|key| n.get(key)));
        out.extend(n.entries().map(|_| n));
    }
    out
}

/// The file that an `import_tasks` names.
fn imported_file(task: &Node) -> Option<&str> {
    let mut entries = task.entries()?.iter();
    let (_, args) = entries
        .find(|(key, _)| key.text().and_then(crate::modules::short_name) == Some("import_tasks"))?;
    args.text().or_else(|| args.get("file")?.text())
}

/// The role that an `import_role` names.
fn imported_role(task: &Node) -> Option<RoleCall> {
    let mut entries = task.entries()?.iter();
    let (_, args) = entries
        .find(|(key, _)| key.text().and_then(crate::modules::short_name) == Some("import_role"))?;
    let name = args.get("name").or(args.get("role"))?.text()?;
    if name == PLAYBOOK_ROLE {
        return None;
    }
    let entry = args
        .get("tasks_from")
        .or_else(|| task.get("args")?.get("tasks_from"));
    Some(RoleCall {
        name: name.to_owned(),
        selector: entry.map(Arg::of),
        needed: false,
    })
}

/// The literal roles that a task below `node` runs.
pub(crate) fn run_roles(node: &Node) -> Vec<RoleCall> {
    roles_in(node, &["import_role", "include_role"])
}

/// The roles that `role` runs: those that it depends on, and those that its
/// tasks name.
pub(crate) fn roles_of(project: &Project, role: &Role) -> Vec<RoleCall> {
    let mut out: Vec<_> = dependencies(role)
        .into_iter()
        .map(RoleCall::needed)
        .collect();
    for path in role.task_files() {
        if let Some((_, node)) = project.load(&path) {
            out.extend(run_roles(&node));
        }
    }
    out
}

/// The literal roles that the `modules` below `node` name.
fn roles_in(node: &Node, modules: &[&str]) -> Vec<RoleCall> {
    let mut out = Vec::new();
    let mut todo = vec![node];
    while let Some(n) = todo.pop() {
        todo.extend(n.items().unwrap_or_default());
        for (k, v) in n.entries().unwrap_or_default() {
            let key = k.text().unwrap_or_default();
            if modules.contains(&builtin_name(key)) {
                let name = v.get("name").or(v.get("role")).and_then(Node::text);
                if let Some(name) = name.filter(|name| *name != PLAYBOOK_ROLE) {
                    let selector = v
                        .get("tasks_from")
                        .or_else(|| n.get("args")?.get("tasks_from"))
                        .map(Arg::of);
                    out.push(RoleCall {
                        name: name.to_owned(),
                        selector,
                        needed: false,
                    });
                }
            }
            todo.push(v);
        }
    }
    out
}

/// The roles that a play names for the whole play.
pub(crate) fn roles_of_play(node: &Node) -> Vec<RoleCall> {
    let list = node.get("roles").and_then(Node::items);
    let mut out: Vec<_> = role_names(list.unwrap_or_default())
        .into_iter()
        .map(RoleCall::main)
        .collect();
    out.extend(imported_roles(node));
    out
}

/// The literal `src` of the templates below `node`.
fn template_names(node: &Node) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![node];
    while let Some(n) = todo.pop() {
        todo.extend(n.items().unwrap_or_default());
        for (k, v) in n.entries().unwrap_or_default() {
            if k.text().map(crate::modules::builtin_name) == Some("template")
                && let Some(src) = v.get("src").and_then(Node::text)
            {
                out.push(src.to_owned());
            }
            todo.push(v);
        }
    }
    out
}

/// The texts of the templates of a role or of a playbook that `src` can name.
fn template_texts(play: &Play<'_>, dirs: &[PathBuf], src: &str) -> Vec<String> {
    if let Some(texts) = crate::sources::anchored_template(play, src) {
        return texts;
    }
    let paths: Vec<PathBuf> = if src.contains("{{") {
        let dirs = dirs.iter().map(|d| d.join("templates"));
        let below = dirs.flat_map(|dir| {
            let mut files = files_below(&dir);
            files.retain(|f| {
                let name = f.strip_prefix(&dir).map(|f| f.to_string_lossy());
                name.is_ok_and(|name| crate::sources::can_be(src, &name))
            });
            files
        });
        below.collect()
    } else {
        let found = crate::sources::selected_source(dirs, "templates", src, false);
        found.ok().flatten().into_iter().collect()
    };
    let texts = paths.iter().filter_map(disk::words);
    texts.collect()
}

pub(crate) fn is_false(node: &Node) -> bool {
    matches!(
        node.text().map(str::to_ascii_lowercase).as_deref(),
        Some("false" | "no" | "off" | "0")
    )
}

pub(crate) fn is_true(node: &Node) -> bool {
    matches!(
        node.text().map(str::to_ascii_lowercase).as_deref(),
        Some("true" | "yes" | "on" | "1")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_without_names_means_the_same_everywhere() {
        for code in [
            "5",
            "-5",
            "1.5",
            "true",
            r#""a $$b \"c\"""#,
            "'$x y'",
            r#"["a", 2]"#,
            "[]",
        ] {
            assert!(super::stands_alone(code), "{code}");
        }
        for code in [
            "q",
            r#""$q-x""#,
            r#""$(q)""#,
            "[a]",
            r#"len("x")"#,
            "args.v ?? 1",
        ] {
            assert!(!super::stands_alone(code), "{code}");
        }
    }

    #[test]
    fn paths_of_imports_start_at_the_file() {
        let rows = [
            ("", "roles/web/web.rcl", "./roles/web/web.rcl"),
            ("roles/web", "roles/web/install.rcl", "./install.rcl"),
            (
                "roles/web",
                "roles/common/common.rcl",
                "../common/common.rcl",
            ),
            ("roles/web", "site.rcl", "../../site.rcl"),
        ];
        for (from, to, want) in rows {
            assert_eq!(relative(Path::new(from), Path::new(to)), want);
        }
    }

    #[test]
    fn the_names_that_tasks_set_are_found_in_blocks() {
        let text = "- command: a\n  register: one\n- block:\n    - set_fact:\n        two: 1\n  always:\n    - command: b\n      register: three\n";
        let mut out = Vec::new();
        crate::play::names_set(&yaml::parse(text).expect("yaml"), &mut out);
        out.sort();
        assert_eq!(out, ["one", "three", "two"]);
    }
}
