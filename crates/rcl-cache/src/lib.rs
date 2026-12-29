//! The build cache (design/architecture.md, section 3.2, of rnclang/rnclang).
//!
//! The cache directory of `runcil` is the directory that `RUNCIL_CACHE`
//! names, or `$XDG_CACHE_HOME/runcil`, or the place that the system has for
//! caches. The toolchain keeps its parts in `toolchain/` below it, and the
//! build cache is `build/`:
//!
//! ```text
//! build/
//!     ab/abcdef…/program     The program. Read and execute, for the owner
//!     ab/abcdef…/used        The size of the program. The time of this file is the
//!                            time of the last use
//!     work/<random>/         One build
//!     work/run-…/launch      A temporary link or copy for a cached macOS run
//!     lock/abcdef…           One lock file for each key that is being built
//!     trimmed                An empty file. Its time is the time of the last trim
//! ```
//!
//! A program is found by its [`Key`]. A build happens in a work directory,
//! under an exclusive lock on the lock file of its key, and is published by
//! a rename of the work directory to its place, so a reader never sees half
//! a program. A second process that needs the same key waits for the lock,
//! then finds the program and builds nothing. Where the file system has no
//! locks, two processes can build the same program; the first rename wins,
//! and the other process uses that program. The program is on the disk
//! before the rename, and one with another size than the one in `used` is
//! built again.
//!
//! A process holds a shared lock on `used` while it starts or copies the
//! program ([`Cache::hold`]), and an entry is removed under the exclusive
//! lock. macOS kills a program, or never starts it, if its file goes away
//! while it starts. A cached exec on macOS therefore uses a separate link
//! in a work directory until the process exits.
//!
//! [`Cache::trim`] removes old work directories, entries that were not used
//! for 30 days, and the least recently used entries above a size limit. It
//! never removes an entry that was used in the last hour.

#[cfg(target_os = "macos")]
mod launch;
mod trim;

use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest as _, Sha256};

/// The variable that names the cache directory.
pub const CACHE_VAR: &str = "RUNCIL_CACHE";

/// The variable that sets the size limit of the build cache.
pub const SIZE_VAR: &str = "RUNCIL_CACHE_SIZE";

/// The size limit of the build cache without [`SIZE_VAR`]: 1 GiB.
pub const DEFAULT_LIMIT: u64 = 1 << 30;

/// The first part of every key. A new layout of the cache gets a new text.
const LAYOUT: &str = "runcil cache 1";

/// The name of the program in an entry and in a work directory.
pub const PROGRAM: &str = "program";

/// The name of the file with the size of the program of an entry. Its time
/// is the time of the last use.
pub const USED: &str = "used";

/// The cache directory of `runcil`. It may not exist yet.
pub fn dir() -> Result<PathBuf, String> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(dir) = var(CACHE_VAR) {
        return Ok(PathBuf::from(dir));
    }
    if let Some(dir) = var("XDG_CACHE_HOME").map(PathBuf::from)
        && dir.is_absolute()
    {
        return Ok(dir.join("runcil"));
    }
    let home = var("HOME").map(PathBuf::from).ok_or_else(|| {
        format!("HOME is not set; set {CACHE_VAR} to the cache directory of runcil")
    })?;
    let system = if cfg!(target_os = "macos") {
        "Library/Caches"
    } else {
        ".cache"
    };
    Ok(home.join(system).join("runcil"))
}

/// An error of the cache, with a message for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl Error {
    fn io(path: &Path, e: &io::Error) -> Error {
        Error(format!("{}: {e}", path.display()))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// A size: digits with an optional unit `B`, `KiB`, `MiB`, `GiB` or `TiB`,
/// in the form of the size limits of `spec/tool.md`. `None` for any other
/// text, for zero, and for a size above 2^64 - 1 bytes.
pub fn parse_size(text: &str) -> Option<u64> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let (number, unit) = text.split_at(digits);
    let shift = match unit {
        "" | "B" => 0,
        "KiB" => 10,
        "MiB" => 20,
        "GiB" => 30,
        "TiB" => 40,
        _ => return None,
    };
    let number: u64 = number.parse().ok()?;
    let size = number.checked_mul(1 << shift)?;
    (size > 0).then_some(size)
}

