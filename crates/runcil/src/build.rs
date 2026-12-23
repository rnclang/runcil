//! `runcil build` (design/architecture.md, section 4, of rnclang/rnclang),
//! and what it shares with `runcil run`: the kit and the pack of a build,
//! the key of the build cache, and the link mode.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use rcl_cache::{Cache, Inputs, Key};
use rcl_llvm::{LinkMode, Pack, Stop, Tools};
use rcl_toolchain::{Parts, Target, Toolchain};

use crate::source::{checked_plan, unreadable};
use crate::{Failure, status, toolchain};

/// The variable that sets the link mode of every command that is not given
/// `--link`.
const LINK_VAR: &str = "RUNCIL_LINK";

/// User programs and template tests use the same runtime pack. The
/// scripted machine used for conformance has its own variant.
const VARIANT: &str = "normal";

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
    no_cache: bool,
    path: PathBuf,
    project: rcl_project::Options,
}

/// `runcil build`.
pub fn build(args: &[&str]) -> Result<u8, Failure> {
    let options = options(args)?;
    let target = rcl_contract::Target::parse(options.target.name()).ok_or_else(|| {
        Failure::Usage(format!(
            "{} is no build target of the language",
            options.target.name()
        ))
    })?;
    let Some(input) = checked_plan(&options.path, &target, &options.project, None)? else {
        return Ok(status::INVALID);
    };
    let output = options.output.clone().unwrap_or_else(|| {
        let stem = options.path.file_stem().unwrap_or_default();
        let mut name = stem.to_os_string();
        name.push(options.emit.extension());
        PathBuf::from(name)
    });
    check_output(&options.path, &output)?;
    let plan = input.checked.plan;
    for file in plan.files.iter().skip(1) {
        check_output(&input.root.join(file.as_ref()), &output)?;
    }
    for resource in &plan.resources {
        check_output(&input.root.join(&resource.path), &output)?;
    }
    if options.emit == Emit::Plan {
        write(&output, plan.to_json().as_bytes(), false)?;
        return Ok(status::OK);
    }

    let dir = rcl_cache::dir().map_err(Failure::Error)?;
    let toolchain = Toolchain::from_env(&dir, options.offline)?;
    if options.emit == Emit::Ir {
        let part = toolchain.pack(options.target)?;
        toolchain::warn(std::iter::once(&part));
        let pack = Pack::load(&part.dir).map_err(llvm)?;
        let ir = rcl_llvm::generate_with_resources(&plan, &pack, &input.store).map_err(llvm)?;
        write(&output, ir.as_bytes(), false)?;
        return Ok(status::OK);
    }
    // Only a program goes into the cache, and the cache is checked before
    // any of its programs is used.
    let cache = match options.emit {
        Emit::Bin if !options.no_cache => Some(open_cache(&dir)?),
        _ => None,
    };
    let set = Toolset::resolve(&toolchain, options.target)?;
    let ir = rcl_llvm::generate_with_resources(&plan, &set.pack, &input.store).map_err(llvm)?;
    let bytes = if let Some(cache) = cache {
        let key = set.key(&ir, options.link);
        let program = cache.program(&key, |work| set.link(&ir, options.link, work))?;
        std::fs::read(&program.path).map_err(|e| unreadable(&program.path, &e))?
    } else {
        let work = Work::new()?;
        let built = if options.emit == Emit::Bitcode {
            rcl_llvm::build(
                &ir,
                &set.pack,
                &set.tools,
                options.link,
                Stop::Bitcode,
                &work.0,
            )
            .map_err(llvm)?
        } else {
            set.link(&ir, options.link, &work.0)?
        };
        std::fs::read(&built).map_err(|e| unreadable(&built, &e))?
    };
    write(&output, &bytes, options.emit == Emit::Bin)?;
    Ok(status::OK)
}

