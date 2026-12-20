//! `runcil check` and `runcil fmt` (`spec/tool.md`, sections "check" and
//! "fmt").

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rcl_diag::{Diagnostic, Source};

use crate::{Failure, status};

/// `runcil check path...`.
pub fn check(args: &[&str]) -> Result<u8, Failure> {
    let files = files(args, "check")?;
    let contracts = rcl_contract::spec();
    let profile = profile()?;
    let mut code = status::OK;
    for file in &files {
        let (name, bytes) = read(file)?;
        let parsed = rcl_syntax::parse(&name, &bytes);
        if let Err(diags) = rcl_check::check(&parsed, &contracts, &profile) {
            report(&diags, &parsed.source);
            code = code.max(status::INVALID);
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
fn files(paths: &[&str], command: &str) -> Result<Vec<PathBuf>, Failure> {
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
            let mut found = Vec::new();
            walk(path, &mut found)?;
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
fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), Failure> {
    let read = std::fs::read_dir(dir).map_err(|e| unreadable(dir, &e))?;
    for entry in read {
        let entry = entry.map_err(|e| unreadable(dir, &e))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| unreadable(&path, &e))?;
        if kind.is_dir() {
            walk(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rcl") && path.is_file() {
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

/// A standalone scenario is rooted in its own directory. Keep only the
/// entry name in the plan, including all its positions. A diagnostic of
/// the command still refers to the path the user gave.
pub fn checked_plan(path: &Path, os: &str) -> Result<Option<rcl_plan::Plan>, Failure> {
    let (name, bytes) = read(path)?;
    let profile = profile_of(os)?;
    let entry = path.file_name().unwrap_or_default().to_string_lossy();
    let parsed = rcl_syntax::parse(&entry, &bytes);
    match rcl_check::check(&parsed, &rcl_contract::spec(), &profile) {
        Ok(plan) => Ok(Some(plan)),
        Err(mut diags) => {
            let file: Arc<str> = name.into();
            for d in &mut diags {
                d.position.file = file.clone();
                if let Some(note) = &mut d.second {
                    note.position.file = file.clone();
                }
            }
            report(&diags, &Source::new(file, parsed.source.text()));
            Ok(None)
        }
    }
}

/// The profile of this machine.
fn profile() -> Result<rcl_contract::Profile, Failure> {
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
