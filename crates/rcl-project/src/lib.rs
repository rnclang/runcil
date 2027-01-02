//! Load only the files reachable from one entry. Disk projects and the
//! in-memory projects of the specification follow the same path rules.
//!
//! Each file is selected for the build target right after its syntax
//! (language.md, section 40.5), so an import that the target removes is
//! never read and a file that the target excludes loads no import.

mod ansible;
mod manifest;
mod owner;
mod package;
mod path;
mod wrapper;
mod yaml;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ansible::{Converted, generated};
use path::{Files, Name, Problem, Reader};
use rcl_check::{Checked, Embeds, Module};
use rcl_contract::{Contract, Profile, Profiles, Target};
use rcl_diag::{Code, Diagnostic, Source};
use rcl_plan::{Resource, ResourceStore};
use rcl_syntax::ast::{Decl, EmbeddedFile, Str};

pub use ansible::{Play, Remark, is_ansible, is_role};
pub use manifest::{
    Accepted, Dependency, LOCK, MANIFEST, Manifest, ManifestError, Package, Pin, Pins,
    SecretSource, VaultField, parse_lock, parse_size, valid_range, version_matches,
};
pub use package::{digest_directory, local_directory};
pub use rcl_convert::{Given, Hosts, Inventory, Line, Sudo, Why};
pub use wrapper::{Connect, Login, WRAPPER, Wrapper};

/// Limits on the bytes read from a project (values.md, section 18).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest allowed file in bytes.
    pub file: u64,
    /// Largest allowed total in bytes.
    pub project: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            file: 256 << 20,
            project: 1 << 30,
        }
    }
}

/// Options common to loading a project for any command.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Use this root instead of searching for the nearest manifest.
    pub root: Option<PathBuf>,
    /// Project directories to search for named Ansible roles, in order.
    pub role_dirs: Vec<PathBuf>,
    /// Directories of the project that hold a collection of Ansible.
    pub collections: Vec<PathBuf>,
    /// The largest size of one file, in bytes. It wins over the limit of
    /// the manifest, which wins over [`Limits::default`].
    pub max_file_size: Option<u64>,
    /// The largest size of all files together, in the same order.
    pub max_project_size: Option<u64>,
    /// Refuse a manifest that somebody else than the user and root can write
    /// (project.md, section 1). It is for a command that runs what the
    /// project says.
    pub only_own_manifest: bool,
    /// The entry runs on this machine right after the check, so a playbook
    /// gets the variables that Ansible gives to `localhost`.
    pub runs_here: bool,
    /// The inventory of a run, for an entry that is a file of Ansible
    /// (inventory.md, section 8). It wins over `runs_here`.
    pub inventory: Option<Given>,
    /// The caller allows an Ansible inventory to name this machine.
    pub allow_local_inventory: bool,
}

/// Find the project root for conversion without loading or running the entry.
///
/// # Errors
///
/// As for [`Project::load`] when the entry path cannot be resolved.
pub fn root_for(entry: &Path) -> Result<PathBuf, LoadError> {
    path::root(entry, None).map(|(root, _)| root)
}

impl Options {
    /// The limits of a project with this manifest (tool.md, section
    /// "Limits of size").
    fn limits(&self, manifest: &Manifest) -> Limits {
        let default = Limits::default();
        let first = |option: Option<u64>, manifest| option.or(manifest);
        Limits {
            file: first(self.max_file_size, manifest.max_file_size).unwrap_or(default.file),
            project: first(self.max_project_size, manifest.max_project_size)
                .unwrap_or(default.project),
        }
    }
}

