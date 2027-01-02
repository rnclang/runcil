//! `runcil check` and `runcil fmt` (`spec/tool.md`, sections "check" and
//! "fmt").

use std::collections::HashSet;
use std::io::{Error, ErrorKind, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rcl_contract::Target;
use rcl_diag::{Diagnostic, Severity, Source};
use rcl_project::{Connect, Login, Project, Wrapper};

use crate::print::{message, print};
use crate::{Failure, output, status};

/// Project options before the scenario path are consumed by the tool.
pub const PROJECT_OPTIONS: [&str; 5] = [
    "--project-root",
    "--role-dir",
    "--collection",
    "--max-file-size",
    "--max-project-size",
];

pub fn project_option(
    options: &mut rcl_project::Options,
    name: &str,
    value: &str,
) -> Result<(), Failure> {
    if matches!(name, "--role-dir" | "--collection") {
        if value.is_empty() || value.starts_with('-') {
            return Err(Failure::Usage(format!("{name} needs a directory")));
        }
        let dirs = match name {
            "--collection" => &mut options.collections,
            _ => &mut options.role_dirs,
        };
        dirs.push(PathBuf::from(value));
        return Ok(());
    }
    if name == "--project-root" {
        if value.is_empty() {
            return Err(Failure::Usage("--project-root needs a directory".into()));
        }
        options.root = Some(PathBuf::from(value));
        return Ok(());
    }
    let bytes = rcl_project::parse_size(value).ok_or_else(|| {
        Failure::Usage(format!(
            "{name} needs a positive size in B, KiB, MiB, GiB or TiB"
        ))
    })?;
    match name {
        "--max-file-size" => options.max_file_size = Some(bytes),
        "--max-project-size" => options.max_project_size = Some(bytes),
        _ => return Err(Failure::Usage(format!("unknown option {name}"))),
    }
    Ok(())
}

/// The build target of `--target=os/arch` (tool.md, section "The build
/// target").
pub fn target_option(value: &str) -> Result<Target, Failure> {
    Target::parse(value).ok_or_else(|| {
        let names: Vec<_> = rcl_contract::target::FIELDS
            .iter()
            .map(|(field, values)| format!("{field} {}", values.join(" or ")))
            .collect();
        Failure::Usage(format!(
            "--target {value:?}: the build target is os/arch, with {}",
            names.join(" and ")
        ))
    })
}

/// The name of a profile of `--os=name` (tool.md, section "The profile of
/// a session").
pub fn os_option(value: &str) -> Result<String, Failure> {
    let profiles = rcl_contract::profiles();
    if profiles.iter().any(|p| p.name == value) {
        return Ok(value.to_owned());
    }
    let names: Vec<_> = profiles.iter().map(|p| p.name.as_str()).collect();
    Err(Failure::Usage(format!(
        "--os {value:?} names no profile; the profiles are {}",
        names.join(" and ")
    )))
}

/// The build target of `command`: the one that `--target` names, or this
/// machine. A machine that the language does not list needs `--target`.
pub fn target_or_host(target: Option<Target>, command: &str) -> Result<Target, Failure> {
    match target {
        Some(target) => Ok(target),
        None => Target::host().ok_or_else(|| {
            Failure::Usage(format!(
                "this machine is no build target of the language, so {command} needs --target"
            ))
        }),
    }
}

/// `runcil check path...`.
pub fn check(args: &[&str]) -> Result<u8, Failure> {
    let mut options = rcl_project::Options::default();
    let mut target = None;
    let mut os = None;
    let mut paths = Vec::new();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        if PROJECT_OPTIONS.contains(&key) || key == "--target" || key == "--os" {
            let value = inline
                .or_else(|| rest.next())
                .ok_or_else(|| Failure::Usage(format!("{key} needs a value")))?;
            if key == "--target" {
                target = Some(target_option(value)?);
            } else if key == "--os" {
                os = Some(os_option(value)?);
            } else {
                project_option(&mut options, key, value)?;
            }
        } else {
            paths.push(arg);
        }
    }
    let files = files(&paths, "check")?;
    let named = named(&paths);
    let mut failures = Failures::default();
    let target = target_or_host(target, "check")?;
    let contracts = rcl_contract::spec();
    let profiles = profiles_of(&target, os)?;
    let mut code = status::OK;
    for file in files {
        let result = file.and_then(|file| {
            let named = named.contains(&file);
            let checked = entry(&file, &target, named, &options, &contracts, &profiles)?;
            if let Entry::Valid(valid) = &checked {
                count_notes(&file.to_string_lossy(), valid.0.notes().len());
            }
            Ok(checked)
        });
        code = code.max(match result {
            Ok(Entry::Invalid) => status::INVALID,
            Ok(_) => status::OK,
            Err(failure) => failures.add(failure),
        });
    }
    Ok(code)
}

