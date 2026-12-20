//! The command `runcil`: checks, formats, lints, runs and builds Runcil
//! scenarios.

use std::path::PathBuf;
use std::process::ExitCode;

use rcl_toolchain::{Entry, Kind, Part, Target, Toolchain};

const USAGE: &str = "usage: runcil <command> [arguments]

Commands:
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

Variables: RUNCIL_CACHE names the cache directory. RUNCIL_TOOLCHAIN names
directories with unpacked packs and kits, separated by ':', which are used
first and are not verified. RUNCIL_OFFLINE=1 forbids downloads.
";

/// The exit status of a command that failed.
const FAILURE: u8 = 1;
/// The exit status of a command line that is not valid.
const USAGE_ERROR: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        [] | ["help" | "--help" | "-h"] => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        ["toolchain", rest @ ..] => toolchain(rest),
        _ => Err(Failure::Usage(format!(
            "unknown command {:?}",
            args.join(" ")
        ))),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(msg)) => {
            eprintln!("runcil: {msg}\n\n{USAGE}");
            ExitCode::from(USAGE_ERROR)
        }
        Err(Failure::Error(msg)) => {
            eprintln!("runcil: {msg}");
            ExitCode::from(FAILURE)
        }
        Err(Failure::Reported) => ExitCode::from(FAILURE),
    }
}

/// Why a command failed.
enum Failure {
    /// The command line is not valid.
    Usage(String),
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

/// `runcil toolchain …`.
fn toolchain(args: &[&str]) -> Result<(), Failure> {
    let (command, rest) = args
        .split_first()
        .ok_or_else(|| Failure::Usage("toolchain needs a command".to_owned()))?;
    let mut offline = false;
    let mut target = None;
    let mut all = false;
    let mut files = Vec::new();
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        match (*command, *arg) {
            ("fetch", "--offline") => offline = true,
            ("fetch", "--all") => all = true,
            ("fetch", "--target") => {
                let name = rest
                    .next()
                    .ok_or_else(|| Failure::Usage("--target needs os/arch".to_owned()))?;
                target = Some(Target::parse(name).map_err(|e| Failure::Usage(e.0))?);
            }
            ("install", file) if !file.starts_with('-') => files.push(PathBuf::from(file)),
            _ => {
                return Err(Failure::Usage(format!(
                    "unknown argument {arg:?} of toolchain {command}"
                )));
            }
        }
    }
    if all && target.is_some() {
        return Err(Failure::Usage(
            "toolchain fetch takes --target or --all, not both".to_owned(),
        ));
    }
    let cache = rcl_cache::dir().map_err(Failure::Error)?;
    let toolchain = Toolchain::from_env(&cache, offline)?;
    match *command {
        "list" => {
            let entries = toolchain.list()?;
            if entries.is_empty() {
                eprintln!("runcil: no pack and no kit: toolchain.lock of this runcil names none");
            }
            let rows: Vec<[String; 4]> = entries.iter().map(row).collect();
            print_rows(&rows);
            warn(entries.iter().filter_map(|e| match e {
                Entry::Present(p) => Some(p),
                Entry::Missing(..) => None,
            }));
            Ok(())
        }
        "fetch" => {
            let targets: Vec<Target> = if all {
                Target::all().collect()
            } else {
                vec![target.map_or_else(Target::host, Ok)?]
            };
            let parts = toolchain.fetch(&targets)?;
            let rows: Vec<[String; 4]> = parts.iter().map(part_row).collect();
            print_rows(&rows);
            Ok(())
        }
        "install" => {
            if files.is_empty() {
                return Err(Failure::Usage(
                    "toolchain install needs one archive or more".to_owned(),
                ));
            }
            let mut failed = false;
            for file in &files {
                match toolchain.install(file) {
                    Ok(part) => print_rows(&[part_row(&part)]),
                    Err(e) => {
                        eprintln!("runcil: {e}");
                        failed = true;
                    }
                }
            }
            if failed {
                Err(Failure::Reported)
            } else {
                Ok(())
            }
        }
        "verify" => {
            let parts = toolchain.present()?;
            if parts.is_empty() {
                eprintln!("runcil: no part is present");
            }
            let mut failed = false;
            for part in &parts {
                let problems = part.verify();
                let state = if problems.is_empty() { "ok" } else { "failed" };
                println!(
                    "{state} {} {} {}",
                    part.kind,
                    part.label(),
                    part.dir.display()
                );
                for p in &problems {
                    println!("  {p}");
                }
                failed |= !problems.is_empty();
            }
            if failed {
                Err(Failure::Reported)
            } else {
                Ok(())
            }
        }
        other => Err(Failure::Usage(format!("unknown command toolchain {other}"))),
    }
}

/// A line of `toolchain list`: the kind, the target or host, the source and
/// the place.
fn row(entry: &Entry) -> [String; 4] {
    match entry {
        Entry::Present(part) => part_row(part),
        Entry::Missing(archive, url) => {
            let label = Target::all()
                .find_map(|t| match archive.kind {
                    Kind::Pack if t.pack_archive() == archive.name => Some(t.name()),
                    Kind::Kit if t.kit_archive() == archive.name => Some(t.kit_host()),
                    _ => None,
                })
                .map_or_else(|| archive.name.clone(), str::to_owned);
            [
                archive.kind.to_string(),
                label,
                "missing".to_owned(),
                url.clone(),
            ]
        }
    }
}

fn part_row(part: &Part) -> [String; 4] {
    [
        part.kind.to_string(),
        part.label(),
        part.source.as_str().to_owned(),
        part.dir.display().to_string(),
    ]
}

/// Prints rows with their columns aligned.
fn print_rows(rows: &[[String; 4]]) {
    let mut widths = [0; 3];
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    for [a, b, c, d] in rows {
        println!(
            "{a:<wa$}  {b:<wb$}  {c:<wc$}  {d}",
            wa = widths[0],
            wb = widths[1],
            wc = widths[2]
        );
    }
}

/// Prints the warning of every part that is not verified.
fn warn<'a>(parts: impl Iterator<Item = &'a Part>) {
    for warning in parts.filter_map(Part::warning) {
        eprintln!("runcil: {warning}");
    }
}
