//! The sources of secrets in `runcil.yaml` as options of the program
//! (secrets.md of rnclang/rnclang, section 8).
//!
//! A program reads no manifest. So `run` gives it `--secret-env`,
//! `--secret-file` or `--secret-fd` for each secret of the entry scenario
//! that the manifest names and no option of the command line gives. The
//! value of a command and of Vault goes through a pipe, so no argument, no
//! variable and no file holds it.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, PipeReader, Read, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::{Command, Stdio};

use rcl_plan::{Plan, Scenario, Type, Variable};
use rcl_project::{Manifest, SecretSource, VaultField};

use crate::Failure;
use crate::vault::Vault;

/// The largest output of a command and the largest field of Vault. The pipe has to take it at once, because
/// the program that reads it does not run yet. A new pipe takes this much on
/// macOS and Linux, unless the system is short of memory for pipes. Then
/// [`held`] fails.
const LARGEST: usize = 16 << 10;

/// The variable that gives a secret without another source.
const VARIABLE: &str = "RUNCIL_SECRET_";

/// What `run` adds to the command line of a program.
#[derive(Default)]
pub struct Sources {
    /// The options.
    pub options: Vec<OsString>,
    /// The ends of the pipes that `--secret-fd` names.
    pipes: Vec<PipeReader>,
}

impl Sources {
    /// Runs the commands of the manifest, asks Vault, and gives the options
    /// for the secrets of `plan`. `args` is the command line of the program. The
    /// errors are reported together, in the order of the declarations.
    ///
    /// A command can ask for a touch of a key. So `check` looks at the
    /// command line before the first one starts (secrets.md, section 8).
    pub fn obtain(
        plan: &Plan,
        manifest: &Manifest,
        root: &Path,
        args: &[&str],
        check: &dyn Fn() -> Result<(), Failure>,
    ) -> Result<Sources, Failure> {
        let mut sources = Sources::default();
        let (scenario, variables) = entry(plan);
        let line = CommandLine::of(scenario, variables, args);
        if line.prints {
            return Ok(sources);
        }
        let mut check = (!line.once).then_some(check);
        let mut failed = HashMap::new();
        let environment = |name: &str| std::env::var_os(name);
        let mut vault = Vault::new(&environment);
        let secrets = scenario.secrets.iter();
        let names: Vec<&str> = secrets
            .map(|secret| variables[secret.var as usize].name.as_str())
            .collect();
        for &name in &names {
            if line.secrets.contains_key(name) {
                continue;
            }
            match manifest.secrets.get(name) {
                Some(SecretSource::Env(variable)) => sources.add("--secret-env", name, variable),
                Some(SecretSource::File(path)) => {
                    sources.add("--secret-file", name, root.join(path));
                }
                Some(source @ (SecretSource::Command(_) | SecretSource::Vault(_))) => {
                    if let Some(check) = check.take() {
                        check()?;
                    }
                    let pipe = match source {
                        SecretSource::Command(words) => output(words, root),
                        SecretSource::Vault(source) => field(&mut vault, source),
                        _ => unreachable!("the pattern above has two sources"),
                    };
                    match pipe {
                        Ok(pipe) => {
                            sources.add("--secret-fd", name, pipe.as_raw_fd().to_string());
                            sources.pipes.push(pipe);
                        }
                        Err(error) => {
                            failed.insert(name, error);
                        }
                    }
                }
                None => {}
            }
        }
        if failed.is_empty() {
            return Ok(sources);
        }
        // The program finds every other error itself. It does not start
        // after a command that failed, so all are reported here then.
        let mut lines = Vec::new();
        for name in names {
            let error = match (line.secrets.get(name), manifest.secrets.get(name)) {
                (Some(&(option, value)), _) => missing(option, value),
                (None, Some(SecretSource::Env(variable))) => missing("secret-env", variable),
                (None, Some(SecretSource::File(path))) => unreadable(&root.join(path)),
                (None, Some(SecretSource::Command(_) | SecretSource::Vault(_))) => {
                    failed.remove(name)
                }
                (None, None) => without_source(name),
            };
            if let Some(error) = error {
                lines.push(format!("runcil: the secret {name}: {error}"));
            }
        }
        Err(Failure::Refused(lines.join("\n")))
    }

