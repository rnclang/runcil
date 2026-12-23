//! Writes an archive `.tar.zst` that depends on nothing but its files.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;

/// The level of zstd. A fixed level gives the same bytes for the same files.
const ZSTD_LEVEL: &str = "-19";

/// The files of an archive: the source of each by its path in the archive.
pub type Files = BTreeMap<String, PathBuf>;

/// Every file below `dir`, by its path below `dir` with `prefix` before it.
pub fn tree(dir: &Path, prefix: &str) -> Result<Files> {
    let mut files = Files::new();
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| format!("{}: the name is not UTF-8", path.display()))?;
        if path.is_dir() {
            files.extend(tree(&path, &format!("{prefix}{name}/"))?);
        } else {
            files.insert(format!("{prefix}{name}"), path);
        }
    }
    Ok(files)
}

/// Writes the archive `out`, whose name ends with `.tar.zst`: the files in
/// the order of their paths, without times and owners, each with the mode
/// 0755 or 0644, compressed at a fixed level.
pub fn write(out: &Path, files: &Files) -> Result<()> {
    let tar_path = out.with_extension("");
    let file = File::create(&tar_path).map_err(|e| format!("{}: {e}", tar_path.display()))?;
    let mut tar = tar::Builder::new(file);
    for (path, source) in files {
        let meta = fs::metadata(source).map_err(|e| format!("{}: {e}", source.display()))?;
        let executable = meta.permissions().mode() & 0o111 != 0;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(meta.len());
        header.set_mode(if executable { 0o755 } else { 0o644 });
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        let reader = File::open(source).map_err(|e| format!("{}: {e}", source.display()))?;
        tar.append_data(&mut header, path, reader)
            .map_err(|e| format!("{}: {e}", tar_path.display()))?;
    }
    tar.into_inner()
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{}: {e}", tar_path.display()))?;
    compress(&tar_path, out)
}

/// Compresses the file `from` into `out` at the fixed level and removes it.
pub fn compress(from: &Path, out: &Path) -> Result<()> {
    crate::run(
        Command::new("zstd")
            .args(["-q", ZSTD_LEVEL, "-f", "--rm"])
            .arg(from)
            .arg("-o")
            .arg(out),
    )?;
    Ok(())
}
