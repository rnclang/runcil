//! A repository and two releases on the disk for the tests of the tasks:
//! a release of the runtime with four packs, and a release with four kits.
//! Each part holds its manifest only.

use std::fs;
use std::path::{Path, PathBuf};

use rcl_toolchain::{Kind, Target};

use crate::Result;
use crate::lock::{self, SUMS, archive_name};

const LLVM: &str = "23.1.5";
pub const CORE: &str = "spec/contracts/core.yaml";
pub const NET: &str = "spec/contracts/net.yaml";
/// The text of `toolchain.lock` before a task writes it.
pub const BEFORE: &str = "# The lock before the task.\n";

/// What one release differs in from releases that belong together.
pub enum Change {
    /// Nothing.
    None,
    /// The LLVM version of the kit for `linux/arm64`.
    KitLlvm,
    /// The contract files of the pack for `darwin/arm64`.
    Contracts(&'static [(&'static str, char)]),
    /// A byte after the end of the kit for `darwin/amd64`, which
    /// `SHA256SUMS` does not cover.
    ExtraByte,
    /// `SHA256SUMS` of the packs does not name `linux/amd64`.
    MissingPack,
    /// The runtime release has no `SHA256SUMS`.
    NoSums,
    /// `SHA256SUMS` also names an archive for an unknown target.
    UnknownPack,
}

/// A repository and two releases in a directory that is removed at the
/// end.
pub struct Fixture(pub PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = rcl_toolchain::remove(&self.0);
    }
}

fn digest(c: char) -> String {
    c.to_string().repeat(64)
}

fn contracts(files: &[(&str, char)]) -> serde_json::Value {
    files
        .iter()
        .map(|(path, c)| ((*path).to_owned(), digest(*c).into()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Writes an archive that holds only the manifest of a part.
fn archive(path: &Path, kind: Kind, manifest: &serde_json::Value) {
    let data = manifest.to_string();
    let mut header = tar::Header::new_ustar();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    let mut tar = tar::Builder::new(Vec::new());
    tar.append_data(&mut header, kind.manifest(), data.as_bytes())
        .expect("append the manifest");
    let tar = tar.into_inner().expect("finish the tar");
    let level = ruzstd::encoding::CompressionLevel::Fastest;
    fs::write(path, ruzstd::encoding::compress_to_vec(&tar[..], level)).expect("write");
}

/// The text of `spec.lock`, with a digest of `c` for one contract file.
pub fn spec_lock(c: char) -> String {
    format!(
        "repository https://example.org/spec\ncommit {}\ntake spec\nfile {} {CORE}\n\
         file {} {NET}\nfile {} spec/language.md\n",
        "a".repeat(40),
        digest('1'),
        digest(c),
        digest('3'),
    )
}

impl Fixture {
    /// Writes the repository and the releases `v0.1.0` and `kit-1.100.1`
    /// with `change`. Each test has another `name`.
    pub fn new(name: &str, change: &Change) -> Fixture {
        let root = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
        rcl_toolchain::remove(&root).expect("remove an old directory");
        let (packs, kits) = (root.join("packs/v0.1.0"), root.join("kits/kit-1.100.1"));
        fs::create_dir_all(&packs).expect("create the runtime release");
        fs::create_dir_all(&kits).expect("create the kit release");
        fs::write(
            root.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.100.1\"\n",
        )
        .expect("write");
        fs::write(root.join("toolchain.lock"), BEFORE).expect("write");
        fs::write(root.join("spec.lock"), spec_lock('2')).expect("write");

        for target in Target::packs() {
            let files = match change {
                Change::Contracts(files) if target.name() == "darwin/arm64" => *files,
                _ => &[(CORE, '1'), (NET, '2')],
            };
            let pack = serde_json::json!({
                "target": target.rust(), "llvm": LLVM, "files": {},
                "spec": { "contracts": contracts(files) },
            });
            archive(&packs.join(target.pack_archive()), Kind::Pack, &pack);
        }
        for target in Target::all() {
            let llvm = match change {
                Change::KitLlvm if target.name() == "linux/arm64" => "23.1.4",
                _ => LLVM,
            };
            let kit = serde_json::json!({ "host": target.kit_host(), "llvm": llvm, "files": {} });
            archive(&kits.join(target.kit_archive()), Kind::Kit, &kit);
        }
        for (dir, kind) in [(&packs, Kind::Pack), (&kits, Kind::Kit)] {
            let mut text = String::new();
            let targets: Vec<Target> = match kind {
                Kind::Pack => Target::packs().collect(),
                Kind::Kit => Target::all().collect(),
            };
            for target in targets {
                let name = archive_name(kind, target);
                if matches!(change, Change::MissingPack) && name == "pack-linux-amd64.tar.zst" {
                    continue;
                }
                let digest = rcl_toolchain::sha256_file(&dir.join(&name)).expect("a digest");
                text.push_str(&format!("{digest}  {name}\n"));
            }
            if matches!(change, Change::UnknownPack) && kind == Kind::Pack {
                text.push_str(&format!("{}  pack-linux-riscv64.tar.zst\n", digest('4')));
            }
            if !matches!(change, Change::NoSums) || kind == Kind::Kit {
                fs::write(dir.join(SUMS), text).expect("write");
            }
        }
        if matches!(change, Change::ExtraByte) {
            let path = kits.join("kit-x86_64-apple-darwin.tar.zst");
            let mut bytes = fs::read(&path).expect("read");
            bytes.push(0);
            fs::write(&path, bytes).expect("write");
        }
        Fixture(root)
    }

    /// The address of the releases of a kind.
    pub fn address(&self, kind: Kind) -> String {
        format!("file:{}", self.0.join(format!("{kind}s")).display())
    }

    /// Writes `toolchain.lock` from the release `v0.1.0` and the release
    /// `kit` of the fixture.
    pub fn lock(&self, kit: &str) -> Result<()> {
        let (packs, kits) = (self.address(Kind::Pack), self.address(Kind::Kit));
        lock::from_releases(&self.0, &packs, "v0.1.0", &kits, kit)
    }
}
