//! Files of Ansible in an import and as the entry (tool.md, sections "Files of
//! Ansible in an import" and "Files of Ansible as the entry"). The converter
//! gives a module with its templates and resources. They stand in memory below
//! a name that no path can spell, and every position in them is one of the
//! files of Ansible.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path};
use std::sync::Arc;

use rcl_convert::{Given, Hosts, Inventory, Kind, Line, Sudo, Use};
use rcl_diag::{Code, Diagnostic, Position, Source};
use rcl_plan::{LineOrigin, Resource};

use crate::manifest::{Accepted, ManifestError};
use crate::path::{self, Name, Problem, Reader};

/// What the converter says about a line of a file of Ansible.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Remark {
    /// The file, from the root of the project.
    pub file: String,
    /// The line, counted from 1.
    pub line: u32,
    /// The text.
    pub text: String,
}

/// A play of a playbook that is the entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Play {
    /// The name of its module.
    pub module: String,
    /// Where it runs.
    pub hosts: Hosts,
}

/// The files of Ansible that the entry and the imports of a project name.
#[derive(Default)]
pub(super) struct Converted {
    /// The name of the entry file, which can be a playbook.
    pub entry: Option<String>,
    /// The entry runs on this machine right after the check.
    pub runs_here: bool,
    /// The inventory of a run of the entry.
    pub given: Option<Given>,
    /// The caller explicitly permits one local host.
    pub allow_local_inventory: bool,
    /// Search directories checked against the root of this project.
    pub role_dirs: rcl_convert::RoleDirs,
    /// Its arguments for the entry, after the conversion.
    pub local_arguments: Option<String>,
    /// The plays of the entry.
    pub plays: Vec<Play>,
    /// Which tasks of the entry work through `sudo`.
    pub sudo: Sudo,
    /// The inventory for the program, or why a run cannot have it.
    pub inventory: Option<Result<Inventory, rcl_convert::Error>>,
    /// The entries of the playbook that a run cannot have.
    refused: Vec<Remark>,
    /// The names of the modules by those of the roles and files of tasks.
    modules: HashMap<String, Name>,
    /// Where the lines of the modules and templates come from.
    pub origins: BTreeMap<Arc<str>, Vec<LineOrigin>>,
    /// The files that the converter read.
    pub sources: BTreeMap<String, Source>,
    /// The files that the converter read, with their digests.
    pub files: Vec<Resource>,
    /// The places without a form in the language.
    gaps: Vec<Remark>,
    /// The notes of the converter.
    pub notes: Vec<Remark>,
    /// Its notes about the variables that only a run reads.
    pub run_notes: Vec<Remark>,
}

/// Whether a file of a module that the converter made has this name.
pub(super) fn generated(name: &str) -> bool {
    name.contains("//")
}

/// Whether `path` is the directory of a role: one with a file of tasks where a
/// role has it.
pub fn is_role(path: &Path) -> bool {
    let tasks = path.join("tasks");
    let main = ["main.yml", "main.yaml", "main"];
    main.iter().any(|file| tasks.join(file).is_file())
}

/// Whether `path` is that of a role, or can be that of a file of tasks or of a
/// playbook.
pub fn is_ansible(path: &Path) -> bool {
    if path.is_dir() {
        return is_role(path);
    }
    let ending = path.extension().and_then(|e| e.to_str());
    matches!(ending, Some("yml" | "yaml"))
}

/// The name of a file for a path of the converter, which can have `.` and
/// `..` in it. After a link, `..` is the directory above the one that the link
/// names, as it is for the system.
fn name_of(root: &Path, path: &Path) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            Component::ParentDir => {
                let here = root.join(parts.join("/"));
                if let Ok(real) = here.canonicalize()
                    && real != here
                {
                    let real = real.strip_prefix(root).ok()?.to_str()?;
                    parts = real.split('/').map(str::to_owned).collect();
                }
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts.join("/"))
}

fn remark(root: &Path, line: &Line) -> Remark {
    Remark {
        file: name_of(root, Path::new(&line.file)).unwrap_or_else(|| line.file.clone()),
        line: line.line as u32,
        text: line.text.clone(),
    }
}

