//! Every file that `runcil` writes for its user.
//!
//! The bytes go into a new file next to their place, and are on the disk
//! before a rename puts that file there. So a full disk, a quota and a
//! process that is killed leave the old file as it was, and nobody reads a
//! part of the new one.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};

mod metadata;

/// Gives the source file `path` new content, and changes nothing else: a
/// link still points to the file, and the file keeps its mode, its owner and
/// its other names. A file that the user may not write is an error, although
/// a rename would replace it.
pub fn rewrite(path: &Path, bytes: &[u8]) -> io::Result<()> {
    rewrite_with(path, bytes, metadata::copy)
}

fn rewrite_with(
    path: &Path,
    bytes: &[u8],
    keep: fn(&File, &File) -> io::Result<()>,
) -> io::Result<()> {
    let _held = Held::new();
    let path = path.canonicalize()?;
    let mut file = OpenOptions::new().read(true).write(true).open(&path)?;
    let old = file.metadata()?;
    let mut temp = Temp::new(&path, old.mode() & 0o700)?;
    // macOS can grant access through a directory ACL even with mode 0600.
    #[cfg(target_os = "macos")]
    metadata::clear_inherited(&temp.file)?;
    temp.write(bytes)?;
    if old.nlink() == 1 && temp.belong_to(&old).is_ok() {
        keep(&file, &temp.file).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("cannot keep the ACL and extended attributes: {e}"),
            )
        })?;
        temp.set_mode(old.mode() & 0o777)?;
        temp.file.sync_all()?;
        return temp.publish(&path);
    }
    // A rename would take the file from its other names, or give it to
    // another user. The new text is safe next to it, and stays there if the
    // file cannot take it.
    file.write_all(bytes)
        .and_then(|()| file.set_len(bytes.len() as u64))
        .and_then(|()| file.sync_all())
        .map_err(|e| {
            let kept = temp.keep();
            io::Error::other(format!("{e}; the whole new text is in {}", kept.display()))
        })
}

/// Writes the output `path` of a build. It replaces a file that is there,
/// or the file that a link there points to, and takes over its mode. A
/// program is executable for everybody who can read it, and one that runs
/// keeps its old file.
pub fn replace(path: &Path, bytes: &[u8], executable: bool) -> io::Result<()> {
    let _held = Held::new();
    let place = match path.canonicalize() {
        Ok(place) => place,
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        Err(_) if path.is_symlink() => {
            return Err(io::Error::other("the link points to no file"));
        }
        Err(_) => {
            let mut temp = Temp::new(path, if executable { 0o755 } else { 0o666 })?;
            temp.write(bytes)?;
            return temp.publish(path);
        }
    };
    match OpenOptions::new().write(true).open(&place) {
        // Linux refuses to write a program that runs, after it has checked
        // the rights. The rename does not write it.
        Err(e) if e.kind() != io::ErrorKind::ExecutableFileBusy => return Err(e),
        _ => {}
    }
    let old = fs::metadata(&place)?;
    let mut mode = old.mode() & 0o777;
    if executable {
        mode |= (mode & 0o444) >> 2;
    }
    let mut temp = Temp::new(&place, mode & 0o700)?;
    temp.write(bytes)?;
    // Only root can give a file away.
    let _ = temp.belong_to(&old);
    temp.set_mode(mode)?;
    temp.publish(&place)
}

/// Writes the new file `path`. It replaces no file, no directory and no
/// link, also not one that appears at the same time.
pub fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    create_with_mode(path, bytes, 0o666)
}

fn create_with_mode(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let _held = Held::new();
    let mut temp = Temp::new(path, mode)?;
    temp.write(bytes)?;
    // A second name for the file never replaces another file.
    match fs::hard_link(&temp.path, path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => temp.publish_new(path),
        result => result,
    }
}

/// New files and directories that belong together. They are removed again
/// unless all of them are there and [`Set::keep`] is called.
pub struct Set {
    made: Vec<PathBuf>,
    mask: u32,
    _held: Held,
}

impl Set {
    /// A manifest and the directory that holds it must be writable only
    /// by their owner. Limit the modes at creation so that a stricter
    /// umask still takes effect and no existing path changes permissions.
    pub fn new(project: bool) -> Set {
        Set {
            made: Vec::new(),
            mask: if project { 0o755 } else { 0o777 },
            _held: Held::new(),
        }
    }

