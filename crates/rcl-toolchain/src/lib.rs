//! Finds, fetches and verifies kits and packs (design/architecture.md,
//! sections 7.3 and 7.4, of rnclang/rnclang).
//!
//! A part is a pack, the prepared runtime of one target, or a kit, the
//! programs `llvm-as` and `rust-lld` of one host. `toolchain.lock` names
//! the archive of every part that this `runcil` accepts by its SHA-256, and
//! the build script compiles it in. A part of the lock is looked for in
//! `../lib/runcil/<digest>/` next to the binary, then in
//! `toolchain/<digest>/` of the cache, and then fetched from the address of
//! the lock. The digest of an archive is checked once, before it is
//! unpacked; the unpacked part is read-only.
//!
//! For development, `RUNCIL_TOOLCHAIN` names directories with unpacked
//! packs and kits, as `cargo xtask pack` of the runtime and
//! `cargo xtask kit` write them. Such a part is used first and is not
//! verified. A `runcil` that was built with `RUNCIL_RELEASE=1` refuses the
//! variable.

mod archive;
pub mod http;
mod lock;

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::Digest as _;

pub use archive::{Network, Progress, download, new_dir, remove, sha256_file};
pub use lock::{Archive, HEADER, Kind, Lock};

/// The text of `toolchain.lock` that this crate was built with.
pub const LOCK: &str = include_str!(concat!(env!("OUT_DIR"), "/toolchain.lock"));

/// Whether this crate was built for a release, with `RUNCIL_RELEASE=1`.
pub const RELEASE: bool = cfg!(runcil_release);

/// Work directories older than this belong to a download that was
/// interrupted. The build cache has the same limit.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The variable that names directories of unverified parts.
pub const TOOLCHAIN_VAR: &str = "RUNCIL_TOOLCHAIN";

/// An error, with a message for a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl Error {
    fn io(path: &Path, e: &std::io::Error) -> Error {
        Error(format!("{}: {e}", path.display()))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// A target of a program, such as `linux/amd64`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Target(&'static TargetInfo);

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct TargetInfo {
    /// `os/arch`.
    name: &'static str,
    /// The name of the pack, `os-arch`.
    pack: &'static str,
    /// The Rust target of the pack, as `pack.json` gives it.
    rust: &'static str,
    /// The host of the kit that runs on this system.
    kit: &'static str,
}

const TARGETS: [TargetInfo; 4] = [
    TargetInfo {
        name: "linux/amd64",
        pack: "linux-amd64",
        rust: "x86_64-unknown-linux-musl",
        kit: "x86_64-unknown-linux-gnu",
    },
    TargetInfo {
        name: "linux/arm64",
        pack: "linux-arm64",
        rust: "aarch64-unknown-linux-musl",
        kit: "aarch64-unknown-linux-gnu",
    },
    TargetInfo {
        name: "darwin/arm64",
        pack: "darwin-arm64",
        rust: "aarch64-apple-darwin",
        kit: "aarch64-apple-darwin",
    },
    TargetInfo {
        name: "darwin/amd64",
        pack: "darwin-amd64",
        rust: "x86_64-apple-darwin",
        kit: "x86_64-apple-darwin",
    },
];

/// The packs that link only libraries, for hosts with glibc. The packs of
/// [`TARGETS`] for Linux have musl.
const GLIBC: [TargetInfo; 2] = [
    TargetInfo {
        name: "linux/amd64",
        pack: "linux-amd64-gnu",
        rust: "x86_64-unknown-linux-gnu",
        kit: "x86_64-unknown-linux-gnu",
    },
    TargetInfo {
        name: "linux/arm64",
        pack: "linux-arm64-gnu",
        rust: "aarch64-unknown-linux-gnu",
        kit: "aarch64-unknown-linux-gnu",
    },
];

impl Target {
    /// Every target, in a fixed order.
    pub fn all() -> impl Iterator<Item = Target> {
        TARGETS.iter().map(Target)
    }

    /// Every target with each of its packs: those of [`Target::all`], and
    /// then those for hosts with glibc.
    pub fn packs() -> impl Iterator<Item = Target> {
        TARGETS.iter().chain(&GLIBC).map(Target)
    }

    /// The same target with the pack for hosts with glibc. `None` for macOS.
    pub fn glibc(self) -> Option<Target> {
        GLIBC.iter().find(|t| t.name == self.0.name).map(Target)
    }

    /// Whether its pack is for hosts with glibc.
    fn is_glibc(self) -> bool {
        self.glibc() == Some(self)
    }

    /// The name with the C library, if it is not the one of a program.
    pub fn label(self) -> String {
        match self.is_glibc() {
            true => format!("{}-glibc", self.0.name),
            false => self.0.name.to_owned(),
        }
    }

    /// The target named `os/arch`.
    pub fn parse(name: &str) -> Result<Target, Error> {
        Target::all().find(|t| t.name() == name).ok_or_else(|| {
            let names: Vec<&str> = Target::all().map(|t| t.name()).collect();
            Error(format!(
                "unknown target {name:?}; the targets are {}",
                names.join(", ")
            ))
        })
    }

    /// The target of this machine.
    pub fn host() -> Result<Target, Error> {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            os => os,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            arch => arch,
        };
        Target::parse(&format!("{os}/{arch}")).map_err(|_| {
            Error(format!(
                "runcil has no toolchain for this system, {os}/{arch}"
            ))
        })
    }

    /// The target whose pack has the Rust target `rust`.
    pub fn by_rust(rust: &str) -> Option<Target> {
        Target::packs().find(|t| t.rust() == rust)
    }

    /// `os/arch`.
    pub fn name(self) -> &'static str {
        self.0.name
    }

    /// The Rust target of its pack, such as `x86_64-unknown-linux-musl`.
    pub fn rust(self) -> &'static str {
        self.0.rust
    }

    /// The host of the kit for a machine of this target, such as
    /// `x86_64-unknown-linux-gnu`.
    pub fn kit_host(self) -> &'static str {
        self.0.kit
    }

    /// The name of the archive of its pack.
    pub fn pack_archive(self) -> String {
        format!("pack-{}.tar.zst", self.0.pack)
    }

    /// The name of the archive of the kit for a machine of this target.
    pub fn kit_archive(self) -> String {
        format!("kit-{}.tar.zst", self.0.kit)
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Where a part was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// A directory of `RUNCIL_TOOLCHAIN`. Not verified.
    Development,
    /// `lib/runcil/` of the full archive, next to the binary.
    Release,
    /// `toolchain/` of the cache.
    Cache,
}

