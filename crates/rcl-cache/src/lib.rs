//! The build cache.
//!
//! This part gives the cache directory of `runcil`
//! (design/architecture.md, section 3.2): the directory that
//! `RUNCIL_CACHE` names, or `$XDG_CACHE_HOME/runcil`, or the place that the
//! system has for caches. The toolchain keeps its parts in `toolchain/`
//! below it.

use std::path::PathBuf;

/// The cache directory of `runcil`. It may not exist yet.
pub fn dir() -> Result<PathBuf, String> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(dir) = var("RUNCIL_CACHE") {
        return Ok(PathBuf::from(dir));
    }
    if let Some(dir) = var("XDG_CACHE_HOME").map(PathBuf::from)
        && dir.is_absolute()
    {
        return Ok(dir.join("runcil"));
    }
    let home = var("HOME").map(PathBuf::from).ok_or_else(|| {
        "HOME is not set; set RUNCIL_CACHE to the cache directory of runcil".to_owned()
    })?;
    let system = if cfg!(target_os = "macos") {
        "Library/Caches"
    } else {
        ".cache"
    };
    Ok(home.join(system).join("runcil"))
}
