//! From a plan to a program: steps 2 to 5 of design/architecture.md,
//! section 4, of rnclang/rnclang. `runcil build`, `runcil run`, `runcil
//! test` and the conformance harness call [`build`].

use std::path::{Path, PathBuf};
use std::process::Command;

use rcl_plan::Plan;

use crate::{Error, Pack, generate};

/// The programs of a kit that a build runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tools {
    /// `llvm-as`.
    pub llvm_as: PathBuf,
    /// `rust-lld`, which takes the flavor as `-flavor`.
    pub lld: PathBuf,
}

/// The link mode (design/architecture.md, section 4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    /// The bitcode of the scenario and `rt.bc` of the pack, optimized as
    /// one module.
    Merged,
    /// The bitcode of the scenario and `rt.a`, the runtime as native
    /// objects.
    Objects,
}

impl LinkMode {
    /// The mode with the name `name`: `merged` or `objects`.
    pub fn parse(name: &str) -> Option<LinkMode> {
        match name {
            "merged" => Some(LinkMode::Merged),
            "objects" => Some(LinkMode::Objects),
            _ => None,
        }
    }

    /// The name of the mode.
    pub fn as_str(self) -> &'static str {
        match self {
            LinkMode::Merged => "merged",
            LinkMode::Objects => "objects",
        }
    }
}

/// Where a build stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// After `llvm-as`, with `scenario.bc`.
    Bitcode,
    /// After `lld`, with the program.
    Program,
}

/// The names of the files that [`build`] writes into its work directory.
pub const IR: &str = "scenario.ll";
/// See [`IR`].
pub const BITCODE: &str = "scenario.bc";
/// See [`IR`].
pub const PROGRAM: &str = "program";

/// Builds `plan` for the target of `pack` in the directory `work`: writes
/// `scenario.ll`, runs `llvm-as` into `scenario.bc` and, unless `stop` is
/// [`Stop::Bitcode`], runs `lld` with the arguments of `pack.json` for
/// `mode` into `program`, without debug sections. Returns the path of the
/// last file.
///
/// The tools run in `work` with relative names and an empty environment,
/// so the result depends on no path and no variable of the machine.
///
/// # Errors
///
/// A name of the plan that the pack does not know, a file that cannot be
/// written, a pack without a directory or with an unknown flavor, and a
/// tool that fails, with what it printed.
pub fn build(
    plan: &Plan,
    pack: &Pack,
    tools: &Tools,
    mode: LinkMode,
    stop: Stop,
    work: &Path,
) -> Result<PathBuf, Error> {
    let ir = generate(plan, pack)?;
    let path = work.join(IR);
    std::fs::write(&path, ir).map_err(|e| Error(format!("{}: {e}", path.display())))?;
    run(&tools.llvm_as, &[IR, "-o", BITCODE], work)?;
    if stop == Stop::Bitcode {
        return Ok(work.join(BITCODE));
    }
    let args = link_args(pack, mode)?;
    let mut all = vec!["-flavor".to_owned(), pack.link.flavor.clone()];
    all.extend(args);
    let all: Vec<&str> = all.iter().map(String::as_str).collect();
    run(&tools.lld, &all, work)?;
    Ok(work.join(PROGRAM))
}

/// The arguments of `lld` after the flavor: the option that leaves out
/// debug sections, then the arguments of `pack.json` for `mode` with
/// `{pack}`, `{input}` and `{output}` replaced.
///
/// # Errors
///
/// A pack without a directory, or with a flavor that this crate does not
/// know.
pub fn link_args(pack: &Pack, mode: LinkMode) -> Result<Vec<String>, Error> {
    let dir = pack.dir.as_ref().ok_or_else(|| {
        Error(format!(
            "the pack {} has no directory, so a program cannot be linked",
            pack.name
        ))
    })?;
    let strip = match pack.link.flavor.as_str() {
        "gnu" => "--strip-debug",
        "darwin" => "-S",
        other => {
            return Err(Error(format!(
                "the pack {} links with the lld flavor {other:?}, which this runcil does not know",
                pack.name
            )));
        }
    };
    let dir = dir.display().to_string();
    let template = match mode {
        LinkMode::Merged => &pack.link.merged,
        LinkMode::Objects => &pack.link.objects,
    };
    let mut args = vec![strip.to_owned()];
    args.extend(template.iter().map(|a| {
        // The directory itself can contain the text of a placeholder.
        a.replace("{input}", BITCODE)
            .replace("{output}", PROGRAM)
            .replace("{pack}", &dir)
    }));
    Ok(args)
}

/// Runs `program` with `args` in `dir`, with an empty environment.
fn run(program: &Path, args: &[&str], dir: &Path) -> Result<(), Error> {
    let name = program.file_name().map_or_else(
        || program.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let path =
        std::path::absolute(program).map_err(|e| Error(format!("{}: {e}", program.display())))?;
    let out = Command::new(path)
        .args(args)
        .current_dir(dir)
        .env_clear()
        .output()
        .map_err(|e| Error(format!("{name} ({}) did not start: {e}", program.display())))?;
    if out.status.success() {
        return Ok(());
    }
    let mut text = String::from_utf8_lossy(&out.stderr).trim_end().to_owned();
    if text.is_empty() {
        text = String::from_utf8_lossy(&out.stdout).trim_end().to_owned();
    }
    Err(Error(format!("{name} failed ({}):\n{text}", out.status)))
}