impl Converted {
    /// The module for `name`, the entry or the path of an import, or `name`
    /// itself if it is no file of Ansible.
    pub fn module(&mut self, name: Name, reader: &mut Reader<'_>) -> Result<Name, Problem> {
        let Some(root) = reader.root().filter(|_| !name.standard) else {
            return Ok(name);
        };
        if let Some(module) = self.modules.get(&name.path) {
            return Ok(module.clone());
        }
        if !is_ansible(&root.join(&name.path)) {
            return Ok(name);
        }
        if !root.join(&name.path).is_dir() {
            // The rules for paths come before what is in the file.
            reader.read(&name)?;
        }
        let entry = self.entry.as_ref() == Some(&name.path);
        let use_ = match &self.given {
            _ if !entry => Use::Import,
            Some(given) if self.allow_local_inventory => Use::Local(given),
            Some(given) => Use::Over(given),
            None if self.runs_here => Use::Run,
            None => Use::Entry,
        };
        let module = match rcl_convert::module_with_roles(
            &root,
            &name.path,
            reader.limits(),
            use_,
            &self.role_dirs,
        ) {
            Ok(module) => module,
            Err(error) => {
                let place = match error.place {
                    Some((file, line)) => {
                        let file = name_of(&root, Path::new(&file)).ok_or(Problem::Outside)?;
                        let read = reader.read(&Name::project(file.clone()));
                        let bytes = read.map_err(|e| Problem::File(file.clone(), Box::new(e)))?;
                        self.add(&file, &bytes);
                        Some(self.position(&file, line as u32))
                    }
                    None => None,
                };
                return Err(Problem::NotConverted(place, error.text));
            }
        };
        let within = |path: &Path, problem| {
            let file = path.to_string_lossy().into_owned();
            Problem::File(file, Box::new(problem))
        };
        if let Some(path) = module.outside.first() {
            return Err(within(path, Problem::Outside));
        }
        for (path, bytes) in &module.read {
            let file = name_of(&root, path).ok_or_else(|| within(path, Problem::Outside))?;
            let read = reader.read(&Name::project(file.clone()));
            if read.map_err(|problem| within(path, problem))? != *bytes {
                let error = std::io::Error::other("the file changed after the converter read it");
                return Err(within(path, Problem::Read(error)));
            }
            self.add(&file, bytes);
        }
        for line in &module.report {
            self.remark(&root, line);
        }
        self.refused
            .extend(module.refused.iter().map(|line| remark(&root, line)));
        if entry {
            self.sudo = module.sudo;
            self.inventory = module.inventory;
            self.local_arguments = module.local_arguments;
        }
        let own = |path: &Path| format!("{}//{}", name.path, path.to_string_lossy());
        if entry {
            let plays = module.plays.into_iter();
            let plays = plays.map(|(path, hosts)| Play {
                module: own(&path),
                hosts,
            });
            self.plays = plays.collect();
        }
        let made = Name::project(own(&module.files[0].0));
        for (path, bytes) in module.files {
            reader.add(own(&path), bytes);
        }
        for (path, origins) in module.origins {
            let origins = origins.into_iter().map(|o| LineOrigin {
                line: o.line,
                file: name_of(&root, Path::new(&*o.file)).map_or(o.file, Into::into),
                at: o.at,
            });
            self.origins.insert(own(&path).into(), origins.collect());
        }
        self.modules.insert(name.path, made.clone());
        Ok(made)
    }

    /// The module of a play for `path`, an import of the wrapper that names it.
    pub fn play(&mut self, path: &str, reader: &mut Reader<'_>) -> Result<Name, Problem> {
        let path = path.strip_prefix("./").unwrap_or(path);
        self.module(Name::project(rcl_plan::made_from(path).into()), reader)?;
        Ok(Name::project(path.into()))
    }

    fn add(&mut self, file: &str, bytes: &[u8]) {
        if !self.sources.contains_key(file) {
            let text = String::from_utf8_lossy(bytes).into_owned();
            self.sources.insert(file.into(), Source::new(file, text));
            self.files.push(Resource::new(file.to_owned(), bytes));
        }
    }

    fn remark(&mut self, root: &Path, line: &Line) {
        let remark = remark(root, line);
        let list = match line.kind {
            Kind::NotConverted => &mut self.gaps,
            Kind::Note => &mut self.notes,
            Kind::OfRun => &mut self.run_notes,
        };
        // Two roles can depend on the same one.
        if !list.contains(&remark) {
            list.push(remark);
        }
    }

    /// The first column of a line. A place can also be in a file that a role
    /// does not have, or in the role as a whole.
    fn position(&self, file: &str, line: u32) -> Position {
        match self.sources.get(file) {
            Some(source) => source.line_start(line),
            None => Position {
                file: file.into(),
                line,
                column: 1,
                offset: 0,
            },
        }
    }

    /// The place in a file of Ansible for a position in a module or a template
    /// that the converter made.
    pub fn place(&self, at: &Position) -> Option<Position> {
        let origins = self.origins.get(&*at.file)?;
        let origin = LineOrigin::of(origins, at.line)?;
        Some(self.position(&origin.file, origin.at))
    }

    /// `text` with the files of Ansible instead of the names of the modules.
    pub fn named(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for (made, origins) in &self.origins {
            if let Some(origin) = origins.first().filter(|_| generated(&text)) {
                text = text.replace(&**made, &origin.file);
            }
        }
        text
    }

    /// The error at every place without a form that the manifest does not
    /// accept.
    pub fn errors(&self, accept: &[Accepted]) -> Vec<Diagnostic> {
        let accepted: HashSet<&str> = accept.iter().map(|a| &*a.path).collect();
        let gaps = self.gaps.iter();
        gaps.filter(|gap| !accepted.contains(&*gap.file))
            .chain(&self.refused)
            .map(|gap| {
                let at = self.position(&gap.file, gap.line);
                let message = format!("not converted: {}", gap.text);
                Diagnostic::new(Code::NotConverted, at, message)
            })
            .collect()
    }

    /// Whether the entry is a file of Ansible.
    pub fn is_entry(&self) -> bool {
        let entry = self.entry.as_ref();
        entry.is_some_and(|entry| self.modules.contains_key(entry))
    }

    /// The entries of `ansible.accept` that accept nothing. After another
    /// error, `failed`, a file can be one that was not converted. The variables
    /// of the hosts, which only a run reads, decide what of a file of Ansible
    /// that is the entry needs one.
    pub fn idle(&self, root: &Path, accept: &[Accepted], failed: bool) -> Vec<ManifestError> {
        let errors = accept.iter().filter_map(|entry| {
            let path = &entry.path;
            let message =
                if !root.join(path).is_file() || !path::spelled(root, path).unwrap_or(true) {
                    format!("ansible.accept: the project has no file {path}")
                } else if !failed
                    && !self.is_entry()
                    && self.sources.contains_key(path)
                    && self.gaps.iter().all(|g| g.file != *path)
                {
                    format!("ansible.accept: nothing of {path} needs it, so remove the entry")
                } else {
                    return None;
                };
            Some(ManifestError::new(
                (entry.line, entry.column),
                None,
                message,
            ))
        });
        errors.collect()
    }
}
