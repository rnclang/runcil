//! The task `lock`: writes `toolchain.lock` (design/architecture.md,
//! section 7.4, of rnclang/rnclang), from archives on the disk or from a
//! release of the runtime and a release of the kits.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use rcl_toolchain::{Archive, Kind, Lock, Network, Part, Target, Toolchain};

use crate::Result;

/// The address of the releases of the runtime, which hold the packs.
pub const PACKS: &str = "https://github.com/rnclang/runtime/releases/download";

/// The address of the releases of this repository, which hold the kits.
pub const KITS: &str = "https://github.com/rnclang/runcil/releases/download";

/// The file of a release with the digest of each archive.
pub const SUMS: &str = "SHA256SUMS";

/// The contract files in the paths of the specification.
const CONTRACTS: &str = "spec/contracts/";

/// Checks the archives in `dir` together before writing `toolchain.lock`.
/// A local build may have only a subset of the targets of a release.
pub fn from_dir(root: &Path, dir: &Path) -> Result<()> {
    let lock = Toolchain::lock_from_dir(dir).map_err(|e| e.0)?;
    // The source may itself be under target/. Remove only our own cache.
    let toolchain = Toolchain {
        lock,
        development: Vec::new(),
        release: None,
        cache: rcl_toolchain::new_dir(&root.join("target")).map_err(|e| e.0)?,
        offline: true,
        network: Network::default(),
    };
    let result = check_local(root, dir, &toolchain);
    after_cleanup(result, crate::remove(&toolchain.cache))?;
    write(root, &toolchain.lock)
}

/// Verify each archive with the same installer that reads a local copy.
fn check_local(root: &Path, dir: &Path, toolchain: &Toolchain) -> Result<()> {
    let mut parts = Vec::new();
    for archive in &toolchain.lock.archives {
        let file = dir.join(&archive.name);
        let part = toolchain.install(&file).map_err(|e| e.0)?;
        // The installer accepts a renamed copy by digest. Here the name
        // must still correspond to the bytes we saw when making the lock.
        if part.digest != archive.digest {
            return Err(format!("{} changed while making the lock", file.display()));
        }
        parts.push(part);
    }
    check(root, &parts)
}

/// Writes `toolchain.lock` of the repository `root` from the release
/// `runtime` below the address `packs` and the release `kit` below `kits`.
///
/// Every archive is downloaded and checked against `SHA256SUMS` of its
/// release, and [`check`] compares the parts. If anything differs, the file
/// stays as it is.
pub fn from_releases(root: &Path, packs: &str, runtime: &str, kits: &str, kit: &str) -> Result<()> {
    let rust = crate::kit::rust_version(root)?;
    if kit != format!("kit-{rust}") {
        return Err(format!(
            "{kit} is not the tag of the kits: rust-toolchain.toml pins Rust {rust}, whose kits \
             have the tag kit-{rust}"
        ));
    }
    let work = root.join("target/lock");
    crate::remove(&work)?;
    fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let lock = Lock {
        runtime: Some(runtime.to_owned()),
        packs: Some(format!("{packs}/{runtime}")),
        rust: Some(rust),
        kits: Some(format!("{kits}/{kit}")),
        archives: Vec::new(),
    };
    let result = compare(root, lock, &work);
    let lock = after_cleanup(result, crate::remove(&work))?;
    write(root, &lock)
}

/// Keep the reason for refusing a lock even if removing the cache also fails.
fn after_cleanup<T>(checked: Result<T>, cleanup: Result<()>) -> Result<T> {
    match (checked, cleanup) {
        (Err(reason), Err(error)) => Err(format!("{reason}\ncache cleanup failed: {error}")),
        (Ok(_), Err(error)) => Err(error),
        (result, Ok(())) => result,
    }
}

/// Fills `lock` with the archives that `SHA256SUMS` of its two addresses
/// name, downloads them into `work` and compares the parts.
fn compare(root: &Path, mut lock: Lock, work: &Path) -> Result<Lock> {
    for kind in [Kind::Pack, Kind::Kit] {
        let address = lock.address(kind).unwrap_or_default().to_owned();
        let mut digests = sums(&address, work)?;
        let targets: Vec<Target> = match kind {
            Kind::Pack => Target::packs().collect(),
            Kind::Kit => Target::all().collect(),
        };
        let mut names: Vec<String> = targets.iter().map(|t| archive_name(kind, *t)).collect();
        names.sort();
        for name in names {
            let digest = digests
                .remove(&name)
                .ok_or_else(|| format!("{address}/{SUMS} does not name {name}"))?;
            lock.archives.push(Archive { kind, digest, name });
        }
        for name in digests.keys() {
            println!("skip {name}: this runcil has no target for it");
        }
    }
    let toolchain = Toolchain {
        lock,
        development: Vec::new(),
        release: None,
        cache: work.to_path_buf(),
        offline: false,
        network: Network::default(),
    };
    let mut parts = Vec::new();
    for target in Target::packs() {
        println!("download the pack for {}", target.label());
        parts.push(toolchain.pack(target).map_err(|e| e.0)?);
    }
    for target in Target::all() {
        println!("download the kit for {target}");
        parts.push(toolchain.kit_of(target).map_err(|e| e.0)?);
    }
    check(root, &parts)?;
    Ok(toolchain.lock)
}

