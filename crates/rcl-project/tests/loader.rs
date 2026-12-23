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

/// Profiles in which a Mac lacks `file` and `http.check`, a Linux machine
/// has them, and `small` lacks `message`. Without `local`, no profile
/// provides the session type `local`.
fn profiles(program: &str, target: Option<&str>, local: bool) -> rcl_contract::Profiles {
    let profile = |name: &str, core: &str, net: &str| {
        let sessions = if local { "[local]" } else { "[]" };
        Profile::parse(&format!(
            "profile: 1\nname: {name}\nkernel: K\ncontracts:\n  core:\n    sessions: {sessions}\n    operations: [{core}]\n  net:\n    operations: [{net}]\n"
        ))
        .unwrap()
    };
    let named = vec![
        profile("darwin", "message, exec", ""),
        profile("linux", "message, exec, file", "http.check"),
        profile("small", "exec, file", ""),
    ];
    rcl_contract::Profiles {
        program: named.iter().find(|p| p.name == program).unwrap().clone(),
        named,
        fallback: None,
        target: target.map(str::to_owned),
    }
}

#[test]
fn the_plan_holds_the_profile_and_kernel_of_each_declared_session() {
    let contracts = rcl_contract::spec();
    let web = "sessions:\n    web: ssh host: \"a\", user: \"b\", agent: true";
    // Each row: the source, the profile of the program, and the sessions
    // of the plan as name, type, required, profile and kernel.
    type Want<'a> = (&'a str, &'a str, bool, &'a str, Option<&'a str>);
    let rows: [(String, &str, Vec<Want>); 5] = [
        (
            "sessions:\n    here: local\n".into(),
            "darwin",
            vec![("here", "local", false, "darwin", Some("Darwin"))],
        ),
        (
            format!("{web}\n"),
            "darwin",
            vec![("web", "ssh", false, "linux", Some("Linux"))],
        ),
        (
            format!("{web}, os: \"darwin\"\n"),
            "linux",
            vec![("web", "ssh", false, "darwin", Some("Darwin"))],
        ),
        (
            format!("{web}\n    root: sudo via: web\n"),
            "darwin",
            vec![
                ("web", "ssh", false, "linux", Some("Linux")),
                ("root", "sudo", false, "linux", Some("Linux")),
            ],
        ),
        (
            "session backup: host\n".into(),
            "linux",
            vec![("backup", "host", true, "linux", Some("Linux"))],
        ),
    ];
    for (source, program, want) in rows {
        let project = Project::memory(&source, &[], &linux(), Limits::default()).unwrap();
        let profiles = rcl_contract::Profiles::spec(program).unwrap();
        let checked = project
            .check_profiles(&contracts, &profiles)
            .unwrap_or_else(|e| panic!("{source}: {e:?}"));
        let got: Vec<Want> = checked
            .plan
            .scenario
            .sessions
            .iter()
            .map(|s| {
                (
                    s.name.as_str(),
                    s.ty.as_str(),
                    s.required,
                    s.profile.as_str(),
                    s.kernel.as_deref(),
                )
            })
            .collect();
        assert_eq!(got, want, "{source}");
        let back = rcl_plan::Plan::from_json(&checked.plan.to_json()).unwrap();
        assert_eq!(back, checked.plan, "{source}");
    }
}

#[test]
fn a_step_is_checked_with_the_profile_of_its_target() {
    let file = "file \"/etc/motd\", content: \"managed\\n\"\n";
    let receiver = "http.check \"http://localhost/health\"\n";
    let rows = [
        // The target of an entry file is local, with the profile of the
        // program, unless a tool binds one.
        (
            file,
            "darwin",
            None,
            true,
            Some((1, 1, "darwin does not provide file")),
        ),
        (file, "linux", None, true, None),
        (file, "darwin", Some("linux"), true, None),
        (
            file,
            "linux",
            Some("darwin"),
            true,
            Some((1, 1, "darwin does not provide file")),
        ),
        // An operation that needs no session has the profile of the program.
        (
            "message \"hi\"\n",
            "small",
            Some("linux"),
            true,
            Some((1, 1, "small does not provide message")),
        ),
        ("message \"hi\"\n", "linux", Some("small"), true, None),
        // An operation with the receiver host needs a session.
        (
            receiver,
            "darwin",
            None,
            true,
            Some((1, 1, "darwin does not provide http.check")),
        ),
        (receiver, "darwin", Some("linux"), true, None),
        (
            receiver,
            "linux",
            Some("darwin"),
            true,
            Some((1, 1, "http.check")),
        ),
        // local is a session type of the profile of the program. A target
        // that a tool binds needs none.
        (
            "exec \"id\"\n",
            "linux",
            None,
            false,
            Some((1, 1, "the session type local")),
        ),
        ("exec \"id\"\n", "linux", Some("linux"), false, None),
        (
            "target.file \"/a\", content: \"\"\n",
            "darwin",
            None,
            true,
            Some((1, 8, "file")),
        ),
    ];
    let contracts = rcl_contract::spec();
    for (source, program, target, local, want) in rows {
        let project = Project::memory(source, &[], &linux(), Limits::default()).unwrap();
        let got = project.check_profiles(&contracts, &profiles(program, target, local));
        let row = format!("{source:?} in {program} on {target:?}");
        match (got, want) {
            (Ok(_), None) => {}
            (Err(errors), Some((line, column, text))) => {
                let first = &errors[0];
                assert_eq!(first.code, Code::NotSupported, "{row}: {first}");
                assert_eq!(
                    (first.position.line, first.position.column),
                    (line, column),
                    "{row}"
                );
                assert!(first.message.contains(text), "{row}: {first}");
            }
            (got, want) => panic!("{row}: got {:?}, want {want:?}", got.err()),
        }
    }
}

