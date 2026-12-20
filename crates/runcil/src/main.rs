//! The command `runcil`: checks, formats, lints, runs and builds Runcil
//! scenarios.
//!
//! The commands and the exit statuses follow `spec/tool.md` of
//! rnclang/rnclang. `build` follows design/architecture.md, section 4.
//! `run` exists and is not implemented yet.

mod build;
mod source;
mod toolchain;

use std::process::ExitCode;

const USAGE: &str = "usage: runcil <command> [arguments]

Commands:
  check path...         Check scenarios: each file, or every .rcl file below a
                        directory
  fmt path...           Rewrite files in their canonical text
  fmt --check path...   Print the files that are not in their canonical text
  fmt --diff path...    Print how each file differs from its canonical text
  fmt -                 Format standard input to standard output
  run scenario.rcl [arguments]
                        Build a scenario for this machine and run it
  build [options] scenario.rcl
                        Build a scenario into a program for this machine or
                        another target
  version               Print the versions of runcil and of the language
  toolchain list        Show the packs and kits that are present, and the
                        archives of toolchain.lock that are missing
  toolchain fetch [--target os/arch | --all] [--offline]
                        Fetch the kit of this machine and the pack of a
                        target, by default this machine, into the cache
  toolchain install <file>...
                        Check archives that were copied by hand against
                        toolchain.lock and unpack them into the cache
  toolchain verify      Check the files of every unpacked part against the
                        digests in its pack.json or kit.json
  help                  Print this text

`runcil <command> --help` prints the help of a command.

Variables: RUNCIL_CACHE names the cache directory. RUNCIL_TOOLCHAIN names
directories with unpacked packs and kits, separated by ':', which are used
first and are not verified. RUNCIL_OFFLINE=1 forbids downloads.
";

/// The exit statuses of `spec/tool.md`, section "Exit status".
pub mod status {
    /// The command did its work.
    pub const OK: u8 = 0;
    /// The command failed, or `fmt --check` found a file that would change.
    pub const FAILED: u8 = 1;
    /// The command line is not valid, or a file cannot be read.
    pub const USAGE: u8 = 2;
    /// A scenario has errors of syntax or of the check.
    pub const INVALID: u8 = 3;
}

/// The help of each command.
const HELP: [(&str, &str); 6] = [
    (
        "check",
        "usage: runcil check path...

Checks each file as the entry file of a scenario, with the profile of this
machine. A directory means every .rcl file below it. Diagnostics go to
standard error. The status is 0 without an error and 3 with one.
",
    ),
    (
        "fmt",
        "usage: runcil fmt path...
       runcil fmt --check path...
       runcil fmt --diff path...
       runcil fmt -

fmt rewrites every file that is not in its canonical text and prints its
path. --check changes nothing, prints the path of every file that would
change, and ends with 1 if there is one. --diff changes nothing and prints
the differences. - reads one source from standard input and writes its
canonical text to standard output. A file with a syntax error is not
changed, and the status is 3.
",
    ),
    (
        "run",
        "usage: runcil run [options] scenario.rcl [arguments of the scenario]

Not implemented yet.
",
    ),
    (
        "build",
        "usage: runcil build [-o file] [--target os/arch] [--emit kind]
                    [--link mode] [--offline] scenario.rcl

Checks the scenario with the profile of the target and builds a program.

  -o file            The output. Without it, the name of the scenario
                     without .rcl in the working directory, with .plan.json,
                     .ll or .bc for the kinds plan, llvm-ir and llvm-bc
  --target os/arch   linux/amd64, linux/arm64, darwin/arm64 or darwin/amd64.
                     Without it, this machine
  --emit kind        plan, llvm-ir, llvm-bc or bin, the default
  --link mode        merged, the default, or objects. RUNCIL_LINK sets
                     another default
  --offline          Never fetch a kit or a pack
  --lang native      Reserved for other target languages; native is its only
                     value
",
    ),
    (
        "version",
        "usage: runcil version

Prints the version of runcil, the language version, and the commit of the
specification that runcil was built with.
",
    ),
    (
        "toolchain",
        "usage: runcil toolchain list
       runcil toolchain fetch [--target os/arch | --all] [--offline]
       runcil toolchain install <file>...
       runcil toolchain verify
",
    ),
];

/// The language version that this `runcil` implements (`spec/tool.md`
/// belongs to language.md, language version 1).
const LANGUAGE: u32 = 1;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        [] => Err(Failure::Usage("no command".to_owned())),
        ["help" | "--help" | "-h"] => {
            print!("{USAGE}");
            Ok(status::OK)
        }
        ["--version"] => version(&[]),
        [command, rest @ ..] => match HELP.iter().find(|(name, _)| name == command) {
            Some((_, help)) if rest.first().is_some_and(|a| matches!(*a, "--help" | "-h")) => {
                print!("{help}");
                Ok(status::OK)
            }
            Some(_) => match *command {
                "check" => source::check(rest),
                "fmt" => source::fmt(rest),
                "run" => not_yet("run"),
                "build" => build::build(rest),
                "version" => version(rest),
                _ => toolchain::toolchain(rest).map(|()| status::OK),
            },
            None => Err(Failure::Usage(format!("unknown command {command:?}"))),
        },
    };
    let code = match result {
        Ok(code) => code,
        Err(Failure::Usage(msg)) => {
            eprintln!("runcil: {msg}\n\n{USAGE}");
            status::USAGE
        }
        Err(Failure::Input(msg)) => {
            eprintln!("runcil: {msg}");
            status::USAGE
        }
        Err(Failure::Error(msg)) => {
            eprintln!("runcil: {msg}");
            status::FAILED
        }
        Err(Failure::Reported) => status::FAILED,
    };
    ExitCode::from(code)
}

/// Why a command failed.
pub enum Failure {
    /// The command line is not valid.
    Usage(String),
    /// A path of the command line does not exist or cannot be read.
    Input(String),
    /// The command failed with a message.
    Error(String),
    /// The command failed and has printed why.
    Reported,
}

impl From<rcl_toolchain::Error> for Failure {
    fn from(e: rcl_toolchain::Error) -> Self {
        Failure::Error(e.0)
    }
}

/// `runcil version`.
fn version(args: &[&str]) -> Result<u8, Failure> {
    if let Some(arg) = args.first() {
        return Err(Failure::Usage(format!(
            "unknown argument {arg:?} of version"
        )));
    }
    println!("runcil {}", env!("CARGO_PKG_VERSION"));
    println!("language {LANGUAGE}");
    println!("specification {}", rcl_llvm::SPEC_COMMIT);
    if let Ok(lock) = rcl_toolchain::Lock::parse(rcl_toolchain::LOCK) {
        if let Some(runtime) = lock.runtime {
            println!("runtime {runtime}");
        }
        if let Some(rust) = lock.rust {
            println!("rust {rust}");
        }
    }
    Ok(status::OK)
}

/// A command that exists and is not implemented.
fn not_yet(command: &str) -> Result<u8, Failure> {
    eprintln!("runcil: runcil {command} is not implemented yet");
    Ok(status::USAGE)
}
