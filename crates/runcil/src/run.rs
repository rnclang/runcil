//! `runcil run` (design/architecture.md, section 3, of rnclang/rnclang):
//! check the scenario with the profile of this machine, build the program
//! into the build cache, and replace this process with it.

use std::fs::File;
use std::io::{IsTerminal, Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use rcl_llvm::{LinkMode, Stop};
use rcl_toolchain::Target;

use crate::build::{Toolset, cache_dir, link_mode, llvm, open_cache, parse_link};
use crate::inventory;
use crate::print::message;
use crate::remote;
use crate::secrets::{Interface, Sources, events_json};
use crate::source::{self, checked_plan, count_notes};
use crate::{Failure, status};

/// The options of a program that take a value (`spec/tool.md`, section
/// "Options of a program"). Before the path they mean the same as after
/// it, so `run` passes them on.
const VALUE_OPTIONS: [&str; 15] = [
    "--args-file",
    "--events",
    "--progress",
    "--secret-env",
    "--secret-file",
    "--secret-fd",
    "--secrets-fd",
    "--inventory",
    "--limit",
    "--reconnect-timeout",
    "--run-handlers",
    "--run-label",
    "--history",
    "--tags",
    "--skip-tags",
];

/// The options of a program that take no value.
const FLAG_OPTIONS: [&str; 7] = [
    "--verbose",
    "--dry-run",
    "--exit-code",
    "--otlp",
    "--no-history",
    "--list-tags",
    "--describe",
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
    /// The encrypted YAML file named by the caller, never by the project.
    sops: Option<&'a Path>,
    /// The path of the scenario, as given.
    path: &'a str,
    /// The options of the program that stand before the path, as given.
    program: Vec<&'a str>,
    /// The arguments after the path.
    scenario: &'a [&'a str],
    /// The options of a run over an inventory before the path.
    hosts: inventory::Options,
    /// `--remote` with `--remote-dir`: the machine that runs the program.
    remote: Option<remote::Place>,
    /// The first option before the path that says how a scenario is checked
    /// or built.
    builds: Option<&'a str>,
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
    if options.sops.is_some() && (options.remote.is_some() || is_program(path)) {
        return Err(Failure::Usage(
            "--sops-file needs source on this machine".to_owned(),
        ));
    }
    let local = options.project.allow_local_inventory;
    if local {
        if options.remote.is_some() || !rcl_project::is_ansible(path) || is_program(path) {
            return Err(Failure::Usage(
                "--allow-local-inventory needs an Ansible playbook on this machine".to_owned(),
            ));
        }
        options.hosts.unused(false, &options.program)?;
        if inventory::find(&options.program)?.is_none() {
            return Err(Failure::Usage(
                "--allow-local-inventory needs --inventory before the playbook".to_owned(),
            ));
        }
        for args in [options.program.as_slice(), options.scenario] {
            for name in ["--args-file", "--limit", "--forks", "--max-failures"] {
                if inventory::has_option(args, name) {
                    return Err(Failure::Usage(format!(
                        "--allow-local-inventory does not take {name}"
                    )));
                }
            }
        }
        if inventory::has_option(options.scenario, "--inventory") {
            return Err(Failure::Usage("--inventory is given twice".to_owned()));
        }
    }
    if is_program(path) {
        return built(path, &options);
    }
    let hosts = &options.hosts;
    // run builds for the machine that runs the program, and has no option for
    // another target (tool.md, section "The build target").
    let target = match &options.remote {
        Some(place) => place.target()?,
        None => Target::host()?,
    };
    let language = rcl_contract::Target::parse(target.name()).ok_or_else(|| {
        Failure::Usage(format!(
            "{} is no build target of the language, so run cannot build for it",
            target.name()
        ))
    })?;
    let inventory = [&options.program[..], options.scenario]
        .iter()
        .any(|args| inventory::has_option(args, "--inventory"));
    let given: Vec<&str> = [&options.program[..], options.scenario].concat();
    if inventory && rcl_project::is_ansible(path) {
        options.project.inventory = Some(hosts.given(&given)?);
    }
    let run = source::Run {
        login: (inventory && !local).then_some(&hosts.login),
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

    let interface = Interface::of(&input.checked.plan);
    let show = !events_json(&interface, &given);
    if show {
        input.run_notes.iter().for_each(|note| message(note));
        count_notes(options.path, input.notes);
    }
    if let Some(place) = &options.remote {
        let mut args: Vec<&str> = added.iter().map(String::as_str).collect();
        args.extend(&given);
        let build = Program {
            target,
            link: options.link,
            offline: options.offline,
            no_cache: options.no_cache,
            progress: show,
            file: None,
        };
        let program = build.bytes(show.then_some(path), |pack| {
            rcl_llvm::generate_with_resources(&input.checked.plan, pack, &input.store)
        })?;
        let program = remote::Program {
            bytes: &program,
            args: remote::Args::new(&interface, &input.manifest, &args, input.inventory, show)?,
        };
        return place.run(&program, show, &|| {
            crate::secrets::gather(&interface, &input.manifest, &input.root, &args)
        });
    }
    // A single, explicitly local host gives only public arguments. Keep
    // the same file open through validation and execution. A remote run
    // still gets the inventory of the wrapper.
    let text = if local {
        Some(input.local_arguments.as_deref().ok_or_else(|| {
            Failure::Input("--allow-local-inventory needs one local host and one play".to_owned())
        })?)
    } else {
        input.inventory.as_deref()
    };
    let file = text.map(inventory::file).transpose()?;
    let number = file.as_ref().map(|file| {
        if local {
            format!("--args-file=/dev/fd/{}", file.as_raw_fd())
        } else {
            inventory::option(file)
        }
    });
    let mut args = given.clone();
    if let Some(option) = &number
        && let Some((place, _)) = inventory::find(&given)?
    {
        args.splice(place, [option.as_str()]);
    }
    args.splice(0..0, added.iter().map(String::as_str));
    let rewound = number.as_deref().filter(|_| local);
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
        |check| match options.sops {
            Some(path) => {
                Sources::from_sops(&interface, &input.manifest, path, &args, rewound, check)
            }
            None => Sources::obtain(
                &interface,
                &input.manifest,
                &input.root,
                &args,
                rewound,
                check,
            ),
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
    /// Generate, link if needed and give the program, for another machine.
    fn bytes(
        &self,
        show: Option<&Path>,
        emit: impl FnOnce(&rcl_llvm::Pack) -> Result<String, rcl_llvm::Error>,
    ) -> Result<Vec<u8>, Failure> {
        let dir = cache_dir()?;
        let cache = open_cache(&dir)?;
        let toolchain = crate::toolchain::open(&dir, self.offline, self.progress)?;
        let set = Toolset::resolve(&toolchain, self.target)?;
        let ir = emit(&set.pack).map_err(llvm)?;
        let build = |work: &Path| progress(show, || set.build(&ir, self.link, Stop::Program, work));
        let read = |path: &Path| std::fs::read(path).map_err(|e| source::unreadable(path, &e));
        if self.no_cache {
            return cache.scratch(|work| read(&build(work)?));
        }
        let (program, _held) = cache.hold(&set.key(&ir, self.link), build)?;
        read(&program)
    }

    /// Generate, link if needed, run the program to its end and give what it
    /// wrote.
    pub fn output(
        &self,
        arg0: &str,
        args: &[&str],
        emit: impl FnOnce(&rcl_llvm::Pack) -> Result<String, rcl_llvm::Error>,
    ) -> Result<std::process::Output, Failure> {
        let dir = cache_dir()?;
        let cache = open_cache(&dir)?;
        let toolchain = crate::toolchain::open(&dir, self.offline, self.progress)?;
        let set = Toolset::resolve(&toolchain, self.target)?;
        let ir = emit(&set.pack).map_err(llvm)?;
        let build = |work: &Path| set.build(&ir, self.link, Stop::Program, work);
        let start = |program: &Path| {
            crate::vault::scenario_command(program)
                .arg0(arg0)
                .args(args)
                .stdin(Stdio::inherit())
                .output()
                .map_err(|e| not_started(program, &e))
        };
        if self.no_cache {
            return cache.scratch(|work| start(&build(work)?));
        }
        let (program, _held) = cache.hold(&set.key(&ir, self.link), build)?;
        start(&program)
    }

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
            #[cfg(target_os = "macos")]
            {
                program = cache.launch(&program)?;
            }
        }
        Err(replace(&program, arg0, &secrets, args, self.file.as_ref()))
    }
}