#[test]
fn a_module_invocation_names_the_scenario_of_the_module_in_the_plan() {
    let entry = r#"import "./a.rcl"
import "./b.rcl"

a "one"
b:
    count: 2
"#;
    let a = "primary param name: string\nmessage \"$(name)\"\noutput: name\n";
    let b = "param count: int = 1\nparam name: string = \"x\"\nmessage \"$(count) $(name)\"\n";
    let checked = check(entry, &[("a.rcl", a), ("b.rcl", b)]).unwrap();
    let plan = &checked.plan;
    plan.validate().unwrap();
    assert_eq!(rcl_plan::Plan::from_json(&plan.to_json()).unwrap(), *plan);
    assert_eq!(plan.modules.len(), 2);
    let files: Vec<_> = plan.modules.iter().map(|m| &*m.scenario.file).collect();
    assert_eq!(files, ["a.rcl", "b.rcl"]);
    let invoked: Vec<_> = plan
        .scenario
        .steps
        .iter()
        .filter_map(|step| match step {
            rcl_plan::Step::Operation(op) => {
                assert!(op.contract.is_empty());
                let module = op.module.as_ref()?;
                Some((module.module, module.name.as_str(), op.args.len()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(invoked, [(0, "a", 1), (1, "b", 1)]);
    // Each module has its own record types of args and params.
    let mut names: Vec<_> = plan
        .types
        .iter()
        .map(|t| t.name.as_str())
        .filter(|name| name.ends_with("args") || name.ends_with("params"))
        .collect();
    names.sort_unstable();
    names.dedup();
    assert!(names.len() >= 2, "{names:?}");
    assert!(
        names.iter().all(|name| name.starts_with("module.")),
        "{names:?}"
    );
}

#[test]
fn a_record_type_can_hold_the_arguments_of_its_module() {
    let entry = "type T:\n    all: Args\n\nparam a: int = 3\n\noutput: T = {all: args}\n";
    let checked = check(entry, &[]).unwrap();
    checked.plan.validate().unwrap();
    let errors = check(
        "type T:\n    embed Params\n\nparam a: int = 3\n\nmessage \"x\"\n",
        &[],
    )
    .unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::NotSupported);
    assert_eq!(errors[0].position.line, 2);
}

#[test]
fn an_operation_of_the_prelude_is_a_module_of_the_plan_only_when_invoked() {
    let entry = r#"file.line "/etc/environment" as env:
    line: "LANG=C.UTF-8"

output: env.changed
"#;
    let checked = check(entry, &[]).unwrap();
    let plan = &checked.plan;
    plan.validate().unwrap();
    assert_eq!(rcl_plan::Plan::from_json(&plan.to_json()).unwrap(), *plan);
    // Only the module of file.line, not that of file.block.
    let files: Vec<_> = plan.modules.iter().map(|m| &*m.scenario.file).collect();
    assert_eq!(files, ["std/prelude/file-line.rcl"]);
    let Some(rcl_plan::Step::Operation(op)) = plan.scenario.steps.first() else {
        panic!("the first step is an operation");
    };
    let invoked = op.module.as_ref().expect("a module invocation");
    assert_eq!(
        (invoked.module, invoked.name.as_str(), invoked.operation),
        (0, "file.line", true)
    );
    // The manifest gives file.line no timeout, so the default of a contract
    // applies.
    assert_eq!(invoked.timeout, None);
    assert!(!invoked.once);

    let checked = check("message \"x\"\n", &[]).unwrap();
    assert!(checked.plan.modules.is_empty());
    assert!(
        !checked
            .plan
            .files
            .iter()
            .any(|f| f.starts_with("std/prelude/"))
    );
}

#[test]
fn an_operation_of_the_prelude_takes_the_policies_of_an_operation() {
    let entry = "file.line \"/etc/environment\":\n    line: \"LANG=C.UTF-8\"\n    policy.attempts: 2\n    policy.delay: 1s\n";
    let checked = check(entry, &[]).unwrap();
    checked.plan.validate().unwrap();
}

#[test]
fn only_a_module_of_std_binds_the_code_of_fail() {
    let entry = "fail \"no\":\n    code: \"RCL5007\"\n";
    let errors = check(entry, &[]).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::UnknownArgument);
    assert_eq!((errors[0].position.line, errors[0].position.column), (2, 5));
}

#[test]
fn a_profile_without_an_operation_of_the_prelude_rejects_it() {
    let entry = "file.block \"/etc/motd\":\n    content: \"hello\\n\"\n";
    let others: Vec<(String, String)> = Vec::new();
    let project = Project::memory(entry, &others, &linux(), Limits::default()).unwrap();
    let contracts = rcl_contract::spec();
    let mut profile = Profile::all(&contracts);
    profile.prelude.retain(|name| name != "file.block");
    // Nor the operations that its module reaches: the error stays at the
    // invocation.
    for provided in &mut profile.contracts {
        provided.operations.retain(|op| !op.starts_with("fs."));
    }
    let errors = project.check(&contracts, &profile).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::NotSupported);
    assert_eq!((errors[0].position.line, errors[0].position.column), (1, 1));
}

#[test]
fn a_standard_package_loads_only_the_modules_that_the_file_uses() {
    let entry = r#"import "std/apt"

apt.key "docker":
    key: "-----BEGIN PGP PUBLIC KEY BLOCK-----\nmQINBFit\n-----END PGP PUBLIC KEY BLOCK-----\n"
"#;
    let checked = check(entry, &[]).unwrap();
    let plan = &checked.plan;
    plan.validate().unwrap();
    let files: Vec<_> = plan.modules.iter().map(|m| &*m.scenario.file).collect();
    assert_eq!(files, ["std/apt/key.rcl"]);
    let Some(rcl_plan::Step::Operation(op)) = plan.scenario.steps.first() else {
        panic!("the first step is an operation");
    };
    let invoked = op.module.as_ref().expect("a module invocation");
    assert_eq!(
        (invoked.name.as_str(), invoked.operation),
        ("apt.key", true)
    );

    // repository imports key.rcl of its own package.
    let entry = "import \"std/apt\" as apt\n\napt.repository \"https://packages.example.com/apt\":\n    suite: \"stable\"\n";
    let checked = check(entry, &[]).unwrap();
    let mut files: Vec<_> = checked
        .plan
        .modules
        .iter()
        .map(|m| m.scenario.file.to_string())
        .collect();
    files.sort();
    assert!(
        files.contains(&"std/apt/repository.rcl".to_owned()),
        "{files:?}"
    );
}

#[test]
fn an_import_of_a_package_that_std_does_not_have_is_rcl2102() {
    for entry in ["import \"std/nothing\"\n", "import \"std/prelude\"\n"] {
        let errors = check(entry, &[]).unwrap_err();
        assert_eq!(errors.len(), 1, "{entry}");
        assert_eq!(errors[0].code, Code::PackageNotAvailable);
        assert_eq!((errors[0].position.line, errors[0].position.column), (1, 8));
    }
}

#[test]
fn a_package_has_only_the_operations_of_its_manifest() {
    let errors = check("import \"std/apt\"\n\napt.nothing \"x\"\n", &[]).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::UnknownCommand);
    assert_eq!((errors[0].position.line, errors[0].position.column), (3, 5));
}

#[test]
fn only_the_parameters_of_the_entry_are_options() {
    // version is an option of the program, but not of a module.
    let lib = "param version: string = \"1\"\nmessage \"$(version)\"\n";
    check("import \"./lib.rcl\"\n\nlib\n", &[("lib.rcl", lib)]).unwrap();
}

#[test]
fn the_plan_of_the_package_example_holds_the_modules_that_it_uses() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/packages/main.rcl"
    );
    let entry = std::fs::read_to_string(path).unwrap();
    let checked = check(&entry, &[]).unwrap();
    let mut files: Vec<_> = checked
        .plan
        .modules
        .iter()
        .map(|m| m.scenario.file.to_string())
        .collect();
    files.sort();
    assert_eq!(
        files,
        [
            "std/apt/key.rcl",
            "std/apt/repository.rcl",
            "std/prelude/facts.rcl",
            "std/prelude/package.rcl"
        ]
    );
}

#[test]
fn every_file_names_the_types_host_facts_and_os_release() {
    // rnclang/rnclang#318: types of the prelude, like Host and Inventory.
    let lib = "param info: HostFacts\n\noutput: info.os.id\n";
    let entry = "import \"./lib.rcl\"\n\nfacts as machine\n\nlib as os:\n    info: machine.output\n\noutput: os.output\n";
    check(entry, &[("lib.rcl", lib)]).unwrap();
    // A type of the prelude with ? can be null.
    for ty in ["Host", "OsRelease"] {
        check(
            &format!("param value: {ty}? = null\n\noutput: value\n"),
            &[],
        )
        .unwrap();
    }
}
