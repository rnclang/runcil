//! `runcil build` (design/architecture.md, section 4, of rnclang/rnclang),
//! and what it shares with `runcil run`: the kit and the pack of a build,
//! the key of the build cache, and the link mode.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rcl_cache::{Cache, Inputs, Key};
use rcl_llvm::{Library, LinkMode, Pack, Stop, Tools};
use rcl_toolchain::{Parts, Target, Toolchain};

use crate::library::Named;
use crate::provenance::manifest;
use crate::source::{checked_plan, count_notes, unreadable};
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
    Library,
}

impl Emit {
    fn parse(name: &str) -> Option<Emit> {
        match name {
            "plan" => Some(Emit::Plan),
            "llvm-ir" => Some(Emit::Ir),
            "llvm-bc" => Some(Emit::Bitcode),
            "bin" => Some(Emit::Bin),
            "library" => Some(Emit::Library),
            _ => None,
        }
    }

    /// What stands before and behind the name of the scenario in the default
    /// output.
    fn around(self, target: Target) -> (&'static str, &'static str) {
        match self {
            Emit::Plan => ("", ".plan.json"),
            Emit::Ir => ("", ".ll"),
            Emit::Bitcode => ("", ".bc"),
            Emit::Bin => ("", ""),
            Emit::Library if target.glibc().is_some() => ("lib", ".so"),
            Emit::Library => ("lib", ".dylib"),
        }
    }
}

/// The options of `build`.
struct Options {
    output: Option<PathBuf>,
    manifest: Option<PathBuf>,
    target: Target,
    emit: Emit,
    link: LinkMode,
    /// The target with the pack for the C library of the host.
    pack: Target,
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
    // The name of a role can have a dot in it.
    let stem = match options.path.is_dir() {
        true => options.path.file_name(),
        false => options.path.file_stem(),
    };
    let output = match (&options.output, stem) {
        (Some(output), _) => output.clone(),
        (None, Some(stem)) => {
            let (before, after) = options.emit.around(options.target);
            let mut name = std::ffi::OsString::from(before);
            name.push(stem);
            name.push(after);
            PathBuf::from(name)
        }
        // A role can be the working directory.
        (None, None) => {
            let path = options.path.display();
            return Err(Failure::Usage(format!(
                "build {path} needs -o: the path gives the program no name"
            )));
        }
    };
    let library = match options.emit {
        Emit::Library => Some(Named::of(&output)?),
        _ => None,
    };
    let header = library.as_ref().map(|library| library.header(&output));
    count_notes(&options.path.to_string_lossy(), input.notes);
    for output in [Some(&output), options.manifest.as_ref(), header.as_ref()] {
        let Some(output) = output else { continue };
        check_output(&options.path, output)?;
        for file in &input.files {
            check_output(&input.root.join(file), output)?;
        }
        for name in [rcl_project::MANIFEST, rcl_project::LOCK] {
            check_reserved(&input.root, name, output)?;
        }
    }
    if let Some(manifest) = &options.manifest {
        check_apart(&output, manifest, MANIFEST)?;
    }
    if let Some(header) = &header {
        check_apart(&output, header, HEADER)?;
        Named::check_header(header)?;
    }
    let plan = input.checked.plan;
    if options.emit == Emit::Plan {
        write(&output, plan.to_json().as_bytes(), false)?;
        return Ok(status::OK);
    }

    let dir = cache_dir()?;
    let toolchain = toolchain::open(&dir, options.offline, true)?;
    if options.emit == Emit::Ir {
        let part = toolchain.pack(options.target)?;
        toolchain::warn(std::iter::once(&part));
        let pack = Pack::load(&part.dir).map_err(llvm)?;
        let ir = rcl_llvm::generate_with_resources(&plan, &pack, &input.store).map_err(llvm)?;
        write(&output, ir.as_bytes(), false)?;
        return Ok(status::OK);
    }
    // The cache is checked before any of its programs is used.
    let cache = open_cache(&dir)?;
    let stop = match options.emit {
        Emit::Bitcode => Stop::Bitcode,
        _ => Stop::Program,
    };
    let set = Toolset::resolve(&toolchain, options.pack)?;
    if let (Some(library), Some(header)) = (&library, &header) {
        let symbol = library.symbol();
        let ir = rcl_llvm::generate_library(&plan, &set.pack, &input.store, &symbol);
        let ir = ir.map_err(llvm)?;
        let library = Library {
            symbol: &symbol,
            file: &library.file,
        };
        let bytes = cache.scratch(|work| {
            let path = set.library(&ir, library, work)?;
            std::fs::read(&path).map_err(|e| unreadable(&path, &e))
        })?;
        write(&output, &bytes, true)?;
        check_apart(&output, header, HEADER)?;
        write(header, crate::library::text(&symbol).as_bytes(), false)?;
        return Ok(status::OK);
    }
    if options.manifest.is_some() {
        set.verify()?;
    }
    let ir = rcl_llvm::generate_with_resources(&plan, &set.pack, &input.store).map_err(llvm)?;
    let read = |path: &Path| std::fs::read(path).map_err(|e| unreadable(path, &e));
    // Only a program goes into the cache. A manifest vouches for the parts of
    // this build, and the cache does not know which files a program came from.
    let known = options.emit == Emit::Bin && !options.no_cache && options.manifest.is_none();
    let bytes = if known {
        let key = set.key(&ir, options.link);
        let (program, _held) = cache.hold(&key, |work| set.build(&ir, options.link, stop, work))?;
        read(&program)?
    } else {
        cache.scratch(|work| read(&set.build(&ir, options.link, stop, work)?))?
    };
    write(&output, &bytes, options.emit == Emit::Bin)?;
    if let Some(path) = &options.manifest {
        // Two names can be one file on a disk that ignores the case.
        check_apart(&output, path, MANIFEST)?;
        let text = manifest(&plan, &set, options.target, options.link, &bytes);
        write(path, text.as_bytes(), false)?;
    }
    Ok(status::OK)
}