impl Source {
    /// A name for a person.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Development => TOOLCHAIN_VAR,
            Source::Release => "release",
            Source::Cache => "cache",
        }
    }
}

/// An unpacked pack or kit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// A pack or a kit.
    pub kind: Kind,
    /// The Rust target of a pack, or the host of a kit.
    pub system: String,
    /// Its directory.
    pub dir: PathBuf,
    /// The digest for the key of the build cache: the SHA-256 of the archive
    /// of a verified part, or of `pack.json` or `kit.json` of a part from
    /// `RUNCIL_TOOLCHAIN`.
    pub digest: String,
    /// Where it was found.
    pub source: Source,
    /// The version of LLVM that wrote or reads the bitcode.
    pub llvm: String,
    /// The variant of a pack, such as `test`. A normal pack and a kit have
    /// none.
    pub variant: Option<String>,
    /// The programs of a kit by their names, such as `lld` and `llvm-as`,
    /// with their paths below the directory.
    pub programs: BTreeMap<String, String>,
    /// The SHA-256 of every file below the directory but the manifest.
    pub files: BTreeMap<String, String>,
}

/// The keys of `pack.json` and `kit.json` that this crate reads.
#[derive(Deserialize)]
struct Manifest {
    target: Option<String>,
    host: Option<String>,
    llvm: String,
    variant: Option<String>,
    #[serde(default)]
    programs: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
}

impl Part {
    /// Reads the part in `dir`. `digest` is the digest of its archive, or
    /// `None` for a part of `RUNCIL_TOOLCHAIN`.
    fn load(kind: Kind, dir: &Path, digest: Option<&str>, source: Source) -> Result<Part, Error> {
        let path = dir.join(kind.manifest());
        let bytes = fs::read(&path).map_err(|e| Error::io(&path, &e))?;
        let manifest: Manifest = serde_json::from_slice(&bytes)
            .map_err(|e| Error(format!("{}: {e}", path.display())))?;
        let (key, system) = match kind {
            Kind::Pack => ("target", manifest.target),
            Kind::Kit => ("host", manifest.host),
        };
        let system =
            system.ok_or_else(|| Error(format!("{}: missing field `{key}`", path.display())))?;
        let digest = match digest {
            Some(d) => d.to_owned(),
            None => archive::hex(&sha2::Sha256::digest(&bytes)),
        };
        Ok(Part {
            kind,
            system,
            dir: dir.to_path_buf(),
            digest,
            source,
            llvm: manifest.llvm,
            variant: manifest.variant,
            programs: manifest.programs,
            files: manifest.files,
        })
    }

