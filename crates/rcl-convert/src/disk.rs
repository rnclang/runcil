//! The files of the input. `runcil convert` reads them at the paths of the
//! command line. An import reads them below the root of a project: then every
//! path is relative to the root, nothing outside of it is read, and the files
//! that were read are known afterwards.

use std::cell::RefCell;
use std::collections::HashMap;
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
    /// The size of the first observation of each path in `read`, including
    /// zero for a failed read. A later read still opens the file.
    sizes: HashMap<PathBuf, u64>,
    /// The sum of `sizes`, bounded by the project limit.
    total: u64,
    /// The files outside of the root that the input names.
    pub outside: Vec<PathBuf>,
    /// A role can recover from a failed read by treating the file as
    /// absent. A scoped conversion must still report the failed read.
    pub failed: Option<(PathBuf, String)>,
    /// The modules that `meta/runtime.yml` of a collection sends elsewhere.
    routes: std::collections::HashMap<PathBuf, std::collections::HashSet<String>>,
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
    // The names of the collections decide where a role is found, so these
    // files are part of the input. The root remembers a failed read.
    for collection in &roles.collections {
        let _ = read(&shown_below(command_root, collection.dir.join(GALAXY)));
    }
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

/// Whether this user has no right to read the file. Nothing looks ahead into
/// such a file: a task that uses it fails on its own.
pub(crate) fn is_denied(path: &Path) -> bool {
    let denied = |e: io::Error| e.kind() == io::ErrorKind::PermissionDenied;
    fs::File::open(full(path)).is_err_and(denied)
}

/// The text of a file of which only the words count, or `None`.
pub(crate) fn words(path: impl AsRef<Path>) -> Option<String> {
    let path = path.as_ref();
    if is_denied(path) {
        return None;
    }
    // Nothing needs a file outside of the project here.
    let bytes = inside(path).then(|| read(path).ok()).flatten()?;
    String::from_utf8(bytes).ok()
}

/// The path of `dir` in the project as reports show it: below the root of the
/// command line, without a `./` that nobody wrote.
fn shown_below(root: Option<&Path>, dir: PathBuf) -> PathBuf {
    match root.filter(|root| *root != Path::new(".")) {
        Some(root) => root.join(dir),
        None => dir,
    }
}

/// Explicit, ordered roots for named roles and the collections of the
/// project, stored relative to the project.
#[derive(Clone, Debug, Default)]
pub struct RoleDirs {
    dirs: Vec<PathBuf>,
    collections: Vec<Collection>,
}

/// A collection in the project.
#[derive(Clone, Debug)]
struct Collection {
    /// The namespace, a dot and the name, from `galaxy.yml`.
    name: String,
    /// The directory, without `.` in it, so the root is the empty path.
    dir: PathBuf,
}

impl RoleDirs {
    /// Check all directories up front, even the ones after a matching role.
    /// The caller supplies the physical project root. No `galaxy.yml` can be
    /// larger than `limit`.
    ///
    /// # Errors
    ///
    /// An unreadable or missing directory, an escape or a symbolic link, and
    /// a collection without a valid name of its own.
    pub fn new(
        root: &Path,
        dirs: &[PathBuf],
        collections: &[PathBuf],
        limit: u64,
    ) -> io::Result<Self> {
        let checked = |option: &str, dir: &Path| {
            let path = dir.strip_prefix(root).unwrap_or(dir);
            match plain_dir(root, path) {
                Ok(true) if !dir.as_os_str().is_empty() => Ok(path.to_owned()),
                _ => Err(io::Error::other(format!(
                    "{option} {} needs a directory in the project without symbolic links",
                    dir.display()
                ))),
            }
        };
        let mut out = Self::default();
        for dir in dirs {
            out.dirs.push(checked("--role-dir", dir)?);
        }
        for dir in collections {
            let path = checked("--collection", dir)?;
            let error =
                |why: &str| io::Error::other(format!("--collection {}: {why}", dir.display()));
            let name = collection_name(&root.join(&path), limit).map_err(|why| error(&why))?;
            if out.collections.iter().any(|c| c.name == name) {
                return Err(error(&format!(
                    "another directory is the collection {name} too"
                )));
            }
            let dir = path.components();
            let dir = dir.filter(|c| *c != std::path::Component::CurDir).collect();
            out.collections.push(Collection { name, dir });
        }
        Ok(out)
    }
}

