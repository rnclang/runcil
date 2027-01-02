//! The options of a run over an inventory (inventory.md of rnclang/rnclang,
//! sections 4 and 6).
//!
//! A scenario with a parameter of the type `Inventory` gets the selected
//! hosts from `--inventory` and `--limit`, which its program reads. A
//! scenario without one runs through the wrapper of section 5, which takes
//! the options of section 6 before the path.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read as _, Write as _};
use std::ops::Range;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use rcl_project::{Connect, Given, Line, Login, Project, Why, Wrapper};

use crate::Failure;
use crate::print::message;
use crate::run::takes_value;
use crate::source::relative;

/// The options of section 6 before the path, but for `--forks` and
/// `--max-failures`, which are options of a program too
/// ([`Options::count`]).
#[derive(Default)]
pub struct Options {
    /// The names of all options of section 6, in the order of the command
    /// line.
    given: Vec<String>,
    /// What the wrapper is written from.
    pub login: Login,
    /// The path of `--identity-file`.
    identity: Option<String>,
}

impl Options {
    /// Takes `name` if it is an option of section 6 that `run` keeps.
    /// `inline` is the value after `=`, and `value` reads the next
    /// argument. Returns whether `name` was such an option.
    pub fn take<'a>(
        &mut self,
        name: &str,
        inline: Option<&'a str>,
        value: impl FnOnce() -> Result<&'a str, Failure>,
    ) -> Result<bool, Failure> {
        let login = &mut self.login;
        let flag = match name {
            "--ask-password" => &mut login.password,
            "--become" => &mut login.sudo,
            "--ask-become-password" => &mut login.sudo_password,
            _ => {
                match name {
                    "--user" => login.user = Some(value()?.to_owned()),
                    "--become-user" => login.sudo_user = Some(value()?.to_owned()),
                    "--os" => login.os = Some(crate::source::os_option(value()?)?),
                    "--connect" => {
                        let option = value()?;
                        let mode = Connect::parse(option).ok_or_else(|| {
                            Failure::Usage(format!("--connect {option:?} must be eager or lazy"))
                        })?;
                        login.connect = Some(mode);
                    }
                    "--identity-file" => {
                        login.identity = true;
                        self.identity = Some(value()?.to_owned());
                    }
                    "--verify" => {
                        let value = value()?;
                        if !matches!(value, "known" | "new") {
                            return Err(Failure::Usage(format!(
                                "--verify {value:?} is neither known nor new"
                            )));
                        }
                        login.verify = Some(value.to_owned());
                    }
                    _ => return Ok(false),
                }
                self.once(name)?;
                return Ok(true);
            }
        };
        if inline.is_some() {
            return Err(Failure::Usage(format!("{name} takes no value")));
        }
        *flag = true;
        self.once(name)?;
        Ok(true)
    }

    /// Checks a value of `--forks` or `--max-failures` before the path
    /// and notes the option.
    pub fn count(&mut self, name: &str, value: &str) -> Result<(), Failure> {
        if !value.parse::<i64>().is_ok_and(|n| n >= 1) {
            return Err(Failure::Usage(format!(
                "{name} {value:?} is no integer of at least 1"
            )));
        }
        self.once(name)
    }

    fn once(&mut self, name: &str) -> Result<(), Failure> {
        if self.given.iter().any(|g| g == name) {
            return Err(Failure::Usage(format!("{name} is given twice")));
        }
        self.given.push(name.to_owned());
        Ok(())
    }

    /// Checks the options that need another, once the command line of
    /// `run` is read. In a file of Ansible, `ansible`, a task can take the
    /// place of `--become` for the password ([`elevate`]).
    pub fn validate(&self, ansible: bool) -> Result<(), Failure> {
        let mut names = self.given.iter();
        match names.find(|g| match g.as_str() {
            "--become-user" => true,
            "--ask-become-password" => !ansible,
            _ => false,
        }) {
            Some(name) if !self.login.sudo => Err(Failure::Usage(format!("{name} needs --become"))),
            _ => Ok(()),
        }
    }

    /// Refuses the options that only a scenario takes, for a program that was
    /// built before. It has `--forks` and `--max-failures` itself, or refuses
    /// them.
    pub fn without_scenario(&self) -> Result<(), Failure> {
        let mut given = self.given.iter();
        match given.find(|name| !matches!(name.as_str(), "--forks" | "--max-failures")) {
            Some(name) => Err(Failure::Usage(format!(
                "{name} needs a scenario, and not a program that was built before"
            ))),
            None => Ok(()),
        }
    }

    /// Checks the options of a run without the wrapper. `inventory` is
    /// whether the command line has `--inventory`, so that the scenario has
    /// a parameter for it, and `program` are the options of the program
    /// before the path.
    pub fn unused(&self, inventory: bool, program: &[&str]) -> Result<(), Failure> {
        if let Some(name) = self.given.first() {
            return Err(Failure::Usage(match inventory {
                true => format!(
                    "{name} belongs to a run through the wrapper, and the scenario has a parameter of the type Inventory"
                ),
                false => format!("{name} needs --inventory"),
            }));
        }
        if !inventory && has_option(program, "--limit") {
            return Err(Failure::Usage("--limit needs --inventory".to_owned()));
        }
        Ok(())
    }

    /// The inventory that `args` name, for a scenario that is a file of
    /// Ansible.
    pub fn given(&self, args: &[&str]) -> Result<Given, Failure> {
        let path = find(args)?.map_or("", |(_, path)| path);
        let shows = crate::run::shows(args);
        let read = || {
            if shows {
                return Ok(String::new());
            }
            if path == "-" {
                let mut text = String::new();
                std::io::stdin().lock().read_to_string(&mut text)?;
                return Ok(text);
            }
            if Path::new(path).is_dir() {
                return Err(std::io::Error::other(
                    "it is a directory, and a run takes one file",
                ));
            }
            fs::read_to_string(path)
        };
        let text = read()
            .map_err(|e| Failure::Input(format!("the inventory {path} cannot be read: {e}")))?;
        let login = &self.login;
        Ok(Given {
            path: PathBuf::from(path),
            text,
            shows,
            sudo: login.sudo,
            sudo_user: login.sudo_user.clone(),
            sudo_password: login.sudo_password,
            password: login.password,
            identity: login.identity,
        })
    }

    /// The options of the program of `wrapper` that no option of the
    /// command line gives: the source of the key.
    pub fn arguments(&self, wrapper: &rcl_project::Wrapper) -> Vec<String> {
        match &self.identity {
            Some(path) => vec![format!("--secret-file={}={path}", wrapper.identity)],
            None => Vec::new(),
        }
    }
}