/// Why a project cannot be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// The entry file cannot be read, or it is above a limit of size.
    Entry(io::Error),
    /// The directory of [`Options::root`] or the manifest at this path
    /// cannot be read.
    Unreadable(PathBuf, io::Error),
    /// The manifest at this path has errors.
    Manifest(PathBuf, Vec<ManifestError>),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Entry(error) => write!(f, "{error}"),
            Self::Unreadable(path, error) => write!(f, "{}: {error}", path.display()),
            Self::Manifest(path, errors) => {
                for (i, error) in errors.iter().enumerate() {
                    let line = if i == 0 { "" } else { "\n" };
                    write!(f, "{line}{}:{error}", path.display())?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for LoadError {}

/// The version of the tool, which `runcil version` prints and the key `tool`
/// of the manifest compares (project.md, section 2.6).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The manifest at `path`, or the default one if the file does not exist.
/// `tool` is the version for its key of this name.
fn read_manifest(path: &Path, only_own: bool, tool: Option<&str>) -> Result<Manifest, LoadError> {
    let read = || -> io::Result<Vec<u8>> {
        let mut file = File::open(path)?;
        if only_own {
            owner::check(path, &file)?;
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    match read() {
        Ok(bytes) => {
            let mut manifest = Manifest::parse_for(&bytes, tool)
                .map_err(|errors| LoadError::Manifest(path.into(), errors))?;
            if tool.is_some() {
                let file = path.with_file_name(LOCK);
                match file.symlink_metadata() {
                    Ok(metadata) if !metadata.is_file() => {
                        return Err(LoadError::Unreadable(
                            file,
                            io::Error::other("expected a regular lock file"),
                        ));
                    }
                    Ok(_) => {
                        let data = std::fs::read(&file)
                            .map_err(|e| LoadError::Unreadable(file.clone(), e))?;
                        manifest.pins = parse_lock(&data)
                            .map_err(|errors| LoadError::Manifest(file, errors))?;
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => return Err(LoadError::Unreadable(file, e)),
                }
            }
            Ok(manifest)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Manifest::default()),
        Err(e) => Err(LoadError::Unreadable(path.into(), e)),
    }
}

/// The root and the manifest for a program that was built before (tool.md,
/// section "A program that was built before"). `root` is the value of
/// `--project-root`: the program can lie outside of it.
///
/// # Errors
///
/// The manifest cannot be read, has errors, or can be written by somebody
/// else than the user and root.
pub fn manifest_of(program: &Path, root: Option<&Path>) -> Result<(PathBuf, Manifest), LoadError> {
    let (root, _) = match root {
        Some(root) => path::root(&root.join(MANIFEST), Some(root))?,
        None => path::root(program, None)?,
    };
    // The program is from another tool.
    let manifest = read_manifest(&root.join(MANIFEST), true, None)?;
    Ok((root, manifest))
}

/// A parsed project with an entry at index zero. A module is loaded once
/// per logical name, regardless of how many paths reach it.
pub struct Project {
    root: PathBuf,
    manifest: Manifest,
    modules: Vec<Module>,
    /// Whether the target excludes the entry file by `@unit.build`.
    excluded: bool,
    /// The files of the modules of the project, with the digests of their
    /// bytes on disk.
    files: Vec<Resource>,
    assets: HashMap<Name, Resource>,
    store: ResourceStore,
    problems: Vec<Diagnostic>,
    /// The files of Ansible that the imports name.
    converted: Converted,
}

impl Project {
    /// Load an entry file and the local imports that `target` keeps.
    ///
    /// # Errors
    ///
    /// An unreadable or oversized entry is an input error. A problem in an
    /// import is reported at its path by [Project::check].
    pub fn load(entry: &Path, target: &Target, options: &Options) -> Result<Self, LoadError> {
        Self::open(entry, None, target, options)
    }

    /// Loads the project of `entry` with `wrapper` as its entry file.
    ///
    /// # Errors
    ///
    /// As for [`Project::load`].
    pub fn wrapped(
        entry: &Path,
        wrapper: &Wrapper,
        target: &Target,
        options: &Options,
    ) -> Result<Self, LoadError> {
        Self::open(entry, Some(wrapper), target, options)
    }

    fn open(
        entry: &Path,
        wrapper: Option<&Wrapper>,
        target: &Target,
        options: &Options,
    ) -> Result<Self, LoadError> {
        let (root, name) = path::root(entry, options.root.as_deref())?;
        let manifest = read_manifest(
            &root.join(MANIFEST),
            options.only_own_manifest,
            Some(VERSION),
        )?;
        let limits = options.limits(&manifest);
        let roles = rcl_convert::RoleDirs::new(
            &root,
            &options.role_dirs,
            &options.collections,
            limits.file,
        );
        let reader = Reader::new(Files::Disk(root.clone()), limits, &manifest);
        let source = wrapper.map(|wrapper| wrapper.source.as_str());
        let mut converted = Converted::default();
        converted.role_dirs = roles.map_err(LoadError::Entry)?;
        converted.runs_here = options.runs_here;
        converted.given.clone_from(&options.inventory);
        converted.allow_local_inventory = options.allow_local_inventory;
        let mut project = Self::read(root, name, source, reader, target, converted, manifest)
            .map_err(LoadError::Entry)?;
        let accept = &project.manifest.accept;
        let failed = !project.problems.is_empty();
        let idle = project.converted.idle(&project.root, accept, failed);
        if !idle.is_empty() {
            return Err(LoadError::Manifest(project.root.join(MANIFEST), idle));
        }
        project.problems.extend(project.converted.errors(accept));
        Ok(project)
    }

    /// Load the project of a conformance case, rooted at `main.rcl`.
    ///
    /// # Errors
    ///
    /// The entry file must fit both limits.
    pub fn memory(
        entry: &str,
        others: &[(String, String)],
        target: &Target,
        limits: Limits,
    ) -> io::Result<Self> {
        Self::memory_from(None, entry, others, target, limits)
    }

    /// [`Project::memory`] with `wrapper` as its entry file.
    ///
    /// # Errors
    ///
    /// As for [`Project::memory`].
    pub fn wrapped_memory(
        wrapper: &Wrapper,
        entry: &str,
        others: &[(String, String)],
        target: &Target,
        limits: Limits,
    ) -> io::Result<Self> {
        let source = Some(wrapper.source.as_str());
        Self::memory_from(source, entry, others, target, limits)
    }

    fn memory_from(
        source: Option<&str>,
        entry: &str,
        others: &[(String, String)],
        target: &Target,
        limits: Limits,
    ) -> io::Result<Self> {
        let mut files: HashMap<_, _> = others
            .iter()
            .map(|(name, contents)| (name.as_str(), contents.as_bytes()))
            .collect();
        files.insert("main.rcl", entry.as_bytes());
        let mut manifest = Manifest::default();
        if let Some(data) = files.get(MANIFEST) {
            let reason = |errors: Vec<ManifestError>| io::Error::other(errors[0].to_string());
            // The conformance harness checks the tool range against the version
            // named by the case, which can differ from this build.
            manifest = Manifest::parse_for(data, None).map_err(reason)?;
            if let Some(data) = files.get(LOCK) {
                manifest.pins = parse_lock(data).map_err(reason)?;
            }
        }
        Self::read(
            PathBuf::new(),
            "main.rcl".into(),
            source,
            Reader::new(Files::Memory(files), limits, &manifest),
            target,
            Converted::default(),
            manifest,
        )
    }

    /// Reads the project of the entry `name`, or of the wrapper `source`
    /// around it. `converted` has the options for a file of Ansible.
    fn read(
        root: PathBuf,
        name: String,
        source: Option<&str>,
        mut reader: Reader<'_>,
        target: &Target,
        mut converted: Converted,
        manifest: Manifest,
    ) -> io::Result<Self> {
        let mut entry = Name::project(match source {
            Some(_) => WRAPPER.into(),
            None => name.clone(),
        });
        let mut problems = Vec::new();
        converted.entry = Some(name);
        let bytes = match source {
            Some(text) => text.as_bytes().to_vec(),
            None => match converted.module(entry.clone(), &mut reader) {
                Ok(name) => {
                    entry = name;
                    reader.read(&entry).map_err(Problem::entry)?
                }
                // The place of the error is in the file, so it is one of the
                // check.
                Err(Problem::NotConverted(Some(at), reason)) => {
                    problems.push(Diagnostic::new(Code::NotConverted, at, reason));
                    Vec::new()
                }
                Err(problem) => return Err(problem.entry()),
            },
        };
        let (first, selected) = module(&entry, &bytes, target, &mut problems);
        let mut files = Vec::new();
        if !generated(&entry.path) {
            files.push(Resource::new(entry.path.clone(), &bytes));
        }
        let mut modules = vec![first];
        drop(bytes);
        // What selection left of each module. A file with a syntax error
        // reads all its imports, so that their syntax errors show too. A
        // file with an error of a condition or an excluded file reads none.
        let mut kept = vec![selected];
        let mut excluded = false;
        if let Selected::Excluded(at) = selected {
            excluded = true;
            let parsed = &modules[0].parsed;
            problems.push(Diagnostic::new(
                Code::ExcludedFile,
                parsed.source.position(at.start),
                "the build target excludes this file",
            ));
        }
        let mut names = HashMap::from([(entry, 0)]);
        let mut catalog = package::Catalog::default();
        let mut loaded = HashMap::new();
        let mut store = ResourceStore::default();
        let mut current = 0;
        while current < modules.len() {
            if matches!(kept[current], Selected::Excluded(_) | Selected::Failed) {
                current += 1;
                continue;
            }
            let parsed = &modules[current].parsed;
            let owner = catalog.owner(&modules[current]);
            let directory = if modules[current].standard {
                None
            } else {
                reader.directory(parsed.source.name())
            };
            let mut next = Vec::new();
            let mut imports = Vec::new();
            let mut packages = Vec::new();
            for decl in &parsed.file.declarations {
                let Decl::Import(import) = decl else { continue };
                let Some(path) = import.path.literal() else {
                    continue;
                };
                let at = parsed.source.position(import.path.span.start);
                // The import of the prelude loads nothing. The check loads
                // the modules of the operations that it reaches.
                if path == "std/prelude" {
                    continue;
                }
                if rcl_check::is_package(import) {
                    let (operations_of_package, constants, directory, types) = if let Some(name) =
                        path.strip_prefix("std/")
                    {
                        // A standard package: the modules of the operations
                        // that this file can invoke (std.md).
                        let manifest = reader
                            .read(&Name::standard(format!("std/{name}/package.yaml")))
                            .ok()
                            .filter(|_| !name.contains('/'))
                            .and_then(|bytes| String::from_utf8(bytes).ok())
                            .map(|text| rcl_contract::manifest::Manifest::parse(&text));
                        let manifest = match manifest {
                            Some(Ok(manifest)) => manifest,
                            Some(Err(error)) => {
                                problems.push(Diagnostic::new(
                                    Code::PackageNotAvailable,
                                    at,
                                    format!("the manifest of std/{name} is not valid: {}", error.0),
                                ));
                                continue;
                            }
                            None => {
                                problems.push(Diagnostic::new(
                                    Code::PackageNotAvailable,
                                    at,
                                    format!("the language has no standard package {name}"),
                                ));
                                continue;
                            }
                        };
                        (manifest.operations, manifest.constants, None, None)
                    } else {
                        match catalog.import(&manifest, owner.as_deref(), &path, &at, &mut reader) {
                            Ok(bound) => (
                                bound.package.operations,
                                bound.package.constants,
                                Some(bound.dir),
                                bound.package.types,
                            ),
                            Err(diagnostic) => {
                                problems.push(diagnostic);
                                continue;
                            }
                        }
                    };
                    let alias = &import.alias.name;
                    let used: HashSet<String> = rcl_check::invocation_heads(&parsed.file)
                        .into_iter()
                        .filter_map(|head| {
                            // A session name can precede the alias. Operations
                            // themselves can have multiple name components.
                            let rest = match head {
                                [first, rest @ ..] if first.name == *alias => rest,
                                [_, first, rest @ ..] if first.name == *alias => rest,
                                _ => return None,
                            };
                            Some(
                                rest.iter()
                                    .map(|p| p.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join("."),
                            )
                        })
                        .collect();
                    let mut load = |relative: &str| {
                        let file = match &directory {
                            None => Name::standard(format!("{path}/{relative}")),
                            Some(dir) => Name::project(package::join(dir, relative)),
                        };
                        let loaded = reader.inside(&file, directory.as_deref()).and_then(|()| {
                            if !file.standard {
                                catalog.own(&file.path, &path)?;
                            }
                            if let Some(&known) = names.get(&file) {
                                return Ok(known);
                            }
                            let data = reader.read(&file)?;
                            let index = modules.len() + next.len();
                            let (imported, selected) = module(&file, &data, target, &mut problems);
                            if !file.standard {
                                files.push(Resource::new(file.path.clone(), &data));
                            }
                            next.push(imported);
                            kept.push(selected);
                            names.insert(file.clone(), index);
                            Ok(index)
                        });
                        match loaded {
                            Ok(index) if matches!(kept[index], Selected::Excluded(_)) => {
                                problems.push(Diagnostic::new(
                                    Code::ExcludedFile,
                                    at.clone(),
                                    format!("the build target excludes the file {:?}", file.path),
                                ));
                                None
                            }
                            Ok(index) => Some(index),
                            Err(problem) => {
                                problems.push(problem.diagnostic(at.clone(), &file.path));
                                None
                            }
                        }
                    };
                    let types = types
                        .as_deref()
                        .and_then(|name| load(name.trim_start_matches("./")));
                    let mut operations = Vec::new();
                    for op in operations_of_package {
                        let index = if used.contains(&op.name) {
                            load(&op.module)
                        } else {
                            None
                        };
                        operations.push((op, index));
                    }
                    packages.push(rcl_check::Package {
                        alias: alias.clone(),
                        at: import.path.span,
                        types,
                        constants,
                        operations,
                    });
                    continue;
                }
                let wrapper = source.is_some() && current == 0;
                let found = match wrapper && generated(&path) {
                    true => converted.play(&path, &mut reader),
                    false => path::resolve(&modules[current], &path).and_then(|name| {
                        // A synthetic inventory wrapper invokes the selected
                        // entry. This grants no access to its neighbors or
                        // to any imports made by the entry itself.
                        if !wrapper || converted.entry.as_ref() != Some(&name.path) {
                            reader.inside(&name, directory.as_deref())?;
                        }
                        if let Some(owner) = &owner {
                            catalog.own(&name.path, owner)?;
                        }
                        converted.module(name, &mut reader)
                    }),
                };
                let index = found.and_then(|name| {
                    if let Some(&known) = names.get(&name) {
                        return Ok(known);
                    }
                    let data = reader.read(&name)?;
                    let index = modules.len() + next.len();
                    let (imported, selected) = module(&name, &data, target, &mut problems);
                    if !name.standard && !generated(&name.path) {
                        files.push(Resource::new(name.path.clone(), &data));
                    }
                    next.push(imported);
                    kept.push(selected);
                    names.insert(name, index);
                    Ok(index)
                });
                match index {
                    Ok(i) => {
                        if matches!(kept[i], Selected::Excluded(_)) {
                            problems.push(Diagnostic::new(
                                Code::ExcludedFile,
                                at.clone(),
                                format!("the build target excludes the file {path:?}"),
                            ));
                        }
                        imports.push(i);
                    }
                    Err(problem) => problems.push(problem.diagnostic(at, &path)),
                }
            }
            let mut assets = Assets {
                directory: directory.as_deref(),
                reader: &mut reader,
                loaded: &mut loaded,
                store: &mut store,
                problems: &mut problems,
            };
            assets.load(&mut modules[current]);
            modules[current].imports = imports;
            modules[current].packages = packages;
            modules.extend(next);
            current += 1;
        }
        Ok(Self {
            root,
            manifest,
            modules,
            excluded,
            files,
            assets: loaded,
            store,
            problems,
            converted,
        })
    }

    /// The name of a module for a person: the file of Ansible for a module that
    /// the converter made.
    pub fn shown(&self, name: &str) -> String {
        self.converted.named(name)
    }

    /// The notes of the converter about the files of Ansible that the imports
    /// name.
    pub fn notes(&self) -> &[Remark] {
        &self.converted.notes
    }

    /// The notes about the variables that only a run on this machine reads. No
    /// other command shows them.
    pub fn run_notes(&self) -> &[Remark] {
        &self.converted.run_notes
    }

    /// Bytes of a file of `@embed` or an external template, keyed by its
    /// normalized name within the project.
    pub fn asset(&self, name: &str) -> Option<&[u8]> {
        let name = Name::project(name.to_owned());
        self.store.get(self.assets.get(&name)?)
    }

    /// The names of the files that were read from the project: its modules,
    /// external templates and the files of `@embed`. The files of `std/` that it
    /// uses are compiled into the tool and are not among them, and neither is
    /// the wrapper of a run over an inventory.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.own_files().map(|file| file.path.as_str())
    }

    /// The files of the project without those of `std/` and the wrapper.
    fn own_files(&self) -> impl Iterator<Item = &Resource> {
        let modules = self.files.iter().filter(|file| file.path != WRAPPER);
        let assets = self.assets.iter();
        let assets = assets.filter(|(name, _)| !name.standard && !generated(&name.path));
        let ansible = &self.converted.files;
        modules.chain(assets.map(|(_, file)| file)).chain(ansible)
    }

    /// Transfer the resources to a backend without rereading the file system.
    pub fn into_resources(self) -> ResourceStore {
        self.store
    }

    /// Every file of the project that a program of it is built from, in the
    /// order of their paths.
    fn sources(&self) -> Vec<Resource> {
        let mut files: Vec<Resource> = self.own_files().cloned().collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        files.dedup_by(|a, b| a.path == b.path);
        files
    }

    /// The source of the file that a position names, and whether it is a file
    /// of `std/`. A file of the project can have the same path.
    pub fn source(&self, file: &Arc<str>) -> Option<(&Source, bool)> {
        let sources = || {
            let modules = self.modules.iter().flat_map(|m| {
                let external = m.external.values().map(|f| &f.source);
                let sources = std::iter::once(&m.parsed.source).chain(external);
                sources.map(|source| (source, m.standard))
            });
            let ansible = self.converted.sources.values();
            modules.chain(ansible.map(|source| (source, false)))
        };
        sources()
            .find(|(source, _)| source.holds(file))
            .or_else(|| sources().find(|(source, _)| source.name() == &**file))
    }

    /// Whether the target excludes the entry file by `@unit.build`. A tool
    /// leaves out such a file when a directory selects it (tool.md, section
    /// "The build target").
    pub fn excluded(&self) -> bool {
        self.excluded
    }

    /// The physical root on disk, or an empty path for a memory project.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The manifest of the project, or the default one for a project
    /// without `runcil.yaml`.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The logical name that appears in the plan for the entry file.
    pub fn entry(&self) -> &str {
        rcl_plan::made_from(self.modules[0].parsed.source.name())
    }

    /// Whether the entry is a file of Ansible, and its module a text that no
    /// person wrote.
    pub fn is_converted(&self) -> bool {
        generated(self.modules[0].parsed.source.name())
    }

    /// The plays of the entry, if the entry is a playbook.
    pub fn plays(&self) -> &[Play] {
        &self.converted.plays
    }

    /// Which tasks of the entry work through `sudo`, if it is a file of
    /// Ansible.
    pub fn sudo(&self) -> &Sudo {
        &self.converted.sudo
    }

    /// The inventory of [`Options::inventory`] for the program, or why a run
    /// cannot have it. `None` for an entry that is no file of Ansible.
    pub fn inventory(&self) -> Option<Result<&Inventory, &rcl_convert::Error>> {
        self.converted.inventory.as_ref().map(Result::as_ref)
    }

    /// The public arguments of the one explicitly local host of the entry.
    pub fn local_arguments(&self) -> Option<&str> {
        self.converted.local_arguments.as_deref()
    }

    /// The inventory as the options give it.
    pub fn given(&self) -> Option<&Given> {
        self.converted.given.as_ref()
    }

    /// Whether the manifest accepts the places without a form of this file.
    pub fn accepts(&self, file: &Path) -> bool {
        let real = file.canonicalize().ok();
        let accepted = self.manifest.accept.iter();
        let mut paths = accepted.map(|a| self.root.join(&a.path).canonicalize().ok());
        real.is_some() && paths.any(|path| path == real)
    }

    /// The entry of `ansible.accept` for a file of the inventory that has
    /// nothing to accept.
    pub fn idle_inventory(&self, inventory: &Inventory) -> Option<&Accepted> {
        let real = |file: &Path| file.canonicalize().ok();
        let gaps = inventory.report.iter().filter(|line| line.is_gap());
        let gaps: HashSet<_> = gaps.map(|line| real(Path::new(&line.file))).collect();
        let files = inventory.files.iter().map(|file| real(file));
        let idle: HashSet<_> = files.filter(|file| !gaps.contains(file)).collect();
        self.manifest.accept.iter().find(|entry| {
            let path = real(&self.root.join(&entry.path));
            path.is_some() && idle.contains(&path)
        })
    }

    /// Whether the entry file has a parameter of the type `Inventory`,
    /// which the options of the program bind (inventory.md, section 4). A
    /// type of this name that the file declares is another one.
    pub fn takes_inventory(&self) -> bool {
        const NAME: &str = "Inventory";
        let file = &self.entry_syntax().file;
        let mut types = file.params().filter_map(|p| p.ty.as_ref());
        let mut declarations = file.declarations.iter();
        types.any(|ty| ty.name == NAME && !ty.nullable)
            && !declarations.any(|d| matches!(d, Decl::Record(ty) if ty.name.name == NAME))
    }

    /// Syntax of the selected file, including its documentation blocks.
    pub fn entry_syntax(&self) -> &rcl_syntax::Parsed {
        &self.modules[0].parsed
    }

    /// Direct imports of a checked entry with their resolved declarations.
    /// Follow the loader's edges so that aliases and normalized paths agree
    /// with the signatures that the checker saw.
    pub fn imports(&self) -> impl Iterator<Item = (&str, &rcl_syntax::Parsed)> {
        self.imports_of(&self.modules[0])
    }

    fn imports_of<'a>(
        &'a self,
        module: &'a Module,
    ) -> impl Iterator<Item = (&'a str, &'a rcl_syntax::Parsed)> {
        module
            .parsed
            .file
            .declarations
            .iter()
            .filter_map(|decl| match decl {
                Decl::Import(import) if !rcl_check::is_package(import) => {
                    Some(import.alias.name.as_str())
                }
                _ => None,
            })
            .zip(module.imports.iter().map(|&i| &self.modules[i].parsed))
    }

    /// The entry file for the lint rules, with what the check found out if it
    /// passed.
    pub fn unit<'a>(
        &'a self,
        contracts: &'a [Contract],
        checked: Option<&'a Checked>,
    ) -> rcl_lint::Unit<'a> {
        self.module_unit(&self.modules[0], contracts)
            .notes(checked.map(|checked| &checked.notes))
    }

    fn module_unit<'a>(
        &'a self,
        module: &'a Module,
        contracts: &'a [Contract],
    ) -> rcl_lint::Unit<'a> {
        rcl_lint::Unit::new(&module.parsed, contracts).imports(self.imports_of(module))
    }

    /// Check all reachable files. Select only the entry's tests. The lint
    /// annotations name the rules of diagnostics.yaml.
    ///
    /// # Errors
    ///
    /// Syntax errors in any module precede the diagnostics of the check.
    pub fn check(
        &self,
        contracts: &[Contract],
        profile: &Profile,
    ) -> Result<Checked, Vec<Diagnostic>> {
        self.check_profiles(contracts, &Profiles::single(profile.clone()))
    }

    /// [`Project::check`] with the profile of the program and those of the
    /// sessions (sessions.md, section 1.3).
    ///
    /// # Errors
    ///
    /// As for [`Project::check`].
    pub fn check_profiles(
        &self,
        contracts: &[Contract],
        profiles: &Profiles,
    ) -> Result<Checked, Vec<Diagnostic>> {
        self.check_with(contracts, profiles, &rcl_lint::Registry::standard())
    }

    /// [`Project::check_profiles`] with the lint rules of `registry`, which the
    /// annotations `@nolint` of every kept owner must name (language.md,
    /// section 40.6).
    ///
    /// # Errors
    ///
    /// As for [`Project::check`], with the errors of the annotations.
    pub fn check_with(
        &self,
        contracts: &[Contract],
        profiles: &Profiles,
        registry: &rcl_lint::Registry,
    ) -> Result<Checked, Vec<Diagnostic>> {
        self.check_modules(contracts, profiles, registry)
            .map_err(|diagnostics| self.placed(diagnostics))
    }

    /// The diagnostics with the places in the files of Ansible instead of
    /// those in the modules that the converter made.
    fn placed(&self, mut diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
        if self.converted.origins.is_empty() {
            return diagnostics;
        }
        let change = |at: &mut rcl_diag::Position, message: &mut String| {
            *message = self.converted.named(message);
            if let Some(place) = self.converted.place(at) {
                *at = place;
                message.push_str(", in the source that runcil convert writes for this file");
            }
        };
        for diagnostic in &mut diagnostics {
            change(&mut diagnostic.position, &mut diagnostic.message);
            if let Some(note) = &mut diagnostic.second {
                change(&mut note.position, &mut note.message);
            }
        }
        rcl_diag::sort(&mut diagnostics);
        diagnostics.dedup();
        diagnostics
    }

    fn check_modules(
        &self,
        contracts: &[Contract],
        profiles: &Profiles,
        registry: &rcl_lint::Registry,
    ) -> Result<Checked, Vec<Diagnostic>> {
        if self
            .modules
            .iter()
            .any(|m| !m.parsed.diagnostics.is_empty())
        {
            return rcl_check::check_project_with(&self.modules, contracts, profiles);
        }
        if !self.problems.is_empty() {
            let mut problems = self.problems.clone();
            rcl_diag::sort(&mut problems);
            return Err(problems);
        }
        let mut annotations = Vec::new();
        for module in &self.modules {
            let owners = rcl_lint::owners(&self.module_unit(module, contracts));
            let (errors, _) = rcl_lint::validate(&owners, registry, &module.parsed.source);
            annotations.extend(errors);
        }
        let mut result = rcl_check::check_project_with(&self.modules, contracts, profiles);
        if let Ok(checked) = &mut result {
            checked.plan.sources = self.sources();
            checked.plan.origins = self.converted.origins.clone();
        }
        if annotations.is_empty() {
            return result;
        }
        let mut diagnostics = result.err().unwrap_or_default();
        diagnostics.extend(annotations);
        rcl_diag::sort(&mut diagnostics);
        diagnostics.dedup();
        Err(diagnostics)
    }
}

