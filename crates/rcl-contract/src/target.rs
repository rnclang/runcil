//! The build target of a program (language.md, section 40.3): an operating
//! system and an architecture. The fields and their values are the table of
//! that section, so the checker reads them here and names no target itself.

use std::fmt;

/// The fields of a build target and their values, in the order of the
/// table of language.md, section 40.3.
pub const FIELDS: [(&str, &[&str]); 2] =
    [("os", &["linux", "darwin"]), ("arch", &["amd64", "arm64"])];

/// A build target: one value of each field of [`FIELDS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Target {
    os: &'static str,
    arch: &'static str,
}

impl Target {
    /// The target with the operating system `os` and the architecture
    /// `arch`, if section 40.3 lists both.
    pub fn new(os: &str, arch: &str) -> Option<Self> {
        Some(Self {
            os: value("os", os)?,
            arch: value("arch", arch)?,
        })
    }

    /// The target of `os/arch`, as in `--target=linux/arm64` (tool.md,
    /// section "The build target").
    pub fn parse(text: &str) -> Option<Self> {
        let (os, arch) = text.split_once('/')?;
        Self::new(os, arch)
    }

    /// The target of the machine that runs this code, if section 40.3
    /// lists it.
    pub fn host() -> Option<Self> {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            os => os,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "amd64",
            "aarch64" => "arm64",
            arch => arch,
        };
        Self::new(os, arch)
    }

    /// The operating system, such as `linux`.
    pub fn os(&self) -> &'static str {
        self.os
    }

    /// The architecture, such as `arm64`.
    pub fn arch(&self) -> &'static str {
        self.arch
    }

    /// The value of the field `name`, such as `os`.
    pub fn field(&self, name: &str) -> Option<&'static str> {
        match name {
            "os" => Some(self.os),
            "arch" => Some(self.arch),
            _ => None,
        }
    }

    /// The values of the field `name`, if a target has that field.
    pub fn values(name: &str) -> Option<&'static [&'static str]> {
        FIELDS.iter().find(|(f, _)| *f == name).map(|(_, v)| *v)
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.os, self.arch)
    }
}

fn value(field: &str, text: &str) -> Option<&'static str> {
    Target::values(field)?.iter().copied().find(|v| *v == text)
}