/// Replaces this process with the program. It returns only if that failed.
fn replace(
    program: &Path,
    arg0: &str,
    secrets: &Sources,
    args: &[&str],
    file: Option<&File>,
) -> Failure {
    if let Err(e) = secrets.pass() {
        return Failure::Error(format!("the pipe of a secret: {e}"));
    }
    crate::descriptors::restore();
    let mut command = crate::vault::scenario_command(program);
    command.arg0(arg0).args(&secrets.options).args(args);
    if let Some(mut file) = file {
        if let Err(e) = file.rewind() {
            return Failure::Error(format!("the public input file: {e}"));
        }
        crate::descriptors::inherit(&mut command, file);
    }
    not_started(program, &command.exec())
}

/// Whether a file is a program of the system, by its first bytes: ELF, or
/// Mach-O for one processor or for several. No source starts with them.
fn is_program(path: &Path) -> bool {
    let mut start = [0; 4];
    let read = File::open(path).and_then(|mut file| {
        // A pipe would lose the bytes.
        match file.metadata()?.is_file() {
            true => file.read_exact(&mut start),
            false => Err(std::io::ErrorKind::InvalidInput.into()),
        }
    });
    let known = [*b"\x7fELF", *b"\xcf\xfa\xed\xfe", *b"\xca\xfe\xba\xbe"];
    read.is_ok() && known.contains(&start)
}