/// Opens the build cache in the cache directory `dir`, with the size limit
/// of `RUNCIL_CACHE_SIZE`.
pub fn open_cache(dir: &Path) -> Result<Cache, Failure> {
    let limit = rcl_cache::size_limit().map_err(|e| Failure::Usage(e.0))?;
    Ok(Cache::open(dir, limit)?)
}

impl From<rcl_cache::Error> for Failure {
    fn from(e: rcl_cache::Error) -> Self {
        Failure::Error(e.0)
    }
}

/// The kit and the pack of a build, with the pack loaded for the generator
/// and the programs of the kit.
pub struct Toolset {
    /// The kit and the pack as the toolchain found them.
    pub parts: Parts,
    /// The pack.
    pub pack: Pack,
    /// `llvm-as` and `lld` of the kit.
    pub tools: Tools,
}

impl Toolset {
    /// The kit of this machine and the pack of `target`. Prints a warning
    /// for each that is not verified.
    pub fn resolve(toolchain: &Toolchain, target: Target) -> Result<Toolset, Failure> {
        let parts = toolchain.resolve(target)?;
        toolchain::warn([&parts.kit, &parts.pack].into_iter());
        let pack = Pack::load(&parts.pack.dir).map_err(llvm)?;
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
        Ok(Toolset { parts, pack, tools })
    }

    /// The key of the program of the module `ir` in the build cache.
    pub fn key(&self, ir: &str, link: LinkMode) -> Key {
        Key::new(&Inputs {
            ir: ir.as_bytes(),
            pack: &self.parts.pack.digest,
            kit: &self.parts.kit.digest,
            link: link.as_str(),
            variant: VARIANT,
        })
    }

    /// Builds the program of the module `ir` in the directory `work`.
    pub fn link(&self, ir: &str, link: LinkMode, work: &Path) -> Result<PathBuf, Failure> {
        rcl_llvm::build(ir, &self.pack, &self.tools, link, Stop::Program, work).map_err(|e| {
            Failure::Error(format!(
                "the build failed. This is a bug of runcil or a broken toolchain, not an \
                 error of the scenario:\n{e}"
            ))
        })
    }
}

/// The link mode: `option`, else the variable `RUNCIL_LINK`, else
/// `default`.
pub fn link_mode(option: Option<LinkMode>, default: LinkMode) -> Result<LinkMode, Failure> {
    if let Some(link) = option {
        return Ok(link);
    }
    match std::env::var(LINK_VAR) {
        Ok(v) if !v.is_empty() => LinkMode::parse(&v).ok_or_else(|| {
            Failure::Usage(format!("{LINK_VAR}={v}: the mode is merged or objects"))
        }),
        _ => Ok(default),
    }
}

/// Reads the value of `--link`.
pub fn parse_link(value: &str) -> Result<LinkMode, Failure> {
    LinkMode::parse(value)
        .ok_or_else(|| Failure::Usage(format!("--link {value}: the mode is merged or objects")))
}

/// Reads the command line of `build`.
fn options(args: &[&str]) -> Result<Options, Failure> {
    let mut output = None;
    let mut target = None;
    let mut emit = Emit::Bin;
    let mut link = None;
    let mut offline = false;
    let mut no_cache = false;
    let mut project = rcl_project::Options::default();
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
            "--link" => link = Some(parse_link(value()?)?),
            key if crate::source::PROJECT_OPTIONS.contains(&key) => {
                crate::source::project_option(&mut project, key, value()?)?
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
            "--no-cache" if inline.is_none() => no_cache = true,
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
    let link = link_mode(link, LinkMode::Merged)?;
    Ok(Options {
        output,
        target: match target {
            Some(target) => target,
            None => Target::host()?,
        },
        emit,
        link,
        offline,
        no_cache,
        project,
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

pub(crate) fn unique_name() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{}-{nanos}", std::process::id())
}

pub fn llvm(e: rcl_llvm::Error) -> Failure {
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
