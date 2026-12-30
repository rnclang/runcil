//! Stage the whole graph before installing it and restore the old files if
//! a rename fails. Never replace local edits or follow a destination link.
use super::{Result, resolve::Solution};
use rcl_project::{LOCK, MANIFEST, Pins, digest_directory, parse_lock};
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

pub(super) struct Stage {
    path: PathBuf,
    retain: bool,
}

fn directory(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(e)
            if e.kind() == io::ErrorKind::AlreadyExists
                && path.symlink_metadata().is_ok_and(|m| m.is_dir()) =>
        {
            Ok(())
        }
        Err(e) => Err(format!(
            "{}: expected a directory without links ({e})",
            path.display()
        )),
    }
}

fn lock_text(pins: &Pins) -> Result<String> {
    use std::fmt::Write as _;
    if pins.is_empty() {
        return Ok("packages: {}\n".into());
    }
    let mut text = String::from("packages:\n");
    for (name, pin) in pins {
        let repo = serde_json::to_string(&pin.git).map_err(|e| e.to_string())?;
        writeln!(
            text,
            "  {name}:\n    version: {}\n    git: {repo}\n    commit: '{}'\n    sha256: '{}'",
            pin.version, pin.commit, pin.sha256
        )
        .expect("a string");
    }
    if parse_lock(text.as_bytes()).as_ref() != Ok(pins) {
        return Err("cannot write the lock file without changing the packages".into());
    }
    Ok(text)
}

impl Stage {
    pub fn new(root: &Path) -> Result<Self> {
        let base = root.join(".runcil");
        directory(&base)?;
        let path = base.join("fetch-in-progress");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|e| format!("cannot start a package fetch at {}: {e}", path.display()))?;
        Ok(Self {
            path,
            retain: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn commit(
        &mut self,
        root: &Path,
        old: &Pins,
        selection: Solution,
        new_manifest: Option<&str>,
        had_lock: bool,
    ) -> Result<()> {
        let mut moves = Vec::new();
        let base = root.join(".runcil/packages");
        for (name, staged) in selection.install {
            directory(&base)?;
            let (publisher, _) = name.split_once('/').ok_or("invalid package name")?;
            directory(&base.join(publisher))?;
            let dest = base.join(&name);
            if exists(&dest)? {
                let current = digest_directory(&dest).map_err(|e| format!("{name}: {e}"))?;
                if current == selection.pins[&name].sha256 {
                    continue;
                }
                if !old.get(&name).is_some_and(|pin| pin.sha256 == current) {
                    return Err(format!(
                        "{name}: local files differ from the lock file. Save them before updating"
                    ));
                }
            }
            moves.push((staged, dest));
        }
        let mut add_file = |name: &str, text: &str| -> Result<()> {
            let path = self.path.join(name);
            let dest = root.join(name);
            fs::write(&path, text).map_err(|e| e.to_string())?;
            if exists(&dest)? {
                let meta = dest.symlink_metadata().map_err(|e| e.to_string())?;
                if !meta.is_file() {
                    return Err(format!("{name} needs a regular file"));
                }
                fs::set_permissions(&path, meta.permissions()).map_err(|e| e.to_string())?;
            }
            moves.push((path, dest));
            Ok(())
        };
        if let Some(text) = new_manifest {
            add_file(MANIFEST, text)?;
        }
        if (!selection.pins.is_empty() || had_lock) && &selection.pins != old {
            add_file(LOCK, &lock_text(&selection.pins)?)?;
        }
        let mut undo = Vec::new();
        for (n, (src, dst)) in moves.into_iter().enumerate() {
            let backup = self.path.join(format!("old-{n}"));
            let step = || -> io::Result<()> {
                if dst.try_exists()? {
                    fs::rename(&dst, &backup)?;
                    undo.push((backup, dst.clone()));
                }
                fs::rename(&src, &dst)?;
                undo.push((dst.clone(), src));
                Ok(())
            };
            if let Err(e) = step() {
                for (from, to) in undo.into_iter().rev() {
                    if fs::rename(&from, &to).is_err() {
                        self.retain = true;
                        return Err(format!(
                            "cannot install {} or restore old files. Recovery files are in {}",
                            dst.display(),
                            self.path.display()
                        ));
                    }
                }
                return Err(format!("cannot install {}: {e}", dst.display()));
            }
        }
        Ok(())
    }
}

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.retain {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