    /// Makes `dir` and its missing parents.
    pub fn dir(&mut self, dir: &Path) -> io::Result<()> {
        if dir.as_os_str().is_empty() || dir.is_dir() {
            return Ok(());
        }
        if let Some(parent) = dir.parent() {
            self.dir(parent)?;
        }
        match fs::DirBuilder::new().mode(self.mask).create(dir) {
            Ok(()) => self.made.push(dir.to_owned()),
            // `a/..` exists as soon as `a` does.
            Err(_) if dir.is_dir() => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }

    /// Writes the new file `path` with the permissions of this set.
    pub fn file(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        create_with_mode(path, bytes, self.mask & 0o666)?;
        self.made.push(path.to_owned());
        Ok(())
    }

    pub fn keep(mut self) {
        self.made.clear();
    }
}

impl Drop for Set {
    fn drop(&mut self) {
        for path in self.made.iter().rev() {
            let _ = fs::remove_file(path).or_else(|_| fs::remove_dir(path));
        }
    }
}

/// A new file next to another one, removed unless it is published or kept.
struct Temp {
    path: PathBuf,
    file: File,
}

impl Temp {
    fn new(beside: &Path, mode: u32) -> io::Result<Temp> {
        let path = beside.with_file_name(format!(".runcil-{}.tmp", unique_name()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&path)
            .map_err(|e| {
                io::Error::new(e.kind(), format!("cannot make a new file next to it: {e}"))
            })?;
        Ok(Temp { path, file })
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)?;
        self.file.sync_all()
    }

    /// Gives the file the owner and the group of `old`.
    fn belong_to(&self, old: &fs::Metadata) -> io::Result<()> {
        let new = self.file.metadata()?;
        if (new.uid(), new.gid()) == (old.uid(), old.gid()) {
            return Ok(());
        }
        fchown(&self.file, Some(old.uid()), Some(old.gid()))
    }

    fn set_mode(&self, mode: u32) -> io::Result<()> {
        self.file.set_permissions(fs::Permissions::from_mode(mode))
    }

    fn publish(self, place: &Path) -> io::Result<()> {
        fs::rename(&self.path, place)
    }

    /// [`Temp::publish`] at a place that is not in use, on a file system
    /// without hard links, such as exFAT. It takes the name with an empty
    /// file, which the rename replaces.
    fn publish_new(self, place: &Path) -> io::Result<()> {
        File::create_new(place)?;
        self.publish(place).inspect_err(|_| {
            let _ = fs::remove_file(place);
        })
    }

    /// Leaves the file where it is.
    fn keep(mut self) -> PathBuf {
        std::mem::take(&mut self.path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        // After a rename the name is free, and no other process takes it.
        let _ = fs::remove_file(&self.path);
    }
}

fn unique_name() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{}-{nanos}", std::process::id())
}

/// Holds the signals that end `runcil` back while it exists, so that
/// `Ctrl-C` leaves no temporary file. They arrive when it is dropped.
struct Held(libc::sigset_t);

impl Held {
    fn new() -> Held {
        // SAFETY: sigset_t is plain data, sigemptyset(3) fills it before its
        // first use, and pthread_sigmask(3) gets two sets that live here.
        unsafe {
            let mut signals = std::mem::zeroed();
            let mut old = std::mem::zeroed();
            libc::sigemptyset(&mut signals);
            for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                libc::sigaddset(&mut signals, signal);
            }
            libc::pthread_sigmask(libc::SIG_BLOCK, &signals, &mut old);
            Held(old)
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: the set is the one that pthread_sigmask(3) gave.
        unsafe {
            libc::pthread_sigmask(libc::SIG_SETMASK, &self.0, std::ptr::null_mut());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_metadata_error_leaves_the_original_in_place() {
        let dir = std::env::temp_dir().join(format!("runcil-attributes-{}", unique_name()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("source");
        fs::write(&path, "original").unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        let error = rewrite_with(&path, b"formatted", |_, _| {
            Err(io::ErrorKind::PermissionDenied.into())
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The file system of a test has hard links, so no command reaches this
    /// way there.
    #[test]
    fn a_new_file_needs_no_hard_link() {
        let dir = std::env::temp_dir().join(format!("runcil-output-{}", unique_name()));
        fs::create_dir(&dir).expect("mkdir");
        let publish = |text: &str| {
            let mut temp = Temp::new(&dir.join("new"), 0o666).expect("a file");
            temp.write(text.as_bytes()).expect("write");
            temp.publish_new(&dir.join("new"))
        };
        publish("one").expect("publish");
        let error = publish("two").expect_err("the name is in use");
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(dir.join("new")).expect("read"), "one");
        assert_eq!(fs::read_dir(&dir).expect("read").count(), 1);
        fs::remove_dir_all(&dir).expect("remove");
    }
}
