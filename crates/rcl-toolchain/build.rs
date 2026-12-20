//! Compiles `toolchain.lock` of the repository into the crate, and turns
//! `RUNCIL_RELEASE=1` into the `cfg` `runcil_release`.

use std::path::Path;

// The build script reads the lock with the parser of the crate. It uses only
// a part of the module.
#[allow(dead_code)]
#[path = "src/lock.rs"]
mod lock;

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let path = Path::new(&manifest).join("../../toolchain.lock");
    println!("cargo::rerun-if-changed={}", path.display());
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    if let Err(e) = lock::Lock::parse(&text) {
        panic!("{e}");
    }
    let out = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    std::fs::write(Path::new(&out).join("toolchain.lock"), text)
        .unwrap_or_else(|e| panic!("cannot write toolchain.lock into OUT_DIR: {e}"));

    println!("cargo::rustc-check-cfg=cfg(runcil_release)");
    println!("cargo::rerun-if-env-changed=RUNCIL_RELEASE");
    match std::env::var("RUNCIL_RELEASE").as_deref() {
        Ok("1") => println!("cargo::rustc-cfg=runcil_release"),
        Ok("" | "0") | Err(_) => {}
        Ok(other) => panic!("RUNCIL_RELEASE is {other:?}; set it to 1 or leave it unset"),
    }
}
