//! The command `runcil`: checks, documents, formats, lints, tests, runs and
//! builds Runcil scenarios, and converts Ansible playbooks.
//!
//! The commands and the exit statuses follow `spec/tool.md` of
//! rnclang/rnclang. `run` follows design/architecture.md, section 3,
//! `build` section 4, and `lint` section 9.

// The macros panic if the reader of the output has ended. See `print`.
#![deny(clippy::print_stdout, clippy::print_stderr)]

mod arguments;
mod build;
mod cache;
mod convert;
mod descriptors;
mod doc;
mod history;
mod inventory;
mod library;
mod licenses;
mod lint;
mod output;
mod pkg;
mod print;
mod prompt;
mod provenance;
mod remote;
mod run;
mod secrets;
mod sops;
mod source;
mod test;
mod toolchain;
mod vault;

use std::process::ExitCode;

const USAGE: &str = "usage: runcil <command> [arguments]

Commands:
  check [--target os/arch] [--os name] path...
                        Check scenarios: each file, or every .rcl file below a
                        directory
  fmt path...           Rewrite files in their canonical text
  fmt --check path...   Print the files that are not in their canonical text
  fmt --diff path...    Print how each file differs from its canonical text
  fmt -                 Format standard input to standard output
  lint [options] [path...]
                        Check scenarios and print the advice of the lint
                        rules (default .)
  doc [options] [path...]
                        Write a reference in Markdown, JSON or HTML
  test [options] [path...]
                        Run template tests in the given files or directories
                        (default .)
  run [options] scenario.rcl [arguments]
                        Build a scenario for this machine into the build
                        cache and run it
  run --remote host [options] scenario.rcl [arguments]
                        Run a scenario on another machine, where it goes on
                        if the connection is lost, and show its report here
  attach host [id]      Show a run that --remote started: the newest one, or
                        the one with the id
  cancel host id        Ask a run that --remote started to end
  build [options] scenario.rcl
                        Build a scenario into a program for this machine or
                        another target
  inventory args --inventory file --host name scenario.rcl
                        Print the arguments that an inventory gives one host
  pkg add|fetch|update|verify
                        Manage project packages and their pinned files
  convert path... -o dir
                        Convert Ansible playbooks into Runcil source
  history [--history dir] [--last | id]
                        List the records of runs, or show the newest one or
                        the one of a run
  cache dir             Print the cache directory
  cache trim            Remove old entries of the build cache now
  cache clean           Remove every entry of the build cache
  version               Print the versions of runcil and of the language
  licenses [--target os/arch | --self]
                        Print the license notices of the runtime in a program
                        for a target, by default this machine, or those of
                        runcil itself
  toolchain list        Show the packs and kits that are present, and the
                        archives of toolchain.lock that are missing
  toolchain fetch [--target os/arch [--libc name] | --all] [--offline]
                        Fetch the kit of this machine and the pack of a
                        target, by default this machine, into the cache
  toolchain install <file>...
                        Check archives that were copied by hand against
                        toolchain.lock and unpack them into the cache
  toolchain verify      Check the files of every unpacked part against the
                        digests in its pack.json or kit.json, and name the
                        way to repair a damaged part
  toolchain clean [--all]
                        Remove the parts from the cache that toolchain.lock
                        does not name, such as those of an older runcil, and
                        damaged ones that this machine does not use, or
                        every part
  help                  Print this text

`runcil <command> --help` prints the help of a command.

Variables: RUNCIL_CACHE names the cache directory. RUNCIL_CACHE_SIZE limits
the build cache, 1GiB by default. RUNCIL_TOOLCHAIN names directories with
unpacked packs and kits, separated by ':', which are used first and are not
verified. RUNCIL_OFFLINE=1 forbids downloads. RUNCIL_LINK sets the link mode
of run, test and build.
";

/// The exit statuses of `spec/tool.md`, section "Exit status".
pub mod status {
    /// The command did its work.
    pub const OK: u8 = 0;
    /// The command failed, or `fmt --check` found a file that would change.
    pub const FAILED: u8 = 1;
    /// The command line or the manifest is not valid, or a file cannot be
    /// read.
    pub const USAGE: u8 = 2;
    /// A scenario has errors of syntax or of the check.
    pub const INVALID: u8 = 3;
}

