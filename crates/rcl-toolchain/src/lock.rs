//! The file `toolchain.lock`: the archives of packs and kits that a `runcil`
//! accepts (design/architecture.md, section 7.4).
//!
//! The build script reads this module too, so it uses the standard library
//! only.

use std::fmt;

/// The comment line that starts the file.
pub const HEADER: &str = "# The packs and kits of this runcil. Written by `cargo xtask lock`.";

/// The content of `toolchain.lock`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lock {
    /// The tag of the runtime release that the packs come from.
    pub runtime: Option<String>,
    /// The address of the packs: `https://…`, `http://…` or `file:<dir>`.
    pub packs: Option<String>,
    /// The Rust release that the kits come from.
    pub rust: Option<String>,
    /// The address of the kits.
    pub kits: Option<String>,
    /// Every archive, packs first, each kind in the order of the file.
    pub archives: Vec<Archive>,
}

/// One archive that the lock names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    /// A pack or a kit.
    pub kind: Kind,
    /// The SHA-256 of the archive, in lowercase hex.
    pub digest: String,
    /// The file name, such as `pack-linux-amd64.tar.zst`.
    pub name: String,
}

/// The kind of a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// The prepared runtime of one target.
    Pack,
    /// `llvm-as` and `rust-lld` of one host.
    Kit,
}

impl Kind {
    /// `pack` or `kit`.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Pack => "pack",
            Kind::Kit => "kit",
        }
    }

    /// The manifest of an unpacked part: `pack.json` or `kit.json`.
    pub fn manifest(self) -> &'static str {
        match self {
            Kind::Pack => "pack.json",
            Kind::Kit => "kit.json",
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Lock {
    /// Reads the text of `toolchain.lock`.
    pub fn parse(text: &str) -> Result<Lock, String> {
        let mut lock = Lock::default();
        let mut packs = Vec::new();
        let mut kits = Vec::new();
        for (i, line) in text.lines().enumerate() {
            let at = |msg: String| format!("toolchain.lock:{}: {msg}", i + 1);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            // An address is the rest of the line, because the path of a
            // directory can hold spaces.
            let words: Vec<&str> = match line.split_once(' ') {
                Some((key @ ("packs" | "kits"), address)) => vec![key, address],
                _ => line.split(' ').collect(),
            };
            match words.as_slice() {
                [key @ ("runtime" | "packs" | "rust" | "kits"), value] => {
                    if value.is_empty() {
                        return Err(at(format!("{key} has an empty value")));
                    }
                    if matches!(*key, "packs" | "kits") && !is_address(value) {
                        return Err(at(format!(
                            "the address {value:?} does not start with https://, http:// or file:"
                        )));
                    }
                    let slot = match *key {
                        "runtime" => &mut lock.runtime,
                        "packs" => &mut lock.packs,
                        "rust" => &mut lock.rust,
                        _ => &mut lock.kits,
                    };
                    if slot.replace((*value).to_owned()).is_some() {
                        return Err(at(format!("{key} is given twice")));
                    }
                }
                [key @ ("pack" | "kit"), digest, name] => {
                    let kind = if *key == "pack" {
                        Kind::Pack
                    } else {
                        Kind::Kit
                    };
                    if !is_digest(digest) {
                        return Err(at(format!(
                            "{digest:?} is not a SHA-256 digest in lowercase hex"
                        )));
                    }
                    if !is_archive_name(kind, name) {
                        return Err(at(format!(
                            "{name:?} is not the name of a {kind} archive, {kind}-<name>.tar.zst"
                        )));
                    }
                    let archive = Archive {
                        kind,
                        digest: (*digest).to_owned(),
                        name: (*name).to_owned(),
                    };
                    let list = if kind == Kind::Pack {
                        &mut packs
                    } else {
                        &mut kits
                    };
                    list.push(archive);
                }
                _ => return Err(at(format!("cannot read the line {line:?}"))),
            }
        }
        lock.archives = packs.into_iter().chain(kits).collect();
        lock.check()?;
        Ok(lock)
    }

    /// Checks what a parsed or built lock must hold: an address for each
    /// kind that has an archive, and no name or digest twice.
    pub fn check(&self) -> Result<(), String> {
        for kind in [Kind::Pack, Kind::Kit] {
            if self.archives.iter().any(|a| a.kind == kind) && self.address(kind).is_none() {
                return Err(format!(
                    "toolchain.lock names a {kind} but not the address of the {kind}s"
                ));
            }
        }
        for (i, a) in self.archives.iter().enumerate() {
            for b in &self.archives[..i] {
                if a.name == b.name {
                    return Err(format!("toolchain.lock names {} twice", a.name));
                }
                if a.digest == b.digest {
                    return Err(format!(
                        "toolchain.lock gives {} and {} the same digest",
                        b.name, a.name
                    ));
                }
            }
        }
        Ok(())
    }

    /// The address of the archives of a kind.
    pub fn address(&self, kind: Kind) -> Option<&str> {
        match kind {
            Kind::Pack => self.packs.as_deref(),
            Kind::Kit => self.kits.as_deref(),
        }
    }

    /// The address of one archive: the address of its kind, `/`, its name.
    pub fn url(&self, archive: &Archive) -> String {
        let base = self.address(archive.kind).unwrap_or_default();
        format!("{}/{}", base.trim_end_matches('/'), archive.name)
    }

    /// The archive with a name.
    pub fn by_name(&self, name: &str) -> Option<&Archive> {
        self.archives.iter().find(|a| a.name == name)
    }

    /// The archive with a digest.
    pub fn by_digest(&self, digest: &str) -> Option<&Archive> {
        self.archives.iter().find(|a| a.digest == digest)
    }
}

impl fmt::Display for Lock {
    /// The text of the file, which [`Lock::parse`] reads back.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{HEADER}")?;
        let sections = [
            (Kind::Pack, "runtime", &self.runtime, "packs", &self.packs),
            (Kind::Kit, "rust", &self.rust, "kits", &self.kits),
        ];
        for (kind, version_key, version, address_key, address) in sections {
            if let Some(v) = version {
                writeln!(f, "{version_key} {v}")?;
            }
            if let Some(a) = address {
                writeln!(f, "{address_key} {a}")?;
            }
            for a in self.archives.iter().filter(|a| a.kind == kind) {
                writeln!(f, "{kind} {} {}", a.digest, a.name)?;
            }
        }
        Ok(())
    }
}

/// Whether `s` is an address that the lock may give.
fn is_address(s: &str) -> bool {
    s.starts_with("https://") || s.starts_with("http://") || s.starts_with("file:")
}

/// Whether `s` is a SHA-256 digest in lowercase hex.
pub fn is_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether `name` is `<kind>-<name>.tar.zst` with a plain name.
pub fn is_archive_name(kind: Kind, name: &str) -> bool {
    let Some(middle) = name
        .strip_prefix(kind.as_str())
        .and_then(|n| n.strip_prefix('-'))
        .and_then(|n| n.strip_suffix(".tar.zst"))
    else {
        return false;
    };
    !middle.is_empty()
        && middle
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
