//! `runcil build` (design/architecture.md, section 4, of rnclang/rnclang).

use std::path::{Path, PathBuf};

use rcl_llvm::{LinkMode, Stop, Tools};
use rcl_toolchain::{Target, Toolchain};

use crate::source::{profile_of, read, report, unreadable};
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
    let (name, bytes) = read(&options.path)?;
    let os = options.target.name().split('/').next().unwrap_or_default();
    let profile = profile_of(os)?;
    let parsed = rcl_syntax::parse(&name, &bytes);
    let plan = match rcl_check::check(&parsed, &rcl_contract::spec(), &profile) {
        Ok(plan) => plan,
        Err(diags) => {
            report(&diags, &parsed.source);
            return Ok(status::INVALID);
        }
    };
    let output = options.output.clone().unwrap_or_else(|| {
        let stem = options.path.file_stem().unwrap_or_default();
        let mut name = stem.to_os_string();
        name.push(options.emit.extension());
        PathBuf::from(name)
    });
    if options.emit == Emit::Plan {
        write(&output, plan.to_json().as_bytes())?;
        return Ok(status::OK);
    }

    let cache = rcl_cache::dir().map_err(Failure::Error)?;
    let toolchain = Toolchain::from_env(&cache, options.offline)?;
    if options.emit == Emit::Ir {
        let part = toolchain.pack(options.target)?;
        toolchain::warn(std::iter::once(&part));
        let pack = rcl_llvm::Pack::load(&part.dir).map_err(llvm)?;
        let ir = rcl_llvm::generate(&plan, &pack).map_err(llvm)?;
        write(&output, ir.as_bytes())?;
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
    write(&output, &bytes)?;
    if stop == Stop::Program {
        executable(&output)?;
    }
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

/// Writes `bytes` to `path` through a file next to it, which is renamed into
/// place, so that a program that runs is not changed under it.
fn write(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let failed = |e: std::io::Error| Failure::Error(format!("{}: {e}", path.display()));
    let file = path
        .file_name()
        .ok_or_else(|| Failure::Usage(format!("{}: the output is not a file", path.display())))?;
    let mut temp = file.to_os_string();
    temp.push(format!(".{}.tmp", std::process::id()));
    let temp = path.with_file_name(temp);
    std::fs::write(&temp, bytes).map_err(failed)?;
    std::fs::rename(&temp, path).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        failed(e)
    })
}

/// Gives the program the permissions of an executable.
fn executable(path: &Path) -> Result<(), Failure> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| Failure::Error(format!("{}: {e}", path.display())))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn llvm(e: rcl_llvm::Error) -> Failure {
    Failure::Error(e.0)
}

/// A work directory of a build, removed at the end.
struct Work(PathBuf);

impl Work {
    fn new() -> Result<Work, Failure> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("runcil-build-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir)
            .map_err(|e| Failure::Error(format!("{}: {e}", dir.display())))?;
        Ok(Work(dir))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
