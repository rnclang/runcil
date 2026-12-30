//! Resolution of nonstandard packages. A git import always reads a verified
//! snapshot. Loading a project never starts git or any other package tool.
use crate::path::{Name, Problem, Reader};
use crate::{Dependency, Manifest, Package};
use rcl_diag::{Code, Diagnostic, Position};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

/// Return the normalized project-relative directory for a path dependency.
///
/// # Errors
///
/// The spelling must be relative to the project and stay in it.
pub fn local_directory(input: &str) -> io::Result<String> {
    if !input.starts_with("./") && !input.starts_with("../") {
        return Err(invalid("expected a relative directory"));
    }
    let mut parts = Vec::new();
    for component in Path::new(input).components() {
        match component {
            Component::Normal(name) => parts.push(
                name.to_str()
                    .ok_or_else(|| invalid("expected a UTF-8 path"))?,
            ),
            Component::CurDir => (),
            Component::ParentDir if parts.pop().is_some() => (),
            _ => return Err(invalid("package directory outside the project")),
        }
    }
    Ok(parts.join("/"))
}

/// Register the names alone, before resolving any imports. Unused packages
/// may be missing, and a path must not depend on the order of imports.
pub(super) fn directories(manifest: &Manifest) -> HashSet<PathBuf> {
    let fetched = |name: &String| Path::new(".runcil/packages").join(name);
    manifest
        .packages
        .iter()
        .filter_map(|(name, source)| match source {
            Dependency::Path(path) => local_directory(path).ok().map(PathBuf::from),
            Dependency::Git { .. } => Some(fetched(name)),
        })
        .chain(manifest.pins.keys().map(fetched))
        .collect()
}

pub(super) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(out, "{byte:02x}").expect("writing to a string");
    }
    out
}

fn invalid(message: &str) -> io::Error {
    io::Error::other(message)
}

pub(super) fn valid_file(path: &str) -> bool {
    path.split('/')
        .all(|part| !matches!(part, "" | "." | "..") && !part.bytes().any(|c| c < 32))
}

/// Produce the names before reading any contents. Only real directories
/// and regular files are part of the digest, so never follow a link.
pub(super) fn paths(root: &Path) -> io::Result<Vec<String>> {
    if !root.symlink_metadata()?.is_dir() {
        return Err(invalid("expected a directory, not a link"));
    }
    let mut todo = vec![PathBuf::new()];
    let mut files = Vec::new();
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(root.join(&dir))? {
            let entry = entry?;
            let relative = dir.join(entry.file_name());
            let name = relative.to_str().filter(|s| valid_file(s)).ok_or_else(|| {
                invalid("a package path is not UTF-8 or contains a control character")
            })?;
            let kind = entry.file_type()?;
            if kind.is_file() {
                files.push(name.to_owned());
            } else if kind.is_dir() {
                todo.push(relative);
            } else {
                return Err(invalid(
                    "a package can contain only regular files and directories",
                ));
            }
        }
    }
    files.sort_unstable();
    Ok(files)
}

pub(super) fn digest(rows: impl IntoIterator<Item = (String, String)>) -> String {
    let mut hash = Sha256::new();
    for (name, file) in rows {
        hash.update(file);
        hash.update(b"  ");
        hash.update(name);
        hash.update(b"\n");
    }
    hex(&hash.finalize())
}

/// Digest of a fetched directory by project.md, section 5.
///
/// # Errors
///
/// A file cannot be read, a link is present or a path is invalid.
pub fn digest_directory(root: &Path) -> io::Result<String> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut rows = Vec::new();
    let mut block = vec![0; 64 * 1024];
    for path in paths(root)? {
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join(&path))?;
        if !file.metadata()?.is_file() {
            return Err(invalid("expected a regular file"));
        }
        let mut hash = Sha256::new();
        loop {
            let count = file.read(&mut block)?;
            if count == 0 {
                break;
            }
            hash.update(&block[..count]);
        }
        rows.push((path, hex(&hash.finalize())));
    }
    Ok(digest(rows))
}

pub(super) fn join(root: &str, name: &str) -> String {
    if root.is_empty() {
        name.into()
    } else {
        format!("{root}/{name}")
    }
}

