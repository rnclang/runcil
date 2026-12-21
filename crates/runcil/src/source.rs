//! `runcil check` and `runcil fmt` (`spec/tool.md`, sections "check" and
//! "fmt").

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rcl_diag::{Diagnostic, Source};

use crate::{Failure, status};

/// Project options before the scenario path are consumed by the tool.
pub const PROJECT_OPTIONS: [&str; 3] = ["--project-root", "--max-file-size", "--max-project-size"];

pub fn project_option(
    options: &mut rcl_project::Options,
    name: &str,
    value: &str,
) -> Result<(), Failure> {
    if name == "--project-root" {
        if value.is_empty() {
            return Err(Failure::Usage("--project-root needs a directory".into()));
        }
        options.root = Some(PathBuf::from(value));
        return Ok(());
    }
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    let unit = match &value[digits..] {
        "" | "B" => 1,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        "TiB" => 1 << 40,
        _ => 0,
    };
    let bytes = value[..digits]
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .filter(|&n| n != 0)
        .ok_or_else(|| {
            Failure::Usage(format!(
                "{name} needs a positive size in B, KiB, MiB, GiB or TiB"
            ))
        })?;
    match name {
        "--max-file-size" => options.limits.file = bytes,
        "--max-project-size" => options.limits.project = bytes,
        _ => return Err(Failure::Usage(format!("unknown option {name}"))),
    }
    Ok(())
}

/// `runcil check path...`.
pub fn check(args: &[&str]) -> Result<u8, Failure> {
    let mut options = rcl_project::Options::default();
    let mut paths = Vec::new();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        if PROJECT_OPTIONS.contains(&key) {
            let value = inline
                .or_else(|| rest.next())
                .ok_or_else(|| Failure::Usage(format!("{key} needs a value")))?;
            project_option(&mut options, key, value)?;
        } else {
            paths.push(arg);
        }
    }
    let files = files(&paths, "check")?;
    let contracts = rcl_contract::spec();
    let profile = profile()?;
    let mut code = status::OK;
    for file in &files {
        if checked(file, &options, &contracts, &profile)?.is_none() {
            code = status::INVALID;
        }
    }
    Ok(code)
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
    let files = files(paths, "fmt")?;
    let mut code = status::OK;
    let mut out = std::io::stdout().lock();
    for file in &files {
        let (name, bytes) = read(file)?;
        let text = match rcl_fmt::format(&name, &bytes) {
            Ok(text) => text,
            Err(diags) => {
                let source = Source::new(name.as_str(), String::from_utf8_lossy(&bytes));
                report(&diags, &source);
                code = code.max(status::INVALID);
                continue;
            }
        };
        if text.as_bytes() == bytes {
            continue;
        }
        let written = match mode {
            Mode::Write => std::fs::write(file, &text)
                .map_err(|e| Failure::Error(format!("{name}: {e}")))
                .and_then(|()| writeln!(out, "{name}").map_err(io)),
            Mode::Check => {
                code = code.max(status::FAILED);
                writeln!(out, "{name}").map_err(io)
            }
            Mode::Diff => {
                let old = String::from_utf8_lossy(&bytes);
                let diff = similar::TextDiff::from_lines(old.as_ref(), text.as_str());
                let a = format!("{name} (as it is)");
                let b = format!("{name} (canonical)");
                write!(out, "{}", diff.unified_diff().header(&a, &b)).map_err(io)
            }
        };
        written?;
    }
    Ok(code)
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
        .map_err(|e| Failure::Error(format!("standard input: {e}")))?;
    let name = "<stdin>";
    match rcl_fmt::format(name, &bytes) {
        Ok(text) => {
            std::io::stdout().write_all(text.as_bytes()).map_err(io)?;
            Ok(status::OK)
        }
        Err(diags) => {
            report(&diags, &Source::new(name, String::from_utf8_lossy(&bytes)));
            Ok(status::INVALID)
        }
    }
}

/// The files that the paths of a command name: each file, and every `.rcl`
/// file below each directory, in the order of their paths. A path that does
/// not exist is an error of the command line.
pub fn files(paths: &[&str], command: &str) -> Result<Vec<PathBuf>, Failure> {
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
            let mut found = Vec::new();
            walk(path, &mut found, command != "doc")?;
            found.sort();
            out.extend(found);
        } else {
            out.push(path.to_path_buf());
        }
    }
    Ok(out)
}