/// The size limit of the build cache: [`SIZE_VAR`], or [`DEFAULT_LIMIT`].
///
/// # Errors
///
/// A value of the variable that is not a size.
pub fn size_limit() -> Result<u64, Error> {
    match std::env::var(SIZE_VAR) {
        Ok(v) if !v.is_empty() => parse_size(&v).ok_or_else(|| {
            Error(format!(
                "{SIZE_VAR}={v}: a size is digits with an optional unit B, KiB, MiB, GiB \
                 or TiB, such as 512MiB, and greater than zero"
            ))
        }),
        _ => Ok(DEFAULT_LIMIT),
    }
}

/// What decides the bytes of a program, apart from the layout of the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inputs<'a> {
    /// The text of the module, `scenario.ll`.
    pub ir: &'a [u8],
    /// The digest of the pack.
    pub pack: &'a str,
    /// The digest of the kit.
    pub kit: &'a str,
    /// The link mode: `merged` or `objects`.
    pub link: &'a str,
    /// The variant of the pack: `normal` or `test`.
    pub variant: &'a str,
}

/// The key of a program: the SHA-256 of the text `runcil cache 1`, the
/// SHA-256 of the module, the digests of the pack and the kit, and the link
/// mode with the variant of the pack, one on each line.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key(String);

impl Key {
    /// The key of the program that `inputs` give.
    pub fn new(inputs: &Inputs) -> Key {
        let ir = hex(&Sha256::digest(inputs.ir));
        let text = format!(
            "{LAYOUT}\n{ir}\n{}\n{}\n{} {}\n",
            inputs.pack, inputs.kit, inputs.link, inputs.variant
        );
        Key(hex(&Sha256::digest(text.as_bytes())))
    }

    /// The key as 64 lowercase hex digits.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Lowercase hex.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// A program of the cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// Its path.
    pub path: PathBuf,
    /// Whether this call built it.
    pub built: bool,
}

/// The build cache: `build/` in the cache directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cache {
    root: PathBuf,
    limit: u64,
}

impl Cache {
    /// Opens the build cache in the cache directory `dir`, with the size
    /// limit `limit` in bytes. Makes the directories that are missing,
    /// readable by their owner only.
    ///
    /// # Errors
    ///
    /// A directory that cannot be made, and a cache directory that another
    /// user owns or can write: such a user could put a program there.
    pub fn open(dir: &Path, limit: u64) -> Result<Cache, Error> {
        check(dir)?;
        let root = dir.join("build");
        private_dir(&root)?;
        Ok(Cache { root, limit })
    }

    /// The directory of the build cache, `build/`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directory of the entry of `key`.
    pub fn entry(&self, key: &Key) -> PathBuf {
        self.root.join(&key.0[..2]).join(&key.0)
    }

    /// The program of `key`, if the cache has it whole. Its entry counts as
    /// used.
    pub fn get(&self, key: &Key) -> Option<PathBuf> {
        let entry = self.entry(key);
        let program = entry.join(PROGRAM);
        let used = entry.join(USED);
        let size: u64 = fs::read_to_string(&used).ok()?.parse().ok()?;
        if !fs::metadata(&program).is_ok_and(|m| m.is_file() && m.len() == size) {
            return None;
        }
        touch(&used);
        Some(program)
    }

    /// The program of `key`. If the cache does not have it, `build` makes it
    /// in a new work directory, which it is given, and returns the path of
    /// the program there. The work directory then becomes the entry of
    /// `key`. After a build, the cache is trimmed if the last trim was a day
    /// ago or earlier.
    ///
    /// # Errors
    ///
    /// The error of `build`, and an error of the file system.
    pub fn program<E: From<Error>>(
        &self,
        key: &Key,
        build: impl FnOnce(&Path) -> Result<PathBuf, E>,
    ) -> Result<Program, E> {
        if let Some(path) = self.get(key) {
            return Ok(Program { path, built: false });
        }
        let lock = KeyLock::take(&self.root.join("lock").join(&key.0))?;
        if let Some(path) = self.get(key) {
            return Ok(Program { path, built: false });
        }
        // An entry that is not whole would keep the new one from its place.
        // No process starts its program.
        let entry = self.entry(key);
        remove(&entry).map_err(|e| Error::io(&entry, &e))?;
        let work = self.work()?;
        let built = match build(&work) {
            Ok(built) => built,
            Err(e) => {
                let _ = remove(&work);
                return Err(e);
            }
        };
        let path = self.publish(key, &work, &built)?;
        drop(lock);
        // The trim is housekeeping: its failure does not fail the build.
        let _ = self.trim_daily();
        Ok(Program { path, built: true })
    }