/// Runs a program that was built before, with the secrets of its manifest
/// (tool.md, section "A program that was built before").
fn built(path: &Path, options: &Options<'_>) -> Result<u8, Failure> {
    if let Some(name) = options.builds {
        return Err(Failure::Usage(format!(
            "{name} needs a scenario, and not a program that was built before"
        )));
    }
    if options.remote.as_ref().is_some_and(|place| !place.local()) {
        return Err(Failure::Usage(
            "--remote needs a scenario, and not a program that was built before: only \
             --remote=local takes one"
                .to_owned(),
        ));
    }
    options.hosts.without_scenario()?;
    // A name without a slash would be looked up in PATH.
    let program = std::path::absolute(path).map_err(|e| source::unreadable(path, &e))?;
    let output = crate::vault::scenario_command(&program)
        .arg("--describe")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| Failure::Input(format!("{} cannot be started: {e}", path.display())))?;
    let described = output.status.success().then_some(&output.stdout);
    let interface = described.and_then(|text| Interface::described(text));
    let interface = interface.ok_or_else(|| {
        Failure::Refused(format!(
            "runcil: {}: the program does not describe itself with --describe, so it is not from \
             runcil or from another version of it",
            path.display()
        ))
    })?;
    let (root, manifest) = rcl_project::manifest_of(&program, options.project.root.as_deref())
        .map_err(|e| source::not_loaded(path, e))?;
    let args = [&options.program[..], options.scenario].concat();
    if let Some(place) = &options.remote {
        // The machine says whether it can hold a run.
        place.target()?;
        let bytes = std::fs::read(&program).map_err(|e| source::unreadable(path, &e))?;
        let show = !events_json(&interface, &args);
        let program = remote::Program {
            bytes: &bytes,
            args: remote::Args::new(&interface, &manifest, &args, None, show)?,
        };
        return place.run(&program, show, &|| {
            crate::secrets::gather(&interface, &manifest, &root, &args)
        });
    }
    let arg0 = format!("runcil run {}", options.path);
    let secrets = Sources::obtain(&interface, &manifest, &root, &args, None, &|| {
        check(&program, &arg0, &args, None)
    })?;
    Err(replace(&program, &arg0, &secrets, &args, None))
}

