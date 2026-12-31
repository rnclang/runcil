//! The files of the input. `runcil convert` reads them at the paths of the
//! command line. An import reads them below the root of a project: then every
//! path is relative to the root, nothing outside of it is read, and the files
//! that were read are known afterwards.

use std::cell::RefCell;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use crate::Limits;

/// The root of a project and what was read below it.
#[derive(Debug, Default)]
pub(crate) struct Root {
    /// The directory, without links in its path.
    dir: PathBuf,
    /// For convert, paths start at the working directory. Keep the spelling
    /// of the selected root for diagnostics. Imports use project paths.
    command_root: Option<PathBuf>,
    roles: RoleDirs,
    limits: Limits,
    /// The files that were read, in their order.
    pub read: Vec<(PathBuf, Vec<u8>)>,
    /// The files outside of the root that the input names.
    pub outside: Vec<PathBuf>,
    /// A role can recover from a failed read by treating the file as
    /// absent. A scoped conversion must still report the failed read.
    pub failed: Option<(PathBuf, String)>,
}

thread_local! {
    /// The root of the import that this thread converts.
    static ROOT: RefCell<Option<Root>> = const { RefCell::new(None) };
}

/// Limit reads to the canonical directory `dir` and give what was read.
pub(crate) fn below<T>(
    dir: &Path,
    command_root: Option<&Path>,
    roles: &RoleDirs,
    limits: Limits,
    f: impl FnOnce() -> T,
) -> (T, Root) {
    /// Ends the scope also when the conversion panics.
    struct Scope;
    impl Drop for Scope {
        fn drop(&mut self) {
            ROOT.take();
        }
    }
    ROOT.set(Some(Root {
        dir: dir.to_owned(),
        command_root: command_root.map(Path::to_owned),
        roles: roles.clone(),
        limits,
        ..Root::default()
    }));
    let scope = Scope;
    let out = f();
    let root = ROOT.take().unwrap_or_default();
    drop(scope);
    (out, root)
}

/// The path for the system.
fn full(path: &Path) -> PathBuf {
    ROOT.with_borrow(|root| match root {
        Some(root) if root.command_root.is_none() => root.dir.join(path),
        _ => path.to_owned(),
    })
}

/// Whether the path is below the root, also after its links.
pub(crate) fn inside(path: &Path) -> bool {
    ROOT.with_borrow(|root| {
        root.as_ref().is_none_or(|root| {
            let real = canonicalize(path);
            real.is_ok_and(|p| p.starts_with(&root.dir))
        })
    })
}

pub(crate) fn is_file(path: impl AsRef<Path>) -> bool {
    full(path.as_ref()).is_file()
}

/// Probe the ordinary source search without discarding the distinction
/// between a missing path and an existing non-file. Check the project
/// boundary when reading, as for other controller inputs.
pub(crate) fn file_candidate(dir: &Path, file: &Path) -> io::Result<PathBuf> {
    let path = dir.join(file);
    if !full(&path).metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    Ok(path)
}

/// Whether `dir` is in the project, or without one in the directory `own` of
/// the playbook.
pub(crate) fn inside_project(dir: &Path, own: &Path) -> bool {
    let own = if own.as_os_str().is_empty() {
        Path::new(".")
    } else {
        own
    };
    let root = ROOT.with_borrow(|root| root.as_ref().map(|root| root.dir.clone()));
    let root = root.or_else(|| canonicalize(own).ok());
    let dir = canonicalize(dir).ok();
    dir.zip(root)
        .is_some_and(|(dir, root)| dir.starts_with(root))
}

/// Whether Ansible finds something at the path. It follows links, and an
/// error other than a missing part of the path counts as something.
pub(crate) fn exists(path: &Path) -> bool {
    match full(path).metadata() {
        Ok(_) => true,
        Err(e) => !matches!(
            e.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ),
    }
}

pub(crate) fn is_dir(path: impl AsRef<Path>) -> bool {
    full(path.as_ref()).is_dir()
}

pub(crate) fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    full(path).canonicalize()
}

pub(crate) fn read_dir(path: impl AsRef<Path>) -> io::Result<fs::ReadDir> {
    check_path(path.as_ref())?;
    fs::read_dir(full(path.as_ref()))
}

/// The text of a file of which only the words count, or `None`.
pub(crate) fn words(path: impl AsRef<Path>) -> Option<String> {
    let path = path.as_ref();
    // Nothing needs a file outside of the project here.
    let bytes = inside(path).then(|| read(path).ok()).flatten()?;
    String::from_utf8(bytes).ok()
}

/// Explicit, ordered roots for named roles, stored relative to the project.
#[derive(Clone, Debug, Default)]
pub struct RoleDirs(Vec<PathBuf>);

