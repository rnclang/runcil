//! `runcil run` (design/architecture.md, section 3, of rnclang/rnclang):
//! check the scenario with the profile of this machine, build the program
//! into the build cache, and replace this process with it.

use std::io::IsTerminal;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use rcl_llvm::LinkMode;
use rcl_toolchain::{Target, Toolchain};

use crate::build::{Toolset, link_mode, llvm, open_cache, parse_link};
use crate::source::checked_plan;
use crate::{Failure, status};

/// The options of a program that take a value (`spec/tool.md`, section
/// "Options of a program"). Before the path they mean the same as after
/// it, so `run` passes them on.
const VALUE_OPTIONS: [&str; 10] = [
    "--args-file",
    "--events",
    "--secret-env",
    "--secret-file",
    "--secret-fd",
    "--inventory",
    "--limit",
    "--forks",
    "--max-failures",
    "--history",
];

/// The options of a program that take no value.
const FLAG_OPTIONS: [&str; 5] = [
    "--verbose",
    "--dry-run",
    "--exit-code",
    "--run-handlers",
    "--no-history",
];

/// How long a build runs before `run` says so on a terminal.
const PROGRESS_DELAY: Duration = Duration::from_millis(500);

/// The command line of `run`.
struct Options<'a> {
    link: LinkMode,
    offline: bool,
    no_cache: bool,
    project: rcl_project::Options,
    /// The path of the scenario, as given.
    path: &'a str,
    /// The options of the program that stand before the path, as given.
    program: Vec<&'a str>,
    /// The arguments after the path.
    scenario: &'a [&'a str],
}

/// What the command line of `run` asks for.
enum Request<'a> {
    Run(Options<'a>),
    Help,
    Version,
}

/// `runcil run`. It returns only if the program did not start.
pub fn run(args: &[&str]) -> Result<u8, Failure> {
    let options = match options(args)? {
        Request::Run(options) => options,
        Request::Help => {
            print!("{}", crate::help("run"));
            return Ok(status::OK);
        }
        Request::Version => return crate::version(&[]),
    };
    let path = Path::new(options.path);
    let target = Target::host()?;
    let os = target.name().split('/').next().unwrap_or_default();
    let Some(input) = checked_plan(path, os, &options.project)? else {
        return Ok(status::INVALID);
    };

    let dir = rcl_cache::dir().map_err(Failure::Error)?;
    let cache = open_cache(&dir)?;
    let toolchain = Toolchain::from_env(&dir, options.offline)?;
    let set = Toolset::resolve(&toolchain, target)?;
    let ir = rcl_llvm::generate(&input.checked.plan, &set.pack).map_err(llvm)?;
    let show = !events_json(&options.program) && !events_json(options.scenario);
    let build = |work: &Path| progress(path, show, || set.link(&ir, options.link, work));

    let arg0 = format!("runcil run {}", options.path);
    let args: Vec<&str> = options
        .program
        .iter()
        .chain(options.scenario)
        .copied()
        .collect();
    let mut again = !options.no_cache;
    loop {
        let program = if options.no_cache {
            build(&cache.work()?)?
        } else {
            let key = set.key(&ir, options.link);
            cache.program(&key, |work| build(work))?.path
        };
        let error = Command::new(&program).arg0(&arg0).args(&args).exec();
        // A trim can remove an entry between the lookup and the start. The
        // program is then built once more.
        if error.kind() == std::io::ErrorKind::NotFound && again {
            again = false;
            continue;
        }
        return Err(Failure::Error(format!(
            "{} did not start: {error}",
            program.display()
        )));
    }
}

/// Reads the command line of `run`: its own options, the options of the
/// program, the path, and the arguments of the scenario after it.
fn options<'a>(args: &'a [&'a str]) -> Result<Request<'a>, Failure> {
    let mut link = None;
    let mut offline = false;
    let mut no_cache = false;
    let mut project = rcl_project::Options::default();
    let mut program = Vec::new();
    let mut rest = args.iter().enumerate();
    while let Some((i, arg)) = rest.next() {
        if !arg.starts_with('-') || *arg == "-" {
            return Ok(Request::Run(Options {
                link: link_mode(link, LinkMode::Objects)?,
                offline,
                no_cache,
                project,
                path: arg,
                program,
                scenario: &args[i + 1..],
            }));
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (*arg, None),
        };
        let mut value = || {
            inline
                .or_else(|| rest.next().map(|(_, v)| *v))
                .ok_or_else(|| Failure::Usage(format!("{name} needs a value")))
        };
        match name {
            "--help" | "-h" => return Ok(Request::Help),
            "--version" => return Ok(Request::Version),
            "--no-cache" if inline.is_none() => no_cache = true,
            "--offline" if inline.is_none() => offline = true,
            "--link" => link = Some(parse_link(value()?)?),
            key if crate::source::PROJECT_OPTIONS.contains(&key) => {
                crate::source::project_option(&mut project, key, value()?)?
            }
            n if FLAG_OPTIONS.contains(&n) && inline.is_none() => program.push(*arg),
            n if VALUE_OPTIONS.contains(&n) => {
                program.push(*arg);
                if inline.is_none() {
                    program.push(value()?);
                }
            }
            _ => return Err(Failure::Usage(format!("unknown option {arg:?} of run"))),
        }
    }
    Err(Failure::Usage(
        "run needs the path of a scenario".to_owned(),
    ))
}

/// Whether the arguments ask for events as JSON, before a `--`.
fn events_json(args: &[&str]) -> bool {
    let mut args = args.iter().take_while(|a| **a != "--");
    while let Some(arg) = args.next() {
        match *arg {
            "--events=json" => return true,
            "--events" if args.next() == Some(&"json") => return true,
            _ => {}
        }
    }
    false
}

/// Runs `build`. If it takes longer than half a second and `show` is set,
/// it shows `Building <path>` on standard error while it runs, on a
/// terminal only, and removes the line at the end.
fn progress<T>(path: &Path, show: bool, build: impl FnOnce() -> T) -> T {
    if !show || !std::io::stderr().is_terminal() {
        return build();
    }
    let (done, wait) = mpsc::channel::<()>();
    let line = format!("Building {}", path.display());
    let shown = std::thread::spawn(move || {
        if wait.recv_timeout(PROGRESS_DELAY) == Err(RecvTimeoutError::Timeout) {
            eprint!("{line}");
            let _ = wait.recv();
            eprint!("\r\x1b[2K");
        }
    });
    let result = build();
    drop(done);
    let _ = shown.join();
    result
}