    /// The path of a program of a kit, such as `lld`.
    pub fn program(&self, name: &str) -> Option<PathBuf> {
        self.programs.get(name).map(|p| self.dir.join(p))
    }

    /// For a pack, its target; for a kit, its host. A pack for a target
    /// that this `runcil` does not know shows its Rust target.
    pub fn label(&self) -> String {
        match (self.kind, Target::by_rust(&self.system)) {
            (Kind::Pack, Some(t)) => t.label(),
            _ => self.system.clone(),
        }
    }

    /// The warning that a build with this part prints, if it is not
    /// verified.
    pub fn warning(&self) -> Option<String> {
        (self.source == Source::Development).then(|| {
            format!(
                "warning: the {} {} comes from {TOOLCHAIN_VAR} and is not verified",
                self.kind,
                self.dir.display()
            )
        })
    }

    /// Checks every file of the part against the digest of its manifest, and
    /// whether this user can execute the programs of a kit. Gives one line
    /// for each file that is missing or differs, and for each program that
    /// cannot be executed.
    pub fn verify(&self) -> Vec<String> {
        let mut problems = Vec::new();
        for (name, digest) in &self.files {
            let path = self.dir.join(name);
            if Path::new(name)
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                problems.push(format!(
                    "{}: the manifest names {name:?}",
                    self.dir.display()
                ));
                continue;
            }
            match archive::sha256_file(&path) {
                Ok(d) if d == *digest => {}
                Ok(d) => problems.push(format!(
                    "{}: the digest is {d}, {} gives {digest}",
                    path.display(),
                    self.kind.manifest()
                )),
                Err(e) => problems.push(e.0),
            }
        }
        for (name, file) in &self.programs {
            let path = self.dir.join(file);
            match archive::executable(&path) {
                // The digest of this file is a problem already.
                Err(e) if e.kind() == ErrorKind::NotFound && self.files.contains_key(file) => {}
                Err(e) => problems.push(format!(
                    "{}: the program {name} cannot be executed: {e}",
                    path.display()
                )),
                Ok(()) => {}
            }
        }
        problems
    }
}

/// What [`Toolchain::verify`] says about one part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// A pack or a kit.
    pub kind: Kind,
    /// Its target or host, or `unknown` if only its manifest could tell.
    pub label: String,
    /// Its directory.
    pub dir: PathBuf,
    /// One line for each thing that is wrong. An intact part has none.
    pub problems: Vec<String>,
    /// A sentence that says how to repair the part, if something is wrong.
    pub repair: Option<String>,
}

/// The kit and the pack of a build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parts {
    /// The kit of this machine.
    pub kit: Part,
    /// The pack of the target.
    pub pack: Part,
}

impl Parts {
    /// The warnings that a build with these parts prints.
    pub fn warnings(&self) -> Vec<String> {
        [&self.kit, &self.pack]
            .into_iter()
            .filter_map(Part::warning)
            .collect()
    }
}

/// One line of `runcil toolchain list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A part that is there.
    Present(Part),
    /// An archive of the lock that is neither next to the binary nor in the
    /// cache, with its address.
    Missing(Archive, String),
}

/// Where parts are looked for, and whether they may be downloaded.
#[derive(Debug, Clone)]
pub struct Toolchain {
    /// The archives that may be used.
    pub lock: Lock,
    /// The directories of `RUNCIL_TOOLCHAIN`.
    pub development: Vec<PathBuf>,
    /// `lib/runcil/` of the full archive, if the binary has one next to it.
    pub release: Option<PathBuf>,
    /// `toolchain/` in the cache directory.
    pub cache: PathBuf,
    /// Whether a download is forbidden.
    pub offline: bool,
    /// The limits of a download, and who hears of its progress.
    pub network: Network,
}