    /// The program of `key`, as [`Cache::program`] gives it, which stays in
    /// its place while the file next to it is open. The file is closed when
    /// the program replaces the process. Its modification time records
    /// when the process took the lock.
    ///
    /// # Errors
    ///
    /// The errors of [`Cache::program`].
    pub fn hold<E: From<Error>>(
        &self,
        key: &Key,
        build: impl Fn(&Path) -> Result<PathBuf, E>,
    ) -> Result<(PathBuf, fs::File), E> {
        loop {
            let program = self.program(key, &build)?.path;
            if let Some(held) = hold(&program) {
                return Ok((program, held));
            }
        }
    }

    /// Gives `build` a new work directory and removes it afterward. If the
    /// process is killed before that, a later trim removes it. Like
    /// [`Cache::program`], it trims the cache once a day.
    ///
    /// # Errors
    ///
    /// The error of `build`, and a directory that cannot be made.
    pub fn scratch<T, E: From<Error>>(
        &self,
        build: impl FnOnce(&Path) -> Result<T, E>,
    ) -> Result<T, E> {
        let work = self.work()?;
        let result = build(&work);
        let _ = remove(&work);
        let _ = self.trim_daily();
        result
    }

    /// A new, empty work directory in `work/`. The first trim after a day
    /// removes it.
    ///
    /// # Errors
    ///
    /// A directory that cannot be made.
    pub fn work(&self) -> Result<PathBuf, Error> {
        self.new_work("")
    }

    fn new_work(&self, prefix: &str) -> Result<PathBuf, Error> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let parent = self.root.join("work");
        private_dir(&parent)?;
        loop {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            let name = format!(
                "{prefix}{}-{nanos}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            );
            let dir = parent.join(name);
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(Error::io(&dir, &e)),
            }
        }
    }

    /// Makes the work directory `work`, in which `built` is the program,
    /// the entry of `key`: keeps only the program, makes it read and
    /// execute for the owner, writes it to the disk, adds the file `used`,
    /// and renames the directory to its place. If the place is taken, `work`
    /// is removed and the program that is there is used; the bytes are equal.
    fn publish(&self, key: &Key, work: &Path, built: &Path) -> Result<PathBuf, Error> {
        let program = work.join(PROGRAM);
        if built != program {
            fs::rename(built, &program).map_err(|e| Error::io(built, &e))?;
        }
        for entry in fs::read_dir(work).map_err(|e| Error::io(work, &e))? {
            let path = entry.map_err(|e| Error::io(work, &e))?.path();
            if path != program {
                remove(&path).map_err(|e| Error::io(&path, &e))?;
            }
        }
        // Without the flush, a crash of the system can leave the rename and
        // not the content.
        let size = fs::set_permissions(&program, fs::Permissions::from_mode(0o500))
            .and_then(|()| fs::File::open(&program))
            .and_then(|file| file.sync_all().and_then(|()| file.metadata()))
            .map_err(|e| Error::io(&program, &e))?
            .len();
        let used = work.join(USED);
        fs::write(&used, size.to_string()).map_err(|e| Error::io(&used, &e))?;
        let place = self.entry(key);
        if let Some(parent) = place.parent() {
            private_dir(parent)?;
        }
        match fs::rename(work, &place) {
            Ok(()) => Ok(place.join(PROGRAM)),
            Err(_) => match self.get(key) {
                Some(path) => {
                    let _ = remove(work);
                    Ok(path)
                }
                // The program stays in its work directory, which a trim
                // removes later.
                None => Ok(program),
            },
        }
    }

    /// Removes every entry.
    ///
    /// # Errors
    ///
    /// An entry that cannot be removed.
    pub fn clean(&self) -> Result<(), Error> {
        for shard in trim::shards(&self.root)? {
            for entry in trim::children(&shard)? {
                evict(&entry).map_err(|e| Error::io(&entry, &e))?;
            }
            // A build can have published a new entry in the meantime.
            let _ = fs::remove_dir(&shard);
        }
        #[cfg(target_os = "macos")]
        self.reap_launches()?;
        Ok(())
    }
}

/// How long after the start of a program its file has to stay. macOS looks
/// at the file of a new program by its path before it lets the program go
/// on. If the file is gone, it kills the program or never starts it. The
/// look took up to 0.3 s for a program of 40 MB.
const START: Duration = if cfg!(target_os = "macos") {
    Duration::from_secs(2)
} else {
    Duration::ZERO
};