/// The cache directory. A command that takes a program or a part of the
/// toolchain from it refuses one that another user can write.
pub fn cache_dir() -> Result<PathBuf, Failure> {
    let dir = rcl_cache::dir().map_err(Failure::Error)?;
    rcl_cache::check(&dir)?;
    Ok(dir)
}

/// Opens the build cache in the cache directory `dir`, with the size limit
/// of `RUNCIL_CACHE_SIZE`.
pub fn open_cache(dir: &Path) -> Result<Cache, Failure> {
    let limit = rcl_cache::size_limit().map_err(|e| Failure::Input(e.0))?;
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

    /// Compares the files of both parts with their digests. A build does not:
    /// a part of the cache was checked when it was unpacked.
    fn verify(&self) -> Result<(), Failure> {
        let parts = [&self.parts.kit, &self.parts.pack];
        let problems: Vec<String> = parts.iter().flat_map(|part| part.verify()).collect();
        if problems.is_empty() {
            return Ok(());
        }
        Err(Failure::Error(format!(
            "the toolchain is damaged, so the build has no manifest:\n  {}\n\
             Run runcil toolchain verify.",
            problems.join("\n  ")
        )))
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

    /// Builds the module `ir` in the directory `work` up to `stop`.
    pub fn build(
        &self,
        ir: &str,
        link: LinkMode,
        stop: Stop,
        work: &Path,
    ) -> Result<PathBuf, Failure> {
        rcl_llvm::build(ir, &self.pack, &self.tools, link, stop, work).map_err(failed)
    }

    /// Builds the module `ir` of a library in the directory `work`.
    fn library(&self, ir: &str, library: Library<'_>, work: &Path) -> Result<PathBuf, Failure> {
        rcl_llvm::build_library(ir, &self.pack, &self.tools, library, work).map_err(failed)
    }
}

/// The scenario is right when a build starts. What the tool says, such as a
/// full disk, comes first, because it is the reason more often than a bug.
fn failed(e: rcl_llvm::Error) -> Failure {
    Failure::Error(format!(
        "the build failed: {e}\n\
         The scenario is not the reason. If the lines above do not name one, this is a bug of \
         runcil or a broken toolchain."
    ))
}

/// The link mode: `option`, else the variable `RUNCIL_LINK`, else
/// `default`.
pub fn link_mode(option: Option<LinkMode>, default: LinkMode) -> Result<LinkMode, Failure> {
    if let Some(link) = option {
        return Ok(link);
    }
    match std::env::var(LINK_VAR) {
        Ok(v) if !v.is_empty() => LinkMode::parse(&v).ok_or_else(|| {
            Failure::Input(format!("{LINK_VAR}={v}: the mode is merged or objects"))
        }),
        _ => Ok(default),
    }
}

/// Reads the value of `--link`.
pub fn parse_link(value: &str) -> Result<LinkMode, Failure> {
    LinkMode::parse(value)
        .ok_or_else(|| Failure::Usage(format!("--link {value}: the mode is merged or objects")))
}

/// A C library of Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Libc {
    Glibc,
    Musl,
}

/// Reads the value of `--libc`.
pub fn parse_libc(value: &str) -> Result<Libc, Failure> {
    match value {
        "glibc" => Ok(Libc::Glibc),
        "musl" => Ok(Libc::Musl),
        _ => Err(Failure::Usage(format!(
            "--libc {value}: the C library is glibc or musl"
        ))),
    }
}

