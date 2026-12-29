//! The path that the macOS loader opens after exec has closed the entry lock.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{Cache, Error, remove, trim};

impl Cache {
    /// Gives a cached program its own path for exec on macOS. The caller
    /// holds the entry until the link is in place. The process keeps its
    /// ID across exec, so a cleanup can tell when it has finished without
    /// a timer or a descriptor passed to the program.
    ///
    /// # Errors
    ///
    /// A work directory or a program that cannot be made.
    pub fn launch(&self, program: &Path) -> Result<PathBuf, Error> {
        let _ = self.reap_launches();
        let dir = self.new_work("run-")?;
        // Tools count files named program to find the built programs.
        // A temporary link to one of them is not another build.
        let path = dir.join("launch");
        // Some volumes do not support hard links. A copy in the same
        // private work directory has the same lifetime.
        if let Err(e) =
            fs::hard_link(program, &path).or_else(|_| fs::copy(program, &path).map(drop))
        {
            let _ = remove(&dir);
            return Err(Error::io(&path, &e));
        }
        Ok(path)
    }

    pub(super) fn reap_launches(&self) -> Result<(), Error> {
        for dir in trim::children(&self.root.join("work"))? {
            if finished(&dir) == Some(true) {
                remove(&dir).map_err(|e| Error::io(&dir, &e))?;
            }
        }
        Ok(())
    }
}

/// None for ordinary work directories. A reused ID or a permission error
/// delays cleanup. Only a missing process lets us remove the directory.
pub(super) fn finished(dir: &Path) -> Option<bool> {
    let name = dir.file_name()?.to_str()?.strip_prefix("run-")?;
    let (id, _) = name.split_once('-')?;
    let pid = id.parse::<libc::pid_t>().ok().filter(|&pid| pid > 0)?;
    // SAFETY: signal zero checks a positive process ID without sending a signal.
    let missing = unsafe { libc::kill(pid, 0) } == -1
        && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    Some(missing)
}
