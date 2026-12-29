//! The trim of the build cache.

use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::{Cache, Error, USED, evict, remove};

/// An entry that was used in this time is never removed.
const RECENT: Duration = Duration::from_secs(60 * 60);

/// Work directories and lock files older than this are removed, and the
/// trim after a build runs at most once in this time.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Entries that were not used in this time are removed.
const UNUSED: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The file whose time is the time of the last trim.
const STAMP: &str = "trimmed";

/// An entry of the cache.
struct Entry {
    dir: PathBuf,
    used: SystemTime,
    size: u64,
}

impl Cache {
    /// Trims the cache now:
    ///
    /// 1. Removes work directories and idle lock files older than one day. They
    ///    belong to builds that were killed, and to runs with `--no-cache`.
    ///    On macOS, remove launch paths only for processes that have exited.
    /// 2. Removes entries that were not used for 30 days.
    /// 3. While the entries together are larger than the size limit,
    ///    removes the one that was used least recently.
    ///
    /// An entry that was used in the last hour is never removed.
    ///
    /// # Errors
    ///
    /// A directory that cannot be read, and a file that cannot be removed.
    pub fn trim(&self) -> Result<(), Error> {
        let now = SystemTime::now();
        let stamp = self.root.join(STAMP);
        if let Ok(file) = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&stamp)
        {
            let _ = file.set_modified(now);
        }

        for path in children(&self.root.join("work"))? {
            if expired_work(&path, now) {
                remove(&path).map_err(|e| Error::io(&path, &e))?;
            }
        }
        for path in children(&self.root.join("lock"))? {
            // Age alone cannot tell an abandoned lock from a live build.
            let Ok(file) = fs::OpenOptions::new().write(true).open(&path) else {
                continue;
            };
            if file.try_lock().is_err() {
                continue;
            }
            let meta = file.metadata().map_err(|e| Error::io(&path, &e))?;
            if meta.nlink() != 0 && meta.modified().is_ok_and(|t| age(now, t) > DAY) {
                remove(&path).map_err(|e| Error::io(&path, &e))?;
            }
        }

        let mut entries = Vec::new();
        for entry in self.entries()? {
            if age(now, entry.used) > UNUSED {
                evict(&entry.dir).map_err(|e| Error::io(&entry.dir, &e))?;
            } else {
                entries.push(entry);
            }
        }
        entries.sort_by(|a, b| a.used.cmp(&b.used).then_with(|| a.dir.cmp(&b.dir)));
        let mut total: u64 = entries.iter().map(|e| e.size).sum();
        for entry in &entries {
            if total <= self.limit || age(now, entry.used) < RECENT {
                break;
            }
            evict(&entry.dir).map_err(|e| Error::io(&entry.dir, &e))?;
            total -= entry.size;
        }

        for shard in shards(&self.root)? {
            // Only an empty directory goes.
            let _ = fs::remove_dir(&shard);
        }
        Ok(())
    }

    /// Trims the cache unless the last trim was less than a day ago.
    pub(crate) fn trim_daily(&self) -> Result<(), Error> {
        let last = fs::metadata(self.root.join(STAMP)).and_then(|m| m.modified());
        if last.is_ok_and(|t| age(SystemTime::now(), t) < DAY) {
            return Ok(());
        }
        self.trim()
    }

    /// Every entry, with the time of its last use and its size.
    fn entries(&self) -> Result<Vec<Entry>, Error> {
        let mut entries = Vec::new();
        for shard in shards(&self.root)? {
            let prefix = shard
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned();
            for dir in children(&shard)? {
                let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                if name.len() != 64 || !name.starts_with(&prefix) || !is_hex(name) {
                    continue;
                }
                let used = fs::metadata(dir.join(USED))
                    .or_else(|_| fs::metadata(&dir))
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let size = children(&dir)?
                    .iter()
                    .filter_map(|p| fs::symlink_metadata(p).ok())
                    .map(|m| m.len())
                    .sum();
                entries.push(Entry { dir, used, size });
            }
        }
        Ok(entries)
    }
}

/// The directories of the build cache that hold entries: those whose names
/// are two hex digits.
pub(crate) fn shards(root: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut shards: Vec<PathBuf> = children(root)?
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.len() == 2 && is_hex(n))
                && p.is_dir()
        })
        .collect();
    shards.sort();
    Ok(shards)
}

/// The paths in the directory `dir`; none if it does not exist.
pub(crate) fn children(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    match fs::read_dir(dir) {
        Ok(read) => Ok(read.filter_map(|e| e.ok().map(|e| e.path())).collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(Error::io(dir, &e)),
    }
}

/// An exec on macOS owns its launch path until it exits. Other work
/// directories expire after one day.
fn expired_work(path: &Path, now: SystemTime) -> bool {
    #[cfg(target_os = "macos")]
    if let Some(done) = crate::launch::finished(path) {
        return done;
    }
    let time = fs::symlink_metadata(path).and_then(|m| m.modified());
    time.is_ok_and(|t| age(now, t) > DAY)
}

/// Whether `name` holds lowercase hex digits only.
fn is_hex(name: &str) -> bool {
    name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// How long ago `time` was; zero for a time in the future.
fn age(now: SystemTime, time: SystemTime) -> Duration {
    now.duration_since(time).unwrap_or(Duration::ZERO)
}
