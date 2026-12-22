//! Project-level checks independent of a command or a working directory.

use rcl_check::Checked;
use rcl_contract::Profile;
use rcl_diag::{Code, Diagnostic};
use rcl_project::{Limits, Project};

fn check(entry: &str, files: &[(&str, &str)]) -> Result<Checked, Vec<Diagnostic>> {
    let others: Vec<_> = files
        .iter()
        .map(|(name, data)| (name.to_string(), data.to_string()))
        .collect();
    let project = Project::memory(entry, &others, &linux(), Limits::default()).unwrap();
    let contracts = rcl_contract::spec();
    project.check(&contracts, &Profile::all(&contracts))
}

#[test]
fn the_diamond_shares_one_module_and_selects_only_entry_tests() {
    let input = r#"import "./a.rcl"
import "./b.rcl"

test "entry":
    template: a.name
    expect: "first"

output: render(a.name) + render(b.name)
"#;
    let a = "import \"./shared.rcl\"\ntemplate name:\n    text: render(shared.one)\n";
    let b = "import \"./x/../shared.rcl\" as lib\ntemplate name:\n    text: render(lib.one)\n";
    let shared = r#"template one:
    text: "first"

test "unselected":
    template: one
    expect: "wrong"
"#;
    let checked = check(
        input,
        &[
            ("a.rcl", a),
            ("b.rcl", b),
            ("shared.rcl", shared),
            ("other.rcl", "output: nope\n"),
        ],
    )
    .unwrap();
    assert_eq!(checked.tests.len(), 1);
    assert_eq!(checked.tests[0].name, "entry");
    assert_eq!(checked.plan.files.len(), 4);
    assert_eq!(checked.plan.templates.len(), 3);
    checked.plan.validate().unwrap();
    assert!(!checked.plan.to_json().contains("unselected"));
}

#[test]
fn diagnostics_keep_the_file_and_distinguish_syntax_from_checking() {
    let entry = "import \"./lib.rcl\"\noutput: unknown\n";
    let errors = check(entry, &[("lib.rcl", "output: \"x\n")]).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(&*errors[0].position.file, "lib.rcl");
    assert_eq!(errors[0].code.to_string(), "RCL1004");
    let errors = check(entry, &[("lib.rcl", "output: unknown\n")]).unwrap_err();
    assert_eq!(errors.len(), 2);
    for (d, file) in errors.iter().zip(["lib.rcl", "main.rcl"]) {
        assert_eq!(&*d.position.file, file);
        assert_eq!(d.code, Code::UnknownName);
    }
}

#[test]
fn report_every_edge_in_a_cycle_but_no_path_into_one() {
    let errors = check(
        "import \"./a.rcl\"\n",
        &[
            ("a.rcl", "import \"./b.rcl\"\nimport \"./c.rcl\"\n"),
            ("b.rcl", "import \"./a.rcl\"\n"),
            ("c.rcl", "import \"./d.rcl\"\n"),
            ("d.rcl", "import \"./c.rcl\"\n"),
        ],
    )
    .unwrap_err();
    assert_eq!(errors.len(), 4, "{errors:?}");
    for (d, file) in errors.iter().zip(["a.rcl", "b.rcl", "c.rcl", "d.rcl"]) {
        assert_eq!(d.code, Code::DependencyCycle);
        assert_eq!(
            (&*d.position.file, d.position.line, d.position.column),
            (file, 1, 8)
        );
    }
}

#[test]
fn total_size_counts_each_reached_name_once_and_the_limit_is_inclusive() {
    let entry = "import \"./lib.rcl\" as a\nimport \"./lib.rcl\" as b\n";
    let files = vec![("lib.rcl".to_owned(), "output: 1\n".to_owned())];
    let bytes = (entry.len() + files[0].1.len()) as u64;
    let contracts = rcl_contract::spec();
    let profile = Profile::all(&contracts);
    let load = |max| {
        Project::memory(
            entry,
            &files,
            &linux(),
            Limits {
                file: 1024,
                project: max,
            },
        )
    };
    assert!(load(entry.len() as u64 - 1).is_err());
    let errors = load(bytes - 1)
        .unwrap()
        .check(&contracts, &profile)
        .unwrap_err();
    assert!(errors.iter().all(|d| d.code == Code::FileTooLarge));
    load(bytes).unwrap().check(&contracts, &profile).unwrap();
}

