//! Logical file names are relative to the project root and use '/' even
//! when the storage uses a different representation.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rcl_diag::Position;

use crate::{Limits, LoadError};

pub(super) enum Problem {
    Outside,
    TooLarge,
    Read(io::Error),
    /// A file of Ansible gives no module: the place in it, if there is one,
    /// and the reason.
    NotConverted(Option<Position>, String),
    /// The problem of another file than the one that the import names.
    File(String, Box<Problem>),
}

impl From<io::Error> for Problem {
    fn from(e: io::Error) -> Self {
        Self::Read(e)
    }
}

impl Problem {
    pub fn entry(self) -> io::Error {
        match self {
            Self::TooLarge => io::Error::other("entry exceeds the file or project size limit"),
            Self::Outside => io::Error::other("entry is outside the project root"),
            Self::Read(e) => e,
            Self::NotConverted(_, reason) => io::Error::other(reason),
            Self::File(name, problem) => match *problem {
                Self::TooLarge => {
                    io::Error::other(format!("{name} exceeds the file or project size limit"))
                }
                Self::Outside => io::Error::other(format!("{name} is outside the project root")),
                problem => {
                    let error = problem.entry();
                    io::Error::new(error.kind(), format!("{name}: {error}"))
                }
            },
        }
    }
}

/// The identity of a file. The files of `std/` are compiled into the tool,
/// and a project can have a directory `std` of its own, so the same path can
/// name two files.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Name {
    /// Whether the file is one of the tool and not of the project.
    pub standard: bool,
    /// The path from the root, with `/` between its parts.
    pub path: String,
}

impl Name {
    pub fn project(path: String) -> Self {
        Self {
            standard: false,
            path,
        }
    }

    pub fn standard(path: String) -> Self {
        Self {
            standard: true,
            path,
        }
    }
}

/// A spelling in the source is relative to the module that contains it, and
/// names a file of the same project or of the same standard package.
/// Resolve dot components before asking the file system to follow links.
pub(super) fn resolve(module: &rcl_check::Module, path: &str) -> Result<Name, Problem> {
    resolve_from(module.parsed.source.name(), module.standard, path)
}

/// [`resolve`] for a path in the file `source`, which can be a template file.
pub(super) fn resolve_from(source: &str, standard: bool, path: &str) -> Result<Name, Problem> {
    if !path.starts_with("./") && !path.starts_with("../") {
        return Err(Problem::Outside);
    }
    let mut parts: Vec<_> = source.split('/').collect();
    parts.pop();
    for part in path.split('/') {
        match part {
            "" => return Err(Problem::Outside),
            "." => {}
            ".." => {
                parts.pop().ok_or(Problem::Outside)?;
            }
            name => parts.push(name),
        }
    }
    Ok(Name {
        standard,
        path: parts.join("/"),
    })
}

#[derive(Hash, PartialEq, Eq)]
enum Id {
    Disk(u64, u64),
    Memory(String),
}

pub(super) enum Files<'a> {
    Disk(PathBuf),
    Memory(HashMap<&'a str, &'a [u8]>),
}

/// Find the nearest manifest from the entry's parent, regardless of the
/// directory in which the caller started the command.
pub(super) fn root(entry: &Path, explicit: Option<&Path>) -> Result<(PathBuf, String), LoadError> {
    if let Some(dir) = explicit {
        let error = match dir.metadata() {
            Ok(meta) if meta.is_dir() => None,
            Ok(_) => Some(io::ErrorKind::NotADirectory.into()),
            Err(e) => Some(e),
        };
        if let Some(e) = error {
            return Err(LoadError::Unreadable(dir.to_owned(), e));
        }
    }
    locate(entry, explicit).map_err(LoadError::Entry)
}

fn locate(entry: &Path, explicit: Option<&Path>) -> io::Result<(PathBuf, String)> {
    let absolute = std::path::absolute(entry)?;
    let parent = absolute
        .parent()
        .ok_or_else(|| io::Error::other("entry needs a file name"))?;
    // A role can be a project of its own.
    let own = absolute.join("runcil.yaml").is_file();
    let first = if own { &absolute } else { parent };
    let root = match explicit {
        Some(dir) => std::path::absolute(dir)?,
        None => first
            .ancestors()
            .find(|p| p.join("runcil.yaml").is_file())
            .unwrap_or(parent)
            .to_owned(),
    };
    let physical = root.canonicalize()?;
    // Prefer the logical spelling for an alias inside the project. If
    // the caller used two spellings for the root itself, reconcile them.
    let relative = match absolute.strip_prefix(&root) {
        Ok(path)
            if path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))) =>
        {
            path.to_owned()
        }
        _ => {
            let actual_parent = parent.canonicalize()?;
            let dir = actual_parent
                .strip_prefix(&physical)
                .map_err(|_| Problem::Outside.entry())?;
            dir.join(
                absolute
                    .file_name()
                    .ok_or_else(|| io::Error::other("entry needs a file name"))?,
            )
        }
    };
    let relative = if absolute == root {
        PathBuf::from(".")
    } else {
        relative
    };
    let name = relative
        .to_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| io::Error::other("expected a UTF-8 file name"))?;
    Ok((physical, name.to_owned()))
}