/// Whether `args` give the option `name` before a `--`.
pub fn has_option(args: &[&str], name: &str) -> bool {
    args.iter()
        .take_while(|a| **a != "--")
        .any(|a| *a == name || a.strip_prefix(name).is_some_and(|r| r.starts_with('=')))
}

/// The option `--inventory` in `args`, before a `--`: its place and its value.
pub fn find<'a>(args: &[&'a str]) -> Result<Option<(Range<usize>, &'a str)>, Failure> {
    const NAME: &str = "--inventory";
    let mut found = None;
    let mut at = 0;
    while at < args.len() && args[at] != "--" {
        let (name, inline) = match args[at].split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (args[at], None),
        };
        let next = inline.is_none() && name.strip_prefix("--").is_some_and(takes_value);
        let end = at + 1 + usize::from(next);
        if name == NAME {
            if found.is_some() {
                return Err(Failure::Usage(format!("{NAME} is given twice")));
            }
            let value = inline.or(args.get(at + 1).copied());
            let value = value.ok_or_else(|| Failure::Usage(format!("{NAME} needs a value")))?;
            found = Some((at..end, value));
        }
        at = end;
    }
    Ok(found)
}

/// The hosts of each play of a run of the file of Ansible `project`; none
/// with an option like `--list-tags`, which runs nothing. `None` if the entry
/// is no file of Ansible. `login` gets what the tasks need (inventory.md,
/// section 8).
pub fn select(
    login: &mut Login,
    project: &Project,
) -> Result<Option<Vec<BTreeSet<String>>>, Failure> {
    let Some(inventory) = project.inventory() else {
        return Ok(None);
    };
    let inventory = inventory.map_err(|e| Failure::Input(e.to_string()))?;
    if project.given().is_some_and(|given| given.shows) {
        return Ok(Some(Vec::new()));
    }
    elevate(login, project)?;
    let (gaps, notes): (Vec<_>, Vec<_>) = (inventory.report.iter()).partition(|l| l.is_gap());
    let accepted = |l: &&Line| project.accepts(Path::new(&l.file));
    let (accepted, gaps): (Vec<&Line>, Vec<&Line>) = gaps.into_iter().partition(accepted);
    let gaps: Vec<String> = gaps.iter().map(|l| format!("runcil: {l}")).collect();
    if !gaps.is_empty() {
        return Err(Failure::Refused(gaps.join("\n")));
    }
    if let Some(entry) = project.idle_inventory(inventory) {
        return Err(Failure::Refused(format!(
            "runcil: {}:{}:{}: ansible.accept: nothing of {} needs it, so remove the entry",
            relative(&project.root().join(rcl_project::MANIFEST)).display(),
            entry.line,
            entry.column,
            entry.path
        )));
    }
    // Each run leaves these hosts and values out.
    for gap in accepted {
        message(&format!("{gap} (accepted by ansible.accept)"));
    }
    for note in notes {
        message(&note.to_string());
    }
    let mut plays = Vec::new();
    // A role or a file of tasks has no play, and it is for every host.
    let each: Vec<_> = match project.plays() {
        [] => vec![None],
        plays => plays.iter().map(|play| Some(&play.hosts)).collect(),
    };
    for hosts in each {
        let place = hosts.map(|hosts| place(project, &hosts.file, hosts.line));
        let place = place.unwrap_or_default();
        let selected = inventory.select(hosts);
        let selected = selected.map_err(|reason| Failure::Input(format!("{place}: {reason}")))?;
        for name in &selected.unknown {
            message(&format!(
                "runcil: {place}: the inventory has no host and no group {name}"
            ));
        }
        plays.push(selected.hosts);
    }
    Ok(Some(plays))
}