    fn add(&mut self, option: &str, name: &str, value: impl AsRef<std::ffi::OsStr>) {
        let mut text = OsString::from(format!("{name}="));
        text.push(value);
        self.options.extend([option.into(), text]);
    }

    /// Lets the program that replaces this process have the pipes.
    pub fn pass(&self) -> io::Result<()> {
        for pipe in &self.pipes {
            // SAFETY: fcntl(2) with F_SETFD changes the flags of a
            // descriptor that `pipe` keeps open.
            if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFD, 0) } == -1 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// The entry scenario with its variables. In a run over an inventory it is
/// the scenario inside the wrapper: the wrapper declares the secrets of that
/// scenario again, and asks for its own.
fn entry(plan: &Plan) -> (&Scenario, &[Variable]) {
    let hosts = plan.hosts.as_ref();
    let module = hosts.and_then(|hosts| plan.modules.iter().find(|m| m.id == hosts.module));
    match module {
        Some(module) => (&module.scenario, &module.variables),
        None => (&plan.scenario, &plan.variables),
    }
}

/// Why the source of an option gives no value, as far as it can be seen
/// without reading it.
fn missing(option: &str, value: &str) -> Option<String> {
    match option {
        "secret-env" if std::env::var_os(value).is_none() => {
            Some(format!("the variable {value} is not set"))
        }
        "secret-file" => unreadable(Path::new(value)),
        _ => None,
    }
}

/// A pipe with a name is not opened: that would wait for its writer.
fn unreadable(path: &Path) -> Option<String> {
    let file = std::fs::metadata(path).and_then(|meta| match meta.is_file() {
        true => File::open(path).map(drop),
        false => Ok(()),
    });
    let error = file.err()?;
    let path = path.display();
    Some(format!("the file {path} cannot be read: {error}"))
}

/// Whether a file of arguments or an inventory gives its text only once, as
/// standard input and a pipe do. On macOS every opening of `/dev/fd/N` goes on
/// where the last one stopped, also for a regular file. On Linux it starts
/// again, and the real path is that of the file.
fn read_once(path: &str) -> bool {
    path == "-"
        || std::fs::metadata(path).is_ok_and(|meta| {
            let real = std::fs::canonicalize(path);
            !(meta.is_file() || meta.is_dir()) || real.map_or(true, |real| real.starts_with("/dev"))
        })
}

/// The error of a secret that neither an option nor the manifest names.
fn without_source(name: &str) -> Option<String> {
    let variable = format!("{VARIABLE}{name}");
    if std::env::var_os(&variable).is_some() || File::open("/dev/tty").is_ok() {
        return None;
    }
    Some(format!(
        "no source gives it: name one in {}, use --secret-env, --secret-file or --secret-fd, \
         set {variable}, or run the scenario on a terminal",
        rcl_project::MANIFEST
    ))
}

/// Runs a command in the root of the project, with an empty input, and
/// gives a pipe that holds its output. A message names the program only:
/// an argument could be private.
fn output(words: &[String], root: &Path) -> Result<PipeReader, String> {
    let (name, args) = words.split_first().ok_or("the command is empty")?;
    // A path is relative to the root, like that of a file. A name without
    // a slash is looked up in PATH.
    let program = match name.contains('/') {
        true => root.join(name),
        false => name.into(),
    };
    let mut child = Command::new(program)
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("the command {name} did not start: {e}"))?;
    let mut value = Vec::with_capacity(LARGEST + 1);
    let mut stdout = child.stdout.take().expect("the output is a pipe");
    let read = (&mut stdout)
        .take(LARGEST as u64 + 1)
        .read_to_end(&mut value);
    if value.len() > LARGEST {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!(
            "the output of the command {name} is larger than {} KiB",
            LARGEST >> 10
        ));
    }
    drop(stdout);
    let status = child
        .wait()
        .map_err(|e| format!("the command {name} was lost: {e}"))?;
    read.map_err(|e| format!("the output of the command {name} cannot be read: {e}"))?;
    if !status.success() {
        return Err(format!("the command {name} failed: {status}"));
    }
    held(&value).map_err(|e| format!("a pipe cannot hold the value: {e}"))
}