/// A note of the converter with its place.
pub fn shown(project: &Project, note: &rcl_project::Remark) -> String {
    let file = relative(&project.root().join(&note.file));
    format!("{}:{}: note: {}", file.display(), note.line, note.text)
}

/// Says how many notes the converter has about the files of Ansible that
/// `entry` is or imports (tool.md, section "Files of Ansible in an import").
pub fn count_notes(entry: &str, count: usize) {
    let notes = match count {
        0 => return,
        1 => "1 note".to_owned(),
        n => format!("{n} notes"),
    };
    message(&format!(
        "runcil: {entry}: {notes} about files of Ansible: runcil lint shows them"
    ));
}

/// The errors of single files, for a command that goes on with the next one.
/// An error of the project concerns each of its files and is printed once.
#[derive(Default)]
pub struct Failures(HashSet<String>);

impl Failures {
    /// Prints the error of a file and gives its status.
    pub fn add(&mut self, failure: Failure) -> u8 {
        let (text, code) = failure.report("");
        if !self.0.contains(&text) {
            message(&text);
            self.0.insert(text);
        }
        code
    }
}

/// The files that a command names directly, not through a directory. The
/// target leaves out a file that only a directory selects.
pub fn named(paths: &[&str]) -> HashSet<PathBuf> {
    paths.iter().map(PathBuf::from).collect()
}

/// `runcil fmt`, with `--check`, `--diff` or `-`.
pub fn fmt(args: &[&str]) -> Result<u8, Failure> {
    let (mode, paths) = match args {
        ["-"] => return fmt_stdin(),
        ["--check", rest @ ..] => (Mode::Check, rest),
        ["--diff", rest @ ..] => (Mode::Diff, rest),
        rest => (Mode::Write, rest),
    };
    if paths.contains(&"-") {
        return Err(Failure::Usage(
            "fmt -: - must be the only argument".to_owned(),
        ));
    }
    let mut failures = Failures::default();
    let mut code = status::OK;
    for file in files(paths, "fmt")? {
        let result = file.and_then(|file| fmt_file(mode, &file));
        code = code.max(result.unwrap_or_else(|failure| failures.add(failure)));
    }
    Ok(code)
}

/// `runcil fmt` for one file.
fn fmt_file(mode: Mode, file: &Path) -> Result<u8, Failure> {
    let (name, bytes) = read(file)?;
    let text = match rcl_fmt::format(&name, &bytes) {
        Ok(text) => text,
        Err(diags) => {
            let source = Source::new(name.as_str(), String::from_utf8_lossy(&bytes));
            report(&diags, &source);
            return Ok(status::INVALID);
        }
    };
    if text.as_bytes() == bytes {
        return Ok(status::OK);
    }
    match mode {
        Mode::Write => {
            output::rewrite(file, text.as_bytes())
                .map_err(|e| Failure::Input(format!("{name}: {e}")))?;
            print(&format!("{name}\n"))?;
            Ok(status::OK)
        }
        Mode::Check => {
            print(&format!("{name}\n"))?;
            Ok(status::FAILED)
        }
        Mode::Diff => {
            let old = String::from_utf8_lossy(&bytes);
            let diff = similar::TextDiff::from_lines(old.as_ref(), text.as_str());
            let a = format!("{name} (as it is)");
            let b = format!("{name} (canonical)");
            print(&diff.unified_diff().header(&a, &b).to_string())?;
            Ok(status::OK)
        }
    }
}

/// What `fmt` does with a file that is not canonical.
#[derive(Clone, Copy)]
enum Mode {
    Write,
    Check,
    Diff,
}

/// `runcil fmt -`.
fn fmt_stdin() -> Result<u8, Failure> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .read_to_end(&mut bytes)
        .map_err(|e| Failure::Input(format!("standard input: {e}")))?;
    let name = "<stdin>";
    match rcl_fmt::format(name, &bytes) {
        Ok(text) => {
            print(&text)?;
            Ok(status::OK)
        }
        Err(diags) => {
            report(&diags, &Source::new(name, String::from_utf8_lossy(&bytes)));
            Ok(status::INVALID)
        }
    }
}