/// The name of the collection in `dir`, which `galaxy.yml` says.
fn collection_name(dir: &Path, limit: u64) -> Result<String, String> {
    let path = dir.join(GALAXY);
    let about = path.symlink_metadata();
    if !about.is_ok_and(|about| about.is_file()) {
        return Err(format!("the directory has no regular file {GALAXY}"));
    }
    let file = fs::File::open(&path).map_err(|e| format!("{GALAXY}: {e}"))?;
    let mut text = String::new();
    file.take(limit.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|e| format!("{GALAXY}: {e}"))?;
    if text.len() as u64 > limit {
        return Err(format!("{GALAXY} is larger than the limit"));
    }
    let about = crate::yaml::strict(&text)
        .map_err(|e| format!("{GALAXY}, line {}: {}", e.line, e.message))?;
    let part = |key: &str| {
        let value = about.get(key).and_then(crate::yaml::Node::scalar);
        let text = value.filter(|s| s.tag.is_none() && !(s.plain && other_type(&s.text)));
        let name = text.map(|s| s.text.as_str());
        name.filter(|name| {
            name.starts_with(|c: char| c.is_ascii_lowercase())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
        .ok_or_else(|| {
            format!("{GALAXY} needs {key} with lowercase letters, digits and underscores")
        })
    };
    Ok(format!("{}.{}", part("namespace")?, part("name")?))
}

const GALAXY: &str = "galaxy.yml";

/// Whether YAML reads this word without quotes as a Boolean or as null.
fn other_type(word: &str) -> bool {
    matches!(
        word,
        "yes" | "no" | "true" | "false" | "on" | "off" | "null"
    )
}

/// The collection and the rest of a full name such as `fresh.site.paint`.
/// Ansible takes no other name for one of a role in a collection.
pub(crate) fn full_name(name: &str) -> Option<(&str, &str)> {
    let word = |part: &str| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    };
    if name.split('.').count() < 3 || !name.split('.').all(word) {
        return None;
    }
    let (at, _) = name.match_indices('.').nth(1)?;
    Some((&name[..at], &name[at + 1..]))
}

/// The collections of the project and its root, if the caller names any.
fn collections() -> Option<(PathBuf, Option<PathBuf>, Vec<Collection>)> {
    ROOT.with_borrow(|root| {
        let root = root.as_ref().filter(|r| !r.roles.collections.is_empty())?;
        Some((
            root.dir.clone(),
            root.command_root.clone(),
            root.roles.collections.clone(),
        ))
    })
}

/// The innermost of the collections `all` whose directory `below` holds
/// `place`, a path without links.
fn innermost(all: &[Collection], root: &Path, place: &Path, below: &str) -> Option<Collection> {
    let holds = |c: &&Collection| place.starts_with(root.join(&c.dir).join(below));
    let found = all.iter().filter(holds);
    found.max_by_key(|c| c.dir.components().count()).cloned()
}

fn real(path: &Path) -> Option<PathBuf> {
    let path = match path.as_os_str().is_empty() {
        true => Path::new("."),
        false => path,
    };
    canonicalize(path).ok()
}

/// The collection that holds the role in `dir`, a path without links. A dot
/// in a name separates directories there, so no name of a collection can mean
/// a directory with one, such as `author.nginx`. Ansible finds it only as an
/// ordinary role.
fn role_collection(all: &[Collection], root: &Path, dir: &Path) -> Option<Collection> {
    let found = innermost(all, root, dir, "roles")?;
    let below = dir.strip_prefix(root.join(&found.dir).join("roles")).ok()?;
    let mut parts = below.iter();
    (!parts.any(|part| part.to_string_lossy().contains('.'))).then_some(found)
}

/// The collections in which a caller finds roles and modules by a short name:
/// the one of the calling role, whose nearest directory for roles is
/// `nearby[0]`, and then the one around the playbook in `book`, or around an
/// entry without a playbook.
fn collections_of(nearby: &[PathBuf], book: Option<&Path>) -> Vec<Collection> {
    let Some((root, _, all)) = collections() else {
        return Vec::new();
    };
    let caller = nearby.first().and_then(|dir| dir.parent());
    let role = caller.and_then(real);
    let role = role.and_then(|place| role_collection(&all, &root, &place));
    let entry = book.or(caller).and_then(real);
    let entry = entry.and_then(|place| innermost(&all, &root, &place, ""));
    let entry = entry.filter(|e| role.as_ref().is_none_or(|r| r.name != e.name));
    role.into_iter().chain(entry).collect()
}

/// The name of the collection around the playbook in `book`, which Ansible
/// keeps for the plays after an import of the playbook.
pub(crate) fn collection_of_book(book: &Path) -> Option<String> {
    let (root, _, all) = collections()?;
    innermost(&all, &root, &real(book)?, "").map(|c| c.name)
}

/// The name of the collection of the project whose role is in `dir`.
pub(crate) fn collection_of(dir: &Path) -> Option<String> {
    let (root, _, all) = collections()?;
    role_collection(&all, &root, &canonicalize(dir).ok()?).map(|c| c.name)
}

/// Whether the caller of the tool gave a collection with this name.
pub(crate) fn is_collection(name: &str) -> bool {
    collections().is_some_and(|(_, _, all)| all.iter().any(|c| c.name == name))
}

/// The role `name` in a collection of the project: by its full name, or by a
/// short one in the collections of the caller. A collection without the role
/// lets the search go on.
pub(crate) fn collection_role(
    name: &str,
    nearby: &[PathBuf],
    book: Option<&Path>,
) -> io::Result<Option<PathBuf>> {
    let Some((root, base, all)) = collections() else {
        return Ok(None);
    };
    let (found, rest) = match full_name(name) {
        Some((collection, rest)) => {
            let found = all.into_iter().filter(|c| c.name == collection);
            (found.collect(), rest)
        }
        None => (collections_of(nearby, book), name),
    };
    let rest = rest.replace('.', "/");
    if rest.split('/').any(str::is_empty) {
        return Ok(None);
    }
    let place = |dir| shown_below(base.as_deref(), dir);
    for collection in found {
        let role = collection.dir.join("roles").join(&rest);
        if plain_dir(&root, &role)? {
            return Ok(Some(place(role)));
        }
    }
    Ok(None)
}

/// The collection of the caller that has a module or an action of its own
/// with this short name, which Ansible would run, or that sends the name to
/// another one.
pub(crate) fn collection_module(
    name: &str,
    nearby: &[PathBuf],
    book: Option<&Path>,
) -> io::Result<Option<String>> {
    let (root, base, _) = collections().unwrap_or_default();
    for collection in collections_of(nearby, book) {
        for kind in ["modules", "action"] {
            let dir = collection.dir.join("plugins").join(kind);
            if !plain_dir(&root, &dir)? {
                continue;
            }
            for entry in fs::read_dir(root.join(dir))? {
                let file = PathBuf::from(entry?.file_name());
                if file.file_stem().is_some_and(|stem| stem == name) {
                    return Ok(Some(collection.name));
                }
            }
        }
        if routes(&root, base.as_deref(), &collection.dir, name)? {
            return Ok(Some(collection.name));
        }
    }
    Ok(None)
}

/// Whether the collection in `dir` sends a module with this short name to
/// another one.
fn routes(root: &Path, base: Option<&Path>, dir: &Path, name: &str) -> io::Result<bool> {
    let known = |r: &Option<Root>| Some(r.as_ref()?.routes.get(dir)?.contains(name));
    if let Some(known) = ROOT.with_borrow(known) {
        return Ok(known);
    }
    let names = routed(root, base, dir)?;
    let found = names.contains(name);
    ROOT.with_borrow_mut(|r| {
        if let Some(r) = r {
            r.routes.insert(dir.to_owned(), names);
        }
    });
    Ok(found)
}

/// The names of the modules that the collection in `dir` sends elsewhere.
fn routed(
    root: &Path,
    base: Option<&Path>,
    dir: &Path,
) -> io::Result<std::collections::HashSet<String>> {
    let meta = dir.join("meta");
    if !plain_dir(root, &meta)? {
        return Ok(Default::default());
    }
    let file = meta.join("runtime.yml");
    match root.join(&file).symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e),
        Ok(about) if about.is_file() => {}
        Ok(_) => return Err(io::Error::other("meta/runtime.yml is no regular file")),
    }
    let text = text(&shown_below(base, file))?;
    let about = crate::yaml::strict(&text)
        .map_err(|e| io::Error::other(format!("meta/runtime.yml, line {}", e.line)))?;
    let routing = about.get("plugin_routing");
    let kinds = ["modules", "action"];
    let names = kinds
        .iter()
        .filter_map(|kind| routing?.get(kind)?.entries());
    let names = names.flatten().filter_map(|(name, _)| name.text());
    Ok(names.map(str::to_owned).collect())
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