/// The name of the archive of a kind for a target.
pub fn archive_name(kind: Kind, target: Target) -> String {
    match kind {
        Kind::Pack => target.pack_archive(),
        Kind::Kit => target.kit_archive(),
    }
}

/// The digests of `SHA256SUMS` at `address`, by the name of the file.
fn sums(address: &str, work: &Path) -> Result<BTreeMap<String, String>> {
    let file = work.join(SUMS);
    let url = format!("{address}/{SUMS}");
    rcl_toolchain::download(&url, &file).map_err(|e| e.0)?;
    let text = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    text.lines()
        .map(|line| {
            // sha256sum writes two spaces, or a space and an asterisk.
            line.split_once(' ')
                .and_then(|(digest, name)| {
                    let name = name.strip_prefix([' ', '*'])?;
                    Some((name.to_owned(), digest.to_owned()))
                })
                .ok_or_else(|| format!("{url}: cannot read the line {line:?}"))
        })
        .collect()
}

/// Refuses parts that do not belong together, or that do not belong to this
/// repository: a kit with another version of LLVM than a pack, and a pack
/// whose runtime was built from other contract files than `spec.lock` pins.
pub fn check(root: &Path, parts: &[Part]) -> Result<()> {
    let packs = || parts.iter().filter(|p| p.kind == Kind::Pack);
    let kits = || parts.iter().filter(|p| p.kind == Kind::Kit);
    for pack in packs() {
        for kit in kits() {
            if kit.llvm != pack.llvm {
                return Err(format!(
                    "the kit for {} has LLVM {}, and the pack for {} has LLVM {}; they must be \
                     equal",
                    kit.label(),
                    kit.llvm,
                    pack.label(),
                    pack.llvm
                ));
            }
        }
    }
    let spec = rcl_spec::Lock::read(root).map_err(|e| e.to_string())?;
    let want: BTreeMap<&str, &str> = spec
        .files
        .iter()
        .filter(|(path, _)| path.starts_with(CONTRACTS))
        .map(|(path, digest)| (path.as_str(), digest.as_str()))
        .collect();
    for pack in packs() {
        let path = pack.dir.join(Kind::Pack.manifest());
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let manifest: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        let have: BTreeMap<&str, &str> = manifest["spec"]["contracts"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(path, digest)| Some((path.as_str(), digest.as_str()?)))
            .collect();
        let differ: Vec<&str> = want
            .keys()
            .chain(have.keys())
            .copied()
            .filter(|path| want.get(path) != have.get(path))
            .collect::<std::collections::BTreeSet<&str>>()
            .into_iter()
            .collect();
        if !differ.is_empty() {
            return Err(format!(
                "the pack for {} was built from other contract files than spec.lock pins: {}. \
                 The runtime and runcil need the same files",
                pack.label(),
                differ.join(", ")
            ));
        }
    }
    Ok(())
}

