//! Checks the dependency graph of the workspace against constraints B1 and B2
//! of `design/backends.md` in rnclang/rnclang:
//!
//! - `rcl-plan` depends on no crate of the workspace but `rcl-diag`, directly
//!   or through another crate;
//! - no crate depends on the runtime (`rcl-rt`) or on a binding of LLVM
//!   (`llvm-sys`, `inkwell`), by any kind of dependency.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

/// The crates of the workspace that `rcl-plan` may depend on.
const PLAN_MAY_USE: [&str; 1] = ["rcl-diag"];

/// Crates that no crate of the workspace may depend on.
const BANNED: [&str; 3] = ["rcl-rt", "llvm-sys", "inkwell"];

/// The violations of the rules in the output of `cargo metadata`.
fn violations<'a>(metadata: &'a Value) -> Vec<String> {
    let mut out = Vec::new();
    let names: BTreeMap<&str, &str> = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["id"].as_str()?, p["name"].as_str()?)))
        .collect();
    let members: BTreeSet<&str> = metadata["workspace_members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let name = |id: &'a str| -> &'a str { names.get(id).copied().unwrap_or(id) };

    // For each package, its dependencies with the kinds of each edge.
    let mut edges: BTreeMap<&str, Vec<(&str, Vec<&str>)>> = BTreeMap::new();
    for node in metadata["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(id) = node["id"].as_str() else {
            continue;
        };
        let deps = node["deps"].as_array().into_iter().flatten();
        let list = deps
            .filter_map(|d| {
                let kinds = d["dep_kinds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|k| k["kind"].as_str().unwrap_or("normal"))
                    .collect();
                Some((d["pkg"].as_str()?, kinds))
            })
            .collect();
        edges.insert(id, list);
    }

    // Every package of the resolved graph, with every kind of edge, is
    // reachable from a member of the workspace.
    for (id, deps) in &edges {
        for (dep, _) in deps {
            if BANNED.contains(&name(dep)) {
                out.push(format!("{} depends on {}", name(id), name(dep)));
            }
        }
    }

    // What rcl-plan links: normal and build dependencies, transitively.
    let plan = members.iter().copied().find(|id| name(id) == "rcl-plan");
    if let Some(plan) = plan {
        let mut seen = BTreeSet::new();
        let mut todo = vec![plan];
        while let Some(id) = todo.pop() {
            for (dep, kinds) in edges.get(id).into_iter().flatten() {
                let links = kinds.iter().any(|k| *k != "dev");
                if links && seen.insert(*dep) {
                    todo.push(dep);
                }
            }
        }
        for dep in seen {
            if members.contains(dep) && !PLAN_MAY_USE.contains(&name(dep)) {
                out.push(format!("rcl-plan depends on {}", name(dep)));
            }
        }
    }
    out
}

#[test]
fn the_workspace_keeps_the_rules() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    // Without --all-features, the resolved graph leaves out an optional
    // dependency that no feature turns on.
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--all-features"])
        .arg("--manifest-path")
        .arg(root.join("Cargo.toml"))
        .output()
        .expect("cargo metadata starts");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).expect("cargo metadata is JSON");
    let names: Vec<&str> = metadata["packages"]
        .as_array()
        .expect("packages")
        .iter()
        .filter_map(|p| p["name"].as_str())
        .collect();
    assert!(names.contains(&"rcl-plan"), "the workspace has rcl-plan");
    assert_eq!(violations(&metadata), Vec::<String>::new());

    // The evaluator, the runtime contract and the pack used in CI must
    // implement the same functions on the same types.
    let workflow = include_str!("../../.github/workflows/ci.yml");
    let revision = workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("RUNTIME_REVISION: "))
        .expect("the pinned runtime revision");
    let source = format!("git+https://github.com/rnclang/runtime?rev={revision}#{revision}");
    for name in ["rcl-spec", "rcl-value"] {
        let sources: Vec<_> = metadata["packages"]
            .as_array()
            .expect("packages")
            .iter()
            .filter(|pkg| pkg["name"] == name)
            .map(|pkg| pkg["source"].as_str())
            .collect();
        assert_eq!(
            sources,
            [Some(source.as_str())],
            "{name} must match the runtime pack"
        );
    }
}

