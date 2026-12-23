//! `runcil cache` (design/architecture.md, section 3.2, of rnclang/rnclang).

use crate::build::open_cache;
use crate::print::print;
use crate::{Failure, status};

/// `runcil cache dir|trim|clean`.
pub fn cache(args: &[&str]) -> Result<u8, Failure> {
    let (command, rest) = args
        .split_first()
        .ok_or_else(|| Failure::Usage("cache needs a command".to_owned()))?;
    if !matches!(*command, "dir" | "trim" | "clean") {
        return Err(Failure::Usage(format!("unknown command cache {command}")));
    }
    if let Some(arg) = rest.first() {
        return Err(Failure::Usage(format!(
            "unknown argument {arg:?} of cache {command}"
        )));
    }
    let dir = rcl_cache::dir().map_err(Failure::Error)?;
    match *command {
        "dir" => {
            print(&format!("{}\n", dir.display()))?;
            return Ok(status::OK);
        }
        "trim" => open_cache(&dir)?.trim()?,
        _ => open_cache(&dir)?.clean()?,
    }
    // Interrupted downloads are in the cache directory too.
    rcl_toolchain::sweep(&dir)?;
    Ok(status::OK)
}