/// Writes `lock` into `toolchain.lock` of the repository `root`.
fn write(root: &Path, lock: &Lock) -> Result<()> {
    // The build script refuses a lock that does not read back, so such a
    // lock never replaces the file.
    let text = lock.to_string();
    if Lock::parse(&text).as_ref() != Ok(lock) {
        return Err(format!(
            "the lock does not read back the same; toolchain.lock is unchanged:\n{text}"
        ));
    }
    let path = root.join("toolchain.lock");
    fs::write(&path, &text).map_err(|e| format!("{}: {e}", path.display()))?;
    print!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::{BEFORE, CORE, Change, Fixture, NET};

    #[test]
    fn a_cleanup_error_prevents_a_write_and_keeps_the_validation_error() {
        let cleanup = || Err("permission denied".to_owned());
        assert_eq!(
            after_cleanup(Ok(()), cleanup()),
            Err("permission denied".to_owned())
        );
        assert_eq!(
            after_cleanup::<()>(Err("incompatible kit".to_owned()), cleanup()),
            Err("incompatible kit\ncache cleanup failed: permission denied".to_owned())
        );
    }

    #[test]
    fn a_local_lock_checks_the_supplied_parts_before_writing() {
        let rows = [
            ("llvm", Change::KitLlvm, Some("has LLVM 23.1.4")),
            (
                "contracts",
                Change::Contracts(&[(CORE, '1'), (NET, '3')]),
                Some(NET),
            ),
            ("subset", Change::None, None),
        ];
        for (name, change, error) in rows {
            let fixture = Fixture::new(&format!("local-{name}"), &change);
            let root = &fixture.0;
            // Even the usual work directory for a release can hold local inputs.
            let dir = root.join("target/lock");
            fs::create_dir_all(&dir).unwrap();
            let inputs = [
                ("packs/v0.1.0", "pack-darwin-arm64.tar.zst"),
                ("kits/kit-1.100.1", "kit-x86_64-apple-darwin.tar.zst"),
                ("kits/kit-1.100.1", "kit-aarch64-unknown-linux-gnu.tar.zst"),
            ];
            for (source, file) in inputs {
                fs::copy(root.join(source).join(file), dir.join(file)).unwrap();
            }
            let result = from_dir(root, &dir);
            assert_eq!(
                fs::read_dir(root.join("target")).unwrap().count(),
                1,
                "{name}"
            );
            for (source, file) in inputs {
                assert_eq!(
                    fs::read(root.join(source).join(file)).unwrap(),
                    fs::read(dir.join(file)).unwrap()
                );
            }
            let text = fs::read_to_string(root.join("toolchain.lock")).unwrap();
            if let Some(expected) = error {
                let message = result.expect_err(name);
                assert!(message.contains(expected), "{name}: {message}");
                assert_eq!(text, BEFORE, "{name}");
            } else {
                result.unwrap();
                let lock = Lock::parse(&text).unwrap();
                assert_eq!(lock.archives.len(), inputs.len());
                assert_eq!(lock, Toolchain::lock_from_dir(&dir).unwrap());
            }
        }
    }

    #[test]
    fn a_lock_names_the_archives_of_two_releases_that_belong_together() {
        const KIT: &str = "kit-1.100.1";
        let rows: [(&str, Change, &str, Option<&str>); 9] = [
            ("equal", Change::None, KIT, None),
            ("unknown", Change::UnknownPack, KIT, None),
            (
                "llvm",
                Change::KitLlvm,
                KIT,
                Some(
                    "the kit for aarch64-unknown-linux-gnu has LLVM 23.1.4, and the pack for \
                 linux/amd64 has LLVM 23.1.5",
                ),
            ),
            (
                "contract",
                Change::Contracts(&[(CORE, '1'), (NET, '9')]),
                KIT,
                Some(
                    "the pack for darwin/arm64 was built from other contract files than \
                 spec.lock pins: spec/contracts/net.yaml.",
                ),
            ),
            (
                "contracts",
                Change::Contracts(&[(CORE, '1'), ("spec/contracts/ssh.yaml", '2')]),
                KIT,
                Some("spec/contracts/net.yaml, spec/contracts/ssh.yaml."),
            ),
            (
                "digest",
                Change::ExtraByte,
                KIT,
                Some("kit-x86_64-apple-darwin.tar.zst has the digest"),
            ),
            (
                "missing",
                Change::MissingPack,
                KIT,
                Some("packs/v0.1.0/SHA256SUMS does not name pack-linux-amd64.tar.zst"),
            ),
            ("sums", Change::NoSums, KIT, Some("packs/v0.1.0/SHA256SUMS")),
            (
                "tag",
                Change::None,
                "kit-1.100.0",
                Some("rust-toolchain.toml pins Rust 1.100.1, whose kits have the tag kit-1.100.1"),
            ),
        ];
        for (name, change, kit, error) in rows {
            let fixture = Fixture::new(&format!("lock-{name}"), &change);
            let root = &fixture.0;
            let result = fixture.lock(kit);
            let text = fs::read_to_string(root.join("toolchain.lock")).expect("read the lock");
            assert!(!root.join("target/lock").exists(), "{name}");
            let Some(error) = error else {
                assert_eq!(result, Ok(()), "{name}");
                let lock = Lock::parse(&text).expect("a lock");
                assert_eq!(lock.runtime.as_deref(), Some("v0.1.0"));
                let (packs, kits) = (fixture.address(Kind::Pack), fixture.address(Kind::Kit));
                assert_eq!(lock.packs, Some(format!("{packs}/v0.1.0")));
                assert_eq!(lock.rust.as_deref(), Some("1.100.1"));
                assert_eq!(lock.kits, Some(format!("{kits}/kit-1.100.1")));
                let names: Vec<&str> = lock.archives.iter().map(|a| a.name.as_str()).collect();
                assert_eq!(
                    names,
                    [
                        "pack-darwin-amd64.tar.zst",
                        "pack-darwin-arm64.tar.zst",
                        "pack-linux-amd64-gnu.tar.zst",
                        "pack-linux-amd64.tar.zst",
                        "pack-linux-arm64-gnu.tar.zst",
                        "pack-linux-arm64.tar.zst",
                        "kit-aarch64-apple-darwin.tar.zst",
                        "kit-aarch64-unknown-linux-gnu.tar.zst",
                        "kit-x86_64-apple-darwin.tar.zst",
                        "kit-x86_64-unknown-linux-gnu.tar.zst",
                    ],
                    "{name}"
                );
                for a in &lock.archives {
                    let path = lock.url(a).trim_start_matches("file:").to_owned();
                    assert_eq!(
                        rcl_toolchain::sha256_file(Path::new(&path)),
                        Ok(a.digest.clone())
                    );
                }
                continue;
            };
            let message = result.expect_err(name);
            assert!(message.contains(error), "{name}: {message}");
            assert_eq!(text, BEFORE, "{name}: a refusal leaves the lock as it was");
        }
    }
}
