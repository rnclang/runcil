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
use std::ops::Range;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Stdio;

use rcl_plan::{Origin, Plan, Scenario, Type, Variable};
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

/// What the command line of a program depends on: its parameters and its
/// secrets.
pub struct Interface {
    /// Whether an option of the scenario takes no value, by its name without
    /// the hyphens.
    flags: HashMap<String, bool>,
    /// The names of the secrets, in the order of their declarations.
    secrets: Vec<String>,
    /// The values that the whole program needs. In a run over an inventory
    /// these are also the secrets of the wrapper.
    values: Vec<Wanted>,
}

/// A value that a program needs.
struct Wanted {
    name: String,
    bytes: bool,
    /// The question of the wrapper that asks for it.
    question: Option<String>,
}

impl Interface {
    /// The interface of a program that the tool builds from `plan`.
    pub fn of(plan: &Plan) -> Interface {
        let mut flags = HashMap::new();
        let mut names = Vec::new();
        for (scenario, variables) in scenarios(plan) {
            flags.extend(scenario.params.iter().map(|param| {
                let variable = &variables[param.var as usize];
                let ty = match &variable.ty {
                    Type::Nullable(inner) => inner,
                    ty => ty,
                };
                (rcl_check::option_name(&variable.name), *ty == Type::Bool)
            }));
            for secret in &scenario.secrets {
                let name = &variables[secret.var as usize].name;
                if !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }
        let hosts = plan.hosts.as_ref();
        let values = plan.scenario.secrets.iter().map(|secret| {
            let variable = &plan.variables[secret.var as usize];
            let origin = hosts.and_then(|hosts| hosts.origins.get(&secret.var));
            Wanted {
                name: variable.name.clone(),
                bytes: is_bytes(&variable.ty),
                question: match origin {
                    Some(Origin::Prompt(question)) => Some(question.clone()),
                    _ => None,
                },
            }
        });
        Interface {
            values: values.collect(),
            flags,
            secrets: names,
        }
    }

    /// The interface of a program that describes itself with this JSON
    /// (tool.md, section "Description"). `None` for another text.
    pub fn described(text: &[u8]) -> Option<Interface> {
        let description: serde_json::Value = serde_json::from_slice(text).ok()?;
        if description["version"] != 1 {
            return None;
        }
        let mut flags = HashMap::new();
        for param in description["params"].as_array()? {
            // A parameter that only the argument file gives has no option.
            if let Some(option) = param["option"].as_str() {
                let ty = param["type"].as_str()?;
                let name = option.strip_prefix("--")?;
                flags.insert(name.to_owned(), ty.trim_end_matches('?') == "bool");
            }
        }
        let secrets = description["secrets"].as_array()?.iter();
        let values = secrets.map(|secret| {
            Some(Wanted {
                name: secret["name"].as_str()?.to_owned(),
                bytes: secret["type"].as_str()? == "bytes",
                question: None,
            })
        });
        let values = values.collect::<Option<Vec<_>>>()?;
        Some(Interface {
            flags,
            secrets: values.iter().map(|value| value.name.clone()).collect(),
            values,
        })
    }
}

/// What `run` adds to the command line of a program.
#[derive(Default)]
pub struct Sources {
    /// The options.
    pub options: Vec<OsString>,
    /// The ends of the pipes that `--secret-fd` names.
    pipes: Vec<PipeReader>,
    /// The values of the option `--secrets-fd` of the command line.
    values: serde_json::Map<String, serde_json::Value>,
    /// Its descriptor, and a pipe with the text that this tool has read from
    /// there.
    again: Option<(i32, PipeReader)>,
}

impl Sources {
    /// With an explicit file the caller supplies the complete set of
    /// string secrets. No fallback provider or command gets a chance to run.
    pub fn from_sops(
        program: &Interface,
        manifest: &Manifest,
        path: &Path,
        args: &[&str],
        rewound: Option<&str>,
        check: &dyn Fn() -> Result<(), Failure>,
    ) -> Result<Sources, Failure> {
        let line = CommandLine::with_rewound(program, args, rewound);
        if line.prints {
            return Ok(Self::default());
        }
        let conflict = || {
            Failure::Usage(
                "--sops-file needs one source for every protected string and no competing sources"
                    .to_owned(),
            )
        };
        if program.secrets.is_empty()
            || program
                .values
                .iter()
                .any(|v| v.bytes || v.question.is_some())
            || line.options.iter().any(|(_, name, _)| {
                matches!(
                    *name,
                    "secret-file" | "secret-env" | "secret-fd" | "secrets-fd"
                )
            })
            || program.secrets.iter().any(|n| {
                manifest.secrets.contains_key(n)
                    || std::env::var_os(format!("{VARIABLE}{n}")).is_some()
            })
        {
            return Err(conflict());
        }
        if line.once {
            return Err(Failure::Usage(
                "--sops-file needs arguments that can be checked before the run".to_owned(),
            ));
        }
        check()?;
        let text = crate::sops::values(path, &program.secrets)?;
        if text.len() > LARGEST {
            return Err(Failure::Refused(
                "runcil: --sops-file: the bound values exceed 16 KiB".to_owned(),
            ));
        }
        let pipe = held(&text).map_err(|_| {
            Failure::Refused("runcil: --sops-file: a pipe cannot hold the bound values".to_owned())
        })?;
        Ok(Sources {
            options: vec!["--secrets-fd".into(), pipe.as_raw_fd().to_string().into()],
            pipes: vec![pipe],
            ..Self::default()
        })
    }