/// The help of each command.
const HELP: [(&str, &str); 17] = [
    (
        "pkg",
        "usage: runcil pkg add publisher/name --path ./directory
       runcil pkg add publisher/name --git repository --version range
       runcil pkg fetch
       runcil pkg update
       runcil pkg verify

Run in the project root. Add records a dependency in runcil.yaml and
fetches the packages it needs. Fetch restores the versions of runcil.lock.
Update selects the highest compatible release tags. Verify checks the
installed packages without contacting a repository. Only the package
commands that fetch from repositories need git.

  --project-root dir       Use this directory as the project root",
    ),
    (
        "check",
        "usage: runcil check [options] path...

Checks each file as the entry file of a scenario, for a build target and
with its profile. A step on a session is checked with the profile of that
session: an ssh session has linux unless its setting os names another. A
directory means every .rcl file below it, without the files that the target
excludes by @unit.build. Diagnostics go to standard error. The status is 0
without an error and 3 with one.

  --target os/arch         linux/amd64, linux/arm64, darwin/amd64 or
                           darwin/arm64. Without it, this machine
  --os name                Check the steps of each entry file as on a host
                           with the profile linux or darwin, as a run over
                           an inventory does
  --project-root dir       Limit file references to this directory
  --role-dir dir           Look for named Ansible roles here, relative to the project root (repeatable)
  --collection dir         Find the roles of the Ansible collection in this project directory (repeatable)
  --max-file-size size     Limit each file (default 256MiB)
  --max-project-size size  Limit the project (default 1GiB)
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
        "lint",
        "usage: runcil lint [options] [path...]

Checks each file as the entry file of a scenario, like check, and prints
the advice of the lint rules about it on standard error. A directory means
every .rcl file below it. The default is the current directory. If the
check fails, only the rules that need the syntax report advice.

The section lint of runcil.yaml at the root of the project gives a rule
the level off, advice (the default) or error, by its name. A rule at the
level error reports its advice as errors. @nolint(rule): \"reason\" before
an owner keeps a rule from reporting advice about it.

Exit with 0 without errors, 1 if a rule at the level error reported advice
or if --deny is given and there was advice, 2 for invalid options, an
unreadable file or an error of runcil.yaml, and 3 if the check failed.

  --deny                   Fail if there is advice
  --fix                    Apply safe fixes in the selected files or directories
                           (default: current directory) and check again.
                           Decimal file permissions through 511 become octal.
  --target os/arch         The build target that selects the source. Without
                           it, this machine
  --os name                Check the steps of each entry file as on a host
                           with the profile linux or darwin, as check does
  --project-root dir       Limit file references to this directory
  --role-dir dir           Look for named Ansible roles here, relative to the project root (repeatable)
  --collection dir         Find the roles of the Ansible collection in this project directory (repeatable)
  --max-file-size size     Limit each file (default 256MiB)
  --max-project-size size  Limit the project (default 1GiB)
",
    ),
    (
        "doc",
        "usage: runcil doc [options] [path...]

Check entries and local imports and write their public reference. A directory
selects the .rcl files below it. The default is the current directory. Use
one project root. No scenario, command or test runs.

  --format md|json|html    Markdown (default), version 1 JSON or offline HTML
  --show-defaults          Publish reviewed scalar literals on scenario parameters
  -o path                  Create a new file. The default or - is standard output
  --target os/arch         The build target that selects the source. Without
                           it, this machine
  --os name                Check the steps of each entry file as on a host
                           with the profile linux or darwin
  --project-root dir       Limit file references to this directory
  --role-dir dir           Look for named Ansible roles here, relative to the project root (repeatable)
  --collection dir         Find the roles of the Ansible collection in this project directory (repeatable)
  --max-file-size size     Limit each file (default 256MiB)
  --max-project-size size  Limit the project (default 1GiB)

Exit with 0 on success, 2 for invalid options, input or output errors,
and 3 for a source error.
",
    ),
    (
        "test",
        "usage: runcil test [options] [path...]

Check the selected files and their imports, then run each selected template
test once. A directory selects all .rcl files below it. The default is the
current directory. Tests of imports only run if selected. No scenario
arguments or steps are needed. Failures go to standard error.

Exit with 0 if all tests passed or none were found, 1 for a failure, 2 for
invalid arguments or an unreadable file, and 3 for a source error.

  --target os/arch         The build target that selects the source. Without
                           it, this machine. The tests run on this machine
  --os name                Check the steps of each entry file as on a host
                           with the profile linux or darwin
  --link mode              objects (default) or merged. RUNCIL_LINK sets
                           another default
  --no-cache               Build the test program in a new work directory
  --offline                Never fetch a kit or a pack
  --project-root dir       Limit file references to this directory
  --role-dir dir           Look for named Ansible roles here, relative to the project root (repeatable)
  --collection dir         Find the roles of the Ansible collection in this project directory (repeatable)
  --max-file-size size     Limit each file (default 256MiB)
  --max-project-size size  Limit the project (default 1GiB)
",
    ),
    (
        "run",
        "usage: runcil run [options] scenario.rcl [arguments of the scenario]
       runcil run [options] program [arguments of the program]

Checks the scenario for this machine as the build target, with its profile,
builds it into a program in the build cache, and replaces itself with the
program. The
program gets the arguments after the path, and its exit status is the
status of run. An unchanged scenario starts without a new build.

A program that runcil build wrote runs without a build. It gets its secrets
from the runcil.yaml of its directory or of the nearest one above, or of
the one that --project-root names.

  --link mode        objects, the default, or merged. RUNCIL_LINK sets
                     another default
  --no-cache         Build into a new work directory and run the program
                     from there
  --offline          Never fetch a kit or a pack

  --remote host      Run the program on this machine, which ssh reaches as
                     [user@]host. The run goes on there if the connection is
                     lost. runcil attach shows it again. With local, the run
                     is on this machine and outlives the terminal
  --remote-dir dir   The directory for programs and reports on that machine
                     (default ~/.local/state/runcil/remote)

  --project-root dir       Limit file references to this directory
  --role-dir dir           Look for named Ansible roles here, relative to the project root (repeatable)
  --collection dir         Find the roles of the Ansible collection in this project directory (repeatable)
  --max-file-size size     Limit each file (default 256MiB)
  --max-project-size size  Limit the project (default 1GiB)

  --allow-local-inventory  Run one play on this machine only if the
                           inventory selects one explicitly local host
  --sops-file path         Ask SOPS for all protected strings at run time
                           from the named encrypted YAML file

The options of a program can also stand before the path: --args-file,
--events, --progress, --verbose, --dry-run, --exit-code, --secret-env,
--secret-file, --secret-fd, --secrets-fd, --inventory, --limit,
--reconnect-timeout, --run-handlers, --run-label, --tags, --skip-tags,
--list-tags, --describe, --history, --no-history and --otlp.

A secret that no option gives comes from its entry under secrets in
runcil.yaml at the root of the project: env, file, command or vault. Then
RUNCIL_SECRET_name and a question on the terminal follow.

With --inventory, a scenario without a parameter of the type Inventory runs
on every selected host, after checking the host arguments. Before the
path, such a run takes:

  --forks n                How many hosts at the same time (default 5)
  --connect eager|lazy     Connect before any entry runs (eager) or at first
                           remote use (lazy). Overrides inventory.connect
  --max-failures n         After n failed hosts, start no further one and no
                           later play (default 1)
  --user name              The user to log in as
  --identity-file path     A file with a private key for the login
  --ask-password           Ask for the password of the login
  --verify known|new       Refuse a host with an unknown key, or trust it at
                           the first contact (default known)
  --os linux|darwin        The system of the hosts (default linux)
  --become                 Work through sudo
  --become-user name       The user of sudo (default root)
  --ask-become-password    Ask for the password of sudo
",
    ),
    (
        "attach",
        "usage: runcil attach [--remote-dir dir] host [id]

Shows a run that runcil run --remote started on the machine host, from its
beginning until it ends, and ends with its status. Without an id it takes the
run that started last. A run that has ended can be shown for 30 days. The host
local is this machine.

Ctrl+C ends attach and not the run.

  --remote-dir dir   The directory that run --remote-dir named
",
    ),
    (
        "cancel",
        "usage: runcil cancel [--remote-dir dir] host id

Asks a run that runcil run --remote started on the machine host to end, as
Ctrl+C does for a run in a terminal: the running step ends, and the cleanup of
the scenario runs. The command does not wait for that. runcil attach shows it.

  --remote-dir dir   The directory that run --remote-dir named
",
    ),
    (
        "build",
        "usage: runcil build [-o file] [--target os/arch] [--emit kind]
                    [--link mode] [--libc name] [--manifest file] [--offline]
                    scenario.rcl

Selects the source for the target, checks it with the profile of the target
and builds a program.

  -o file            The output. Without it, the name of the scenario
                     without .rcl in the working directory, with .plan.json,
                     .ll or .bc for the kinds plan, llvm-ir and llvm-bc, and
                     as libNAME.so or libNAME.dylib for a library
  --target os/arch   linux/amd64, linux/arm64, darwin/arm64 or darwin/amd64.
                     Without it, this machine
  --emit kind        plan, llvm-ir, llvm-bc, library or bin, the default.
                     A library is a shared library with the header NAME.h
                     next to it, for a program that runs the scenario itself
  --link mode        merged, the default, or objects. RUNCIL_LINK sets
                     another default
  --libc name        The C library of the program that loads a library for
                     Linux: glibc, the default, or musl
  --manifest file    Also write what the program is and what it was built
                     from, as JSON: digests of the program, of the pack and
                     of the files of the project. The same build gives the
                     same bytes, so a signature can cover it
  --offline          Never fetch a kit or a pack
  --no-cache         Do not use the build cache
  --lang native      Reserved for other target languages; native is its only
                     value

  --project-root dir       Limit file references to this directory
  --role-dir dir           Look for named Ansible roles here, relative to the project root (repeatable)
  --collection dir         Find the roles of the Ansible collection in this project directory (repeatable)
  --max-file-size size     Limit each file (default 256MiB)
  --max-project-size size  Limit the project (default 1GiB)

A program goes into the build cache too, so a second build of an unchanged
scenario for the same target and link mode links nothing.
",
    ),
    (
        "inventory",
        "usage: runcil inventory args --inventory file --host name [options]
                             scenario.rcl

Prints the arguments that a run over the inventory gives one host for the
scenario: the values in vars of the host and of its groups that name a
parameter, and the host itself for a parameter of the type Host. The output
is an argument file. A program that runs on the host takes it with
--args-file.

  --inventory file         The inventory. - reads it from standard input
  --host name              The name of a host of the inventory
  --format yaml|json       The form of the output (default yaml)
  --os name                The profile of the hosts, linux (default) or
                           darwin, as for a run over an inventory
  --offline                Never fetch a kit or a pack
  --no-cache               Do not use the build cache
  --project-root dir       Limit file references to this directory
  --role-dir dir           Look for named Ansible roles here, relative to the project root (repeatable)
  --collection dir         Find the roles of the Ansible collection in this project directory (repeatable)
  --max-file-size size     Limit each file (default 256MiB)
  --max-project-size size  Limit the project (default 1GiB)

A value that does not fit its parameter is an error, as in a run. A required
parameter without a value is reported on standard error: a run has to get it
in another way. Nothing connects to the host.

Exit with 0 on success, 1 for a value that does not fit, 2 for invalid
options, an error of the inventory or a host that it does not have, and 3 for
an error in the scenario.
",
    ),
    (
        "history",
        "usage: runcil history [--history dir] [--last | id]

Lists the records of runs, the oldest first: the id of each run, its start
time, the user, the machine, the entry file, the status and the number of
steps that changed something. With an id it shows the record of that run. A
run without an end in its record has the status running: it still goes on,
or its program was killed.

  --history dir      The directory of the records. Without it, the directory
                     where a run without --history writes: RUNCIL_HISTORY
                     unless it is off, else $XDG_STATE_HOME/runcil/history,
                     else /var/lib/runcil/history on Linux and
                     /var/db/runcil/history on macOS for root, and
                     ~/.local/state/runcil/history for every other user
  --last             Show the newest record

A file with another name than a record is passed over. The status is 0, or
2 if the command line is not valid, the directory cannot be read or no
record has the id.
",
    ),
    (
        "version",
        "usage: runcil version

Prints the version of runcil, the language version, and the commit of the
specification that runcil was built with. A runcil that names published
packs and kits also prints the tag of the runtime and the Rust release.
",
    ),
    (
        "licenses",
        "usage: runcil licenses [--target os/arch]
       runcil licenses --self

Prints the license files of the pack of a target, each after a line with its
name: the notices of the runtime, its crates, the Rust standard library and,
for Linux, musl. A program that runcil builds for the target holds parts of
them. The command fetches the pack if it is missing.

With --self, prints the license of runcil and those of the crates and
libraries in its own binary. Only a release has them.

  --target os/arch   linux/amd64, linux/arm64, darwin/arm64 or darwin/amd64.
                     Without it, this machine
",
    ),
    (
        "cache",
        "usage: runcil cache dir
       runcil cache trim
       runcil cache clean

dir prints the cache directory: RUNCIL_CACHE, else
$XDG_CACHE_HOME/runcil, else the cache directory of the system. The build
cache is build/ in it, and the packs and kits are in toolchain/.

trim removes work directories older than a day, entries not used for 30
days, and then the least recently used entries until the rest fit into
RUNCIL_CACHE_SIZE, 1GiB by default. It never removes an entry that was used
in the last hour. run, test and build trim at most once a day by themselves.

clean removes every entry of the build cache. The packs and kits stay;
runcil toolchain clean removes them.

Both remove what a download left that was interrupted a day ago or earlier.
",
    ),
    (
        "convert",
        "usage: runcil convert [--project-root dir] [--role-dir dir]... [--collection dir]... path... -o dir

Converts Ansible playbooks, roles, files of tasks and inventories into Runcil
source below dir, which it creates. A play becomes a scenario file: book.yml
gives book.rcl, or book-1.rcl, book-2.rcl and so on for several plays. A role
and a file of tasks become a module. The files that copy reads from
files/ are copied to dir/files. convert reads the input as data: it runs
nothing, connects to no machine and replaces no file.

With --project-root, all inputs must stay inside the project. Input and
output paths start at the working directory. Neither directory adds a
location to a playbook's search for roles.

Give --role-dir for each directory of named roles, relative to the project
root or absolute inside it. The root defaults to the first input's project.
After roles/ beside the playbook, convert tries these directories in order,
then the playbook directory. Only dependencies in meta also look beside
the calling role before the playbook directory. For include_role and
import_role, name that directory with --role-dir. Include --role-dir roles
to search the top-level roles/. Links and .. are invalid.
Runcil does not read ansible.cfg.

Give --collection for each directory of the project that holds a collection,
also for the project itself: --collection . finds roles/paint for the role
fresh.site.paint if galaxy.yml says namespace: fresh and name: site. A
playbook and a role of the collection also find its roles by a short name.
Runcil searches for no other collection and downloads none.

A task that it cannot convert becomes a step fail with the text of the task
as comments above it, and a line on standard error:

  book.yml:12: not converted: reason

Lines with note: say how something was converted, for example a variable
that became a parameter. docs/convert.md lists the modules and keywords
that are converted.

Exit with 0 if everything was converted, 1 if something was not, and 2 for
an error of the command line, an input that is not a playbook, a file of the
result that exists already, or a result that cannot be written. Nothing of
the result stays then.

  -o, --output dir  The directory of the result
",
    ),
    (
        "toolchain",
        "usage: runcil toolchain list
       runcil toolchain fetch [--target os/arch [--libc name] | --all]
                              [--offline]
       runcil toolchain install <file>...
       runcil toolchain verify
       runcil toolchain clean [--all]

fetch --libc glibc fetches the pack that build --emit library takes for a
Linux target. The pack without the option is for programs, and for libraries
with --libc musl.

fetch and install replace a part of the cache that is damaged. clean removes
the parts from the cache that toolchain.lock of this runcil does not name and
the damaged ones that this machine does not use, and with --all every one.
Another runcil that uses them fetches them again.
",
    ),
];