/// What selection left of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selected {
    /// The file is kept, perhaps without some owners.
    Kept,
    /// The `@unit.build` at this `@` excludes the file.
    Excluded(rcl_diag::Span),
    /// The file has a syntax error, so nothing is selected.
    Syntax,
    /// A condition of the file has an error.
    Failed,
}

/// Parse a file and select it for `target`. The errors of its conditions
/// are problems of the project.
fn module(
    name: &Name,
    data: &[u8],
    target: &Target,
    problems: &mut Vec<Diagnostic>,
) -> (Module, Selected) {
    let mut parsed = rcl_syntax::parse(&name.path, data);
    let selection = rcl_check::select(&mut parsed, target);
    let selected = if !parsed.diagnostics.is_empty() {
        Selected::Syntax
    } else if !selection.diagnostics.is_empty() {
        Selected::Failed
    } else if let Some(at) = selection.excluded {
        Selected::Excluded(at)
    } else {
        Selected::Kept
    };
    problems.extend(selection.diagnostics);
    let module = Module {
        parsed,
        imports: Vec::new(),
        embeds: Embeds::new(),
        resources: Vec::new(),
        external: HashMap::new(),
        packages: Vec::new(),
        standard: name.standard,
    };
    (module, selected)
}

/// Reads the files that value annotations and templates name, under the same
/// prefix, root and byte limits as local imports. No expression is evaluated
/// for a path.
struct Assets<'a, 'r> {
    directory: Option<&'a str>,
    reader: &'a mut Reader<'r>,
    loaded: &'a mut HashMap<Name, Resource>,
    store: &'a mut ResourceStore,
    problems: &'a mut Vec<Diagnostic>,
}