/// Whether the same name can mean different roles for different callers.
pub(crate) fn roles_by_caller() -> bool {
    !configured_roles().is_empty() || collections().is_some()
}

/// The directories of `--role-dir`, in their order.
pub(crate) fn configured_roles() -> Vec<PathBuf> {
    ROOT.with_borrow(|root| {
        let Some(root) = root.as_ref() else {
            return Vec::new();
        };
        let dirs = root.roles.dirs.iter().cloned();
        dirs.map(|dir| shown_below(root.command_root.as_deref(), dir))
            .collect()
    })
}

/// The first existing candidate occupies the name, even when it is a file.
/// With explicit role directories, inspect every component below the project.
pub(crate) fn named_role(candidate: &Path, explicit: bool) -> io::Result<Option<PathBuf>> {
    if !explicit {
        return match full(candidate).metadata() {
            Ok(meta) if meta.is_dir() => Ok(Some(candidate.to_owned())),
            Ok(_) => Err(io::Error::other(format!(
                "expected a directory at the role path {}",
                candidate.display()
            ))),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        };
    }
    let (root, base) = ROOT.with_borrow(|root| {
        let root = root
            .as_ref()
            .expect("explicit role directories have a project");
        (root.dir.clone(), root.command_root.clone())
    });
    let logical = std::path::absolute(base.as_deref().unwrap_or(&root))?;
    let full = std::path::absolute(full(candidate))?;
    let relative = full
        .strip_prefix(&logical)
        .or_else(|_| full.strip_prefix(&root))
        .map_err(|_| io::Error::other("role outside the project"))?;
    let found = plain_dir(&root, relative).map_err(|error| {
        io::Error::new(error.kind(), format!("{}: {error}", relative.display()))
    })?;
    Ok(found.then(|| candidate.to_owned()))
}