pub(super) struct Reader<'a> {
    files: Files<'a>,
    directories: HashSet<PathBuf>,
    physical: HashSet<PathBuf>,
    limits: Limits,
    seen: HashSet<Id>,
    remaining: u64,
    /// The files that the converter made, by their names. The files that they
    /// come from count toward the limits.
    made: HashMap<String, Vec<u8>>,
    verified: HashMap<String, HashMap<String, Vec<u8>>>,
}

impl<'a> Reader<'a> {
    pub fn new(files: Files<'a>, limits: Limits, manifest: &crate::Manifest) -> Self {
        let directories = crate::package::directories(manifest);
        let physical = match &files {
            Files::Disk(root) => directories
                .iter()
                .filter_map(|dir| root.join(dir).canonicalize().ok())
                .filter(|dir| dir.starts_with(root))
                .collect(),
            Files::Memory(_) => HashSet::new(),
        };
        Self {
            directories,
            physical,
            files,
            limits,
            seen: HashSet::new(),
            remaining: limits.project,
            made: HashMap::new(),
            verified: HashMap::new(),
        }
    }

    /// The root of a project on the disk.
    pub fn root(&self) -> Option<PathBuf> {
        match &self.files {
            Files::Disk(root) => Some(root.clone()),
            Files::Memory(_) => None,
        }
    }

    /// The limits for the files that the converter reads for one module.
    pub fn limits(&self) -> rcl_convert::Limits {
        rcl_convert::Limits {
            file: self.limits.file.min(u64::from(u32::MAX)),
            project: self.limits.project,
        }
    }

    /// Adds a file that the converter made.
    pub fn add(&mut self, name: String, bytes: Vec<u8>) {
        self.made.insert(name, bytes);
    }

    /// A module selected as the entry may itself be in a registered package.
    /// The closest enclosing directory wins when two packages are nested.
    pub fn directory(&self, path: &str) -> Option<String> {
        Self::enclosing(&self.directories, Path::new(path))?
            .to_str()
            .map(str::to_owned)
    }

