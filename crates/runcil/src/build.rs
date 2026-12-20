//! `runcil build` (design/architecture.md, section 4, of rnclang/rnclang).

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rcl_llvm::{LinkMode, Stop, Tools};
use rcl_toolchain::{Target, Toolchain};

use crate::source::{checked_plan, unreadable};
use crate::{Failure, status, toolchain};

/// The variable that sets the link mode of every command that is not given
/// `--link`.
const LINK_VAR: &str = "RUNCIL_LINK";

/// What `build` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Emit {
    Plan,
    Ir,
    Bitcode,
    Bin,
}

impl Emit {
    fn parse(name: &str) -> Option<Emit> {
        match name {
            "plan" => Some(Emit::Plan),
            "llvm-ir" => Some(Emit::Ir),
            "llvm-bc" => Some(Emit::Bitcode),
            "bin" => Some(Emit::Bin),
            _ => None,
        }
    }

    /// The extension of the default output.
    fn extension(self) -> &'static str {
        match self {
            Emit::Plan => ".plan.json",
            Emit::Ir => ".ll",
            Emit::Bitcode => ".bc",
            Emit::Bin => "",
        }
    }
}

/// The options of `build`.
struct Options {
    output: Option<PathBuf>,
    target: Target,
    emit: Emit,
    link: LinkMode,
    offline: bool,
    path: PathBuf,
}

/// `runcil build`.
pub fn build(args: &[&str]) -> Result<u8, Failure> {
    let options = options(args)?;
    let os = options.target.name().split('/').next().unwrap_or_default();
    let Some(plan) = checked_plan(&options.path, os)? else {
        return Ok(status::INVALID);
    };
    let output = options.output.clone().unwrap_or_else(|| {
        let stem = options.path.file_stem().unwrap_or_default();
        let mut name = stem.to_os_string();
        name.push(options.emit.extension());
        PathBuf::from(name)
    });
    check_output(&options.path, &output)?;
    if options.emit == Emit::Plan {
        write(&output, plan.to_json().as_bytes(), false)?;
        return Ok(status::OK);
    }

    let cache = rcl_cache::dir().map_err(Failure::Error)?;
    let toolchain = Toolchain::from_env(&cache, options.offline)?;
    if options.emit == Emit::Ir {
        let part = toolchain.pack(options.target)?;
        toolchain::warn(std::iter::once(&part));
        let pack = rcl_llvm::Pack::load(&part.dir).map_err(llvm)?;
        let ir = rcl_llvm::generate(&plan, &pack).map_err(llvm)?;
        write(&output, ir.as_bytes(), false)?;
        return Ok(status::OK);
    }
    let parts = toolchain.resolve(options.target)?;
    toolchain::warn([&parts.kit, &parts.pack].into_iter());
    let pack = rcl_llvm::Pack::load(&parts.pack.dir).map_err(llvm)?;
    let program = |name: &str| {
        parts.kit.program(name).ok_or_else(|| {
            Failure::Error(format!(
                "the kit {} has no program {name}",
                parts.kit.dir.display()
            ))
        })
    };
    let tools = Tools {
        llvm_as: program("llvm-as")?,
        lld: program("lld")?,
    };
    let stop = if options.emit == Emit::Bitcode {
        Stop::Bitcode
    } else {
        Stop::Program
    };
    let work = Work::new()?;
    let built = rcl_llvm::build(&plan, &pack, &tools, options.link, stop, &work.0).map_err(llvm)?;
    let bytes = std::fs::read(&built).map_err(|e| unreadable(&built, &e))?;
    write(&output, &bytes, stop == Stop::Program)?;
    Ok(status::OK)
}

