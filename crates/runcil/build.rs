//! Puts the license texts that `cargo xtask release` collected into the
//! crate. Another build has none.

use std::path::Path;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed=RUNCIL_LICENSES");
    let bytes = match std::env::var("RUNCIL_LICENSES") {
        Ok(path) if !path.is_empty() => {
            println!("cargo::rerun-if-changed={path}");
            std::fs::read(&path).unwrap_or_else(|e| panic!("RUNCIL_LICENSES: {path}: {e}"))
        }
        _ => Vec::new(),
    };
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    std::fs::write(Path::new(&out).join("licenses.zst"), bytes)
        .unwrap_or_else(|e| panic!("cannot write licenses.zst into OUT_DIR: {e}"));
}