/// The directory with the packages of a project (project.md, section 6).
const PACKAGES: &str = ".runcil";

/// The files that the paths of a command name: each file, and every `.rcl`
/// file below each directory, in the order of their paths. The directory of a
/// role of Ansible is one entry for the commands that check a scenario. Another
/// directory selects no file below a directory named `.runcil`: the packages there stay
/// as they were fetched. A path that does not exist is an error of the
/// command line. A place below a directory that cannot be read stands in the
/// list with its error.
pub fn files(paths: &[&str], command: &str) -> Result<Vec<Result<PathBuf, Failure>>, Failure> {
    if paths.is_empty() {
        return Err(Failure::Usage(format!("{command} needs a path")));
    }
    let mut out = Vec::new();
    for path in paths {
        if path.starts_with('-') {
            return Err(Failure::Usage(format!(
                "unknown option {path:?} of {command}"
            )));
        }
        let path = Path::new(path);
        let meta = std::fs::metadata(path).map_err(|e| unreadable(path, &e))?;
        if meta.is_dir() {
            if command == "doc" && path.is_symlink() {
                return Err(Failure::Input(format!(
                    "{}: doc cannot follow a directory link",
                    path.display()
                )));
            }
            if matches!(command, "check" | "doc" | "lint") && rcl_project::is_role(path) {
                out.push(Ok(path.to_path_buf()));
                continue;
            }
            let mut found = Vec::new();
            if path.iter().all(|part| part != PACKAGES) {
                walk(path, &mut found, command != "doc");
            }
            found.sort_by(|(a, _), (b, _)| a.cmp(b));
            out.extend(found.into_iter().map(|(path, error)| match error {
                None => Ok(path),
                Some(e) => Err(unreadable(&path, &e)),
            }));
        } else {
            out.push(Ok(path.to_path_buf()));
        }
    }
    Ok(out)
}

/// The `.rcl` files below `dir`, without those of packages, and the places
/// that cannot be read, with their errors. Symbolic links to directories are
/// not followed. A link that points nowhere is no file. Emacs makes one next
/// to a file that it edits.
fn walk(dir: &Path, out: &mut Vec<(PathBuf, Option<Error>)>, follow_files: bool) {
    let entries = std::fs::read_dir(dir).and_then(|read| read.collect::<Result<Vec<_>, _>>());
    let entries = match entries {
        Ok(entries) => entries,
        Err(e) => return out.push((dir.to_owned(), Some(e))),
    };
    for entry in entries {
        let path = entry.path();
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(e) => {
                out.push((path, Some(e)));
                continue;
            }
        };
        if kind.is_dir() {
            if entry.file_name() != PACKAGES {
                walk(&path, out, follow_files);
            }
        } else if (kind.is_file() || follow_files) && path.extension().is_some_and(|e| e == "rcl") {
            match path.metadata() {
                Ok(meta) if meta.is_file() => out.push((path, None)),
                Ok(_) => {}
                Err(e)
                    if e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(libc::ELOOP) => {
                }
                Err(e) => out.push((path, Some(e))),
            }
        }
    }
}

/// The name of a file for diagnostics and its bytes. A file that cannot be
/// read ends the command with the status 2.
pub fn read(path: &Path) -> Result<(String, Vec<u8>), Failure> {
    let bytes = std::fs::read(path).map_err(|e| unreadable(path, &e))?;
    Ok((path.display().to_string(), bytes))
}

pub fn unreadable(path: &Path, e: &std::io::Error) -> Failure {
    Failure::Input(format!("{}: {e}", path.display()))
}

/// Loads the project of the entry `path`. Each error of its manifest has its
/// place in the file (project.md, section 1).
pub fn load(
    path: &Path,
    target: &Target,
    options: &rcl_project::Options,
) -> Result<rcl_project::Project, Failure> {
    rcl_project::Project::load(path, target, options).map_err(|e| not_loaded(path, e))
}

