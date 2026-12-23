//! `runcil licenses`: the notices of the runtime that a built program holds
//! (design/architecture.md, section 6.4, of rnclang/rnclang).

use std::io::{self, Write};

use rcl_toolchain::{Target, Toolchain};

use crate::{Failure, status, toolchain};

/// The directory of a pack with the license files.
const LICENSES: &str = "licenses/";

/// `runcil licenses [--target os/arch]`.
pub fn licenses(args: &[&str]) -> Result<u8, Failure> {
    const OPTION: &str = "--target=";
    let parse = |name: &str| Target::parse(name).map_err(|e| Failure::Usage(e.0));
    let target = match *args {
        [] => Target::host()?,
        ["--target", name] => parse(name)?,
        [arg] if arg.starts_with(OPTION) => parse(&arg[OPTION.len()..])?,
        _ => {
            return Err(Failure::Usage(format!(
                "licenses takes --target os/arch, not {args:?}"
            )));
        }
    };
    let cache = rcl_cache::dir().map_err(Failure::Error)?;
    let pack = Toolchain::from_env(&cache, false)?.pack(target)?;
    toolchain::warn(std::iter::once(&pack));

    let mut text = Vec::new();
    for name in pack.files.keys().filter(|n| n.starts_with(LICENSES)) {
        let path = pack.dir.join(name);
        let bytes =
            std::fs::read(&path).map_err(|e| Failure::Error(format!("{}: {e}", path.display())))?;
        text.extend_from_slice(format!("==> {} <==\n\n", &name[LICENSES.len()..]).as_bytes());
        text.extend_from_slice(&bytes);
        if !bytes.ends_with(b"\n") {
            text.push(b'\n');
        }
        text.push(b'\n');
    }
    if text.is_empty() {
        return Err(Failure::Error(format!(
            "the pack {} has no license files",
            pack.dir.display()
        )));
    }
    let mut out = io::stdout().lock();
    match out.write_all(&text).and_then(|()| out.flush()) {
        // The reader has seen enough, as in `runcil licenses | head`.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(status::OK),
        Err(e) => Err(Failure::Error(format!("standard output: {e}"))),
        Ok(()) => Ok(status::OK),
    }
}