impl Archive {
    /// The target of a pack, or the machine of a kit.
    fn target(&self) -> Option<Target> {
        match self.kind {
            Kind::Pack => Target::packs().find(|t| t.pack_archive() == self.name),
            Kind::Kit => Target::all().find(|t| t.kit_archive() == self.name),
        }
    }

    /// What [`Part::label`] gives for the part of the archive.
    pub fn label(&self) -> String {
        match (self.kind, self.target()) {
            (Kind::Pack, Some(t)) => t.label(),
            (Kind::Kit, Some(t)) => t.kit_host().to_owned(),
            (_, None) => self.name.clone(),
        }
    }
}

impl Toolchain {
    /// The toolchain of this `runcil`: the lock it was built with, the
    /// variables `RUNCIL_TOOLCHAIN` and `RUNCIL_OFFLINE`, and `lib/runcil/`
    /// next to the binary. `cache` is the cache directory of `runcil`;
    /// `offline` comes from the option `--offline`.
    pub fn from_env(cache: &Path, offline: bool) -> Result<Toolchain, Error> {
        let lock = Lock::parse(LOCK).map_err(Error)?;
        let development = match std::env::var_os(TOOLCHAIN_VAR) {
            Some(v) if !v.is_empty() => std::env::split_paths(&v)
                .filter(|p| !p.as_os_str().is_empty())
                .collect(),
            _ => Vec::new(),
        };
        if RELEASE && !development.is_empty() {
            return Err(Error(format!(
                "{TOOLCHAIN_VAR} is set, but this runcil is a release and uses only the \
                 packs and kits of its toolchain.lock; unset the variable"
            )));
        }
        let release = std::env::current_exe()
            .and_then(fs::canonicalize)
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("lib/runcil")))
            .filter(|dir| dir.is_dir());
        let offline = offline || std::env::var_os("RUNCIL_OFFLINE").is_some_and(|v| v == "1");
        Ok(Toolchain {
            lock,
            development,
            release,
            cache: cache.join("toolchain"),
            offline,
            network: Network::default(),
        })
    }

    /// The kit of this machine and the pack of `target`, with the same
    /// version of LLVM. A part that is missing is fetched. Offline, the
    /// error names the archive of every part that is missing.
    pub fn resolve(&self, target: Target) -> Result<Parts, Error> {
        if self.offline {
            let host = Target::host()?;
            let development = self.development()?;
            let mut missing = Vec::new();
            for (kind, system, name) in [
                (Kind::Kit, host.kit_host(), host.kit_archive()),
                (Kind::Pack, target.rust(), target.pack_archive()),
            ] {
                if development
                    .iter()
                    .any(|p| p.kind == kind && p.system == system)
                {
                    continue;
                }
                let archive = self.archive(kind, system, &name)?;
                if self.installed(archive)?.is_none() {
                    missing.push(self.lock.url(archive));
                }
            }
            if !missing.is_empty() {
                return Err(offline(&missing));
            }
        }
        let kit = self.kit()?;
        let pack = self.pack(target)?;
        if kit.llvm != pack.llvm {
            return Err(Error(format!(
                "the kit {} has LLVM {} and the pack {} has LLVM {}; they must be equal",
                kit.dir.display(),
                kit.llvm,
                pack.dir.display(),
                pack.llvm
            )));
        }
        Ok(Parts { kit, pack })
    }

    /// The pack of `target`. A pack of `RUNCIL_TOOLCHAIN` comes first; a
    /// pack of the lock that is missing is fetched.
    pub fn pack(&self, target: Target) -> Result<Part, Error> {
        self.part(Kind::Pack, target.rust(), &target.pack_archive())
    }

    /// The kit of this machine. A kit of `RUNCIL_TOOLCHAIN` comes first; a
    /// kit of the lock that is missing is fetched.
    pub fn kit(&self) -> Result<Part, Error> {
        self.kit_of(Target::host()?)
    }

    /// The kit of a machine of `target`, found and fetched like
    /// [`Toolchain::kit`]. A release holds the kits of other machines.
    pub fn kit_of(&self, target: Target) -> Result<Part, Error> {
        self.part(Kind::Kit, target.kit_host(), &target.kit_archive())
    }

    fn part(&self, kind: Kind, system: &str, name: &str) -> Result<Part, Error> {
        if let Some(part) = self
            .development()?
            .into_iter()
            .find(|p| p.kind == kind && p.system == system)
        {
            return Ok(part);
        }
        let archive = self.archive(kind, system, name)?;
        match self.installed(archive)? {
            Some(part) => Ok(part),
            None => self.fetch_one(archive),
        }
    }

    /// The archive of the lock for a part, or an error that says why there
    /// is none.
    fn archive(&self, kind: Kind, system: &str, name: &str) -> Result<&Archive, Error> {
        if self.lock.archives.is_empty() {
            let hint = if RELEASE {
                String::new()
            } else {
                format!(
                    ". Set {TOOLCHAIN_VAR} to directories with a pack for the target and a \
                     kit for this machine"
                )
            };
            return Err(Error(format!(
                "this runcil has no released toolchain: its toolchain.lock names no pack \
                 and no kit{hint}"
            )));
        }
        self.lock
            .by_name(name)
            .filter(|a| a.kind == kind)
            .ok_or_else(|| {
                Error(format!(
                    "toolchain.lock of this runcil names no {kind} for {system} ({name})"
                ))
            })
    }

    /// Every part of `RUNCIL_TOOLCHAIN`: the directories directly below
    /// each named directory that hold a `pack.json` or a `kit.json`. A pack
    /// of a variant is left out. It is for the conformance harness, and a
    /// program for a user is never built with it.
    pub fn development(&self) -> Result<Vec<Part>, Error> {
        let mut parts = Vec::new();
        for (kind, dir) in self.development_dirs()? {
            let part = Part::load(kind, &dir, None, Source::Development)?;
            if part.variant.is_none() {
                parts.push(part);
            }
        }
        Ok(parts)
    }

    /// The directories of the parts of `RUNCIL_TOOLCHAIN`, those of a
    /// variant too.
    fn development_dirs(&self) -> Result<Vec<(Kind, PathBuf)>, Error> {
        let mut parts = Vec::new();
        for dir in &self.development {
            let fail =
                |e: std::io::Error| Error(format!("{TOOLCHAIN_VAR}: {}: {e}", dir.display()));
            let mut children: Vec<PathBuf> = fs::read_dir(dir)
                .map_err(fail)?
                .map(|e| e.map(|e| e.path()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(fail)?;
            children.retain(|p| p.is_dir());
            children.sort();
            for child in children {
                for kind in [Kind::Pack, Kind::Kit] {
                    if child.join(kind.manifest()).is_file() {
                        parts.push((kind, child.clone()));
                    }
                }
            }
        }
        Ok(parts)
    }

    /// The unpacked part of an archive of the lock, next to the binary or
    /// in the cache.
    fn installed(&self, archive: &Archive) -> Result<Option<Part>, Error> {
        let places = [
            (self.release.as_deref(), Source::Release),
            (Some(self.cache.as_path()), Source::Cache),
        ];
        for (root, source) in places {
            let Some(root) = root else { continue };
            let dir = root.join(&archive.digest);
            if dir.is_dir() {
                if source == Source::Cache {
                    archive::read_only(&dir)?;
                }
                return match self.load(archive, &dir, source) {
                    Ok(part) => Ok(Some(part)),
                    Err(e) => Err(Error(format!(
                        "{e}. {}",
                        self.repair(&archive.digest, source)
                    ))),
                };
            }
        }
        Ok(None)
    }

    /// The unpacked part of an archive of the lock whose files have the
    /// digests of its manifest. A damaged part of the cache counts as
    /// missing, so that a new one replaces it. A damaged part next to the
    /// binary is an error: it is found first, so another one in the cache
    /// would not be used.
    fn intact(&self, archive: &Archive) -> Result<Option<Part>, Error> {
        let in_release = self.in_release(&archive.digest);
        match self.installed(archive) {
            Ok(Some(part)) => match part.verify().into_iter().next() {
                None => Ok(Some(part)),
                Some(problem) if part.source == Source::Release => Err(Error(format!(
                    "{problem}. {}",
                    self.repair(&part.digest, part.source)
                ))),
                Some(_) => Ok(None),
            },
            Err(_) if !in_release => Ok(None),
            other => other,
        }
    }

    /// Whether the full archive next to the binary has the part.
    fn in_release(&self, digest: &str) -> bool {
        let root = self.release.as_ref();
        root.is_some_and(|root| root.join(digest).is_dir())
    }

    /// The archive of a part of the cache that a build on this machine
    /// takes. A part next to the binary comes before one of the cache, and a
    /// kit for another machine only waits to be copied there.
    fn used(&self, digest: &str) -> Option<&Archive> {
        self.lock.by_digest(digest).filter(|archive| {
            let here = || Target::host().is_ok_and(|host| archive.target() == Some(host));
            !self.in_release(digest) && (archive.kind == Kind::Pack || here())
        })
    }

    /// A sentence that says how to repair a damaged part. The command that
    /// it names leaves no damaged part.
    fn repair(&self, digest: &str, source: Source) -> String {
        match (source, self.used(digest)) {
            (Source::Development, _) => format!("Build the part of {TOOLCHAIN_VAR} again"),
            (Source::Release, _) => {
                "Unpack the full archive of this runcil again to replace the part".to_owned()
            }
            (Source::Cache, None) => {
                "This runcil does not use the part; `runcil toolchain clean` removes it".to_owned()
            }
            (Source::Cache, Some(archive)) => {
                let target = archive.target().filter(|_| archive.kind == Kind::Pack);
                let libc = |t: Target| if t.is_glibc() { " --libc glibc" } else { "" };
                let option =
                    target.map_or_else(String::new, |t| format!(" --target {t}{}", libc(t)));
                format!("`runcil toolchain fetch{option}` replaces a damaged part")
            }
        }
    }

    /// Reads the part of `archive` in `dir` and checks that it is the part
    /// that the name of the archive says.
    fn load(&self, archive: &Archive, dir: &Path, source: Source) -> Result<Part, Error> {
        let part = Part::load(archive.kind, dir, Some(&archive.digest), source)?;
        let expected = archive.target().map(|t| match archive.kind {
            Kind::Pack => t.rust(),
            Kind::Kit => t.kit_host(),
        });
        if expected.is_some_and(|s| s != part.system) {
            return Err(Error(format!(
                "{}: the archive {} holds a {} for {}",
                dir.display(),
                archive.name,
                archive.kind,
                part.system
            )));
        }
        Ok(part)
    }

    /// Fetches the kit of this machine and the packs of `targets` from the
    /// address of the lock into the cache, unless they are there and
    /// intact. Parts of `RUNCIL_TOOLCHAIN` play no role. Offline, a missing
    /// or damaged part is an error that names the files to install by hand.
    pub fn fetch(&self, targets: &[Target]) -> Result<Vec<Part>, Error> {
        let host = Target::host()?;
        let mut wanted = vec![self.archive(Kind::Kit, host.kit_host(), &host.kit_archive())?];
        for t in targets {
            wanted.push(self.archive(Kind::Pack, t.rust(), &t.pack_archive())?);
        }
        let mut parts = Vec::new();
        let mut missing = Vec::new();
        for archive in wanted {
            match self.intact(archive)? {
                Some(part) => parts.push(part),
                None if self.offline => missing.push(self.lock.url(archive)),
                None => parts.push(self.fetch_one(archive)?),
            }
        }
        if !missing.is_empty() {
            return Err(offline(&missing));
        }
        Ok(parts)
    }

    /// Downloads one archive of the lock, checks it and unpacks it into the
    /// cache.
    fn fetch_one(&self, archive: &Archive) -> Result<Part, Error> {
        let url = self.lock.url(archive);
        if self.offline {
            return Err(offline(&[url]));
        }
        let work = self.work()?;
        let result = (|| {
            let file = work.join(&archive.name);
            let digest = self.network.download(&url, &file)?;
            if digest != archive.digest {
                return Err(Error(format!(
                    "the archive {url} has the digest {digest}, and toolchain.lock gives {}; \
                     it was not installed",
                    archive.digest
                )));
            }
            self.unpack(archive, &file, &work)
        })();
        let _ = archive::remove(&work);
        result
    }

    /// Checks an archive that was copied by hand against the lock and
    /// unpacks it into the cache, unless its part is there and intact.
    pub fn install(&self, file: &Path) -> Result<Part, Error> {
        let work = self.work()?;
        let result = self.install_copy(file, &work);
        let _ = archive::remove(&work);
        result
    }

    /// Copies `file` into `work` and installs the copy. The bytes that are
    /// checked against the lock are the bytes that are unpacked, even if
    /// another process changes `file` in the meantime.
    fn install_copy(&self, file: &Path, work: &Path) -> Result<Part, Error> {
        let copy = work.join("archive");
        let digest = archive::copy(file, &copy)?;
        let Some(archive) = self.lock.by_digest(&digest) else {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let detail = match self.lock.by_name(&name) {
                Some(a) => format!("toolchain.lock gives {} the digest {}", a.name, a.digest),
                None => "toolchain.lock of this runcil does not name it".to_owned(),
            };
            return Err(Error(format!(
                "{} has the digest {digest}; {detail}. It was not installed",
                file.display()
            )));
        };
        if let Some(part) = self.intact(archive)? {
            return Ok(part);
        }
        self.unpack(archive, &copy, work)
    }

    /// A new work directory in `tmp/` of the cache.
    fn work(&self) -> Result<PathBuf, Error> {
        // What another process left is no reason to stop this one.
        let tmp = self.cache.join("tmp");
        let _ = sweep_dir(&tmp);
        archive::new_dir(&tmp)
    }

    /// Removes parts from the cache and gives their directories: those that
    /// the lock does not name and the damaged ones that no build on this
    /// machine takes, or every one with `all`. Old work directories go too.
    pub fn clean(&self, all: bool) -> Result<Vec<PathBuf>, Error> {
        sweep_dir(&self.cache.join("tmp"))?;
        let mut removed = Vec::new();
        for dir in children(&self.cache)? {
            let Some(digest) = digest_of(&dir) else {
                continue;
            };
            let named = self.lock.by_digest(digest).is_some();
            let damaged = || self.judge(None, &dir, Source::Cache).repair.is_some();
            if all || !named || (self.used(digest).is_none() && damaged()) {
                archive::remove(&dir).map_err(|e| Error::io(&dir, &e))?;
                removed.push(dir);
            }
        }
        Ok(removed)
    }

    /// Unpacks a checked archive into `work` and renames the part to its
    /// place in the cache. A damaged part goes away first. An intact one,
    /// which another process has put there in the meantime, stays: a build
    /// may be using it.
    fn unpack(&self, archive: &Archive, file: &Path, work: &Path) -> Result<Part, Error> {
        let unpacked = work.join("part");
        archive::unpack(file, &unpacked)?;
        let place = self.cache.join(&archive.digest);
        self.load(archive, &unpacked, Source::Cache)?;
        if self.intact(archive)?.is_none() {
            archive::take_away(&place, &work.join("damaged"))?;
        }
        archive::publish(&unpacked, &place)?;
        self.load(archive, &place, Source::Cache)
    }

    /// What `runcil toolchain list` shows: the parts of `RUNCIL_TOOLCHAIN`,
    /// then every archive of the lock, present or missing.
    pub fn list(&self) -> Result<Vec<Entry>, Error> {
        let mut entries: Vec<Entry> = self
            .development()?
            .into_iter()
            .map(Entry::Present)
            .collect();
        for archive in &self.lock.archives {
            entries.push(match self.installed(archive)? {
                Some(part) => Entry::Present(part),
                None => Entry::Missing(archive.clone(), self.lock.url(archive)),
            });
        }
        Ok(entries)
    }

    /// Checks every unpacked part: those of `RUNCIL_TOOLCHAIN`, and every
    /// directory next to the binary and in the cache that is named by a
    /// digest. A part that cannot be read has a verdict too.
    pub fn verify(&self) -> Result<Vec<Verdict>, Error> {
        let mut verdicts = Vec::new();
        for (kind, dir) in self.development_dirs()? {
            // A pack of a variant is no part for a user.
            let part = Part::load(kind, &dir, None, Source::Development);
            if !part.is_ok_and(|part| part.variant.is_some()) {
                verdicts.push(self.judge(Some(kind), &dir, Source::Development));
            }
        }
        let places = [
            (self.release.as_deref(), Source::Release),
            (Some(self.cache.as_path()), Source::Cache),
        ];
        for (root, source) in places {
            let Some(root) = root else { continue };
            let dirs = children(root)?;
            let parts = dirs.iter().filter(|dir| digest_of(dir).is_some());
            verdicts.extend(parts.map(|dir| self.judge(None, dir, source)));
        }
        Ok(verdicts)
    }

    /// Checks the part in `dir`. Its archive says what it is, or its
    /// manifest if the lock does not name it.
    fn judge(&self, kind: Option<Kind>, dir: &Path, source: Source) -> Verdict {
        let digest = digest_of(dir).filter(|_| source != Source::Development);
        let archive = digest.and_then(|digest| self.lock.by_digest(digest));
        let kind = archive.map(|archive| archive.kind).or(kind);
        let kind = kind.unwrap_or(if dir.join(Kind::Kit.manifest()).is_file() {
            Kind::Kit
        } else {
            Kind::Pack
        });
        let part = match archive {
            Some(archive) => self.load(archive, dir, source),
            None => Part::load(kind, dir, digest, source),
        };
        let label = match (&part, archive) {
            (Ok(part), _) => part.label(),
            (Err(_), Some(archive)) => archive.label(),
            (Err(_), None) => "unknown".to_owned(),
        };
        let problems = part.map_or_else(|e| vec![e.0], |part| part.verify());
        Verdict {
            kind,
            label,
            dir: dir.to_path_buf(),
            repair: (!problems.is_empty()).then(|| self.repair(digest.unwrap_or_default(), source)),
            problems,
        }
    }

    /// Builds a lock from the archives `pack-*.tar.zst` and `kit-*.tar.zst`
    /// of a directory, with the address `file:<directory>`. This is what
    /// `cargo xtask lock --from <directory>` writes.
    pub fn lock_from_dir(dir: &Path) -> Result<Lock, Error> {
        let dir = fs::canonicalize(dir).map_err(|e| Error::io(dir, &e))?;
        // A name that is not UTF-8 is no archive name, but an entry that
        // cannot be read could be one.
        let mut names: Vec<String> = fs::read_dir(&dir)
            .map_err(|e| Error::io(&dir, &e))?
            .map(|e| e.map(|e| e.file_name().into_string().ok()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| Error::io(&dir, &e))?
            .into_iter()
            .flatten()
            .collect();
        names.sort();
        let address = format!("file:{}", dir.display());
        let mut lock = Lock::default();
        for kind in [Kind::Pack, Kind::Kit] {
            for name in names.iter().filter(|n| lock::is_archive_name(kind, n)) {
                lock.archives.push(Archive {
                    kind,
                    digest: archive::sha256_file(&dir.join(name))?,
                    name: name.clone(),
                });
            }
            if lock.archives.iter().any(|a| a.kind == kind) {
                match kind {
                    Kind::Pack => lock.packs = Some(address.clone()),
                    Kind::Kit => lock.kits = Some(address.clone()),
                }
            }
        }
        if lock.archives.is_empty() {
            return Err(Error(format!(
                "{} has no archive pack-*.tar.zst or kit-*.tar.zst",
                dir.display()
            )));
        }
        lock.check().map_err(Error)?;
        Ok(lock)
    }
}

/// Removes what downloads into the cache directory `cache` of `runcil` left
/// that were interrupted a day ago or earlier.
pub fn sweep(cache: &Path) -> Result<(), Error> {
    sweep_dir(&cache.join("toolchain/tmp"))
}

fn sweep_dir(tmp: &Path) -> Result<(), Error> {
    for dir in children(tmp)? {
        let age = fs::symlink_metadata(&dir)
            .and_then(|m| m.modified())
            .map(|t| t.elapsed().unwrap_or_default());
        if age.is_ok_and(|a| a > DAY) {
            archive::remove(&dir).map_err(|e| Error::io(&dir, &e))?;
        }
    }
    Ok(())
}

/// The paths in `dir`, sorted. A directory that is not there has none.
fn children(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let read = match fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(Error::io(dir, &e)),
    };
    let mut paths = read
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| Error::io(dir, &e))?;
    paths.sort();
    Ok(paths)
}

/// The digest that names the directory of an unpacked part.
fn digest_of(dir: &Path) -> Option<&str> {
    let name = dir.file_name()?.to_str()?;
    (lock::is_digest(name) && dir.is_dir()).then_some(name)
}

/// The error of a fetch that may not download.
fn offline(urls: &[String]) -> Error {
    let mut msg = String::from(
        "offline, and the cache does not have every part. Download these files and \
         install them with `runcil toolchain install <file>...`:",
    );
    for url in urls {
        msg.push_str("\n  ");
        msg.push_str(url);
    }
    Error(msg)
}