/// A graph in the form of `cargo metadata`. Each edge is
/// `(from, to, kinds)`; a name ending in `*` is outside the workspace.
fn graph(edges: &[(&str, &str, &[&str])]) -> Value {
    let mut ids = BTreeSet::new();
    for (from, to, _) in edges {
        ids.insert(*from);
        ids.insert(*to);
    }
    let id = |n: &str| format!("id-{}", n.trim_end_matches('*'));
    let packages: Vec<Value> = ids
        .iter()
        .map(|n| json!({"id": id(n), "name": n.trim_end_matches('*')}))
        .collect();
    let members: Vec<Value> = ids
        .iter()
        .filter(|n| !n.ends_with('*'))
        .map(|n| json!(id(n)))
        .collect();
    let nodes: Vec<Value> = ids
        .iter()
        .map(|n| {
            let deps: Vec<Value> = edges
                .iter()
                .filter(|(from, _, _)| from == n)
                .map(|(_, to, kinds)| {
                    let kinds: Vec<Value> = kinds
                        .iter()
                        .map(|k| match *k {
                            "normal" => json!({"kind": null}),
                            k => json!({"kind": k}),
                        })
                        .collect();
                    json!({"pkg": id(to), "dep_kinds": kinds})
                })
                .collect();
            json!({"id": id(n), "deps": deps})
        })
        .collect();
    json!({"packages": packages, "workspace_members": members, "resolve": {"nodes": nodes}})
}

#[test]
fn violations_are_found() {
    type Edges = &'static [(&'static str, &'static str, &'static [&'static str])];
    let rows: [(&str, Edges, &[&str]); 8] = [
        (
            "the layout of the workspace",
            &[
                ("rcl-plan", "rcl-diag", &["normal"]),
                ("rcl-llvm", "rcl-plan", &["normal"]),
                ("rcl-diag", "rcl-spec*", &["build"]),
            ],
            &[],
        ),
        (
            "rcl-rt in rcl-plan",
            &[
                ("rcl-plan", "rcl-diag", &["normal"]),
                ("rcl-plan", "rcl-rt*", &["normal"]),
            ],
            &["rcl-plan depends on rcl-rt"],
        ),
        (
            "rcl-rt through a crate outside the workspace",
            &[
                ("rcl-fold", "rcl-value*", &["normal"]),
                ("rcl-value*", "rcl-rt*", &["normal"]),
            ],
            &["rcl-value depends on rcl-rt"],
        ),
        (
            "a binding of LLVM as a dependency for tests",
            &[("rcl-llvm", "inkwell*", &["dev"])],
            &["rcl-llvm depends on inkwell"],
        ),
        (
            "llvm-sys as a build dependency",
            &[("runcil", "llvm-sys*", &["build"])],
            &["runcil depends on llvm-sys"],
        ),
        (
            "another crate of the workspace in rcl-plan",
            &[("rcl-plan", "rcl-syntax", &["normal"])],
            &["rcl-plan depends on rcl-syntax"],
        ),
        (
            "a crate of the workspace through rcl-diag",
            &[
                ("rcl-plan", "rcl-diag", &["normal"]),
                ("rcl-diag", "rcl-syntax", &["build"]),
            ],
            &["rcl-plan depends on rcl-syntax"],
        ),
        (
            "a crate of the workspace in the tests of rcl-plan",
            &[("rcl-plan", "rcl-syntax", &["dev"])],
            &[],
        ),
    ];
    for (case, edges, want) in rows {
        assert_eq!(violations(&graph(edges)), want, "{case}");
    }
}