/// Whether `--role-dir roles` can add a location to this playbook's search.
/// The playbook directory and, for dependencies, a role's own directory
/// of siblings may already be the project directory for roles.
pub(crate) fn can_add_project_roles(book: &Path, beside: &[PathBuf]) -> bool {
    let Ok(dir) = canonicalize(book) else {
        return false;
    };
    ROOT.with_borrow(|root| {
        root.as_ref().is_some_and(|root| {
            let top = root.dir.join("roles");
            dir != root.dir
                && dir != top
                && !root.roles.dirs.iter().any(|d| root.dir.join(d) == top)
                && !beside
                    .iter()
                    .any(|d| canonicalize(d).is_ok_and(|p| p == top))
        })
    })
}

/// The last location for an entry without a playbook in a project.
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
        let others = root.total - root.sizes.get(path).copied().unwrap_or(0);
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
        if !root.sizes.contains_key(path) {
            let data = bytes
                .as_ref()
                .map(|(data, _)| data.clone())
                .unwrap_or_default();
            let size = data.len() as u64;
            root.sizes.insert(path.to_owned(), size);
            root.total += size;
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
    // still names the directory of the playbook. It can also be a link to
    // another directory of the project, which counts then.
    let mut path = match full(dir).symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound && dir.ends_with("roles") => {
            canonicalize(&dir.parent().ok_or_else(invalid)?.join("."))?.join("roles")
        }
        _ => canonicalize(&dir.join("."))?,
    };
    if !path.starts_with(&root) {
        return Err(invalid());
    }
    let mut leaf = false;
    for (i, part) in name.components().enumerate() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if !leaf && path == root => {
                // Ansible stops even for an ordinary file here. Falling
                // through could run tasks from a different role.
                let outside = name.components().skip(i);
                let there = outside.fold(path, |mut at, part| {
                    match part {
                        Component::ParentDir => drop(at.pop()),
                        part => at.push(part),
                    }
                    at
                });
                let missing = [io::ErrorKind::NotFound, io::ErrorKind::NotADirectory];
                return match there.symlink_metadata() {
                    Err(e) if missing.contains(&e.kind()) => Ok(None),
                    _ => Err(invalid()),
                };
            }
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
