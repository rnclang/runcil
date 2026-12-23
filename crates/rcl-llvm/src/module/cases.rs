//! A program of cases holds the evaluate or the run cases of a conformance
//! file (conformance/README.md of rnclang/rnclang, "Starting a case"). Each
//! case is an entry scenario with its own plan. The runtime reads the number
//! of the case and its arguments from standard input.

use std::fmt::Write as _;

use rcl_plan::{Plan, ResourceStore};

use super::{Error, Pack, finish, generator, positions};

/// A case of a program: a checked scenario.
pub struct Case<'a> {
    /// The plan of the scenario.
    pub plan: &'a Plan,
    /// The files that the plan names.
    pub store: &'a ResourceStore,
}

/// Writes the program of `cases`. Standard input names a case by its index.
///
/// # Errors
///
/// The input must contain at least one case. Report invalid plans,
/// unavailable resources and names that the pack does not know.
pub fn generate_cases(cases: &[Case<'_>], pack: &Pack) -> Result<String, Error> {
    let first = cases
        .first()
        .ok_or_else(|| Error("a program of cases needs a case".into()))?;
    let mut g = generator(first.plan, pack, first.store)?;
    let mut entries = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        if index != 0 {
            g.next_plan(case.plan, case.store)?;
        }
        entries.push(g.entry(&format!("case.{index}."))?);
    }
    // The cases share one table of positions, which the last case ends.
    let positions = positions(&mut g)?;
    let mut names = Vec::new();
    for (index, entry) in entries.into_iter().enumerate() {
        let name = format!("program.{index}");
        g.program(&name, entry, &positions, Vec::new())?;
        names.push(format!("ptr @{name}"));
    }
    let count = names.len().to_string();
    let _ = writeln!(
        g.tables,
        "@programs = private unnamed_addr constant [{count} x ptr] [{}]",
        names.join(", ")
    );
    let main = g.main("rcl_run_case", &["%argc", "%argv", "@programs", &count])?;
    Ok(finish(g, &main))
}
