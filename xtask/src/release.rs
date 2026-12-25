//! The task `release`: the files of a release of `runcil` for one system
//! (design/architecture.md, sections 7.3 and 7.4, of rnclang/rnclang).
//!
//! A release has two forms of `runcil`: the bare binary, and the full
//! archive with the binary, the kit of its system and the packs of all
//! targets. Every part in an archive is unpacked from an archive that was
//! checked against its digest in `toolchain.lock`.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rcl_toolchain::{Kind, Lock, Network, Part, Target, Toolchain};

use crate::archive::{self, Files};
use crate::{Result, licenses, remove};

/// The version of `runcil`, which every crate of the workspace has.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Builds `runcil` for `target` and writes the bare binary
/// `runcil-<version>-<os>-<arch>` and the full archive with the same name
/// and `.tar.zst` into `target/release-files/`. With `tag`, the files are
/// for the release of that tag.
pub fn release(root: &Path, target: &str, tag: Option<&str>) -> Result<()> {
    let target = Target::parse(target).map_err(|e| e.0)?;
    let spec_dir = std::env::var_os("RUNCIL_SPEC_DIR");
    let parts = parts(root, target, tag, spec_dir.as_deref())?;
    let licenses = licenses::collect(root, target, &parts)?;
    let built = build(root, target, &licenses)?;

    let out = root.join("target/release-files");
    fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let binary = out.join(name(target));
    fs::copy(&built, &binary).map_err(|e| format!("{}: {e}", binary.display()))?;
    let archive = out.join(format!("{}.tar.zst", name(target)));
    archive::write(&archive, &files(target, &binary, &licenses, &parts)?)?;
    for file in [&binary, &archive] {
        let size = fs::metadata(file).map_or(0, |m| m.len());
        println!("{size:>12}  {}", file.display());
    }
    Ok(())
}

/// The name of the bare binary, and of the directory in the full archive.
fn name(target: Target) -> String {
    format!("runcil-{VERSION}-{}", target.name().replace('/', "-"))
}

/// The kit of `target` and the packs of all targets, unpacked from the
/// archives of `toolchain.lock`. Refuses a release that does not hold
/// together: files of the specification that are not pinned, a tag of
/// another version, a lock that a user cannot fetch from, and parts that
/// [`crate::lock::check`] refuses.
fn parts(
    root: &Path,
    target: Target,
    tag: Option<&str>,
    spec_dir: Option<&OsStr>,
) -> Result<Vec<Part>> {
    if spec_dir.is_some_and(|dir| !dir.is_empty()) {
        return Err(
            "RUNCIL_SPEC_DIR is set, and a release is built from the files that spec.lock pins; \
             unset the variable"
                .to_owned(),
        );
    }
    let path = root.join("toolchain.lock");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let lock = Lock::parse(&text)?;
    if let Some(tag) = tag {
        if tag != format!("v{VERSION}") {
            return Err(format!(
                "the tag is {tag}, and the version in Cargo.toml is {VERSION}; its tag is \
                 v{VERSION}"
            ));
        }
        for kind in [Kind::Pack, Kind::Kit] {
            let address = lock.address(kind).unwrap_or("nothing");
            if !address.starts_with("https://") {
                return Err(format!(
                    "toolchain.lock gives {address} as the address of the {kind}s; a release \
                     needs published parts"
                ));
            }
        }
    }
    // The parts are unpacked anew, so that each one in the archive comes
    // from an archive whose digest was checked now.
    let cache = root.join("target/release-parts");
    remove(&cache)?;
    let toolchain = Toolchain {
        lock,
        development: Vec::new(),
        release: None,
        cache,
        offline: false,
        network: Network::default(),
    };
    let mut parts = vec![toolchain.kit_of(target).map_err(|e| e.0)?];
    for target in Target::packs() {
        parts.push(toolchain.pack(target).map_err(|e| e.0)?);
    }
    crate::lock::check(root, &parts)?;
    Ok(parts)
}

/// Builds `runcil` for `target`, with the license texts in it for
/// `runcil licenses --self`. The Rust target is that of the pack: a Linux
/// binary is static, with musl.
fn build(root: &Path, target: Target, licenses: &Files) -> Result<PathBuf> {
    let dir = root.join("target");
    let text = dir.join(format!("{}.licenses", name(target)));
    let compressed = text.with_extension("licenses.zst");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    fs::write(&text, licenses::text(licenses)?).map_err(|e| format!("{}: {e}", text.display()))?;
    archive::compress(&text, &compressed)?;
    let status = Command::new("cargo")
        .args(["build", "--locked", "--release", "--package", "runcil"])
        .args(["--target", target.rust()])
        .arg("--target-dir")
        .arg(&dir)
        .env("RUNCIL_RELEASE", "1")
        .env("RUNCIL_LICENSES", &compressed)
        .current_dir(root)
        .status()
        .map_err(|e| format!("cannot start cargo: {e}"))?;
    if !status.success() {
        return Err(format!("cargo build failed with {status}"));
    }
    Ok(dir.join(target.rust()).join("release/runcil"))
}

