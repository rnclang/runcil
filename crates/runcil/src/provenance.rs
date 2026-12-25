//! The manifest of a build (`--manifest` of `runcil build`): what the
//! program is and what it was built from, for a signature of a team. The
//! same build gives the same bytes, so it has no time, no path of the
//! machine, and nothing that depends on the machine that builds.

use std::collections::BTreeMap;

use rcl_llvm::LinkMode;
use rcl_plan::Plan;
use rcl_toolchain::{Source, Target};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::build::Toolset;

/// The version of the form.
const VERSION: u32 = 1;

#[derive(Serialize)]
struct Manifest<'a> {
    version: u32,
    program: Program,
    target: &'a str,
    link: &'a str,
    tool: String,
    language: u32,
    pack: &'a str,
    /// False if the kit or the pack comes from `RUNCIL_TOOLCHAIN`.
    verified: bool,
    entry: &'a str,
    /// The SHA-256 of each file of the project.
    files: BTreeMap<&'a str, &'a str>,
}

#[derive(Serialize)]
struct Program {
    sha256: String,
    size: usize,
}

/// The manifest of the `program` that `set` built from `plan`.
pub fn manifest(
    plan: &Plan,
    set: &Toolset,
    target: Target,
    link: LinkMode,
    program: &[u8],
) -> String {
    let parts = [&set.parts.kit, &set.parts.pack];
    let manifest = Manifest {
        version: VERSION,
        program: Program {
            sha256: crate::remote::hex(&Sha256::digest(program)),
            size: program.len(),
        },
        target: target.name(),
        link: link.as_str(),
        tool: format!("runcil {}", env!("CARGO_PKG_VERSION")),
        language: crate::LANGUAGE,
        pack: &set.parts.pack.digest,
        verified: parts.iter().all(|p| p.source != Source::Development),
        entry: plan.entry().unwrap_or_default(),
        files: plan
            .sources
            .iter()
            .map(|file| (file.path.as_str(), file.sha256.as_str()))
            .collect(),
    };
    let text = serde_json::to_string_pretty(&manifest).expect("text and numbers");
    text + "\n"
}