/// The failure of a project that cannot be loaded.
pub fn not_loaded(path: &Path, error: rcl_project::LoadError) -> Failure {
    use rcl_project::LoadError;
    match error {
        LoadError::Entry(error) => unreadable(path, &error),
        LoadError::Unreadable(path, error) => unreadable(&relative(&path), &error),
        LoadError::Manifest(path, errors) => {
            let path = relative(&path);
            let lines: Vec<_> = errors
                .iter()
                .map(|error| format!("{}:{error}", path.display()))
                .collect();
            Failure::Refused(lines.join("\n"))
        }
    }
}

/// A checked program and the directory that anchors its file names.
pub struct Input {
    pub checked: rcl_check::Checked,
    /// Resource contents captured by the same loader as the plan.
    pub store: rcl_plan::ResourceStore,
    pub root: PathBuf,
    /// The files of the project that the loader read, by their names below
    /// the root.
    pub files: Vec<String>,
    /// The wrapper of a run over an inventory, which is the scenario of
    /// `checked` then.
    pub wrapper: Option<Wrapper>,
    /// The inventory for the program, if the tool read it for a file of
    /// Ansible.
    pub inventory: Option<String>,
    /// Values of the local host, for the argument file of a single run.
    pub local_arguments: Option<String>,
    pub manifest: rcl_project::Manifest,
    /// The number of the notes about files of Ansible.
    pub notes: usize,
    /// The notes that only a run has, each with its place.
    pub run_notes: Vec<String>,
}

/// What `run` asks of its entry.
#[derive(Default)]
pub struct Run<'a> {
    /// The options of a run with `--inventory`: a scenario without a parameter
    /// of the type `Inventory` then runs through the wrapper of inventory.md,
    /// section 5.
    pub login: Option<&'a Login>,
    /// The program only shows its options or its tags.
    pub shows: bool,
}

/// Check an entry with its imports for `target`, with its profile, for a build
/// or for a run.
pub fn checked_plan(
    path: &Path,
    target: &Target,
    options: &rcl_project::Options,
    run: Option<&Run<'_>>,
) -> Result<Option<Input>, Failure> {
    let project = load(path, target, options)?;
    let mut login = run.and_then(|run| run.login).cloned();
    if let Some(login) = &mut login {
        login.connect = login
            .connect
            .or(project.manifest().connect)
            .or_else(|| (!project.plays().is_empty()).then_some(Connect::Lazy));
    }
    if run.is_some_and(|run| !run.shows) {
        works_here(&project, login.is_some())?;
    }
    let inventory = match &mut login {
        Some(login) => crate::inventory::select(login, &project)?,
        None => None,
    };
    let login = login.as_ref().filter(|_| !project.takes_inventory());
    // The steps of a scenario in the wrapper work on the hosts, and they
    // have one profile (inventory.md, section 5.5).
    let os = login.map(|l| l.os.clone().unwrap_or_else(|| "linux".to_owned()));
    let Some(checked) = checked_entry(path, &project, target, os)? else {
        return Ok(None);
    };
    let Some(login) = login else {
        let inventory =
            inventory.map(|plays| crate::inventory::program_text(&project, None, &plays));
        let mut input = Input::from((project, checked));
        input.inventory = inventory;
        return Ok(Some(input));
    };

    let entry = checked.plan;
    let wrapper = Wrapper::new(&entry, login, project.plays());
    let inventory =
        inventory.map(|plays| crate::inventory::program_text(&project, Some(&wrapper), &plays));
    let (project, mut checked) = wrapped(path, &wrapper, target, options)?;
    wrapper.complete(&entry, &mut checked.plan);
    let mut input = Input::from((project, checked));
    input.wrapper = Some(wrapper);
    input.inventory = inventory;
    Ok(Some(input))
}

/// What `inventory args` builds for a scenario.
pub struct HostArguments {
    pub plan: rcl_plan::Plan,
    pub store: rcl_plan::ResourceStore,
    /// The parameters of the scenario without a default.
    pub required: Vec<String>,
}

/// Checks an entry as for a run over an inventory whose hosts have the profile
/// `os`, and writes the scenario that gives the arguments of one host.
pub fn host_arguments(
    path: &Path,
    target: &Target,
    options: &rcl_project::Options,
    os: Option<String>,
    json: bool,
) -> Result<Option<HostArguments>, Failure> {
    let project = load(path, target, options)?;
    let os = os.unwrap_or_else(|| "linux".to_owned());
    let Some(checked) = checked_entry(path, &project, target, Some(os))? else {
        return Ok(None);
    };
    if project.takes_inventory() {
        return Err(Failure::Input(format!(
            "{}: the scenario takes the whole inventory, and no host has arguments of its own",
            path.display()
        )));
    }
    let entry = checked.plan;
    let wrapper = Wrapper::arguments(&entry, json);
    let (project, mut checked) = wrapped(path, &wrapper, target, options)?;
    Ok(Some(HostArguments {
        required: Wrapper::leave_out(&entry, &mut checked.plan),
        plan: checked.plan,
        store: project.into_resources(),
    }))
}