/// What the program with the wrapper `wrapper` gets as its inventory, in the
/// layout of `docs/abi.md` of rnclang/runtime. `plays` has the hosts of each
/// play, from [`select`].
///
/// # Panics
///
/// If the project has no inventory that was read.
pub fn program_text(
    project: &Project,
    wrapper: Option<&Wrapper>,
    plays: &[BTreeSet<String>],
) -> String {
    let inventory = project.inventory().and_then(Result::ok);
    let inventory = inventory.expect("select read the inventory");
    let hosts: BTreeSet<&String> = plays.iter().flatten().collect();
    let params = wrapper.into_iter().flat_map(Wrapper::params_of_plays);
    let plays = plays.iter().zip(params);
    let plays: Vec<_> = plays
        .map(|(hosts, params)| serde_json::json!({"hosts": hosts, "params": params}))
        .collect();
    let given = project.given().map(|given| given.path.to_string_lossy());
    let places = inventory.places.iter();
    let places: Vec<_> = places.map(|o| (o.line, &*o.file, o.at)).collect();
    let text = serde_json::json!({
        "path": given,
        "text": inventory.text,
        "places": places,
        "hosts": hosts,
        "local": inventory.local,
        "plays": plays,
    });
    text.to_string()
}

/// A line of a file of the project, for a message.
fn place(project: &Project, file: &str, line: usize) -> String {
    let file = relative(&project.root().join(file));
    format!("{}:{line}", file.display())
}

