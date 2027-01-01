//! A program of cases holds the evaluate or the run cases of a conformance
//! file (conformance/README.md of rnclang/rnclang, "Starting a case"). Each
//! case is an entry scenario with its own plan. The runtime reads the number
//! of the case and its arguments from standard input.

use std::fmt::Write as _;

use rcl_plan::{Plan, ResourceStore};

use super::{Error, Pack, finish, generator, positions, takes_inventory};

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
    // The pinned 0.1.2 pack binds inventories unconditionally. Newer packs
    // take the same optional reader as libraries. An entry can be selected
    // at run time, so inspect every plan, including the first and the last.
    let run = "rcl_run_case";
    let entry = pack
        .function(run)
        .ok_or_else(|| g.unknown("the function rcl_run_case"))?;
    let signature: Vec<_> = entry.params.iter().map(String::as_str).collect();
    let main = match (entry.result.as_str(), signature.as_slice()) {
        ("i32", ["i32", "ptr", "ptr", "i64"]) => {
            g.main(run, &["%argc", "%argv", "@programs", &count])?
        }
        ("i32", ["i32", "ptr", "ptr", "i64", "ptr"]) => {
            let hosts = g.host_reader(cases.iter().any(|case| takes_inventory(case.plan)))?;
            g.main(run, &["%argc", "%argv", "@programs", &count, &hosts])?
        }
        _ => {
            return Err(Error(format!(
                "the pack {} has an unsupported signature for {run}",
                pack.name
            )));
        }
    };
    Ok(finish(g, &main))
}
