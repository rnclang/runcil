//! `runcil run` (design/architecture.md, section 3, of rnclang/rnclang):
//! check the scenario with the profile of this machine, build the program
//! into the build cache, and replace this process with it.

use std::fs::File;
use std::io::{IsTerminal, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use rcl_llvm::{LinkMode, Stop};
use rcl_toolchain::Target;

use crate::build::{Toolset, cache_dir, link_mode, llvm, open_cache, parse_link};
use crate::inventory;
use crate::print::message;
use crate::secrets::Sources;
use crate::source::{self, checked_plan, count_notes};
use crate::{Failure, status};

/// The options of a program that take a value (`spec/tool.md`, section
/// "Options of a program"). Before the path they mean the same as after
/// it, so `run` passes them on.
const VALUE_OPTIONS: [&str; 11] = [
    "--args-file",
    "--events",
    "--secret-env",
    "--secret-file",
    "--secret-fd",
    "--inventory",
    "--limit",
    "--reconnect-timeout",
    "--history",
    "--tags",
    "--skip-tags",
];

/// The options of a program that take no value.
const FLAG_OPTIONS: [&str; 6] = [
    "--verbose",
    "--dry-run",
    "--exit-code",
    "--run-handlers",
    "--no-history",
    "--list-tags",
];

/// Whether the option `name` of a program, without `--`, takes a value.
pub fn takes_value(name: &str) -> bool {
    let inventory = ["forks", "max-failures"];
    let mut known = VALUE_OPTIONS.iter().map(|option| &option[2..]);
    inventory.contains(&name) || known.any(|option| option == name)
}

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
    /// The options of a run over an inventory before the path.
    hosts: inventory::Options,
}

/// What the command line of `run` asks for.
enum Request<'a> {
    Run(Box<Options<'a>>),
    Help,
    Version,
}

/// `runcil run`. It returns only if the program did not start.
pub fn run(args: &[&str]) -> Result<u8, Failure> {
    let mut options = match options(args)? {
        Request::Run(options) => options,
        Request::Help => {
            return crate::print(crate::help("run"));
        }
        Request::Version => return crate::version(&[]),
    };
    let path = Path::new(options.path);
    // run builds for this machine and has no option for another target
    // (tool.md, section "The build target").
    let language = rcl_contract::Target::host().ok_or_else(|| {
        Failure::Usage(
            "this machine is no build target of the language, so run cannot build for it".into(),
        )
    })?;
    let target = Target::host()?;
    let hosts = &options.hosts;
    let inventory = [&options.program[..], options.scenario]
        .iter()
        .any(|args| inventory::has_option(args, "--inventory"));
    let given: Vec<&str> = [&options.program[..], options.scenario].concat();
    if inventory && rcl_project::is_ansible(path) {
        options.project.inventory = Some(hosts.given(&given)?);
    }
    let run = source::Run {
        login: inventory.then_some(&hosts.login),
        shows: only_shows(&options.program, options.scenario),
    };
    let Some(input) = checked_plan(path, &language, &options.project, Some(&run))? else {
        return Ok(status::INVALID);
    };
    let added = match &input.wrapper {
        Some(wrapper) => hosts.arguments(wrapper),
        None => {
            hosts.unused(inventory, &options.program)?;
            Vec::new()
        }
    };

    let show = !events_json(&options.program) && !events_json(options.scenario);
    if show {
        input.run_notes.iter().for_each(|note| message(note));
        count_notes(options.path, input.notes);
    }
    // The program gets the inventory that the tool read in the place of its
    // option.
    let file = input
        .inventory
        .as_deref()
        .map(inventory::file)
        .transpose()?;
    let number = file.as_ref().map(inventory::option);
    let mut args = given.clone();
    if let Some(option) = &number
        && let Some((place, _)) = inventory::find(&given)?
    {
        args.splice(place, [option.as_str()]);
    }
    args.splice(0..0, added.iter().map(String::as_str));
    Program {
        target,
        link: options.link,
        offline: options.offline,
        no_cache: options.no_cache,
        progress: show,
        file,
    }
    .execute(
        &format!("runcil run {}", options.path),
        &args,
        show.then_some(path),
        |pack| rcl_llvm::generate_with_resources(&input.checked.plan, pack, &input.store),
        |check| {
            Sources::obtain(
                &input.checked.plan,
                &input.manifest,
                &input.root,
                &args,
                check,
            )
        },
    )
}

/// Both commands build a host program. The generated module in the key
/// distinguishes a test suite from a run of the same scenario.
pub struct Program {
    /// Machine that runs the program.
    pub target: Target,
    /// How to link the scenario or suite with the runtime.
    pub link: LinkMode,
    /// Forbid downloads.
    pub offline: bool,
    /// Use a fresh work directory even for a known module.
    pub no_cache: bool,
    /// Show a download on a terminal.
    pub progress: bool,
    /// A file that the program gets open, under the same number.
    pub file: Option<File>,
}