/// `target` with the pack for hosts with the C library `libc`.
pub fn with_libc(target: Target, libc: Libc) -> Result<Target, Failure> {
    match (target.glibc(), libc) {
        (Some(glibc), Libc::Glibc) => Ok(glibc),
        (Some(_), Libc::Musl) => Ok(target),
        (None, _) => Err(Failure::Usage(format!(
            "--libc is for Linux, and the target is {target}"
        ))),
    }
}

/// Reads the command line of `build`.
fn options(args: &[&str]) -> Result<Options, Failure> {
    let mut output = None;
    let mut manifest = None;
    let mut target = None;
    let mut emit = Emit::Bin;
    let mut link = None;
    let mut libc = None;
    let mut offline = false;
    let mut no_cache = false;
    let mut project = rcl_project::Options {
        only_own_manifest: true,
        ..Default::default()
    };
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
            "--manifest" => manifest = Some(PathBuf::from(value()?)),
            "--target" => target = Some(Target::parse(value()?).map_err(|e| Failure::Usage(e.0))?),
            "--emit" => {
                let v = value()?;
                emit = Emit::parse(v).ok_or_else(|| {
                    Failure::Usage(format!(
                        "--emit {v}: the kind is plan, llvm-ir, llvm-bc, bin or library"
                    ))
                })?;
            }
            "--link" => link = Some(parse_link(value()?)?),
            "--libc" => libc = Some(parse_libc(value()?)?),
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
    if manifest.is_some() && emit != Emit::Bin {
        return Err(Failure::Usage(
            "--manifest describes a program, so it needs --emit bin".to_owned(),
        ));
    }
    let target = match target {
        Some(target) => target,
        None => Target::host()?,
    };
    let pack = match (emit, libc) {
        (Emit::Library, _) if link.is_some() => {
            return Err(Failure::Usage(
                "--link is for a program: a library has one link mode".to_owned(),
            ));
        }
        (Emit::Library, Some(libc)) => with_libc(target, libc)?,
        // Most hosts for Linux have glibc.
        (Emit::Library, None) => target.glibc().unwrap_or(target),
        (_, Some(_)) => {
            return Err(Failure::Usage(
                "--libc names the C library of the host of a library, so it needs --emit library"
                    .to_owned(),
            ));
        }
        (_, None) => target,
    };
    let link = match emit {
        Emit::Library => LinkMode::Merged,
        _ => link_mode(link, LinkMode::Merged)?,
    };
    Ok(Options {
        output,
        manifest,
        target,
        pack,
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
        return Err(Failure::Input(format!(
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
        return Err(Failure::Input(format!(
            "{}: input and output are the same file, choose another path with -o",
            output.display()
        )));
    }
    if !dest.is_file() {
        return Err(Failure::Input(format!(
            "{}: the output is not a regular file",
            output.display()
        )));
    }
    Ok(())
}

/// The file `name` in the root of a project is an input of every build. If it
/// is not there, an output in its place would be one for the next build.
fn check_reserved(root: &Path, name: &str, output: &Path) -> Result<(), Failure> {
    let file = root.join(name);
    if file.exists() {
        return check_output(&file, output);
    }
    // Some disks ignore the case of a name.
    let is_name = |n: &std::ffi::OsStr| n.eq_ignore_ascii_case(name);
    if output.file_name().is_some_and(is_name) && same(parent(output), root) {
        return Err(Failure::Input(format!(
            "{}: {name} is a file of the project, choose another path with -o",
            output.display()
        )));
    }
    Ok(())
}

/// The two files that a build writes, for [`check_apart`].
const MANIFEST: &str = "the program and its manifest";
/// See [`MANIFEST`].
const HEADER: &str = "the library and its header";

/// The two files that a build writes are not one. `what` names them.
fn check_apart(output: &Path, second: &Path, what: &str) -> Result<(), Failure> {
    let one = output.file_name() == second.file_name() && same(parent(output), parent(second));
    if one || same(output, second) {
        return Err(Failure::Input(format!(
            "{}: {what} are the same file, choose another path",
            second.display()
        )));
    }
    Ok(())
}

/// The directory of the file `path`.
fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// Whether both paths are there and name one file.
fn same(a: &Path, b: &Path) -> bool {
    a.canonicalize()
        .is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

/// Writes the output `path`.
fn write(path: &Path, bytes: &[u8], executable: bool) -> Result<(), Failure> {
    crate::output::replace(path, bytes, executable)
        .map_err(|e| Failure::Input(format!("{}: {e}", path.display())))
}

pub fn llvm(e: rcl_llvm::Error) -> Failure {
    Failure::Error(e.0)
}
