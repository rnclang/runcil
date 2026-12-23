//! The stage `evaluate`: the cases of a file with one target are one
//! program, and each case is a run of it.

use rcl_conformance::{EvaluateCase, EvaluateResult};

use super::program::{Outcome, Program, Programs, Source, error, notation, run_file, value};

/// Runs the cases of a file and gives the outcome of each, in their order.
pub fn file(programs: &Programs, name: &str, cases: &[EvaluateCase]) -> Vec<Outcome> {
    run_file(
        programs,
        name,
        cases,
        |case| Source {
            entry: &case.source,
            files: &case.files,
            target: case.target.as_ref(),
            ..Source::default()
        },
        run,
    )
}

/// Runs the case with the number `index` and compares its end.
fn run(program: &Program, index: usize, case: &EvaluateCase) -> Option<String> {
    let output = match program.run(index, &notation(&case.args), &[]) {
        Ok(output) => output,
        Err(e) => return Some(e),
    };
    let status = output.status.code();
    let got = || {
        format!(
            "{} with {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim_end()
        )
    };
    match &case.result {
        EvaluateResult::Output(want) => {
            if status != Some(0) {
                return Some(format!("expected success, got {}", got()));
            }
            let want = notation(want);
            match value(&output) {
                Ok(got) if got == want => None,
                Ok(got) => Some(format!("expected {want}, got {got}")),
                Err(e) => Some(format!("expected {want}: {e}")),
            }
        }
        EvaluateResult::Error(want) => {
            let at = format!("{}:{}:{}", want.file, want.line, want.column);
            let want = (want.code.clone(), at);
            let same = status == Some(1) && output.stdout.is_empty();
            (!same || error(&output).as_ref() != Some(&want))
                .then(|| format!("expected {} at {}, got {}", want.0, want.1, got()))
        }
    }
}