/// The language version that this `runcil` implements (`spec/tool.md`
/// belongs to language.md, language version 1).
const LANGUAGE: u32 = 1;

fn main() -> ExitCode {
    let args: Result<Vec<String>, _> = (1..)
        .zip(std::env::args_os().skip(1))
        .map(|(i, arg)| {
            arg.into_string()
                .map_err(|arg| format!("the argument {i} is not valid UTF-8: {}", arg.display()))
        })
        .collect();
    let (command, result) = match &args {
        Ok(args) => {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let command = args.first().copied().unwrap_or_default();
            (command, start(&args))
        }
        Err(e) => ("", Err(Failure::Input(e.clone()))),
    };
    ExitCode::from(result.unwrap_or_else(|failure| {
        let (text, code) = failure.report(command);
        print::message(&text);
        code
    }))
}

/// Runs the command that `args` name.
fn start(args: &[&str]) -> Result<u8, Failure> {
    match args {
        [] => Err(Failure::Usage("no command".to_owned())),
        ["help" | "--help" | "-h"] => print(USAGE),
        ["--version"] => version(&[]),
        [command, rest @ ..] => match HELP.iter().find(|(name, _)| name == command) {
            // The arguments of `run` can belong to the scenario.
            Some((name, help))
                if *name != "run" && rest.iter().any(|a| matches!(*a, "--help" | "-h")) =>
            {
                print(help)
            }
            Some(_) => match *command {
                "check" => source::check(rest),
                "fmt" => source::fmt(rest),
                "lint" => lint::lint(rest),
                "test" => test::test(rest),
                "doc" => doc::doc(rest),
                "run" => run::run(rest),
                "attach" => remote::attach(rest),
                "cancel" => remote::cancel(rest),
                "build" => build::build(rest),
                "history" => history::history(rest),
                "inventory" => arguments::inventory(rest),
                "convert" => convert::convert(rest),
                "pkg" => pkg::run(rest),
                "cache" => cache::cache(rest),
                "version" => version(rest),
                "licenses" => licenses::licenses(rest),
                _ => toolchain::toolchain(rest),
            },
            None => Err(Failure::Usage(format!("unknown command {command:?}"))),
        },
    }
}