/// Checks the entry `path` of `project`, and prints its errors. `os` is the
/// profile of the hosts of an inventory.
fn checked_entry(
    path: &Path,
    project: &Project,
    target: &Target,
    os: Option<String>,
) -> Result<Option<rcl_check::Checked>, Failure> {
    let contracts = rcl_contract::spec();
    let checked = match project.check_profiles(&contracts, &profiles_of(target, os)?) {
        Ok(checked) => checked,
        Err(diags) => {
            report_project(project, path, diags);
            return Ok(None);
        }
    };
    // Nothing binds a session that the entry scenario requires, so it is an
    // error of the arguments (sessions.md, section 3).
    let declarations = &project.entry_syntax().file.declarations;
    let required = declarations.iter().find_map(|d| match d {
        rcl_syntax::ast::Decl::Session(s) => Some(s.name.name.clone()),
        _ => None,
    });
    if let Some(name) = required {
        return Err(Failure::Input(format!(
            "{}: the scenario requires the session {name}, which nothing binds",
            path.display()
        )));
    }
    Ok(Some(checked))
}

/// The project of the entry `path` inside of `wrapper`, and its plan.
fn wrapped(
    path: &Path,
    wrapper: &Wrapper,
    target: &Target,
    options: &rcl_project::Options,
) -> Result<(Project, rcl_check::Checked), Failure> {
    let project =
        Project::wrapped(path, wrapper, target, options).map_err(|e| not_loaded(path, e))?;
    let checked = project
        .check_profiles(&rcl_contract::spec(), &profiles_of(target, None)?)
        .map_err(|diags| {
            // The entry scenario passed the check, so this is an error of
            // this program.
            let lines: Vec<_> = diags.iter().map(ToString::to_string).collect();
            Failure::Error(format!(
                "the wrapper of the run over an inventory is wrong: {}",
                lines.join("; ")
            ))
        })?;
    Ok((project, checked))
}

/// Whether a run can have the plays of the entry (tool.md, section "Files of
/// Ansible as the entry"). `inventory` says that it has one. Without it, the
/// run is on this machine.
fn works_here(project: &Project, inventory: bool) -> Result<(), Failure> {
    let plays = project.plays();
    let remote = plays.iter().find(|play| !play.hosts.local);
    let (hosts, reason) = match (remote, plays) {
        (None, []) => return Ok(()),
        (Some(_), _) if inventory => return Ok(()),
        (None, _) if !inventory => return Ok(()),
        (None, [play]) => (
            &play.hosts,
            "the play works on this machine, so the run takes no --inventory".to_owned(),
        ),
        (None, [play, ..]) => (
            &play.hosts,
            "every play works on this machine, so the run takes no --inventory".to_owned(),
        ),
        (Some(play), _) => {
            let hosts = match &play.hosts.entries {
                Some(entries) if !entries.is_empty() => format!("the hosts {}", entries.join(", ")),
                _ => "other hosts".to_owned(),
            };
            let reason = format!(
                "the play is for {hosts}, and the run would change this machine: \
                 only a play with hosts: localhost or connection: local does that"
            );
            (&play.hosts, reason)
        }
    };
    let file = relative(&project.root().join(&hosts.file));
    let place = format!("{}:{}", file.display(), hosts.line);
    Err(Failure::Input(format!("{place}: {reason}")))
}

impl From<(rcl_project::Project, rcl_check::Checked)> for Input {
    fn from((project, checked): (rcl_project::Project, rcl_check::Checked)) -> Self {
        let run_notes = project.run_notes().iter();
        Input {
            run_notes: run_notes.map(|note| shown(&project, note)).collect(),
            checked,
            root: project.root().to_path_buf(),
            manifest: project.manifest().clone(),
            notes: project.notes().len(),
            files: project.files().map(str::to_owned).collect(),
            local_arguments: project.local_arguments().map(str::to_owned),
            store: project.into_resources(),
            wrapper: None,
            inventory: None,
        }
    }
}