/// Gives a pipe that holds a field of Vault.
fn field(vault: &mut Vault<'_>, source: &VaultField) -> Result<PipeReader, String> {
    let value = vault.field(source)?;
    if value.len() > LARGEST {
        let field = &source.field;
        let limit = LARGEST >> 10;
        return Err(format!(
            "the field {field} of Vault is larger than {limit} KiB"
        ));
    }
    held(value.as_bytes()).map_err(|e| format!("a pipe cannot hold the value: {e}"))
}

/// A pipe that holds `value` and has no writer.
fn held(value: &[u8]) -> io::Result<PipeReader> {
    let (reader, mut writer) = io::pipe()?;
    // A pipe that is too small must be an error. Nothing reads it before
    // the program starts, so a write that waits would never end.
    // SAFETY: fcntl(2) with F_SETFL changes the flags of a descriptor that
    // `writer` keeps open.
    if unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    writer.write_all(value)?;
    Ok(reader)
}

/// What the command line of a program says about its secrets, and about the
/// time to obtain them.
struct CommandLine<'a> {
    /// The option and the source of each secret, by its name.
    secrets: HashMap<&'a str, (&'a str, &'a str)>,
    /// Whether the program prints its help, its version or its tags, and
    /// runs nothing.
    prints: bool,
    /// Whether the arguments or the hosts come from something that can be
    /// read only once. Then the program cannot check them before its run.
    once: bool,
}

impl<'a> CommandLine<'a> {
    /// Reads the arguments as the program does (tool.md, section "The
    /// command line of a scenario"). The program reports the errors.
    fn of(scenario: &Scenario, variables: &[Variable], args: &[&'a str]) -> CommandLine<'a> {
        let mut line = CommandLine {
            secrets: HashMap::new(),
            prints: false,
            once: false,
        };
        let flags: HashMap<String, bool> = scenario
            .params
            .iter()
            .map(|param| {
                let variable = &variables[param.var as usize];
                let ty = match &variable.ty {
                    Type::Nullable(inner) => inner,
                    ty => ty,
                };
                (rcl_check::option_name(&variable.name), *ty == Type::Bool)
            })
            .collect();
        let mut args = args.iter().copied();
        while let Some(arg) = args.next() {
            let Some(body) = arg.strip_prefix("--") else {
                if arg == "-h" {
                    line.prints = true;
                    return line;
                }
                continue;
            };
            if body.is_empty() {
                break;
            }
            let (name, inline) = match body.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (body, None),
            };
            let takes_value = match flags.get(name) {
                Some(flag) => !flag,
                None => crate::run::takes_value(name),
            };
            let value = match inline {
                None if takes_value => args.next(),
                inline => inline,
            };
            match name {
                "help" | "version" | "list-tags"
                    if inline.is_none() && !flags.contains_key(name) =>
                {
                    line.prints = true;
                    return line;
                }
                "secret-env" | "secret-file" | "secret-fd" => {
                    if let Some((secret, source)) = value.and_then(|v| v.split_once('=')) {
                        line.secrets.entry(secret).or_insert((name, source));
                    }
                }
                "args-file" | "inventory" => line.once |= value.is_some_and(read_once),
                _ => {}
            }
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::{LARGEST, held, output};

    #[test]
    fn a_pipe_holds_the_largest_output() {
        let value: Vec<u8> = (0..LARGEST).map(|i| (i % 251) as u8).collect();
        let mut read = Vec::new();
        held(&value).unwrap().read_to_end(&mut read).unwrap();
        assert!(read == value);
    }

    #[test]
    fn a_larger_output_ends_the_command() {
        let words = ["sh", "-c", "yes 0123456789"].map(str::to_owned);
        let error = output(&words, "/".as_ref()).unwrap_err();
        assert_eq!(error, "the output of the command sh is larger than 16 KiB");
    }
}
