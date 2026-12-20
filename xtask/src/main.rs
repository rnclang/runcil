//! Tasks of the repository that need more than `cargo`.
//!
//! Run them with `cargo xtask <task>`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: cargo xtask <task>

Tasks:
  spec                 Fetch the files of the specification that spec.lock pins
                       into rnclang/, if they are not there, and print the
                       directory
  spec update <name>   Pin a tag, a branch or a full commit id of the
                       specification: write spec.lock and fill rnclang/
  spec check           Build the lock again from the archive of the pinned
                       commit and fail if it differs from spec.lock
  lock --from <dir>    Write toolchain.lock from the archives
                       pack-*.tar.zst and kit-*.tar.zst of a directory, with
                       the address file:<dir>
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

/// Writes `toolchain.lock` (design/architecture.md, section 7.4).
fn lock(args: &[String]) -> Result<()> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let ["--from", dir] = args.as_slice() else {
        return Err(format!("unknown arguments of lock: {args:?}\n\n{USAGE}"));
    };
    let lock = rcl_toolchain::Toolchain::lock_from_dir(Path::new(dir)).map_err(|e| e.0)?;
    let path = root().join("toolchain.lock");
    std::fs::write(&path, lock.to_string()).map_err(|e| format!("{}: {e}", path.display()))?;
    print!("{lock}");
    Ok(())
}

/// The root of the repository.
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask is in the workspace")
        .to_path_buf()
}
