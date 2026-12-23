//! Logical file names are relative to the project root and use '/' even
//! when the storage uses a different representation.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::Limits;

pub(super) enum Problem {
    Outside,
    TooLarge,
    Read(io::Error),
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
        }
    }
}

/// A spelling in the source is relative to the module that contains it.
/// Resolve dot components before asking the file system to follow links.
pub(super) fn resolve(file: &str, path: &str) -> Result<String, Problem> {
    if !path.starts_with("./") && !path.starts_with("../") {
        return Err(Problem::Outside);
    }
    let mut parts: Vec<_> = file.split('/').collect();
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
    Ok(parts.join("/"))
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
pub(super) fn root(entry: &Path, explicit: Option<&Path>) -> io::Result<(PathBuf, String)> {
    let absolute = std::path::absolute(entry)?;
    let parent = absolute
        .parent()
        .ok_or_else(|| io::Error::other("entry needs a file name"))?;
    let root = match explicit {
        Some(dir) => std::path::absolute(dir)?,
        None => parent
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
    let name = relative
        .to_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| io::Error::other("expected a UTF-8 file name"))?;
    Ok((physical, name.to_owned()))
}

pub(super) struct Reader<'a> {
    files: Files<'a>,
    limits: Limits,
    seen: HashSet<Id>,
    remaining: u64,
}

impl<'a> Reader<'a> {
    pub fn new(files: Files<'a>, limits: Limits) -> Self {
        Self {
            files,
            limits,
            seen: HashSet::new(),
            remaining: limits.project,
        }
    }

    pub fn read(&mut self, name: &str) -> Result<Vec<u8>, Problem> {
        // The files of std/ are compiled in. A conformance case can give
        // more of them, under names that the specification does not use.
        if let Some(path) = name.strip_prefix("std/") {
            if let Files::Memory(files) = &self.files
                && let Some(bytes) = files.get(name)
            {
                return Ok(bytes.to_vec());
            }
            return rcl_contract::manifest::std_file(path)
                .map(|text| text.as_bytes().to_vec())
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound).into());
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

fn open(root: &Path, name: &str) -> Result<(File, Id, u64), Problem> {
    let path = root.join(name);
    let canonical = path.canonicalize()?;
    if !canonical.starts_with(root) {
        return Err(Problem::Outside);
    }
    // A case-insensitive volume must not turn a misspelled import into
    // another name of the same file.
    let mut dir = root.to_path_buf();
    for component in name.split('/') {
        let mut found = false;
        for entry in dir.read_dir()? {
            if entry?.file_name() == component {
                found = true;
                break;
            }
        }
        if !found {
            return Err(io::Error::from(io::ErrorKind::NotFound).into());
        }
        dir.push(component);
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
