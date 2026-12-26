//! From a module to a program: steps 2 to 5 of design/architecture.md,
//! section 4, of rnclang/rnclang. `runcil build`, `runcil run`, `runcil
//! test` and the conformance harness call [`build`] with the text that
//! [`generate`](crate::generate) writes.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Error, Pack};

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

/// A shared library that a build makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Library<'a> {
    /// The function that it exports.
    pub symbol: &'a str,
    /// The name of its file, under which a host on macOS finds it.
    pub file: &'a str,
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

/// Builds the module `ir`, which [`generate`](crate::generate) wrote for
/// `pack`, in the directory `work`: writes `scenario.ll`, runs `llvm-as`
/// into `scenario.bc` and, unless `stop` is [`Stop::Bitcode`], runs `lld`
/// with the arguments of `pack.json` for `mode` into `program`, without
/// debug sections and local symbols. Returns the path of the last file.
///
/// The tools run in `work` with relative names and an empty environment,
/// so the result depends on no path and no variable of the machine.
///
/// # Errors
///
/// A file that cannot be written, a pack without a directory or with an
/// unknown flavor, and a tool that fails, with what it printed.
pub fn build(
    ir: &str,
    pack: &Pack,
    tools: &Tools,
    mode: LinkMode,
    stop: Stop,
    work: &Path,
) -> Result<PathBuf, Error> {
    assemble(ir, tools, work)?;
    match stop {
        Stop::Bitcode => Ok(work.join(BITCODE)),
        Stop::Program => link(pack, tools, link_args(pack, mode)?, work),
    }
}

/// Builds the module `ir`, which [`generate_library`](crate::generate_library)
/// wrote for `pack`, into a shared library, as [`build`] builds a program.
///
/// # Errors
///
/// Those of [`build`], and a pack that links no library.
pub fn build_library(
    ir: &str,
    pack: &Pack,
    tools: &Tools,
    library: Library<'_>,
    work: &Path,
) -> Result<PathBuf, Error> {
    assemble(ir, tools, work)?;
    link(pack, tools, library_args(pack, library)?, work)
}

fn assemble(ir: &str, tools: &Tools, work: &Path) -> Result<(), Error> {
    let path = work.join(IR);
    std::fs::write(&path, ir).map_err(|e| Error(format!("{}: {e}", path.display())))?;
    run(&tools.llvm_as, &[IR, "-o", BITCODE], work)
}

fn link(pack: &Pack, tools: &Tools, args: Vec<String>, work: &Path) -> Result<PathBuf, Error> {
    let mut all = vec!["-flavor", &pack.link.flavor];
    all.extend(args.iter().map(String::as_str));
    run(&tools.lld, &all, work)?;
    Ok(work.join(PROGRAM))
}

/// The arguments of `lld` after the flavor: the options that leave out
/// debug sections and local symbols, then the arguments of `pack.json` for
/// `mode` with `{pack}`, `{input}` and `{output}` replaced.
///
/// The size limits of design/runtime.md, section 10, are for such
/// programs. A panic backtrace of one has no function names.
///
/// # Errors
///
/// A pack without a directory, or with a flavor that this crate does not
/// know.
pub fn link_args(pack: &Pack, mode: LinkMode) -> Result<Vec<String>, Error> {
    let template = match mode {
        LinkMode::Merged => &pack.link.merged,
        LinkMode::Objects => &pack.link.objects,
    };
    arguments(pack, template, "program", &[])
}

/// The arguments of `lld` for a shared library, as [`link_args`] gives those
/// for a program.
///
/// # Errors
///
/// Those of [`link_args`], and a pack that links no library.
pub fn library_args(pack: &Pack, library: Library<'_>) -> Result<Vec<String>, Error> {
    let names = [("symbol", library.symbol), ("name", library.file)];
    arguments(pack, &pack.link.library, "library", &names)
}

/// The arguments of `template`. `names` has the placeholders of its kind.
fn arguments(
    pack: &Pack,
    template: &[String],
    kind: &str,
    names: &[(&str, &str)],
) -> Result<Vec<String>, Error> {
    let dir = pack.dir.as_ref().ok_or_else(|| {
        Error(format!(
            "the pack {} has no directory, so a {kind} cannot be linked",
            pack.name
        ))
    })?;
    let strip: &[&str] = match pack.link.flavor.as_str() {
        "gnu" => &["--strip-all"],
        "darwin" => &["-S", "-x"],
        other => {
            return Err(Error(format!(
                "the pack {} links with the lld flavor {other:?}, which this runcil does not know",
                pack.name
            )));
        }
    };
    if template.is_empty() {
        return Err(Error(format!("the pack {} links no {kind}", pack.name)));
    }
    let dir = dir.display().to_string();
    let mut args: Vec<String> = strip.iter().map(|a| (*a).to_owned()).collect();
    let mut values = vec![("input", BITCODE), ("output", PROGRAM), ("pack", &dir)];
    values.extend(names);
    args.extend(template.iter().map(|arg| expand(arg, &values)));
    Ok(args)
}

/// Puts the values in the place of `{name}`. A value itself can contain the
/// text of a placeholder.
fn expand(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let found = values
            .iter()
            .find_map(|(name, value)| Some((value, after.strip_prefix(name)?.strip_prefix('}')?)));
        rest = match found {
            Some((value, after)) => {
                out.push_str(value);
                after
            }
            None => {
                out.push('{');
                after
            }
        };
    }
    out.push_str(rest);
    out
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
