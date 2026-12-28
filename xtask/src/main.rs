//! Tasks of the repository that need more than `cargo`.
//!
//! Run them with `cargo xtask <task>`.

mod archive;
mod effects;
#[cfg(test)]
mod fixture;
mod kit;
mod licenses;
mod lock;
mod playbooks;
mod release;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "usage: cargo xtask <task>

Tasks:
  spec                 Fetch the files of the specification that spec.lock pins
                       into rnclang/, if they are not there, and print the
                       directory
  spec update <name>   Pin a tag, a branch or a full commit id of the
                       specification: write spec.lock and fill rnclang/
  spec check           Build the lock again from the archive of the pinned
                       commit and fail if it differs from spec.lock
  kit --host <triple>  Build the kit of a host in target/kits/: the directory
                       <host>/ and the archive kit-<host>.tar.zst, from the
                       Rust release of rust-toolchain.toml. The hosts are
                       x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu,
                       aarch64-apple-darwin and x86_64-apple-darwin. It needs
                       tar with xz and zstd
  lock --from <dir>    Write toolchain.lock from the archives
                       pack-*.tar.zst and kit-*.tar.zst of a directory, with
                       the address file:<dir>. It checks the supplied kits
                       and packs for matching LLVM versions and checks pack
                       contracts against spec.lock
  lock --runtime <tag> --kits <tag>
                       Write toolchain.lock from the release <tag> of
                       rnclang/runtime and the release kit-<rust version> of
                       this repository. It downloads every archive, checks it
                       against SHA256SUMS of its release, and refuses parts
                       with different versions of LLVM and packs that were
                       built from other contract files than spec.lock pins
  release --target <os/arch> [--tag <tag>]
                       Build runcil as a release for a system and write its
                       bare binary and its full archive, with the kit of the
                       system and the packs of all targets, into
                       target/release-files/. The parts come from the
                       archives of toolchain.lock. It refuses the variable
                       RUNCIL_SPEC_DIR, parts that lock would refuse, and a
                       tag of another version. It needs zstd
  outcome <ansible|program> <status> <log>
                       Print how a run of ansible-playbook or of a program
                       ended, from its exit status and its output
  effects <case> <dir> <target>...
                       Compare the machines <dir>/<target> with the one of
                       Ansible, <dir>/ansible, for a case of tests/effects/
  playbooks <seed> <count> <dir>
                       Write random cases for tests/compare-effects.sh, one
                       for each seed from <seed> on
  help                 Print this text
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None | Some("help" | "--help" | "-h") => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Some("spec") => spec(&args[1..]),
        Some("lock") => lock(&args[1..]),
        Some("release") => release(&args[1..]),
        Some("outcome") => outcome(&args[1..]),
        Some("effects") => effects(&args[1..]),
        Some("playbooks") => playbooks(&args[1..]),
        Some("kit") => match args.get(1..).unwrap_or_default() {
            [flag, host] if flag == "--host" => kit::kit(host),
            other => Err(format!("unknown arguments of kit: {other:?}\n\n{USAGE}")),
        },
        Some(task) => {
            eprintln!("xtask: unknown task {task:?}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

type Result<T> = std::result::Result<T, String>;

fn spec(args: &[String]) -> Result<()> {
    let root = root();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [] => {
            let dir = rcl_spec::ensure(&root).map_err(|e| e.to_string())?;
            println!("{}", dir.display());
            Ok(())
        }
        ["update", name] => rcl_spec::update(&root, name).map_err(|e| e.to_string()),
        ["check"] => rcl_spec::check(&root).map_err(|e| e.to_string()),
        _ => Err(format!("unknown arguments of spec: {args:?}\n\n{USAGE}")),
    }
}

/// The arguments of `lock`.
fn lock(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--from", dir] => lock::from_dir(&root(), Path::new(dir)),
        ["--runtime", runtime, "--kits", kits] => {
            lock::from_releases(&root(), lock::PACKS, runtime, lock::KITS, kits)
        }
        _ => Err(format!("unknown arguments of lock: {args:?}\n\n{USAGE}")),
    }
}

/// The arguments of `release`.
fn release(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["--target", target] => release::release(&root(), target, None),
        ["--target", target, "--tag", tag] => release::release(&root(), target, Some(tag)),
        _ => Err(format!("unknown arguments of release: {args:?}\n\n{USAGE}")),
    }
}

/// The arguments of `outcome`.
fn outcome(args: &[String]) -> Result<()> {
    let [tool, status, log] = args else {
        return Err(format!("unknown arguments of outcome: {args:?}\n\n{USAGE}"));
    };
    let status = status
        .parse()
        .map_err(|_| format!("no exit status: {status:?}"))?;
    let bytes = std::fs::read(log).map_err(|e| format!("{log}: {e}"))?;
    let log = String::from_utf8_lossy(&bytes);
    let outcome = match tool.as_str() {
        "ansible" => effects::of_ansible(status, &log)?,
        "program" => effects::of_program(status, &log)?,
        _ => return Err(format!("unknown tool {tool:?}\n\n{USAGE}")),
    };
    println!("{outcome}");
    Ok(())
}

/// The arguments of `effects`.
fn effects(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        [case, dir, targets @ ..] if !targets.is_empty() => {
            effects::effects(Path::new(case), Path::new(dir), targets)
        }
        _ => Err(format!("unknown arguments of effects: {args:?}\n\n{USAGE}")),
    }
}

/// The arguments of `playbooks`.
fn playbooks(args: &[String]) -> Result<()> {
    let [seed, count, dir] = args else {
        return Err(format!(
            "unknown arguments of playbooks: {args:?}\n\n{USAGE}"
        ));
    };
    let number = |text: &String| {
        let number = text.parse::<u32>();
        number.map_err(|_| format!("no number: {text:?}"))
    };
    playbooks::playbooks(number(seed)?.into(), number(count)?.into(), Path::new(dir))
}

/// Runs a command and gives its standard output.
fn run(cmd: &mut Command) -> Result<String> {
    let out = cmd
        .output()
        .map_err(|e| format!("cannot start {:?}: {e}", cmd.get_program()))?;
    if !out.status.success() {
        return Err(format!(
            "{cmd:?} failed with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Removes a directory if it exists.
fn remove(dir: &Path) -> Result<()> {
    rcl_toolchain::remove(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// The root of the repository.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask is in the workspace")
        .to_path_buf()
}