    /// Runs the commands of the manifest, asks Vault, and gives the options
    /// for the secrets of a program. `args` is the command line of the program. The
    /// errors are reported together, in the order of the declarations.
    ///
    /// A command can ask for a touch of a key. So `check` looks at the
    /// command line before the first one starts (secrets.md, section 8).
    pub fn obtain(
        program: &Interface,
        manifest: &Manifest,
        root: &Path,
        args: &[&str],
        rewound: Option<&str>,
        check: &dyn Fn() -> Result<(), Failure>,
    ) -> Result<Sources, Failure> {
        let mut sources = Sources::default();
        let line = CommandLine::with_rewound(program, args, rewound);
        if line.prints {
            return Ok(sources);
        }
        let mut check = (!line.once).then_some(check);
        let mut ask = || check.take().map_or(Ok(()), |check| check());
        let mut failed = HashMap::new();
        let environment = |name: &str| std::env::var_os(name);
        let mut vault = Vault::new(&environment);
        let names: Vec<&str> = program.secrets.iter().map(String::as_str).collect();
        if let Some(fd) = line.more.and_then(|number| number.parse().ok()) {
            // A value of an option comes before that of the manifest. So the
            // names are read here, and the program reads them once more. The
            // text can take its time too.
            ask()?;
            let (values, again) = several(fd, &names)
                .map_err(|e| Failure::Refused(format!("runcil: the option --secrets-fd: {e}")))?;
            sources.values = values;
            sources.again = Some((fd, again));
        }
        for &name in &names {
            if line.secrets.contains_key(name) || sources.values.contains_key(name) {
                continue;
            }
            match manifest.secrets.get(name) {
                Some(SecretSource::Env(variable)) => sources.add("--secret-env", name, variable),
                Some(SecretSource::File(path)) => {
                    sources.add("--secret-file", name, root.join(path));
                }
                Some(source @ (SecretSource::Command(_) | SecretSource::Vault(_))) => {
                    ask()?;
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
                (None, _) if sources.values.contains_key(name) => None,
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
        if let Some((fd, pipe)) = &self.again {
            // SAFETY: dup2(2) replaces a descriptor that the caller of this
            // tool opened for the program, and that nothing here owns.
            if unsafe { libc::dup2(pipe.as_raw_fd(), *fd) } == -1 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// The entry scenario with its variables. In a run over an inventory these are
/// the scenarios inside the wrapper: the wrapper declares their secrets again,
/// and asks for its own.
fn scenarios(plan: &Plan) -> Vec<(&Scenario, &[Variable])> {
    let Some(hosts) = &plan.hosts else {
        return vec![(&plan.scenario, &plan.variables)];
    };
    let modules = plan.modules.iter();
    modules
        .filter(|module| hosts.modules.contains(&module.id))
        .map(|module| (&module.scenario, &*module.variables))
        .collect()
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
    let mut child = crate::vault::scenario_command(program)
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

/// The values in the JSON object that the descriptor `fd` gives, and a pipe
/// with the same text. `names` are the secrets of the scenario.
fn several(
    fd: i32,
    names: &[&str],
) -> Result<(serde_json::Map<String, serde_json::Value>, PipeReader), String> {
    let text = crate::descriptors::read(&fd.to_string())
        .map_err(|e| format!("the file descriptor {fd} cannot be read: {e}"))?;
    let values: serde_json::Map<_, _> =
        serde_json::from_slice(&text).map_err(|_| "the text is not one complete JSON object")?;
    if let Some(name) = values.keys().find(|name| !names.contains(&name.as_str())) {
        return Err(format!("the scenario has no secret {name:?}"));
    }
    let limit = LARGEST >> 10;
    if text.len() > LARGEST {
        return Err(format!("the text is larger than {limit} KiB"));
    }
    let pipe = held(&text).map_err(|e| format!("a pipe cannot hold the values: {e}"))?;
    Ok((values, pipe))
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

/// The values of the secrets of the entry scenario for a program on another
/// machine: the JSON object that `--secrets-fd` takes. The sources and their
/// order are those of a program on this machine (secrets.md, section 8), and
/// so are the errors.
pub fn gather(
    interface: &Interface,
    manifest: &Manifest,
    root: &Path,
    args: &[&str],
) -> Result<String, Failure> {
    let line = CommandLine::of(interface, args);
    // The program on the machine gets another descriptor, so it does not see
    // these errors.
    let wrong = |what: &str| Err(Failure::Refused(format!("runcil: --secrets-fd {what}")));
    let mut given = line
        .options
        .iter()
        .filter(|(_, name, _)| *name == "secrets-fd");
    if let Some((_, _, number)) = given.next() {
        let number = number.and_then(|number| number.parse::<i32>().ok());
        if number.is_none_or(|number| number < 0) {
            return wrong("needs the number of a file descriptor");
        }
        if given.next().is_some() {
            return wrong("is given twice");
        }
    }
    let sources = Sources::obtain(interface, manifest, root, args, None, &|| Ok(()))?;
    let mut values = serde_json::Map::new();
    let mut errors = Vec::new();
    // The wrapper of a run over an inventory has the secrets of the scenario
    // and its own, such as the key of the login.
    for Wanted {
        name,
        bytes,
        question,
    } in &interface.values
    {
        // A question of the wrapper, such as the one of `--ask-password`, has
        // no other source, and the program there has no terminal for it.
        if let Some(question) = question {
            match asked(question) {
                Ok(value) => drop(values.insert(name.clone(), value.into())),
                Err(error) => errors.push(format!("runcil: {question}: {error}")),
            }
            continue;
        }
        let given = line.secrets.get(name.as_str()).copied();
        let added = sources.options.chunks(2).find_map(|option| {
            let value = option[1].to_str()?.strip_prefix(name)?.strip_prefix('=')?;
            Some((option[0].to_str()?.trim_start_matches('-'), value))
        });
        if let (None, Some(value)) = (given, sources.values.get(name)) {
            values.insert(name.clone(), value.clone());
            continue;
        }
        match value(name, given.or(added), *bytes) {
            Ok(value) => drop(values.insert(name.clone(), value)),
            Err(error) => errors.push(format!("runcil: the secret {name}: {error}")),
        }
    }
    match errors.is_empty() {
        true => Ok(serde_json::Value::Object(values).to_string()),
        false => Err(Failure::Refused(errors.join("\n"))),
    }
}

/// The answer of a person to `question`.
fn asked(question: &str) -> Result<String, String> {
    let answer = crate::prompt::ask(question)
        .map_err(|e| format!("the prompt failed: {e}"))?
        .ok_or("there is no terminal to ask on")?;
    String::from_utf8(answer).map_err(|_| "the value is not valid UTF-8".into())
}

fn is_bytes(ty: &Type) -> bool {
    match ty {
        Type::Nullable(inner) => is_bytes(inner),
        ty => *ty == Type::Bytes,
    }
}

/// The value of the secret `name` from the option `source`, or else from its
/// variable or a person.
fn value(
    name: &str,
    source: Option<(&str, &str)>,
    bytes: bool,
) -> Result<serde_json::Value, String> {
    let of_variable = |variable: &str| {
        let value = std::env::var_os(variable);
        value.map(|value| value.into_encoded_bytes())
    };
    let raw = match source {
        Some(("secret-env", variable)) => {
            of_variable(variable).ok_or_else(|| format!("the variable {variable} is not set"))?
        }
        Some((option, place)) => {
            let read = match option {
                "secret-file" => std::fs::read(place),
                _ => crate::descriptors::read(place),
            };
            let mut raw = read.map_err(|e| match option {
                "secret-file" => format!("the file {place} cannot be read: {e}"),
                _ => format!("the file descriptor {place} cannot be read: {e}"),
            })?;
            if !bytes && raw.last() == Some(&b'\n') {
                raw.pop();
                if raw.last() == Some(&b'\r') {
                    raw.pop();
                }
            }
            raw
        }
        None => match of_variable(&format!("{VARIABLE}{name}")) {
            Some(raw) => raw,
            None => crate::prompt::ask(&format!("Secret {name}"))
                .map_err(|e| format!("the prompt failed: {e}"))?
                .ok_or_else(|| without_source(name).unwrap_or_default())?,
        },
    };
    if bytes {
        return Ok(serde_json::json!({ "$bytes": base64(&raw) }));
    }
    let text = String::from_utf8(raw).map_err(|_| "the value is not valid UTF-8")?;
    Ok(text.into())
}

/// `bytes` in base64 with padding.
fn base64(bytes: &[u8]) -> String {
    const SIGNS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let at = |i: usize| u32::from(three.get(i).copied().unwrap_or(0));
        let bits = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            text.push(match i <= three.len() {
                true => char::from(SIGNS[(bits >> (18 - 6 * i)) as usize & 63]),
                false => '=',
            });
        }
    }
    text
}

/// What a program on another machine gets of a command line.
pub struct Moved<'a> {
    /// The arguments without the options that name secrets.
    pub rest: Vec<Moving<'a>>,
    /// The options that name secrets.
    pub secrets: Vec<&'a str>,
    /// Whether the program gets values of secrets.
    pub asks: bool,
    /// Whether the program prints a text, such as its help, and runs nothing.
    pub prints: bool,
    /// The variables of this tool that hold secrets.
    pub hidden: Vec<OsString>,
    /// Whether an option chooses the form of the progress.
    pub progress: bool,
}

/// An argument for another machine.
pub enum Moving<'a> {
    Text(&'a str),
    /// The option `--args-file` or `--inventory` with a file of this
    /// computer.
    File(&'static str, &'a str),
}

/// The variables that hold secrets: those that an option or the manifest
/// names, and every one with the prefix. A program on this machine takes them
/// out of the environment of its processes, but one that gets the values with
/// `--secrets-fd` does not know their names.
fn hidden(interface: &Interface, manifest: &Manifest, line: &CommandLine<'_>) -> Vec<OsString> {
    let given = |name: &String| match (line.secrets.get(name.as_str()), manifest.secrets.get(name))
    {
        (Some(&("secret-env", variable)), _) => Some(variable.into()),
        (None, Some(SecretSource::Env(variable))) => Some(variable.into()),
        _ => None,
    };
    let prefixed = std::env::vars_os().map(|(name, _)| name);
    let prefixed = prefixed.filter(|name| name.as_encoded_bytes().starts_with(VARIABLE.as_bytes()));
    interface
        .secrets
        .iter()
        .filter_map(given)
        .chain(prefixed)
        .collect()
}

/// Takes the command line `args` of the program with `interface` apart.
/// `manifest` can name more variables that hold secrets.
pub fn moved<'a>(interface: &Interface, manifest: &Manifest, args: &[&'a str]) -> Moved<'a> {
    let line = CommandLine::of(interface, args);
    let mut moved = Moved {
        rest: Vec::new(),
        secrets: Vec::new(),
        asks: !line.prints && (!interface.values.is_empty() || line.more.is_some()),
        progress: false,
        prints: line.prints,
        hidden: hidden(interface, manifest, &line),
    };
    let mut at = 0;
    for (place, name, value) in line.options {
        moved
            .rest
            .extend(args[at..place.start].iter().map(|a| Moving::Text(a)));
        at = place.end;
        let words = &args[place];
        match (name, value) {
            ("args-file", Some(path)) => moved.rest.push(Moving::File("--args-file=", path)),
            ("inventory", Some(path)) => moved.rest.push(Moving::File("--inventory=", path)),
            ("secret-env" | "secret-file" | "secret-fd", _) => moved.secrets.extend(words),
            // The program gets a descriptor of its own.
            ("secrets-fd", _) => {}
            _ => {
                moved.progress |= name == "progress";
                moved.rest.extend(words.iter().map(|a| Moving::Text(a)));
            }
        }
    }
    moved
        .rest
        .extend(args[at..].iter().map(|a| Moving::Text(a)));
    moved
}

/// Whether the arguments ask the program for events as JSON.
pub fn events_json(interface: &Interface, args: &[&str]) -> bool {
    CommandLine::of(interface, args).json
}

/// What the command line of a program says about its secrets, and about the
/// time to obtain them.
struct CommandLine<'a> {
    /// The option and the source of each secret, by its name.
    secrets: HashMap<&'a str, (&'a str, &'a str)>,
    /// Whether the program prints its help, its version or its tags, and
    /// runs nothing.
    prints: bool,
    /// Whether the report is a stream of events as JSON.
    json: bool,
    /// Whether the arguments or the hosts come from something that can be
    /// read only once. Then the program cannot check them before its run.
    once: bool,
    /// The descriptor of `--secrets-fd`.
    more: Option<&'a str>,
    /// The options that a program on another machine cannot take as they are,
    /// and the one for the form of the progress: their places, their names and
    /// their values.
    options: Vec<(Range<usize>, &'a str, Option<&'a str>)>,
}

impl<'a> CommandLine<'a> {
    /// Reads the arguments as the program does (tool.md, section "The
    /// command line of a scenario"). The program reports the errors.
    fn of(program: &Interface, args: &[&'a str]) -> CommandLine<'a> {
        Self::with_rewound(program, args, None)
    }

    /// The tool rewinds its own local argument file after validation.
    /// A caller's file or pipe is still subject to the usual check.
    fn with_rewound(
        program: &Interface,
        args: &[&'a str],
        rewound: Option<&str>,
    ) -> CommandLine<'a> {
        let mut line = CommandLine {
            secrets: HashMap::new(),
            prints: false,
            json: false,
            once: false,
            more: None,
            options: Vec::new(),
        };
        let flags = &program.flags;
        let mut args = args.iter().copied().enumerate();
        while let Some((at, arg)) = args.next() {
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
                None if takes_value => args.next().map(|(_, value)| value),
                inline => inline,
            };
            let end = at + 1 + usize::from(inline.is_none() && value.is_some());
            if name == "secrets-fd" {
                line.more = value;
            }
            if let "secret-env" | "secret-file" | "secret-fd" | "secrets-fd" | "args-file"
            | "inventory" | "progress" = name
            {
                line.options.push((at..end, name, value));
            }
            match name {
                "help" | "version" | "list-tags" | "describe"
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
                "args-file" if Some(arg) == rewound => {}
                "args-file" | "inventory" => line.once |= value.is_some_and(read_once),
                "events" => line.json = value == Some("json"),
                _ => {}
            }
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::{CommandLine, Interface, LARGEST, events_json, held, output};

    /// The description has what the tool needs to read the command line.
    #[test]
    fn a_program_describes_its_command_line() {
        let text = r#"{
            "version": 1,
            "params": [
                {"name": "dryStart", "option": "--dry-start", "type": "bool?"},
                {"name": "release", "option": "--release", "type": "string"},
                {"name": "ports", "type": "list[int]"}
            ],
            "secrets": [{"name": "token", "type": "string"}, {"name": "key", "type": "bytes"}]
        }"#;
        let program = Interface::described(text.as_bytes()).expect("a description");
        assert_eq!(program.secrets, ["token", "key"]);
        let args = [
            "--dry-start",
            "--secret-env=token=A",
            "--release",
            "--secret-env=key=B",
            "--",
            "--help",
        ];
        let line = CommandLine::of(&program, &args);
        // The last option is the value of the one before it.
        assert_eq!(
            line.secrets.into_iter().collect::<Vec<_>>(),
            [("token", ("secret-env", "A"))]
        );
        assert!(!line.prints);
        assert!(CommandLine::of(&program, &["--release", "x", "--help"]).prints);
        // Only the generated option can be replayed. A second input
        // from the caller may still be a stream with no second read.
        let generated = "--args-file=/dev/fd/17";
        let read = |args: &[&str]| CommandLine::with_rewound(&program, args, Some(generated)).once;
        assert!(!read(&[generated]));
        assert!(read(&[generated, "--args-file=-"]));
        assert!(read(&["--inventory", "-", generated]));
        assert!(CommandLine::of(&program, &["--args-file=-"]).once);

        // A value can be `--`, which then ends nothing.
        for (args, json) in [
            (&["--release", "--", "--events=json"][..], true),
            (&["--release=--", "--events", "json"], true),
            (&["--events=lines"], false),
            (&["--release", "--events=json"], false),
            (&["--", "--events=json"], false),
        ] {
            assert_eq!(events_json(&program, args), json, "{args:?}");
        }

        for other in [
            "",
            "deploy 1.2",
            "{}",
            r#"{"version": 2, "params": [], "secrets": []}"#,
            r#"{"version": 1, "params": []}"#,
            r#"{"version": 1, "params": [], "secrets": [{}]}"#,
        ] {
            assert!(Interface::described(other.as_bytes()).is_none(), "{other}");
        }
    }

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