/// Reads the command line of `build`.
fn options(args: &[&str]) -> Result<Options, Failure> {
    let mut output = None;
    let mut target = None;
    let mut emit = Emit::Bin;
    let mut link = None;
    let mut offline = false;
    let mut paths = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (*arg, None),
        };
        let mut value = || {
            inline
                .or_else(|| rest.next().copied())
                .ok_or_else(|| Failure::Usage(format!("{name} needs a value")))
        };
        match name {
            "-o" => output = Some(PathBuf::from(value()?)),
            "--target" => target = Some(Target::parse(value()?).map_err(|e| Failure::Usage(e.0))?),
            "--emit" => {
                let v = value()?;
                emit = Emit::parse(v).ok_or_else(|| {
                    Failure::Usage(format!(
                        "--emit {v}: the kind is plan, llvm-ir, llvm-bc or bin"
                    ))
                })?;
            }
            "--link" => {
                let v = value()?;
                link = Some(LinkMode::parse(v).ok_or_else(|| {
                    Failure::Usage(format!("--link {v}: the mode is merged or objects"))
                })?);
            }
            "--lang" => {
                let v = value()?;
                if v != "native" {
                    return Err(Failure::Usage(format!(
                        "--lang {v}: the option is reserved for other target languages; \
                         native is its only value"
                    )));
                }
            }
            "--offline" if inline.is_none() => offline = true,
            a if a.starts_with('-') && a != "-" => {
                return Err(Failure::Usage(format!("unknown option {arg:?} of build")));
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    let path = match paths.as_slice() {
        [path] => path.clone(),
        [] => {
            return Err(Failure::Usage(
                "build needs the path of a scenario".to_owned(),
            ));
        }
        _ => return Err(Failure::Usage("build takes one scenario".to_owned())),
    };
    let link = match link {
        Some(link) => link,
        None => match std::env::var(LINK_VAR) {
            Ok(v) if !v.is_empty() => LinkMode::parse(&v).ok_or_else(|| {
                Failure::Usage(format!("{LINK_VAR}={v}: the mode is merged or objects"))
            })?,
            _ => LinkMode::Merged,
        },
    };
    Ok(Options {
        output,
        target: match target {
            Some(target) => target,
            None => Target::host()?,
        },
        emit,
        link,
        offline,
        path,
    })
}

/// Compare identities so that aliases and the default name of a source
/// without an extension cannot replace the source.
fn check_output(input: &Path, output: &Path) -> Result<(), Failure> {
    if output.file_name().is_none() {
        return Err(Failure::Usage(format!(
            "{}: the output is not a file",
            output.display()
        )));
    }
    let dest = match output.metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(unreadable(output, &e)),
    };
    let source = input.metadata().map_err(|e| unreadable(input, &e))?;
    if (source.dev(), source.ino()) == (dest.dev(), dest.ino()) {
        return Err(Failure::Usage(format!(
            "{}: input and output are the same file, choose another path with -o",
            output.display()
        )));
    }
    if !dest.is_file() {
        return Err(Failure::Usage(format!(
            "{}: the output is not a regular file",
            output.display()
        )));
    }
    Ok(())
}

/// Create a new sibling with the final mode and publish it in one rename.
/// On a failed create the existing sibling belongs to someone else.
fn write(path: &Path, bytes: &[u8], executable: bool) -> Result<(), Failure> {
    let failed = |e: std::io::Error| Failure::Error(format!("{}: {e}", path.display()));
    let temp = path.with_file_name(format!(".runcil-{}.tmp", unique_name()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(if executable { 0o755 } else { 0o666 })
        .open(&temp)
        .map_err(failed)?;
    let result = file.write_all(bytes);
    drop(file);
    result
        .and_then(|()| std::fs::rename(&temp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            failed(e)
        })
}

fn unique_name() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{}-{nanos}", std::process::id())
}

fn llvm(e: rcl_llvm::Error) -> Failure {
    Failure::Error(e.0)
}

/// A work directory of a build, removed at the end.
struct Work(PathBuf);

impl Work {
    fn new() -> Result<Work, Failure> {
        let dir = std::env::temp_dir().join(format!("runcil-build-{}", unique_name()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| Failure::Error(format!("{}: {e}", dir.display())))?;
        Ok(Work(dir))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