/// The files of the full archive: `bin/runcil`, its license as `LICENSE`,
/// the license texts of what it holds in `licenses/`, and each part in
/// `lib/runcil/<digest>/`, all in one directory.
fn files(target: Target, binary: &Path, licenses: &Files, parts: &[Part]) -> Result<Files> {
    let top = name(target);
    let mut files = Files::from([(format!("{top}/bin/runcil"), binary.to_path_buf())]);
    for (name, path) in licenses {
        let dir = if name == "LICENSE" { "" } else { "licenses/" };
        files.insert(format!("{top}/{dir}{name}"), path.clone());
    }
    for part in parts {
        let prefix = format!("{top}/lib/runcil/{}/", part.digest);
        files.extend(archive::tree(&part.dir, &prefix)?);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{BEFORE, Change, Fixture, spec_lock};

    const KIT: &str = "kit-1.100.1";

    #[test]
    fn a_release_holds_the_parts_of_the_lock() {
        let fixture = Fixture::new("release", &Change::None);
        fixture.lock(KIT).expect("write the lock");
        let root = &fixture.0;
        let target = Target::parse("linux/arm64").expect("a target");
        let parts = parts(root, target, None, None).expect("the parts");
        let licenses = ["LICENSE", "crates/ureq-3/LICENSE-MIT"]
            .map(|name| (name.to_owned(), PathBuf::from(name)));
        let files =
            files(target, Path::new("runcil"), &licenses.into(), &parts).expect("the files");

        let text = fs::read_to_string(root.join("toolchain.lock")).expect("read the lock");
        let lock = Lock::parse(&text).expect("a lock");
        let top = format!("runcil-{VERSION}-linux-arm64");
        let mut want: Vec<String> = lock
            .archives
            .iter()
            .filter(|a| a.kind == Kind::Pack || a.name == target.kit_archive())
            .map(|a| format!("{top}/lib/runcil/{}/{}", a.digest, a.kind.manifest()))
            .collect();
        // The kit, the packs of the four targets, and two for glibc.
        assert_eq!(want.len(), 7);
        want.push(format!("{top}/bin/runcil"));
        want.push(format!("{top}/LICENSE"));
        want.push(format!("{top}/licenses/crates/ureq-3/LICENSE-MIT"));
        want.sort();
        assert_eq!(files.into_keys().collect::<Vec<_>>(), want);
    }

    #[test]
    fn a_release_that_does_not_hold_together_is_refused() {
        let version = format!("v{VERSION}");
        let other = spec_lock('8');
        // The name, the text of toolchain.lock and of spec.lock if they
        // differ from those of the fixture, the tag, RUNCIL_SPEC_DIR, and
        // the error.
        type Row<'a> = (
            &'a str,
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
            Option<&'a str>,
            &'a str,
        );
        let rows: [Row; 6] = [
            (
                "spec-dir",
                None,
                None,
                None,
                Some("/spec"),
                "RUNCIL_SPEC_DIR is set",
            ),
            (
                "tag",
                None,
                None,
                Some("v99.0.0"),
                None,
                "the tag is v99.0.0",
            ),
            (
                "no-lock",
                Some(BEFORE),
                None,
                Some(&version),
                None,
                "gives nothing as the address of the packs",
            ),
            (
                "local",
                None,
                None,
                Some(&version),
                None,
                "a release needs published parts",
            ),
            (
                "rehearsal",
                Some(BEFORE),
                None,
                None,
                None,
                "names no pack and no kit",
            ),
            (
                "contracts",
                None,
                Some(&other),
                None,
                None,
                "was built from other contract files than spec.lock pins: spec/contracts/net.yaml.",
            ),
        ];
        for (name, lock, spec, tag, spec_dir, error) in rows {
            let fixture = Fixture::new(&format!("refused-{name}"), &Change::None);
            fixture.lock(KIT).expect("write the lock");
            let root = &fixture.0;
            for (file, text) in [("toolchain.lock", lock), ("spec.lock", spec)] {
                if let Some(text) = text {
                    fs::write(root.join(file), text).expect("write");
                }
            }
            let target = Target::parse("darwin/amd64").expect("a target");
            let message = parts(root, target, tag, spec_dir.map(OsStr::new)).expect_err(name);
            assert!(message.contains(error), "{name}: {message}");
        }
    }
}