/// Locks the entry of the program at `program`. `None` if the entry is gone.
fn hold(program: &Path) -> Option<fs::File> {
    let used = fs::File::open(program.with_file_name(USED)).ok()?;
    // Some file systems have no locks. There the start is not protected.
    let _ = used.lock_shared();
    // The entry can go away while this waits.
    if used.metadata().ok()?.nlink() == 0 {
        return None;
    }
    let _ = used.set_modified(SystemTime::now());
    Some(used)
}

/// Removes the entry `dir`, after every process that starts its program has
/// done so.
fn evict(dir: &Path) -> io::Result<()> {
    let used = fs::File::open(dir.join(USED));
    if let Ok(used) = &used {
        // A reader may have held the entry for longer than START. If we
        // waited for it, count the whole interval from the handoff.
        let waited = match used.try_lock() {
            Ok(()) => false,
            Err(fs::TryLockError::WouldBlock) => {
                used.lock()?;
                true
            }
            // Some file systems have no locks, as in hold.
            Err(fs::TryLockError::Error(_)) => false,
        };
        let meta = used.metadata()?;
        // Another cleaner may have removed the entry while we waited.
        // The same path can now belong to a new build.
        if meta.nlink() == 0 {
            return Ok(());
        }
        let age = if waited {
            Duration::ZERO
        } else {
            // A clock change can put the time in the future.
            meta.modified()?.elapsed().unwrap_or_default()
        };
        std::thread::sleep(START.saturating_sub(age));
    }
    remove(dir)
}

/// An exclusive lock on the lock file of a key. Dropping it removes the
/// file, then releases the lock.
struct KeyLock {
    path: PathBuf,
    _file: Option<fs::File>,
}

impl KeyLock {
    /// Waits for the lock on the file `path`. Where the file system has no
    /// locks, it goes on without one.
    fn take(path: &Path) -> Result<KeyLock, Error> {
        if let Some(parent) = path.parent() {
            private_dir(parent)?;
        }
        loop {
            let file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(path)
                .map_err(|e| Error::io(path, &e))?;
            let file = match file.lock() {
                Ok(()) => {
                    // The preceding builder may have removed the file while
                    // we waited. A lock on that inode no longer protects the
                    // name, in particular after a failed build.
                    if file.metadata().map_err(|e| Error::io(path, &e))?.nlink() == 0 {
                        continue;
                    }
                    Some(file)
                }
                Err(e) if e.kind() == io::ErrorKind::Unsupported => None,
                Err(e) => return Err(Error::io(path, &e)),
            };
            return Ok(KeyLock {
                path: path.to_path_buf(),
                _file: file,
            });
        }
    }
}

impl Drop for KeyLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Makes `dir` and its missing parents, readable by their owner only.
///
/// # Errors
///
/// A directory that cannot be made.
pub fn private_dir(dir: &Path) -> Result<(), Error> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| Error::io(dir, &e))
}

/// Refuses the cache directory `dir` if another user could have put a
/// program or a part of the toolchain into it. A directory that does not
/// exist is fine.
///
/// # Errors
///
/// A directory that another user owns or that the group or others can
/// write: `dir` and the directories of the build cache and the toolchain.
pub fn check(dir: &Path) -> Result<(), Error> {
    for dir in [dir, &dir.join("build"), &dir.join("toolchain")] {
        check_owner(dir)?;
    }
    Ok(())
}

fn check_owner(dir: &Path) -> Result<(), Error> {
    let meta = match fs::metadata(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        meta => meta.map_err(|e| Error::io(dir, &e))?,
    };
    // SAFETY: geteuid has no preconditions and cannot fail.
    let user = unsafe { libc::geteuid() };
    if meta.uid() != user {
        return Err(Error(format!(
            "{}: the cache directory belongs to another user, who could put programs \
             into it; set {CACHE_VAR} to a directory of your own",
            dir.display()
        )));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(Error(format!(
            "{}: other users can write the cache directory, and could have put programs \
             into it; set {CACHE_VAR} to a new directory, or remove this one with \
             everything in it",
            dir.display()
        )));
    }
    Ok(())
}

/// Sets the time of the file `path` to now. A failure is ignored: the time
/// only orders the trim.
fn touch(path: &Path) {
    if let Ok(file) = fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// Removes a file or a directory with everything in it. A path that does
/// not exist is no error.
fn remove(path: &Path) -> io::Result<()> {
    let result = match fs::symlink_metadata(path) {
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    };
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