impl RoleDirs {
    /// Check all directories up front, even the ones after a matching role.
    /// The caller supplies the physical project root.
    ///
    /// # Errors
    ///
    /// An unreadable or missing directory, an escape or a symbolic link.
    pub fn new(root: &Path, dirs: &[PathBuf]) -> io::Result<Self> {
        let mut paths = Vec::new();
        for dir in dirs {
            let path = dir.strip_prefix(root).unwrap_or(dir);
            let error = || {
                io::Error::other(format!(
                    "--role-dir {} needs a directory in the project without symbolic links",
                    dir.display()
                ))
            };
            if dir.as_os_str().is_empty() || !plain_dir(root, path).map_err(|_| error())? {
                return Err(error());
            }
            paths.push(path.to_owned());
        }
        Ok(Self(paths))
    }
}

/// A missing role lets the next directory try. An unsafe or unreadable
/// candidate must never redirect a call to another implementation.
fn plain_dir(base: &Path, path: &Path) -> io::Result<bool> {
    use std::path::Component;

    let mut at = base.to_owned();
    for part in path.components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(name) if !name.eq_ignore_ascii_case(".runcil") => at.push(name),
            _ => return Err(io::Error::other("expected a path in the project")),
        }
        match at.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
            _ => {
                return Err(io::Error::other(
                    "expected a directory without symbolic links",
                ));
            }
        }
    }
    Ok(true)
}

pub(crate) fn explicit_roles() -> bool {
    ROOT.with_borrow(|root| root.as_ref().is_some_and(|r| !r.roles.0.is_empty()))
}

/// With explicit directories, a nested role keeps the search path of its
/// playbook. The caller's sibling directory follows the configured list.
pub(crate) fn named_role(
    name: &Path,
    nearby: &[PathBuf],
    book: Option<&Path>,
) -> io::Result<Option<PathBuf>> {
    let (root, base, roles) = ROOT.with_borrow(|root| {
        let root = root
            .as_ref()
            .expect("explicit role directories have a project");
        (
            root.dir.clone(),
            root.command_root.clone(),
            root.roles.clone(),
        )
    });
    let logical = std::path::absolute(base.as_deref().unwrap_or(&root))?;
    let local = book
        .map(|dir| dir.join("roles"))
        .or_else(|| nearby.first().cloned());
    let configured = roles.0.into_iter().map(|dir| match &base {
        Some(base) => base.join(dir),
        None => dir,
    });
    for dir in local
        .into_iter()
        .chain(configured)
        .chain(nearby.get(1).cloned())
        .chain(book.map(Path::to_owned))
    {
        let candidate = dir.join(name);
        let full = std::path::absolute(full(&candidate))?;
        let relative = full
            .strip_prefix(&logical)
            .or_else(|_| full.strip_prefix(&root))
            .map_err(|_| io::Error::other("role outside the project"))?;
        if plain_dir(&root, relative)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

/// Search the project's roles last, only when there is a project root.
pub(crate) fn project_roles() -> Option<PathBuf> {
    ROOT.with_borrow(|root| {
        let root = root.as_ref()?;
        let base = root.command_root.as_deref().unwrap_or(Path::new(""));
        Some(base.join("roles"))
    })
}

/// The path of an import for the one of [`canonicalize`].
pub(crate) fn relative(path: &Path) -> PathBuf {
    ROOT.with_borrow(|root| {
        let below = root
            .as_ref()
            .filter(|r| r.command_root.is_none())
            .and_then(|r| path.strip_prefix(&r.dir).ok());
        below.unwrap_or(path).to_owned()
    })
}

/// How many bytes the file can have: no more than one file, and all files of
/// the import together no more than the project. `None` without a limit.
fn limit(path: &Path) -> Option<u64> {
    ROOT.with_borrow(|root| {
        let root = root.as_ref()?;
        let others = root.read.iter().filter(|(p, _)| p != path);
        let others: u64 = others.map(|(_, bytes)| bytes.len() as u64).sum();
        let left = root.limits.project.saturating_sub(others);
        Some(root.limits.file.min(left))
    })
}

/// Read the requested permissions from the same open file as the content.
#[cfg(unix)]
fn permissions(file: &fs::File) -> io::Result<u32> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    Ok(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn permissions(_: &fs::File) -> io::Result<u32> {
    Err(io::Error::other("the controller has no Unix file modes"))
}

/// The bytes of a file up to its limit. The file can grow while it is read.
fn bytes(path: &Path, preserve: bool) -> io::Result<(Vec<u8>, Option<u32>)> {
    let limit = limit(path).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    let file = fs::File::open(full(path))?;
    let mode = preserve.then(|| permissions(&file)).transpose()?;
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other("the file is larger than the limit"));
    }
    Ok((bytes, mode))
}

/// Missing optional directories and files are distinct from inputs that
/// resolve outside the project. Remember the latter even if the caller
/// ignores the error while searching for role files.
fn check_path(path: &Path) -> io::Result<()> {
    if inside(path) {
        return Ok(());
    }
    canonicalize(path)?;
    ROOT.with_borrow_mut(|root| {
        if let Some(root) = root {
            root.outside.push(path.to_owned());
        }
    });
    Err(io::Error::other("the input is outside of the project"))
}

/// The bytes of a file that the result depends on.
pub(crate) fn read(path: &Path) -> io::Result<Vec<u8>> {
    source(path, false).map(|(bytes, _)| bytes)
}

/// The content and, for mode: preserve, the permission bits of the source.
pub(crate) fn source(path: &Path, preserve: bool) -> io::Result<(Vec<u8>, Option<u32>)> {
    check_path(path)?;
    // Who asked for the module reports a file that is too large.
    let bytes = bytes(path, preserve);
    ROOT.with_borrow_mut(|root| {
        let Some(root) = root else { return };
        if let Err(e) = &bytes {
            root.failed
                .get_or_insert_with(|| (path.to_owned(), e.to_string()));
        }
        if !root.read.iter().any(|(p, _)| p == path) {
            let data = bytes
                .as_ref()
                .map(|(data, _)| data.clone())
                .unwrap_or_default();
            root.read.push((path.to_owned(), data));
        }
    });
    bytes
}

/// The text of a file that the result depends on.
pub(crate) fn text(path: &Path) -> io::Result<String> {
    let bytes = read(path)?;
    String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "the file is not UTF-8"))
}