/// The `.rcl` files below `dir`. Symbolic links to directories are not
/// followed.
fn walk(dir: &Path, out: &mut Vec<PathBuf>, follow_files: bool) -> Result<(), Failure> {
    let read = std::fs::read_dir(dir).map_err(|e| unreadable(dir, &e))?;
    for entry in read {
        let entry = entry.map_err(|e| unreadable(dir, &e))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| unreadable(&path, &e))?;
        if kind.is_dir() {
            walk(&path, out, follow_files)?;
        } else if (kind.is_file() || follow_files)
            && path.extension().is_some_and(|e| e == "rcl")
            && path
                .metadata()
                .map_err(|e| unreadable(&path, &e))?
                .is_file()
        {
            out.push(path);
        }
    }
    Ok(())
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

fn io(e: std::io::Error) -> Failure {
    Failure::Error(format!("standard output: {e}"))
}

/// A checked program and the directory that anchors its file names.
pub struct Input {
    pub checked: rcl_check::Checked,
    /// Resource contents captured by the same loader as the plan.
    pub store: rcl_plan::ResourceStore,
    pub root: PathBuf,
}

/// Check an entry with its imports against the target profile.
pub fn checked_plan(
    path: &Path,
    os: &str,
    options: &rcl_project::Options,
) -> Result<Option<Input>, Failure> {
    checked(path, options, &rcl_contract::spec(), &profile_of(os)?)
}

/// Check an entry and print its diagnostics, preserving the path as given.
pub fn checked(
    path: &Path,
    options: &rcl_project::Options,
    contracts: &[rcl_contract::Contract],
    profile: &rcl_contract::Profile,
) -> Result<Option<Input>, Failure> {
    Ok(
        checked_project(path, options, contracts, profile)?.map(|(project, checked)| Input {
            checked,
            root: project.root().to_path_buf(),
            store: project.into_resources(),
        }),
    )
}

/// Keep the checked syntax available to commands that describe the source.
pub fn checked_project(
    path: &Path,
    options: &rcl_project::Options,
    contracts: &[rcl_contract::Contract],
    profile: &rcl_contract::Profile,
) -> Result<Option<(rcl_project::Project, rcl_check::Checked)>, Failure> {
    let project = rcl_project::Project::load(path, options).map_err(|e| unreadable(path, &e))?;
    let root = project.root().to_path_buf();
    match project.check(contracts, profile) {
        Ok(checked) => Ok(Some((project, checked))),
        Err(mut diags) => {
            // Keep the command's spelling for its entry. Never relabel
            // diagnostics from an imported file with the name of the caller.
            let display = |name: &str| -> Arc<str> {
                if name == project.entry() {
                    path.to_string_lossy().into()
                } else {
                    let p = root.join(name);
                    let cwd = std::env::current_dir().ok();
                    cwd.as_deref()
                        .and_then(|d| p.strip_prefix(d).ok())
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .into()
                }
            };
            for group in diags.chunk_by_mut(|a, b| a.position.file == b.position.file) {
                let name = group[0].position.file.clone();
                let file = display(&name);
                let text = project.source(&name).map_or("", Source::text);
                for d in group.iter_mut() {
                    d.position.file = file.clone();
                    if let Some(note) = &mut d.second {
                        note.position.file = display(&note.position.file);
                    }
                }
                report(group, &Source::new(file, text));
            }
            Ok(None)
        }
    }
}

/// The profile of this machine.
pub fn profile() -> Result<rcl_contract::Profile, Failure> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    profile_of(os)
}

/// The profile of the operating system `os`, such as `linux`.
pub fn profile_of(os: &str) -> Result<rcl_contract::Profile, Failure> {
    rcl_contract::profile(os)
        .ok_or_else(|| Failure::Error(format!("the specification has no profile for {os}")))
}

/// Prints diagnostics on standard error, with colors on a terminal.
pub fn report(diags: &[Diagnostic], source: &Source) {
    let color = std::io::stderr().is_terminal()
        && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
    let mut err = std::io::stderr().lock();
    for d in diags {
        let _ = write!(err, "{}", d.render(std::slice::from_ref(source), color));
    }
}