impl Program {
    /// Generate, link if needed and replace the current process. `sources`
    /// gives the options for the secrets, right before the program starts. It
    /// gets a function that lets the program check its command line.
    pub fn execute(
        self,
        arg0: &str,
        args: &[&str],
        show: Option<&Path>,
        emit: impl FnOnce(&rcl_llvm::Pack) -> Result<String, rcl_llvm::Error>,
        sources: impl FnOnce(&dyn Fn() -> Result<(), Failure>) -> Result<Sources, Failure>,
    ) -> Result<u8, Failure> {
        let dir = cache_dir()?;
        let cache = open_cache(&dir)?;
        let toolchain = crate::toolchain::open(&dir, self.offline, self.progress)?;
        let set = Toolset::resolve(&toolchain, self.target)?;
        let ir = emit(&set.pack).map_err(llvm)?;
        let build = |work: &Path| progress(show, || set.build(&ir, self.link, Stop::Program, work));
        let key = set.key(&ir, self.link);
        let mut program = if self.no_cache {
            build(&cache.work()?)?
        } else {
            cache.program(&key, build)?.path
        };
        let secrets = sources(&|| {
            if self.no_cache {
                return check(&program, arg0, args, self.file.as_ref());
            }
            let (program, _held) = cache.hold(&key, build)?;
            check(&program, arg0, args, self.file.as_ref())
        })?;
        // A command that gives a secret can take minutes, and a removal of
        // the entry does not wait for it. So the lock comes after it.
        let _held;
        if !self.no_cache {
            (program, _held) = cache.hold(&key, build)?;
        }
        secrets
            .pass()
            .map_err(|e| Failure::Error(format!("the pipe of a secret: {e}")))?;
        crate::descriptors::restore();
        let mut command = Command::new(&program);
        command.arg0(arg0).args(&secrets.options).args(args);
        if let Some(file) = &self.file {
            crate::descriptors::inherit(&mut command, file);
        }
        Err(not_started(&program, &command.exec()))
    }
}

/// Lets the program check its command line and do nothing else
/// (design/architecture.md, section 3.3). The option is no option for users.
fn check(program: &Path, arg0: &str, args: &[&str], file: Option<&File>) -> Result<(), Failure> {
    let mut command = Command::new(program);
    if let Some(file) = file {
        crate::descriptors::inherit(&mut command, file);
    }
    let output = command
        .arg0(arg0)
        .arg("--runcil:check")
        .args(args)
        // The argument file can be /dev/stdin.
        .stdin(Stdio::inherit())
        .output()
        .map_err(|e| not_started(program, &e))?;
    let text = String::from_utf8_lossy(&output.stderr);
    let text = text.trim_end();
    match output.status.code() {
        Some(0) => Ok(()),
        Some(2) => Err(Failure::Refused(text.to_owned())),
        _ => Err(Failure::Error(format!(
            "{} did not check its command line: {}\n{text}",
            program.display(),
            output.status
        ))),
    }
}

fn not_started(program: &Path, error: &std::io::Error) -> Failure {
    Failure::Error(format!("{} did not start: {error}", program.display()))
}

/// Reads the command line of `run`: its own options, the options of the
/// program, the path, and the arguments of the scenario after it.
fn options<'a>(args: &'a [&'a str]) -> Result<Request<'a>, Failure> {
    let mut link = None;
    let mut offline = false;
    let mut no_cache = false;
    let mut project = rcl_project::Options {
        only_own_manifest: true,
        runs_here: true,
        ..Default::default()
    };
    let mut program = Vec::new();
    let mut hosts = inventory::Options::default();
    let mut rest = args.iter().enumerate();
    while let Some((i, arg)) = rest.next() {
        if !arg.starts_with('-') || *arg == "-" {
            hosts.validate(rcl_project::is_ansible(Path::new(arg)))?;
            return Ok(Request::Run(Box::new(Options {
                link: link_mode(link, LinkMode::Objects)?,
                offline,
                no_cache,
                project,
                path: arg,
                program,
                scenario: &args[i + 1..],
                hosts,
            })));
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
            "--forks" | "--max-failures" => {
                program.push(*arg);
                let value = value()?;
                hosts.count(name, value)?;
                if inline.is_none() {
                    program.push(value);
                }
            }
            n if hosts.take(n, inline, &mut value)? => {}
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

/// Whether the program only shows its options or its tags, so that a playbook
/// for other hosts does nothing on this machine. Every argument must say so: an
/// option can also be the value of the one before it.
fn only_shows(program: &[&str], scenario: &[&str]) -> bool {
    let mut args = program.iter().chain(scenario).peekable();
    args.peek().is_some() && args.all(|arg| matches!(*arg, "--help" | "-h" | "--list-tags"))
}

/// Whether an argument before a `--` lets the program only show its options or
/// its tags. An argument after an option of the scenario can be its value.
pub fn shows(args: &[&str]) -> bool {
    let args = args.iter().take_while(|a| **a != "--");
    let mut value = false;
    for arg in args {
        if !value && matches!(*arg, "--help" | "-h" | "--list-tags") {
            return true;
        }
        value =
            !value && arg.starts_with("--") && !arg.contains('=') && !FLAG_OPTIONS.contains(arg);
    }
    false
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

/// Show a delayed build message for a scenario on a terminal only.
fn progress<T>(show: Option<&Path>, build: impl FnOnce() -> T) -> T {
    let Some(path) = show.filter(|_| std::io::stderr().is_terminal()) else {
        return build();
    };
    let (done, wait) = mpsc::channel::<()>();
    let line = rcl_diag::one_line(&format!("Building {}", path.display()));
    let shown = std::thread::spawn(move || {
        if wait.recv_timeout(PROGRESS_DELAY) == Err(RecvTimeoutError::Timeout) {
            let _ = write!(std::io::stderr(), "{line}");
            let _ = wait.recv();
            let _ = write!(std::io::stderr(), "\r\x1b[2K");
        }
    });
    let result = build();
    drop(done);
    let _ = shown.join();
    result
}
