//! Gives the crate the commit of the specification that `spec.lock` pins,
//! for the messages of the build.

use std::path::Path;

fn main() {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    let root = Path::new(&manifest).join("../..");
    println!(
        "cargo:rerun-if-changed={}",
        root.join("spec.lock").display()
    );
    let lock = rcl_spec::Lock::read(&root).unwrap_or_else(|e| panic!("{e}"));
    println!("cargo:rustc-env=RCL_SPEC_COMMIT={}", lock.commit);
}
