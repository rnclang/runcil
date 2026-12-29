//! Checks shared by command and import tests.

use std::path::Path;

/// The first line of the error of an offline build for `target` with an
/// empty cache. It depends on the lock that the binary was built with,
/// which `cargo xtask lock --from` can change: a lock without archives says
/// that this runcil has no released toolchain, and a lock with archives
/// names the archives to install or the part that it lacks. The library
/// gives the message.
pub fn no_toolchain(target: &str, cache: &Path, pack_only: bool) -> String {
    let toolchain = rcl_toolchain::Toolchain {
        lock: rcl_toolchain::Lock::parse(rcl_toolchain::LOCK).expect("the lock of this runcil"),
        development: Vec::new(),
        release: None,
        cache: cache.join("toolchain"),
        offline: true,
        network: rcl_toolchain::Network::default(),
    };
    let target = rcl_toolchain::Target::parse(target).expect("a target");
    let err = if pack_only {
        toolchain.pack(target).expect_err("no pack")
    } else {
        toolchain.resolve(target).expect_err("no toolchain")
    };
    format!("runcil: {}", err.0.lines().next().unwrap_or_default())
}