impl Assets<'_, '_> {
    /// Reads all files of a module.
    fn load(&mut self, module: &mut Module) {
        use rcl_syntax::ast::{ArgValue, Expr};
        let standard = module.standard;
        let parsed = &module.parsed;
        let mut embeds = Embeds::new();
        let mut resources = Vec::new();
        let mut external = HashMap::new();
        self.embedded(
            &parsed.source,
            &parsed.embeds,
            standard,
            &mut embeds,
            &mut resources,
        );
        for decl in &parsed.file.declarations {
            let Decl::Template(t) = decl else { continue };
            let ArgValue::Expr(Expr::Str(literal)) = &t.body.value else {
                continue;
            };
            if t.body.key.name != "source" {
                continue;
            }
            let Some(resource) = self.read(&parsed.source, literal, standard) else {
                continue;
            };
            let bytes = self.store.get(&resource).expect("a loaded external file");
            if bytes.starts_with(b"\xef\xbb\xbf") {
                self.problems.push(Diagnostic::new(
                    Code::InvalidCharacter,
                    Source::new(resource.path.clone(), "").position(0),
                    "unexpected byte order mark in a template",
                ));
            }
            let file = rcl_syntax::parse_template(&resource.path, bytes);
            // A path in the template is relative to the template.
            self.embedded(
                &file.source,
                &file.embeds,
                standard,
                &mut embeds,
                &mut resources,
            );
            external.insert(t.name.name.clone(), file);
        }
        module.embeds = embeds;
        module.resources = resources;
        module.external = external;
    }