/// What the check of one entry gave.
pub enum Entry {
    /// The entry and its imports passed the check. The syntax stays for the
    /// commands that describe the source.
    Valid(Box<(rcl_project::Project, rcl_check::Checked)>),
    /// The entry has errors, and they are printed.
    Invalid,
    /// A directory selected the entry, and the target excludes it.
    LeftOut,
}

/// Check an entry for `target` and print its diagnostics, preserving the
/// path as given. An entry that the target excludes is `RCL2108` when the
/// command names it, and is left out when only a directory selects it.
pub fn entry(
    path: &Path,
    target: &Target,
    named: bool,
    options: &rcl_project::Options,
    contracts: &[rcl_contract::Contract],
    profiles: &rcl_contract::Profiles,
) -> Result<Entry, Failure> {
    let project = load(path, target, options)?;
    if project.excluded() && !named {
        return Ok(Entry::LeftOut);
    }
    match project.check_profiles(contracts, profiles) {
        Ok(checked) => Ok(Entry::Valid(Box::new((project, checked)))),
        Err(diags) => {
            report_project(&project, path, diags);
            Ok(Entry::Invalid)
        }
    }
}

/// The profiles of a check for `target`: the program has the profile of
/// its operating system, a session the profile of its machine, and `os`
/// of `--os` names the profile of the target of each entry file.
pub fn profiles_of(target: &Target, os: Option<String>) -> Result<rcl_contract::Profiles, Failure> {
    let mut profiles = rcl_contract::Profiles::spec(target.os()).ok_or_else(|| {
        Failure::Error(format!(
            "the specification has no profile for {}",
            target.os()
        ))
    })?;
    profiles.target = os;
    Ok(profiles)
}

/// Prints the diagnostics of the project of the entry `path`, in the
/// files where they are. The entry keeps the spelling of the command, and
/// another file is named from the working directory. A file of `std/` that is
/// compiled into the tool keeps its name, because it has no path.
pub fn report_project(project: &rcl_project::Project, path: &Path, mut diags: Vec<Diagnostic>) {
    let root = project.root();
    let files: HashSet<&str> = project.files().collect();
    // Never relabel diagnostics from an imported file with the name of the
    // caller. A file of the project and one of `std/` can have the same path.
    let mut names: Vec<(Arc<str>, Arc<str>)> = Vec::new();
    let mut sources = Vec::new();
    let mut show = |file: &mut Arc<str>| {
        if let Some((_, name)) = names.iter().find(|(from, _)| Arc::ptr_eq(from, file)) {
            *file = name.clone();
            return;
        }
        let (source, standard) = project.source(file).unzip();
        let name: Arc<str> = if standard == Some(true) {
            (&**file).into()
        } else if **file == *project.entry() {
            path.to_string_lossy().into()
        } else if files.contains(&**file) {
            relative(&root.join(&**file)).to_string_lossy().into()
        } else {
            (&**file).into()
        };
        sources.push(Source::new(name.clone(), source.map_or("", Source::text)));
        names.push((std::mem::replace(file, name.clone()), name));
    };
    for d in &mut diags {
        show(&mut d.position.file);
        if let Some(note) = &mut d.second {
            show(&mut note.position.file);
        }
    }
    for d in &diags {
        render(d, &sources, Severity::Error);
    }
}

/// `path` from the working directory, if it is below it.
pub fn relative(path: &Path) -> PathBuf {
    let cwd = std::env::current_dir().ok();
    cwd.as_deref()
        .and_then(|d| path.strip_prefix(d).ok())
        .unwrap_or(path)
        .to_path_buf()
}

/// Prints diagnostics on standard error, with colors on a terminal.
pub fn report(diags: &[Diagnostic], source: &Source) {
    report_as(diags, source, Severity::Error);
}

/// [`report`] with the word of `severity`.
pub fn report_as(diags: &[Diagnostic], source: &Source, severity: Severity) {
    for d in diags {
        render(d, std::slice::from_ref(source), severity);
    }
}

/// Prints a diagnostic with the lines of the `sources` that hold it.
fn render(d: &Diagnostic, sources: &[Source], severity: Severity) {
    let color = std::io::stderr().is_terminal()
        && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
    let text = d.render_as(severity, sources, color);
    let _ = write!(std::io::stderr().lock(), "{text}");
}