/// Lets the program check its command line and do nothing else
/// (design/architecture.md, section 3.3). The option is no option for users.
fn check(program: &Path, arg0: &str, args: &[&str], file: Option<&File>) -> Result<(), Failure> {
    let mut command = crate::vault::scenario_command(program);
    if let Some(mut file) = file {
        file.rewind()
            .map_err(|e| Failure::Error(format!("the public input file: {e}")))?;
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
    let mut remote = None;
    let mut remote_dir = None;
    let mut sops = None;
    let mut builds = None;
    let mut rest = args.iter().enumerate();
    while let Some((i, arg)) = rest.next() {
        if !arg.starts_with('-') || *arg == "-" {
            hosts.validate(rcl_project::is_ansible(Path::new(arg)))?;
            // A program that goes over the network is better small.
            let mode = match remote {
                Some(host) if host != "local" => LinkMode::Merged,
                _ => LinkMode::Objects,
            };
            let remote = match (remote, remote_dir) {
                (Some(host), dir) => Some(remote::Place::new(host, dir)?),
                (None, None) => None,
                (None, Some(_)) => {
                    return Err(Failure::Usage("--remote-dir needs --remote".to_owned()));
                }
            };
            return Ok(Request::Run(Box::new(Options {
                link: link_mode(link, mode)?,
                offline,
                no_cache,
                project,
                sops,
                path: arg,
                program,
                scenario: &args[i + 1..],
                hosts,
                remote,
                builds,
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
        if let "--no-cache" | "--offline" | "--link" | "--max-file-size" | "--max-project-size" =
            name
        {
            builds.get_or_insert(name);
        }
        match name {
            "--help" | "-h" => return Ok(Request::Help),
            "--version" => return Ok(Request::Version),
            "--allow-local-inventory" if inline.is_none() => {
                if project.allow_local_inventory {
                    return Err(Failure::Usage(
                        "--allow-local-inventory is given twice".to_owned(),
                    ));
                }
                project.allow_local_inventory = true;
            }
            "--no-cache" if inline.is_none() => no_cache = true,
            "--offline" if inline.is_none() => offline = true,
            "--link" => link = Some(parse_link(value()?)?),
            "--remote" => remote = Some(value()?),
            "--remote-dir" => remote_dir = Some(value()?),
            "--sops-file" => {
                if sops.replace(Path::new(value()?)).is_some() {
                    return Err(Failure::Usage("--sops-file is given twice".to_owned()));
                }
            }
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

/// Whether an argument lets the program only show facts of itself.
fn shows_facts(arg: &str) -> bool {
    matches!(arg, "--help" | "-h" | "--list-tags" | "--describe")
}

/// Whether the program only shows its options or its tags, so that a playbook
/// for other hosts does nothing on this machine. Every argument must say so: an
/// option can also be the value of the one before it.
fn only_shows(program: &[&str], scenario: &[&str]) -> bool {
    let mut args = program.iter().chain(scenario).peekable();
    args.peek().is_some() && args.all(|arg| shows_facts(arg))
}

/// Whether an argument before a `--` lets the program only show its options or
/// its tags. An argument after an option of the scenario can be its value.
pub fn shows(args: &[&str]) -> bool {
    let args = args.iter().take_while(|a| **a != "--");
    let mut value = false;
    for arg in args {
        if !value && shows_facts(arg) {
            return true;
        }
        value =
            !value && arg.starts_with("--") && !arg.contains('=') && !FLAG_OPTIONS.contains(arg);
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