    fn embedded(
        &mut self,
        source: &Source,
        files: &[EmbeddedFile],
        standard: bool,
        embeds: &mut Embeds,
        resources: &mut Vec<Resource>,
    ) {
        for file in files {
            let Some(resource) = self.read(source, &file.path, standard) else {
                continue;
            };
            let bytes = self.store.get(&resource).expect("a loaded file");
            if !file.bytes && std::str::from_utf8(bytes).is_err() {
                self.problems.push(Diagnostic::new(
                    Code::InvalidText,
                    source.position(file.path.span.start),
                    "the file is not UTF-8: @embed.bytes gives its bytes",
                ));
            }
            let key = (source.name().to_owned(), file.span.start);
            embeds.insert(key, resource.path.clone());
            resources.push(resource);
        }
    }

    /// Reads the file that `literal` names, relative to the file `source`,
    /// which holds the literal.
    fn read(&mut self, source: &Source, literal: &Str, standard: bool) -> Option<Resource> {
        let path = literal.literal()?;
        let result = path::resolve_from(source.name(), standard, &path).and_then(|name| {
            self.reader.inside(&name, self.directory)?;
            if let Some(resource) = self.loaded.get(&name) {
                return Ok(resource.clone());
            }
            let bytes = self.reader.read(&name)?;
            let resource = self.store.insert(name.path.clone(), bytes.into());
            self.loaded.insert(name, resource.clone());
            Ok(resource)
        });
        match result {
            Ok(resource) => Some(resource),
            Err(problem) => {
                let at = source.position(literal.span.start);
                self.problems.push(problem.diagnostic(at, &path));
                None
            }
        }
    }
}

impl Problem {
    fn diagnostic(self, at: rcl_diag::Position, path: &str) -> Diagnostic {
        let (code, message) = match self {
            Self::Outside => (
                Code::InvalidPath,
                "invalid path or path outside the project",
            ),
            Self::TooLarge => (Code::FileTooLarge, "file or project exceeds its size limit"),
            Self::Read(_) => (Code::ModuleNotFound, "cannot read file"),
            Self::NotConverted(place, reason) => {
                let at = place.unwrap_or(at);
                let message = format!("{path:?} gives no module: {reason}");
                return Diagnostic::new(Code::NotConverted, at, message);
            }
            Self::File(file, problem) => return problem.diagnostic(at, &file),
        };
        Diagnostic::new(code, at, format!("{message}: {path:?}"))
    }
}