#[test]
fn a_resource_is_local_to_its_module_and_not_a_constant() {
    let input = r#"import "./dir/lib.rcl"

resources:
    note: text "./note"
    data: bytes "./dir/../note"

param count: int = parse[int](resources.note)

output: render(lib.show) + trim(resources.note)
"#;
    let library = r#"resources:
    note: text "./note"

template show:
    values:
        files: resources
    text: files.note
"#;
    let checked = check(
        input,
        &[
            ("note", "entry contents"),
            ("dir/lib.rcl", library),
            ("dir/note", "module contents"),
        ],
    )
    .unwrap();
    let plan = checked.plan;
    plan.validate().unwrap();
    assert_eq!(
        plan.resources
            .iter()
            .map(|r| r.path.as_str())
            .collect::<Vec<_>>(),
        ["dir/note", "note"]
    );
    let json = plan.to_json();
    for hidden in ["entry contents", "module contents"] {
        assert!(!json.contains(hidden));
    }
    assert_eq!(plan, rcl_plan::Plan::from_json(&json).unwrap());
    // The argument to parse is invalid. Evaluating it during checking
    // would have failed above.
    assert!(plan.scenario.params[0].default.is_some());
    let errors = check(
        "import \"./lib.rcl\"\noutput: resources.note\n",
        &[("lib.rcl", library), ("note", "other")],
    )
    .unwrap_err();
    assert_eq!(errors[0].code, Code::UnknownField);
}

/// A selected plan is the plan of the source that holds only the active
/// alternatives. Comments keep the positions of the removed lines, and the
/// import that the target removes names a file that does not exist.
#[test]
fn selection_gives_the_plan_of_the_active_source() {
    let selected = r#"@unit.build: build.os in ["linux", "darwin"]

@build(os): "darwin"
import "./absent.rcl" as lib

@build(os): "linux"
param release: string = "stable"

values:
    @build(arch): "arm64"
    dir: "/opt"
    @build: not (build.arch == "arm64")
    dir: "/usr"

@build(os): "linux"
exec.read "uname" as info

@build(os): "darwin"
exec.read "sw_vers" as info

output: "$release $dir $(info.status)"
"#;
    let active = r#"# The file is kept.

# The import is removed.
# The import is removed.

# The parameter is kept.
param release: string = "stable"

values:
    # The binding is removed.
    # The binding is removed.
    # The binding is kept.
    dir: "/usr"

# The step is kept.
exec.read "uname" as info

# The step is removed.
# The step is removed.

output: "$release $dir $(info.status)"
"#;
    let contracts = rcl_contract::spec();
    let profile = Profile::all(&contracts);
    let plan = |source: &str| {
        let project = Project::memory(source, &[], &linux(), Limits::default()).unwrap();
        project.check(&contracts, &profile).unwrap().plan
    };
    assert_eq!(plan(selected), plan(active));
}

/// A lint directive is no property: it changes neither the plan nor the
/// help, the events or the progress, which the plan gives.
#[test]
fn a_lint_directive_leaves_the_plan_alone() {
    let with = "@nolint(missing-title)[cmd]: \"The command says it\"\nexec \"make\"\n";
    let without = "# A comment in the place of the directive.\nexec \"make\"\n";
    let contracts = rcl_contract::spec();
    let profile = Profile::all(&contracts);
    let plan = |source: &str| {
        let project = Project::memory(source, &[], &linux(), Limits::default()).unwrap();
        project.check(&contracts, &profile).unwrap().plan
    };
    assert_eq!(plan(with), plan(without));
}

fn linux() -> rcl_contract::Target {
    rcl_contract::Target::new("linux", "amd64").unwrap()
}

#[test]
fn an_imported_template_of_data_brings_the_layout_of_its_record() {
    let input = r#"import "./lib.rcl"

template label:
    text: "$(render(lib.pair).name)"

output: "$(render(lib.pair).size) $(render(label))"
"#;
    let library = r#"template pair:
    data:
        name: "a"
        size: 1
"#;
    let plan = check(input, &[("lib.rcl", library)]).unwrap().plan;
    plan.validate().unwrap();
    let names: Vec<_> = plan.types.iter().map(|t| t.name.as_str()).collect();
    let mut unique = names.clone();
    unique.dedup();
    assert_eq!(names, unique);
}