/// Prints `text` as the whole work of a command.
fn print(text: &str) -> Result<u8, Failure> {
    print::print(text)?;
    Ok(status::OK)
}

/// Why a command failed.
pub enum Failure {
    /// The form of the command line is not valid, and the help of the
    /// command says how to write it.
    Usage(String),
    /// The input is not valid: a path that does not exist or cannot be read,
    /// or a value that the command cannot work with. Or the command cannot
    /// write its result (tool.md, section "Exit status").
    Input(String),
    /// The command failed with a message.
    Error(String),
    /// The project or the command line is not valid. The lines of the text
    /// name their places.
    Refused(String),
}

impl Failure {
    /// The message for standard error, and the exit status of `command`.
    pub fn report(self, command: &str) -> (String, u8) {
        match self {
            Failure::Usage(text) => {
                let known = HELP.iter().find(|(name, _)| *name == command);
                let command = known.map_or(String::new(), |(name, _)| format!(" {name}"));
                let hint = format!("Run runcil{command} --help for the usage.");
                (format!("runcil: {text}\n{hint}"), status::USAGE)
            }
            Failure::Input(text) => (format!("runcil: {text}"), status::USAGE),
            Failure::Error(text) => (format!("runcil: {text}"), status::FAILED),
            Failure::Refused(text) => (text, status::USAGE),
        }
    }
}

/// An error of standard output.
impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Failure::Input(e.to_string())
    }
}

impl From<rcl_toolchain::Error> for Failure {
    fn from(e: rcl_toolchain::Error) -> Self {
        Failure::Error(e.0)
    }
}

/// The help of `command`.
pub fn help(command: &str) -> &'static str {
    HELP.iter()
        .find(|(name, _)| *name == command)
        .map_or("", |(_, help)| help)
}

/// `runcil version`.
pub fn version(args: &[&str]) -> Result<u8, Failure> {
    if let Some(arg) = args.first() {
        return Err(Failure::Usage(format!(
            "unknown argument {arg:?} of version"
        )));
    }
    let mut text = format!(
        "runcil {}\nlanguage {LANGUAGE}\nspecification {}\n",
        rcl_project::VERSION,
        rcl_llvm::SPEC_COMMIT
    );
    if let Ok(lock) = rcl_toolchain::Lock::parse(rcl_toolchain::LOCK) {
        if let Some(runtime) = lock.runtime {
            text += &format!("runtime {runtime}\n");
        }
        if let Some(rust) = lock.rust {
            text += &format!("rust {rust}\n");
        }
    }
    print(&text)
}
