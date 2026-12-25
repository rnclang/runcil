//! `runcil toolchain`: the packs and kits (design/architecture.md, sections
//! 7.3 and 7.4).

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use rcl_toolchain::{Entry, Part, Progress, Target, Toolchain};

use crate::print::{message, print, progress};
use crate::{Failure, status};

/// The toolchain of this process, with the cache directory `cache`. With
/// `show`, a download has a line on a terminal while it runs.
pub fn open(cache: &Path, offline: bool, show: bool) -> Result<Toolchain, Failure> {
    let mut toolchain = Toolchain::from_env(cache, offline)?;
    if show && std::io::stderr().is_terminal() {
        toolchain.network.progress = Some(|state| match state {
            Some(state) => progress(&downloading(&state)),
            None => progress(""),
        });
    }
    Ok(toolchain)
}

/// The line of a download. It fits into 80 columns.
fn downloading(state: &Progress<'_>) -> String {
    let mb = |bytes: u64| bytes.div_ceil(1_000_000);
    let mut line = format!("Downloading {}: {}", state.name, mb(state.done));
    if let Some(total) = state.total {
        line.push_str(&format!(" of {}", mb(total)));
    }
    line.push_str(" MB");
    if state.attempt > 1 {
        line.push_str(&format!(", attempt {}", state.attempt));
    }
    line
}

/// `runcil toolchain …`.
pub fn toolchain(args: &[&str]) -> Result<u8, Failure> {
    let (command, rest) = args
        .split_first()
        .ok_or_else(|| Failure::Usage("toolchain needs a command".to_owned()))?;
    let mut offline = false;
    let mut target = None;
    let mut libc = None;
    let mut all = false;
    let mut files = Vec::new();
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        match (*command, *arg) {
            ("fetch", "--offline") => offline = true,
            ("fetch" | "clean", "--all") => all = true,
            ("fetch", "--target") => {
                let name = rest
                    .next()
                    .ok_or_else(|| Failure::Usage("--target needs os/arch".to_owned()))?;
                target = Some(Target::parse(name).map_err(|e| Failure::Usage(e.0))?);
            }
            ("fetch", "--libc") => {
                let name = rest
                    .next()
                    .ok_or_else(|| Failure::Usage("--libc needs glibc or musl".to_owned()))?;
                libc = Some(crate::build::parse_libc(name)?);
            }
            ("install", file) if !file.starts_with('-') => files.push(PathBuf::from(file)),
            _ => {
                return Err(Failure::Usage(format!(
                    "unknown argument {arg:?} of toolchain {command}"
                )));
            }
        }
    }
    if all && (target.is_some() || libc.is_some()) {
        return Err(Failure::Usage(
            "toolchain fetch takes --all, or --target and --libc, not both".to_owned(),
        ));
    }
    let cache = crate::build::cache_dir()?;
    let toolchain = open(&cache, offline, true)?;
    match *command {
        "list" => {
            let entries = toolchain.list()?;
            if entries.is_empty() {
                message("runcil: no pack and no kit: toolchain.lock of this runcil names none");
            }
            let rows: Vec<[String; 4]> = entries.iter().map(row).collect();
            print_rows(&rows)?;
            warn(entries.iter().filter_map(|e| match e {
                Entry::Present(p) => Some(p),
                Entry::Missing(..) => None,
            }));
            Ok(status::OK)
        }
        "fetch" => {
            let targets: Vec<Target> = if all {
                Target::packs().collect()
            } else {
                let target = target.map_or_else(Target::host, Ok)?;
                vec![match libc {
                    Some(libc) => crate::build::with_libc(target, libc)?,
                    None => target,
                }]
            };
            let parts = toolchain.fetch(&targets)?;
            let rows: Vec<[String; 4]> = parts.iter().map(part_row).collect();
            print_rows(&rows)?;
            Ok(status::OK)
        }
        "install" => {
            if files.is_empty() {
                return Err(Failure::Usage(
                    "toolchain install needs one archive or more".to_owned(),
                ));
            }
            let mut code = status::OK;
            for file in &files {
                match toolchain.install(file) {
                    Ok(part) => print_rows(&[part_row(&part)])?,
                    Err(e) => {
                        message(&format!("runcil: {e}"));
                        code = status::FAILED;
                    }
                }
            }
            Ok(code)
        }
        "verify" => {
            let verdicts = toolchain.verify()?;
            if verdicts.is_empty() {
                message("runcil: no part is present");
            }
            let mut code = status::OK;
            let mut repairs = Vec::new();
            for part in verdicts {
                let state = if part.problems.is_empty() {
                    "ok"
                } else {
                    "failed"
                };
                let mut text = format!(
                    "{state} {} {} {}\n",
                    part.kind,
                    part.label,
                    part.dir.display()
                );
                for problem in &part.problems {
                    text += &format!("  {problem}\n");
                }
                print(&text)?;
                if let Some(repair) = part.repair {
                    code = status::FAILED;
                    if !repairs.contains(&repair) {
                        repairs.push(repair);
                    }
                }
            }
            for repair in repairs {
                message(&format!("runcil: {repair}"));
            }
            Ok(code)
        }
        "clean" => {
            for dir in toolchain.clean(all)? {
                print(&format!("removed {}\n", dir.display()))?;
            }
            Ok(status::OK)
        }
        other => Err(Failure::Usage(format!("unknown command toolchain {other}"))),
    }
}

/// A line of `toolchain list`: the kind, the target or host, the source and
/// the place.
fn row(entry: &Entry) -> [String; 4] {
    match entry {
        Entry::Present(part) => part_row(part),
        Entry::Missing(archive, url) => [
            archive.kind.to_string(),
            archive.label(),
            "missing".to_owned(),
            url.clone(),
        ],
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
fn print_rows(rows: &[[String; 4]]) -> std::io::Result<()> {
    let mut widths = [0; 3];
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let mut text = String::new();
    for [a, b, c, d] in rows {
        text += &format!(
            "{a:<wa$}  {b:<wb$}  {c:<wc$}  {d}\n",
            wa = widths[0],
            wb = widths[1],
            wc = widths[2]
        );
    }
    print(&text)
}

/// Prints the warning of every part that is not verified.
pub fn warn<'a>(parts: impl Iterator<Item = &'a Part>) {
    for warning in parts.filter_map(Part::warning) {
        message(&format!("runcil: {warning}"));
    }
}