/// Opens the session of the hosts through `sudo` if the tasks need the
/// password, and refuses the tasks that would then work as another user than
/// with Ansible (inventory.md, section 8.3).
fn elevate(login: &mut Login, project: &Project) -> Result<(), Failure> {
    let sudo = project.sudo();
    if login.sudo_user.is_some() && sudo.used {
        return Err(Failure::Input(
            "a task has become: true, and with --become-user its sudo would start from that user: leave the option out".into(),
        ));
    }
    // Another user than root of a task, and a variable that wins over it.
    let user = project.inventory().and_then(Result::ok);
    let user = user.and_then(|inventory| inventory.user.as_ref());
    if let Some(((file, line), task)) = user.zip(sudo.other.as_ref()) {
        let at = place(project, &task.file, task.line);
        return Err(Failure::Refused(format!(
            "runcil: {file}:{line}: ansible_become_user is not converted: it wins over become_user of the task at {at}"
        )));
    }
    let whole = login.sudo;
    if login.sudo_password && !whole {
        if !sudo.used {
            return Err(Failure::Usage(
                "--ask-become-password needs --become".into(),
            ));
        }
        login.sudo = true;
    }
    if !login.sudo {
        return Ok(());
    }
    let root = login.sudo_user.as_deref().unwrap_or("root");
    let option = match whole {
        true => "--become",
        false => "--ask-become-password",
    };
    let wrong = sudo.without.iter().filter_map(|task| {
        let about = match &task.why {
            Why::Local if whole => {
                let place = place(project, &task.file, task.line);
                return Some(format!(
                    "runcil: {place}: the task works on this machine, and with --become Ansible works through sudo here too: write become: false on the task"
                ));
            }
            Why::Local => return None,
            Why::Written => "has become: false".to_owned(),
            _ if !whole => "has no become: true".to_owned(),
            Why::User(user) if user != root => format!("has become_user: {user}"),
            Why::User(_) | Why::Silent => return None,
        };
        let place = place(project, &task.file, task.line);
        Some(format!(
            "runcil: {place}: the task {about}, and it would work as {root}: with {option}, the whole session of a host works through sudo"
        ))
    });
    let wrong: Vec<String> = wrong.collect();
    match wrong.is_empty() {
        true => Ok(()),
        false => Err(Failure::Refused(wrong.join("\n"))),
    }
}

/// A file with this text that no other process can open: it has no name any
/// more. The text can have values that are nobody else's business.
pub fn file(text: &str) -> Result<File, Failure> {
    let dir = crate::build::cache_dir()?;
    rcl_cache::private_dir(&dir)?;
    file_in(&dir, text)
}

fn file_in(dir: &Path, text: &str) -> Result<File, Failure> {
    let path = dir.join(format!("inventory-{}", std::process::id()));
    let open = || {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true).mode(0o600);
        options.open(&path)
    };
    let write = || {
        let mut file = match open() {
            // A process with this number ended before it removed the file.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                fs::remove_file(&path)?;
                open()?
            }
            file => file?,
        };
        fs::remove_file(&path)?;
        file.write_all(text.as_bytes())?;
        Ok(file)
    };
    write().map_err(|e: std::io::Error| Failure::Error(format!("{}: {e}", path.display())))
}

/// The option that gives the program the open file.
pub fn option(file: &File) -> String {
    format!("--runcil:inventory={}", file.as_raw_fd())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value of another option can look like `--inventory`.
    #[test]
    fn the_place_of_the_inventory() {
        let found = |args: &[&str]| match find(args) {
            Ok(found) => Ok(found.map(|(place, value)| (place, value.to_owned()))),
            Err(Failure::Usage(message)) => Err(message),
            Err(_) => panic!("another failure"),
        };
        let some = |place, value: &str| Ok(Some((place, value.to_owned())));
        assert_eq!(
            found(&["--forks", "2", "--inventory", "a"]),
            some(2..4, "a")
        );
        assert_eq!(found(&["--inventory=a", "--port", "1"]), some(0..1, "a"));
        assert_eq!(found(&["--limit", "--inventory", "b"]), Ok(None));
        assert_eq!(found(&["--", "--inventory", "b"]), Ok(None));
        let twice = found(&["--inventory=a", "--inventory", "b"]);
        assert_eq!(twice, Err("--inventory is given twice".into()));
        let none = found(&["--inventory"]);
        assert_eq!(none, Err("--inventory needs a value".into()));
    }

    /// The program starts with the file at its beginning, and no other program
    /// gets it.
    #[test]
    fn the_file_of_the_inventory() {
        let file = file_in(&std::env::temp_dir(), "hosts: {}\n");
        let mut file = file.unwrap_or_else(|_| panic!("no file"));
        let number = option(&file);
        let fd = number.rsplit('=').next().expect("a number").to_owned();
        let read = |inherit: bool| {
            let mut command = std::process::Command::new("sh");
            command.args(["-c", &format!("test -e /dev/fd/{fd}")]);
            if inherit {
                crate::descriptors::inherit(&mut command, &file);
            }
            command.status().expect("start sh").success()
        };
        assert!(read(true));
        assert!(!read(false));
        let mut text = String::new();
        std::io::Seek::rewind(&mut file).expect("rewind");
        file.read_to_string(&mut text).expect("read");
        assert_eq!(text, "hosts: {}\n");
    }
}
