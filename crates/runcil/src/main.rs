//! The command `runcil`: checks, formats, lints, runs and builds Runcil
//! scenarios.

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!(
        "runcil {}: no command is implemented yet",
        env!("CARGO_PKG_VERSION")
    );
    ExitCode::from(2)
}