/// Resolve a role with a leading parent path inside a selected project.
/// Only an absent candidate permits trying the next search directory.
pub(crate) fn parent_role(dir: &Path, name: &Path) -> io::Result<Option<PathBuf>> {
    use std::path::Component;

    let Some(root) = ROOT.with_borrow(|r| r.as_ref().map(|r| r.dir.clone())) else {
        return Ok(None);
    };
    let invalid =
        || io::Error::other("expected a relative role inside the project without symbolic links");
    // The implicit roles/ beside a playbook may be absent. Its parent
    // still names the directory of the playbook.
    let mut path = match full(dir).symlink_metadata() {
        Ok(entry) if entry.is_symlink() => return Err(invalid()),
        Err(e) if e.kind() == io::ErrorKind::NotFound && dir.ends_with("roles") => {
            canonicalize(&dir.parent().ok_or_else(invalid)?.join("."))?.join("roles")
        }
        _ => canonicalize(&dir.join("."))?,
    };
    if !path.starts_with(&root) {
        return Err(invalid());
    }
    let mut leaf = false;
    for part in name.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if !leaf && path != root => {
                path.pop();
            }
            Component::Normal(name) => {
                leaf = true;
                path.push(name);
                match path.symlink_metadata() {
                    Ok(entry) if entry.is_dir() => {}
                    Ok(_) => return Err(invalid()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                    Err(e) => return Err(e),
                }
            }
            _ => return Err(invalid()),
        }
    }
    Ok(leaf.then(|| relative(&path)))
}

/// Read a literal configuration file relative to the playbook. Without a
/// selected project the playbook directory is the boundary. Inspect every
/// component, including any removed by a later parent component.
pub(crate) fn configuration(dir: &Path, file: &Path) -> Option<String> {
    if !matches!(file.extension()?.to_str()?, "yml" | "yaml" | "json") {
        return None;
    }
    text(&local_file(dir, file)?).ok()
}

/// Resolve a fixed controller file within the selected project, or
/// within its own directory if the caller selected no larger root.
pub(crate) fn local_file(dir: &Path, file: &Path) -> Option<PathBuf> {
    local_candidate(dir, file).ok()
}

/// A search can try another path only for NotFound. A broken link is
/// present at its own path, even if its destination is missing.
pub(crate) fn local_candidate(dir: &Path, file: &Path) -> io::Result<PathBuf> {
    use std::path::Component;

    let invalid = || io::Error::other("expected a regular project file without symbolic links");
    let mut path = canonicalize(&dir.join("."))?;
    let root = ROOT
        .with_borrow(|r| r.as_ref().map(|r| r.dir.clone()))
        .unwrap_or_else(|| path.clone());
    if !path.starts_with(&root) {
        return Err(invalid());
    }
    for part in file.components() {
        if !path.is_dir() {
            return Err(invalid());
        }
        match part {
            Component::CurDir => {}
            Component::ParentDir if path != root => {
                path.pop();
            }
            Component::Normal(name) => {
                path.push(name);
                if path.symlink_metadata()?.is_symlink() {
                    return Err(invalid());
                }
            }
            _ => return Err(invalid()),
        }
    }
    if !path.is_file() {
        return Err(invalid());
    }
    Ok(relative(&path))
}