#[derive(Clone)]
pub(super) struct Bound {
    pub dir: String,
    pub package: Package,
}

#[derive(Default)]
pub(super) struct Catalog {
    by_name: HashMap<String, Bound>,
    /// The package of each module, carried across relative imports.
    owners: HashMap<String, String>,
}

impl Catalog {
    pub fn own(&mut self, file: &str, owner: &str) -> Result<(), Problem> {
        if self
            .owners
            .get(file)
            .is_some_and(|previous| previous != owner)
        {
            return Err(Problem::Outside);
        }
        self.owners.insert(file.into(), owner.into());
        Ok(())
    }

    pub fn owner(&self, module: &rcl_check::Module) -> Option<String> {
        (!module.standard)
            .then(|| self.owners.get(module.parsed.source.name()).cloned())
            .flatten()
    }

    pub fn import(
        &mut self,
        project: &Manifest,
        owner: Option<&str>,
        name: &str,
        at: &Position,
        reader: &mut Reader<'_>,
    ) -> Result<Bound, Diagnostic> {
        let problem = |why: &str| {
            Diagnostic::new(
                Code::PackageNotAvailable,
                at.clone(),
                format!("cannot load {name}: {why}"),
            )
        };
        let required = owner.map_or(&project.packages, |name| {
            &self.by_name[name].package.packages
        });
        let source = required.get(name).ok_or_else(|| {
            problem(&format!(
                "{} does not name this package",
                owner.unwrap_or("the project")
            ))
        })?;
        let pin = match source {
            Dependency::Path(_) => None,
            Dependency::Git { .. } => {
                let pin = project
                    .pins
                    .get(name)
                    .ok_or_else(|| problem("the package was not fetched"))?;
                if !pin.satisfies(source)
                    || project
                        .packages
                        .get(name)
                        .is_some_and(|d| !pin.satisfies(d))
                    || self
                        .by_name
                        .values()
                        .filter_map(|b| b.package.packages.get(name))
                        .any(|d| !pin.satisfies(d))
                {
                    return Err(problem(
                        "the repository or version in runcil.lock does not meet the requirements",
                    ));
                }
                Some(pin)
            }
        };
        let dir = match source {
            Dependency::Path(path) => local_directory(path).map_err(|e| problem(&e.to_string()))?,
            Dependency::Git { .. } => format!(".runcil/packages/{name}"),
        };
        if let Some(known) = self.by_name.get(name) {
            if known.dir != dir {
                return Err(problem("imports use different package directories"));
            }
            return Ok(known.clone());
        }
        if let Some(pin) = pin {
            reader
                .verify(&dir, &pin.sha256)
                .map_err(|error| problem(&error))?;
        }
        let file = Name::project(join(&dir, "package.yaml"));
        reader
            .inside(&file, Some(&dir))
            .map_err(|_| problem("package.yaml must be inside the package"))?;
        let data = reader
            .read(&file)
            .map_err(|e| problem(&format!("cannot read {}: {}", file.path, e.entry())))?;
        let package = Package::parse(&data)
            .map_err(|errors| problem(&format!("{}:{}", file.path, errors[0])))?;
        if package.name != name {
            return Err(problem("package.yaml has another package name"));
        }
        if let (Some(pin), Some(version)) = (pin, &package.version)
            && &pin.version != version
        {
            return Err(problem(
                "the version of package.yaml differs from runcil.lock",
            ));
        }
        // A later import can constrain an earlier selection even when the
        // operation used here does not itself call that dependency.
        for (other, required) in &package.packages {
            if (self.by_name.contains_key(other) || other == name)
                && (!project
                    .pins
                    .get(other)
                    .is_some_and(|p| p.satisfies(required))
                    || matches!(project.packages.get(other), Some(Dependency::Path(_))))
            {
                return Err(problem(&format!(
                    "the selected package {other} does not meet the requirements of {name}"
                )));
            }
        }
        if package.native && !project.native.contains(name) {
            return Err(Diagnostic::new(
                Code::PackageNotAllowed,
                at.clone(),
                format!("{name} contains native code and is missing from allow.native"),
            ));
        }
        let bound = Bound { dir, package };
        self.by_name.insert(name.into(), bound.clone());
        Ok(bound)
    }
}
