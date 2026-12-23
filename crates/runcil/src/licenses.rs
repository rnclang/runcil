//! `runcil licenses`: the notices of the runtime that a built program holds
//! (design/architecture.md, section 6.4, of rnclang/rnclang), and those of
//! `runcil` itself.

use std::io::{self, Read, Write};

use rcl_toolchain::{Target, Toolchain};

use crate::{Failure, status, toolchain};

/// The directory of a pack with the license files.
const LICENSES: &str = "licenses/";

/// The license texts of this binary, compressed with zstd. Only `cargo
/// xtask release` puts them in; another build has no byte here.
const OWN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/licenses.zst"));

/// `runcil licenses [--target os/arch | --self]`.
pub fn licenses(args: &[&str]) -> Result<u8, Failure> {
    const OPTION: &str = "--target=";
    let parse = |name: &str| Target::parse(name).map_err(|e| Failure::Usage(e.0));
    let target = match *args {
        [] => Target::host()?,
        ["--self"] => return print(&own()?),
        ["--target", name] => parse(name)?,
        [arg] if arg.starts_with(OPTION) => parse(&arg[OPTION.len()..])?,
        _ => {
            return Err(Failure::Usage(format!(
                "licenses takes --target os/arch or --self, not {args:?}"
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
    print(&text)
}

/// The license texts of this binary.
fn own() -> Result<Vec<u8>, Failure> {
    if OWN.is_empty() {
        return Err(Failure::Error(
            "this runcil is no release, and only a release holds the license texts of its crates"
                .to_owned(),
        ));
    }
    let mut text = Vec::new();
    ruzstd::decoding::StreamingDecoder::new(OWN)
        .map_err(io::Error::other)
        .and_then(|mut zstd| zstd.read_to_end(&mut text))
        .map_err(|e| Failure::Error(format!("the license texts of runcil: {e}")))?;
    Ok(text)
}

fn print(text: &[u8]) -> Result<u8, Failure> {
    let mut out = io::stdout().lock();
    match out.write_all(text).and_then(|()| out.flush()) {
        // The reader has seen enough, as in `runcil licenses | head`.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(status::OK),
        Err(e) => Err(Failure::Error(format!("standard output: {e}"))),
        Ok(()) => Ok(status::OK),
    }
}