    fn enclosing<'p>(directories: &HashSet<PathBuf>, path: &'p Path) -> Option<&'p Path> {
        path.ancestors().find(|p| directories.contains(*p))
    }

    /// Check the boundary before consulting either the module or resource
    /// cache. Reusing an already loaded file must not grant access to it.
    pub fn inside(&self, file: &Name, directory: Option<&str>) -> Result<(), Problem> {
        if file.standard {
            return Ok(());
        }
        let expected = directory.map(Path::new);
        if Self::enclosing(&self.directories, Path::new(&file.path)) != expected {
            return Err(Problem::Outside);
        }
        if let Files::Disk(root) = &self.files {
            let package = expected
                .map(|dir| root.join(dir).canonicalize())
                .transpose()?;
            if package.as_ref().is_some_and(|p| !p.starts_with(root)) {
                return Err(Problem::Outside);
            }
            if !self.physical.is_empty()
                && let Ok(path) = root.join(&file.path).canonicalize()
                && Self::enclosing(&self.physical, &path) != package.as_deref()
            {
                return Err(Problem::Outside);
            }
        }
        Ok(())
    }

    /// Retain the bytes that were hashed. A file added or changed later
    /// cannot take the place of a verified module in this build.
    pub fn verify(&mut self, dir: &str, expected: &str) -> Result<(), String> {
        use crate::package;
        use sha2::{Digest, Sha256};
        let prefix = format!("{dir}/");
        let files = match &self.files {
            Files::Disk(root) => {
                let folder = root.join(dir);
                if folder.canonicalize().ok().as_ref() != Some(&folder)
                    || !spelled(root, dir).unwrap_or(false)
                {
                    return Err("the package was not fetched into its own directory".into());
                }
                package::paths(&folder).map_err(|e| format!("cannot list files: {e}"))?
            }
            Files::Memory(map) => {
                let mut files = map
                    .keys()
                    .filter_map(|path| path.strip_prefix(&prefix).map(str::to_owned))
                    .collect::<Vec<_>>();
                files.sort_unstable();
                files
            }
        };
        let mut rows = Vec::new();
        let mut snapshot = HashMap::new();
        for path in files {
            if !package::valid_file(&path) {
                return Err("invalid path in the package".into());
            }
            let name = Name::project(format!("{prefix}{path}"));
            let bytes = self
                .read(&name)
                .map_err(|e| format!("cannot read {path}: {}", e.entry()))?;
            rows.push((path, package::hex(&Sha256::digest(&bytes))));
            snapshot.insert(name.path, bytes);
        }
        if package::digest(rows) != expected {
            return Err("the digest of the package differs from runcil.lock".into());
        }
        self.verified.insert(prefix, snapshot);
        Ok(())
    }

    pub fn read(&mut self, file: &Name) -> Result<Vec<u8>, Problem> {
        let name = file.path.as_str();
        if file.standard {
            // A conformance case can give more files of std/, under names
            // that the specification does not use.
            let more = match &self.files {
                Files::Memory(files) => files.get(name).map(|bytes| bytes.to_vec()),
                Files::Disk(_) => None,
            };
            return name
                .strip_prefix("std/")
                .and_then(rcl_contract::manifest::std_file)
                .map(|text| text.as_bytes().to_vec())
                .or(more)
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound).into());
        }
        if let Some((_, files)) = self
            .verified
            .iter()
            .find(|(prefix, _)| name.starts_with(prefix.as_str()))
        {
            return files
                .get(name)
                .cloned()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound).into());
        }
        if let Some(bytes) = self.made.get(name) {
            return Ok(bytes.clone());
        }
        match &self.files {
            Files::Disk(root) => {
                let (file, id, size) = open(root, name)?;
                self.bytes(file, id, size)
            }
            Files::Memory(files) => {
                let bytes = *files
                    .get(name)
                    .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
                self.bytes(bytes, Id::Memory(name.to_owned()), bytes.len() as u64)
            }
        }
    }

    fn bytes(&mut self, input: impl Read, id: Id, size: u64) -> Result<Vec<u8>, Problem> {
        let known = self.seen.contains(&id);
        let budget = if known {
            self.limits.file
        } else {
            self.limits.file.min(self.remaining)
        };
        // A span stores byte offsets in u32. Limit the read as well as
        // checking the size, since an open file can grow.
        let limit = budget.min(u64::from(u32::MAX));
        if size > limit {
            return Err(Problem::TooLarge);
        }
        let mut bytes = Vec::new();
        input.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            return Err(Problem::TooLarge);
        }
        if self.seen.insert(id) {
            self.remaining -= bytes.len() as u64;
        }
        Ok(bytes)
    }
}

/// Whether the directory `dir` has an entry with exactly this name. The user
/// may enter a directory that he cannot list, such as the home directory of
/// somebody else. Then the system tells the real name of the entry, unless
/// it is a link.
fn has(dir: &Path, name: &str) -> io::Result<bool> {
    let entries = match dir.read_dir() {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let path = dir.join(name);
            return Ok(path.is_symlink() || path.canonicalize()?.file_name() == Some(name.as_ref()));
        }
        entries => entries?,
    };
    for entry in entries {
        if entry?.file_name() == name {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether every part of the name of a file has the letters of the disk.
pub fn spelled(root: &Path, name: &str) -> io::Result<bool> {
    let mut dir = root.to_path_buf();
    for component in name.split('/') {
        if !has(&dir, component)? {
            return Ok(false);
        }
        dir.push(component);
    }
    Ok(true)
}

fn open(root: &Path, name: &str) -> Result<(File, Id, u64), Problem> {
    let path = root.join(name);
    let canonical = path.canonicalize()?;
    if !canonical.starts_with(root) {
        return Err(Problem::Outside);
    }
    // A case-insensitive volume must not turn a misspelled import into
    // another name of the same file.
    if !spelled(root, name)? {
        return Err(io::Error::from(io::ErrorKind::NotFound).into());
    }
    let before = canonical.metadata()?;
    if !before.is_file() {
        return Err(io::Error::other("expected a regular file").into());
    }
    let file = File::open(&canonical)?;
    let meta = file.metadata()?;
    if (before.dev(), before.ino()) != (meta.dev(), meta.ino()) || path.canonicalize()? != canonical
    {
        return Err(io::Error::other("file changed while opening it").into());
    }
    Ok((file, Id::Disk(meta.dev(), meta.ino()), meta.len()))
}
