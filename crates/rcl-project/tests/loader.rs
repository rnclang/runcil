//! Project-level checks independent of a command or a working directory.

use std::collections::BTreeMap;

use rcl_check::Checked;
use rcl_contract::Profile;
use rcl_diag::{Code, Diagnostic};
use rcl_plan::{Expr, ExprKind, Param, Pos, SessionKind, Step, Type};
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
fn an_embedded_file_is_relative_to_its_source_and_not_a_constant() {
    let input = r#"import "./dir/lib.rcl"

param count: int = parse[int](@embed("./dir/../note"))

output: render(lib.show) + render(lib.page) + trim(@embed("./note"))
"#;
    // A path in a template file is relative to that file.
    let library = r#"template show:
    text: @embed("./note")

template page:
    source: "./pages/page.txt.rclt"
"#;
    let checked = check(
        input,
        &[
            ("note", "entry contents"),
            ("dir/lib.rcl", library),
            ("dir/note", "module contents"),
            (
                "dir/pages/page.txt.rclt",
                "$(len(@embed.bytes(\"./data\")))",
            ),
            ("dir/pages/data", "page contents"),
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
        ["dir/note", "dir/pages/data", "note"]
    );
    let json = plan.to_json();
    for hidden in ["entry contents", "module contents", "page contents"] {
        assert!(!json.contains(hidden));
    }
    assert_eq!(plan, rcl_plan::Plan::from_json(&json).unwrap());
    // The argument to parse is invalid. Evaluating it during checking
    // would have failed above.
    assert!(plan.scenario.params[0].default.is_some());
}

/// The files that an owner holds are not read if the build target removes
/// the owner.
#[test]
fn a_removed_owner_reads_no_file() {
    let source = r#"@build(os): "darwin"
param a: string = @embed("./absent-a")

@build(os): "darwin"
@nolint(missing-title): "A reason"
@[env.A]: @embed("./absent-b")
exec "make":
    stdin: @embed("./absent-c")

group "One":
    steps:
        @build(os): "darwin"
        group "Two":
            steps:
                message @embed("./absent-d")
        message @embed("./here")

@build(os): "linux"
message @embed("./here")
"#;
    let plan = check(source, &[("here", "text")]).unwrap().plan;
    let paths: Vec<&str> = plan.resources.iter().map(|r| r.path.as_str()).collect();
    assert_eq!(paths, ["here"]);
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
    assert_eq!(plan(selected), plan(active));
}

/// A lint annotation is no property: it changes neither the plan nor the
/// help, the events or the progress, which the plan gives.
#[test]
fn a_lint_annotation_leaves_the_plan_alone() {
    let with = "@nolint(missing-title)[cmd]: \"The command says it\"\nexec \"make\"\n";
    let without = "# A comment in the place of the annotation.\nexec \"make\"\n";
    assert_eq!(plan(with), plan(without));
}

/// The plan of a source, without the digest of its bytes. Two texts with the
/// same meaning differ only there.
fn plan(source: &str) -> rcl_plan::Plan {
    let contracts = rcl_contract::spec();
    let profile = Profile::all(&contracts);
    let project = Project::memory(source, &[], &linux(), Limits::default()).unwrap();
    let mut plan = project.check(&contracts, &profile).unwrap().plan;
    let [file] = &plan.sources[..] else {
        panic!("one file: {:?}", plan.sources);
    };
    assert_eq!((&*file.path, file.size), ("main.rcl", source.len() as u64));
    plan.sources.clear();
    plan
}

/// A hook before its owner takes the conditions of its steps like a hook in
/// the block of the owner (language.md, sections 39.12 and 40.5).
#[test]
fn selection_reaches_the_hooks_before_their_owner() {
    let two = "    @build(os): \"darwin\"\n    message \"mac\"\n    message \"all\"\n";
    let owners = [
        "message \"x\"\n",
        "group \"g\":\n    steps:\n        message \"x\"\n",
    ];
    for hook in ["on failure", "always"] {
        for owner in owners {
            let plan = check(&format!("@[{hook}]:\n{two}{owner}"), &[])
                .unwrap()
                .plan
                .to_json();
            assert!(plan.contains("\"all\""), "{hook}: {plan}");
            assert!(!plan.contains("\"mac\""), "{hook}: {plan}");
            // Each row: the steps of the hook, and the place of the error.
            let rows = [
                (
                    "    @build: build.nonsense == \"x\"\n    message \"a\"\n",
                    Code::UnknownField,
                    (2, 19),
                ),
                (
                    "    @build(os): \"darwin\"\n    message \"a\"\n",
                    Code::MissingPart,
                    (1, 1),
                ),
            ];
            for (steps, code, at) in rows {
                let errors = check(&format!("@[{hook}]:\n{steps}{owner}"), &[]).unwrap_err();
                assert_eq!(errors.len(), 1, "{hook}: {errors:?}");
                assert_eq!(errors[0].code, code);
                assert_eq!((errors[0].position.line, errors[0].position.column), at);
            }
        }
    }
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
/// has them, and `small` lacks `message` and `sudo`. Without `local`, no
/// profile provides the session types `local` and `sudo`.
fn profiles(program: &str, target: Option<&str>, local: bool) -> rcl_contract::Profiles {
    let profile = |name: &str, core: &str, net: &str| {
        let sessions = match name {
            _ if !local => "",
            "small" => "local",
            _ => "local, sudo",
        };
        Profile::parse(&format!(
            "profile: 1\nname: {name}\nkernel: K\ncontracts:\n  core:\n    sessions: [{sessions}]\n    operations: [{core}]\n  ssh:\n    sessions: [ssh]\n  net:\n    operations: [{net}]\n"
        ))
        .unwrap()
    };
    let named = vec![
        profile("darwin", "message, exec, fail", ""),
        profile("linux", "message, exec, fail, file", "http.check"),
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
fn the_plan_holds_the_profile_and_kernel_that_a_setting_names() {
    let contracts = rcl_contract::spec();
    let web = "sessions:\n    web: ssh host: \"a\", user: \"b\", agent: true";
    // Each row: the source, the profile of the program, and the sessions
    // of the plan as name, type, kind, profile and kernel. The profile of a
    // session that works through another one is not in the plan, because it
    // can differ from one invocation of a module to the next.
    type Want<'a> = (
        &'a str,
        &'a str,
        SessionKind,
        Option<&'a str>,
        Option<&'a str>,
    );
    let rows: [(String, &str, Vec<Want>); 6] = [
        (
            "sessions:\n    here: local\n".into(),
            "darwin",
            vec![("here", "core/local", SessionKind::Managed, None, None)],
        ),
        (
            format!("{web}\n"),
            "darwin",
            vec![(
                "web",
                "ssh/ssh",
                SessionKind::Managed,
                Some("linux"),
                Some("Linux"),
            )],
        ),
        (
            format!("{web}, os: lower(\"DARWIN\")\n"),
            "linux",
            vec![(
                "web",
                "ssh/ssh",
                SessionKind::Managed,
                Some("darwin"),
                Some("Darwin"),
            )],
        ),
        (
            format!("{web}\n    root: sudo via: web\n"),
            "darwin",
            vec![
                (
                    "web",
                    "ssh/ssh",
                    SessionKind::Managed,
                    Some("linux"),
                    Some("Linux"),
                ),
                ("root", "core/sudo", SessionKind::Managed, None, None),
            ],
        ),
        (
            "session backup: host\n".into(),
            "linux",
            vec![("backup", "core/host", SessionKind::Required, None, None)],
        ),
        (
            "sudo.exec \"id\"\n".into(),
            "linux",
            vec![("sudo", "core/sudo", SessionKind::Undeclared, None, None)],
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
                    s.kind,
                    s.profile.as_deref(),
                    s.kernel.as_deref(),
                )
            })
            .collect();
        assert_eq!(got, want, "{source}");
        let back = rcl_plan::Plan::from_json(&checked.plan.to_json()).unwrap();
        assert_eq!(back, checked.plan, "{source}");
    }
}

/// The sessions of each sequence of `scenario` in the order of the source,
/// and every place that names one, as text.
fn session_names(scenario: &rcl_plan::Scenario) -> Vec<String> {
    fn rows(
        what: &str,
        sessions: &[rcl_plan::Session],
        names: &mut BTreeMap<u32, String>,
        out: &mut Vec<String>,
    ) {
        for s in sessions {
            let via = s
                .via
                .map_or(String::new(), |id| format!(" via {}", names[&id]));
            out.push(format!("{what}: {:?} {}{via}", s.kind, s.name));
            names.insert(s.id, format!("{what}.{}", s.name));
        }
    }
    fn hooks(
        hooks: Option<&rcl_plan::Hooks>,
        names: &mut BTreeMap<u32, String>,
        out: &mut Vec<String>,
    ) {
        for seq in hooks
            .iter()
            .flat_map(|h| h.on_failure.iter().chain(&h.always))
        {
            rows("hook", &seq.sessions, names, out);
            steps(&seq.steps, &seq.handlers, names, out);
        }
    }
    fn steps(
        list: &[Step],
        handlers: &[rcl_plan::Handler],
        names: &mut BTreeMap<u32, String>,
        out: &mut Vec<String>,
    ) {
        for step in list {
            match step {
                Step::Values(_) => out.push("values".into()),
                Step::Session(settings) => {
                    let args: Vec<_> = settings.args.iter().map(|a| a.name.as_str()).collect();
                    out.push(format!("settings {} {args:?}", names[&settings.session]));
                }
                Step::Operation(op) => {
                    let at = (op.at.line, op.at.column);
                    let target = op.target.map_or("target", |id| names[&id].as_str());
                    out.push(format!("{at:?} on {target}"));
                    for bound in &op.sessions {
                        let session = bound.session.map_or("target", |id| names[&id].as_str());
                        out.push(format!("using {} = {session}", bound.name));
                    }
                    hooks(op.hooks.as_ref(), names, out);
                }
                Step::Group(group) => {
                    rows("group", &group.steps.sessions, names, out);
                    if let Some(on) = &group.on {
                        out.push(format!("on {}", names[&on.session]));
                    }
                    steps(&group.steps.steps, &group.steps.handlers, names, out);
                    hooks(group.hooks.as_ref(), names, out);
                }
                Step::Match(step) => {
                    for case in step.cases.iter().map(|c| &c.steps).chain(&step.fallback) {
                        rows("case", &case.sessions, names, out);
                        steps(&case.steps, &case.handlers, names, out);
                    }
                }
            }
        }
        for handler in handlers {
            rows("handler", &handler.steps.sessions, names, out);
            steps(&handler.steps.steps, &handler.steps.handlers, names, out);
        }
    }
    let mut out = Vec::new();
    let mut names = BTreeMap::new();
    rows("scenario", &scenario.sessions, &mut names, &mut out);
    steps(&scenario.steps, &scenario.handlers, &mut names, &mut out);
    out
}

/// What a row shows, the entry, the other files, and the lines of the plan.
type PlanRow<'a> = (&'a str, &'a str, &'a [(&'a str, &'a str)], &'a [&'a str]);

#[test]
fn the_plan_holds_the_sessions_of_each_sequence_in_order() {
    let store =
        "session store: host\n\nsecret token: string\n\nsession other: host\n\nexec \"id\"\n";
    let rows: [PlanRow; 7] = [
        (
            "a session without a declaration that a setting names stands before that session",
            "sessions:\n    here: local\n    app: sudo via: sudo, user: \"app\"\n\nlocal.exec \"a\"\nsudo.exec \"b\"\napp.exec \"c\"\n",
            &[],
            &[
                "scenario: Managed here",
                "scenario: Undeclared sudo",
                "scenario: Managed app via scenario.sudo",
                "scenario: Undeclared local",
                "settings scenario.here []",
                "settings scenario.app [\"user\"]",
                "(5, 1) on scenario.local",
                "(6, 1) on scenario.sudo",
                "(7, 1) on scenario.app",
            ],
        ),
        (
            "a sessions block and on of a group use the sequence that holds the group",
            "sudo.exec \"a\"\n\ngroup \"g\":\n    values:\n        user: \"app\"\n    sessions:\n        app: sudo via: sudo, user: user\n    on: app\n    steps:\n        exec \"b\"\n        sudo.exec \"c\"\n    always:\n        sudo.exec \"d\"\n\ngroup \"h\":\n    on: sudo\n    steps:\n        target.exec \"e\"\n",
            &[],
            &[
                "scenario: Undeclared sudo",
                "(1, 1) on scenario.sudo",
                "group: Managed app via scenario.sudo",
                "group: Undeclared sudo",
                "on group.app",
                "values",
                "settings group.app [\"user\"]",
                "(10, 9) on target",
                "(11, 9) on group.sudo",
                "hook: Undeclared sudo",
                "(13, 9) on hook.sudo",
                "on scenario.sudo",
                "(18, 9) on target",
            ],
        ),
        (
            "a case uses the sequence around the match step",
            "param mode: string\n\nmatch mode:\n    \"a\":\n        sudo.exec \"a\"\n    else:\n        sudo.exec \"b\"\n",
            &[],
            &[
                "scenario: Undeclared sudo",
                "(5, 9) on scenario.sudo",
                "(7, 9) on scenario.sudo",
            ],
        ),
        (
            "a handler has sessions of its own",
            "handler restart:\n    sudo.exec \"a\"\n\nsudo.exec \"b\", notify: restart\n",
            &[],
            &[
                "scenario: Undeclared sudo",
                "(4, 1) on scenario.sudo",
                "handler: Undeclared sudo",
                "(2, 5) on handler.sudo",
            ],
        ),
        (
            "on: target and the prefix target name no session",
            "group \"g\":\n    on: target\n    steps:\n        target.exec \"a\"\n",
            &[],
            &["(4, 9) on target"],
        ),
        (
            "using binds the sessions in the order of the module",
            "import \"./keep.rcl\"\n\nsudo.keep:\n    using:\n        other: target\n        token: \"x\"\n        store: local\n",
            &[("keep.rcl", store)],
            &[
                "scenario: Undeclared sudo",
                "scenario: Undeclared local",
                "(3, 1) on scenario.sudo",
                "using store = scenario.local",
                "using other = target",
            ],
        ),
        (
            "the settings of the sessions at the top stand before the first step",
            "sessions:\n    web: ssh host: \"a\", user: \"b\", agent: true, os: \"linux\"\n\nvalues:\n    a: 1\n\nweb.exec \"id\"\n",
            &[],
            &[
                "scenario: Managed web",
                "settings scenario.web [\"host\", \"user\", \"agent\", \"os\"]",
                "values",
                "(7, 1) on scenario.web",
            ],
        ),
    ];
    for (case, source, files, want) in rows {
        let plan = check(source, files)
            .unwrap_or_else(|e| panic!("{case}: {e:?}"))
            .plan;
        plan.validate().unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(session_names(&plan.scenario), want, "{case}");
        let back = rcl_plan::Plan::from_json(&plan.to_json()).unwrap();
        assert_eq!(back, plan, "{case}");
    }
}

#[test]
fn a_session_stands_only_where_its_scope_and_its_type_allow_it() {
    let module = "session store: host\n\nstore.exec \"id\"\n";
    let ssh = "session store: ssh\n\nstore.exec \"id\"\n";
    // Each row: the source, the module keep.rcl, and the first error.
    let rows: [(&str, &str, (&str, u32, u32)); 20] = [
        (
            "group \"g\":\n    sessions:\n        web: sudo\n    steps:\n        exec \"a\"\n    always:\n        web.exec \"b\"\n",
            module,
            ("RCL2009", 7, 9),
        ),
        (
            "group \"g\":\n    sessions:\n        web: sudo\n    steps:\n        exec \"a\"\n\ngroup \"h\":\n    on: web\n    steps:\n        exec \"b\"\n",
            module,
            ("RCL2009", 8, 9),
        ),
        (
            "sessions:\n    web: sudo\n\ngroup \"g\":\n    sessions:\n        web: local\n    steps:\n        exec \"a\"\n",
            module,
            ("RCL2007", 6, 9),
        ),
        (
            "group \"g\":\n    sessions:\n        web: local\n        web: sudo\n    steps:\n        exec \"a\"\n",
            module,
            ("RCL2006", 4, 9),
        ),
        (
            "group \"g\":\n    sessions:\n        target: local\n    steps:\n        exec \"a\"\n",
            module,
            ("RCL2007", 3, 9),
        ),
        (
            "group \"g\":\n    values:\n        web: 1\n    sessions:\n        web: local\n    steps:\n        exec \"a\"\n",
            module,
            ("RCL2006", 5, 9),
        ),
        (
            "group \"g\":\n    sessions:\n        web: local\n    values:\n        web: 1\n    steps:\n        exec \"a\"\n",
            module,
            ("RCL2006", 5, 9),
        ),
        (
            "sessions:\n    web: local\n\nvalues:\n    web: 1\n",
            module,
            ("RCL2006", 5, 5),
        ),
        (
            "param web: string\n\nsessions:\n    web: local\n",
            module,
            ("RCL2006", 4, 5),
        ),
        (
            "sessions:\n    web: local\n\ngroup \"g\":\n    values:\n        web: 1\n    steps:\n        exec \"a\"\n",
            module,
            ("RCL2007", 6, 9),
        ),
        (
            "sessions:\n    web: local\n\nexec \"a\":\n    each: web in [1]\n",
            module,
            ("RCL2007", 5, 11),
        ),
        (
            "sessions:\n    web: ssh host: name, user: \"b\", agent: true\n\nvalues:\n    name: \"a\"\n\nweb.exec \"id\"\n",
            module,
            ("RCL2009", 2, 20),
        ),
        (
            "group \"g\":\n    sessions:\n        web: sudo user: name\n    values:\n        name: \"a\"\n    steps:\n        exec \"id\"\n",
            module,
            ("RCL2009", 3, 25),
        ),
        ("message sudo\n", module, ("RCL2402", 1, 9)),
        (
            "import \"./keep.rcl\"\n\nkeep:\n    using:\n        store: \"web\"\n",
            module,
            ("RCL2301", 5, 16),
        ),
        (
            "import \"./keep.rcl\"\n\nkeep:\n    using:\n        store: sudo\n",
            ssh,
            ("RCL2301", 5, 16),
        ),
        (
            "import \"./keep.rcl\"\n\nsudo.keep\n",
            module,
            ("RCL2206", 3, 1),
        ),
        (
            "import \"./keep.rcl\"\n\nkeep:\n    using:\n        store: sudo\n        backup: sudo\n",
            module,
            ("RCL2202", 6, 9),
        ),
        (
            "import \"./keep.rcl\"\n\nkeep:\n    using:\n        store: sudo\n        store: local\n",
            module,
            ("RCL2204", 6, 9),
        ),
        (
            "group \"g\":\n    on: \"web\"\n    steps:\n        exec \"a\"\n",
            module,
            ("RCL2301", 2, 9),
        ),
    ];
    for (source, keep, (code, line, column)) in rows {
        let errors = match check(source, &[("keep.rcl", keep)]) {
            Ok(_) => panic!("{source}: no error"),
            Err(errors) => errors,
        };
        let d = &errors[0];
        assert_eq!(
            (
                d.code.to_string().as_str(),
                d.position.line,
                d.position.column
            ),
            (code, line, column),
            "{source}: {d}"
        );
    }
    // A template has a name space of its own without sessions.
    check(
        "sessions:\n    web: local\n\ntemplate line:\n    param web: string\n    param local: string\n\n    text: \"$web $local\"\n\nmessage render(line, \"a\", \"b\")\n",
        &[],
    )
    .unwrap();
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

/// A marker takes a value of the type of the parameter as it is, also one
/// that can be null, and a missing value leaves the parameter unbound
/// (language.md, sections 5.7 and 6.7).
#[test]
fn a_marked_parameter_takes_a_value_of_its_type() {
    let op = r#"primary param single items: list[string]? = null
param single names: list[any] = ["x"]
param utf8 data: bytes? = null

message "$(json(items)) $(json(names)) $(data == null)"
"#;
    let source = r#"import "./op.rcl"

param items: list[string]? = null
param data: bytes? = null
param name: string = "a"

op items, data: data
op null, names: items ?? []
op names: args.name, data: args.name
"#;
    let plan = check(source, &[("op.rcl", op)]).unwrap().plan;
    plan.validate().unwrap();
    let types: Vec<Vec<_>> = plan
        .scenario
        .steps
        .iter()
        .map(|step| match step {
            Step::Operation(op) => op.args.iter().map(|a| a.value.ty.to_string()).collect(),
            step => panic!("an operation: {step:?}"),
        })
        .collect();
    assert_eq!(
        types,
        [
            vec!["list[string]?", "bytes?"],
            vec!["list[string]?", "list[any]"],
            vec!["list[any]", "bytes?"],
        ]
    );
}

/// A step on a session with an error gets no profile, so it has no second
/// error (values.md, section 17).
#[test]
fn a_session_with_an_error_gives_its_steps_no_profile() {
    let contracts = rcl_contract::spec();
    for (session, code) in [
        ("sessions:\n    web: ssh:\n        host: \"h\"\n", "RCL2203"),
        ("session web: nosuch\n", "RCL2005"),
        ("", "RCL2301"),
    ] {
        let source = format!(
            "import \"./a.rcl\"\n\n{session}\ngroup \"g\":\n    on: web\n    steps:\n        file \"/a\", content: \"\"\n        a\n"
        );
        let files = [(
            "a.rcl".to_owned(),
            "file \"/a\", content: \"\"\n".to_owned(),
        )];
        let project = Project::memory(&source, &files, &linux(), Limits::default()).unwrap();
        let profiles = profiles("darwin", None, true);
        let errors = project.check_profiles(&contracts, &profiles).unwrap_err();
        assert_eq!(errors.len(), 1, "{session}: {errors:?}");
        assert_eq!(errors[0].code.to_string(), code);
    }
}

/// The steps of the entry, the modules `a.rcl` and `b.rcl`, and the place of
/// the only error.
type ModuleRow<'a> = (&'a str, &'a str, &'a str, Option<(&'a str, u32, u32)>);

#[test]
fn a_module_is_checked_with_the_profile_of_each_invocation() {
    let head = "import \"./a.rcl\"\n\nsessions:\n    web: ssh host: \"w\", user: \"u\", agent: true\n    mac: ssh host: \"m\", user: \"u\", agent: true, os: \"darwin\"\n\n";
    let file = "file \"/a\", content: \"\"\n";
    let stored = "session store: host\n\nstore.file \"/a\", content: \"\"\n";
    let through = "import \"./b.rcl\"\n\nb\n";
    let on_store = "import \"./b.rcl\"\n\nsession store: host\n\nstore.b\n";
    let second = "session first: host\nsession second: host\n\nsecond.file \"/a\", content: \"\"\n";
    let as_root = "import \"./b.rcl\"\n\nb:\n    using:\n        store: sudo\n";
    let group = "session store: host\n\ngroup \"g\":\n    on: store\n    steps:\n        file \"/a\", content: \"\"\n";
    let on_program = "import \"./b.rcl\"\n\nlocal.b\n";
    let packaged = "import \"std/apt\"\n\napt.key \"docker\":\n    key: \"k\"\n";
    // Each row: the steps of the entry in a program for macOS, the modules
    // a.rcl and b.rcl, and the only error.
    let rows: [ModuleRow; 22] = [
        ("web.a\n", file, file, None),
        ("web.a\nmac.a\nmac.a\n", file, file, Some(("a.rcl", 1, 1))),
        ("a\n", file, file, Some(("a.rcl", 1, 1))),
        (
            "group \"g\":\n    on: web\n    steps:\n        a\n",
            file,
            file,
            None,
        ),
        // A module of a standard package is checked like one of the scenario.
        ("web.a\n", packaged, file, None),
        ("mac.a\n", packaged, file, Some(("std/apt/key.rcl", 19, 1))),
        // A module that nothing invokes gets no profile.
        ("exec \"id\"\n", file, file, None),
        // The profile reaches the modules that a module invokes.
        ("web.a\n", through, file, None),
        ("mac.a\n", through, file, Some(("b.rcl", 1, 1))),
        ("mac.a\n", through, stored, Some(("a.rcl", 3, 1))),
        (
            "web.a:\n    using:\n        store: mac\n",
            on_store,
            file,
            Some(("b.rcl", 1, 1)),
        ),
        (
            "mac.a:\n    using:\n        store: web\n",
            on_store,
            file,
            None,
        ),
        (
            "a:\n    using:\n        second: mac\n        first: web\n",
            second,
            file,
            Some(("a.rcl", 4, 8)),
        ),
        (
            "a:\n    using:\n        second: web\n        first: mac\n",
            second,
            file,
            None,
        ),
        // target is that of the scope around the invocation, and not the
        // session before the head.
        (
            "web.a:\n    using:\n        store: target\n",
            stored,
            file,
            Some(("a.rcl", 3, 7)),
        ),
        (
            "group \"g\":\n    on: web\n    steps:\n        mac.a:\n            using:\n                store: target\n",
            stored,
            file,
            None,
        ),
        (
            "a:\n    using:\n        store: mac\n",
            group,
            file,
            Some(("a.rcl", 6, 9)),
        ),
        // sudo works through the target of the module.
        ("web.a\n", as_root, stored, None),
        ("mac.a\n", as_root, stored, Some(("b.rcl", 3, 7))),
        ("web.a\n", "sudo.exec \"id\"\n", file, None),
        // A step on local has the profile of the program everywhere.
        (
            "web.a\n",
            "local.file \"/a\", content: \"\"\n",
            file,
            Some(("a.rcl", 1, 7)),
        ),
        ("exec \"id\"\n", on_program, file, Some(("b.rcl", 1, 1))),
    ];
    let contracts = rcl_contract::spec();
    let errors = |steps: &str, a: &str, b: &str, target: Option<&str>| {
        let entry = format!("{head}{steps}");
        let files = [("a.rcl", a), ("b.rcl", b)].map(|(n, s)| (n.to_owned(), s.to_owned()));
        let project = Project::memory(&entry, &files, &linux(), Limits::default()).unwrap();
        project
            .check_profiles(&contracts, &profiles("darwin", target, true))
            .err()
            .unwrap_or_default()
    };
    let places = |errors: &[Diagnostic]| -> Vec<(String, u32, u32)> {
        errors
            .iter()
            .map(|d| {
                let at = &d.position;
                (at.file.to_string(), at.line, at.column)
            })
            .collect()
    };
    for (steps, a, b, want) in rows {
        let errors = errors(steps, a, b, None);
        let want = want.map(|(file, line, column)| (file.to_owned(), line, column));
        assert_eq!(
            places(&errors),
            Vec::from_iter(want),
            "{steps}{a}{b}: {errors:?}"
        );
    }
    // A tool can bind the target of the entry to a machine without sudo.
    let errors = errors("a\n", "sudo.exec \"id\"\n", file, Some("small"));
    assert_eq!(places(&errors), [("a.rcl".to_owned(), 1, 1)], "{errors:?}");
}

/// An alias is a name of the value name space, so it takes no predeclared one
/// (language.md, section 28.8). The record `run` is the same in a module.
/// A template sees the names of the imports of its file, also of standard
/// packages, and a loop in it cannot take one.
#[test]
fn a_section_cannot_take_the_name_of_a_standard_import() {
    for import in ["std/apt", "std/prelude"] {
        let source = format!(
            "import \"{import}\" as other\n\ntemplate t:\n    section s:\n        each: other in [\"a\"]\n        text: \"$other\"\n    text: \"x\"\n"
        );
        let errors = check(&source, &[]).unwrap_err();
        assert_eq!(errors[0].code, Code::Shadowing, "{import}: {errors:?}");
        assert_eq!(
            (errors[0].position.line, errors[0].position.column),
            (5, 15)
        );
    }
}

#[test]
fn a_module_reads_the_record_run_and_no_alias_takes_its_name() {
    let module = ("run.rcl", "message run.id\n");
    let plan = check(
        "import \"./run.rcl\" as job\n\njob\nmessage run.id\n",
        &[module],
    );
    plan.unwrap().plan.validate().unwrap();
    for alias in ["args", "params", "result", "run"] {
        let source = format!("import \"./run.rcl\" as {alias}\n");
        let errors = check(&source, &[module]).unwrap_err();
        assert_eq!(errors.len(), 1, "{alias}: {errors:?}");
        assert_eq!(errors[0].code, Code::DuplicateDeclaration);
        assert_eq!(
            (errors[0].position.line, errors[0].position.column),
            (1, 23)
        );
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

/// An operation that a file declares is a module of the plan with the file
/// of the declaration, before the scenario of that file (language.md,
/// section 13.17).
#[test]
fn a_declared_operation_is_a_module_of_the_plan() {
    let entry = r#"import "./tools.rcl" as tools

operation last:
    param job: tools.first.Args
    tools.first:
        forward job

last job: {name: "a"}
tools.first "b"
"#;
    let tools = r#"operation second:
    first "c"

operation first:
    primary param name: string
    message name
    output: name
"#;
    let checked = check(entry, &[("tools.rcl", tools)]).unwrap();
    let plan = &checked.plan;
    plan.validate().unwrap();
    assert_eq!(rcl_plan::Plan::from_json(&plan.to_json()).unwrap(), *plan);
    // An operation comes after those that it invokes. The file tools.rcl
    // has no scenario, so it is no module of the plan itself.
    let modules: Vec<_> = plan
        .modules
        .iter()
        .map(|m| (m.id, &*m.scenario.file, m.scenario.params.len()))
        .collect();
    assert_eq!(
        modules,
        [(0, "tools.rcl", 1), (1, "tools.rcl", 0), (2, "main.rcl", 1)]
    );
    let invoked: Vec<_> = plan
        .scenario
        .steps
        .iter()
        .filter_map(|step| match step {
            rcl_plan::Step::Operation(op) => {
                let module = op.module.as_ref()?;
                Some((module.module, module.name.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(invoked, [(2, "last"), (0, "tools.first")]);
    // The operations of the entry file, for `doc`, and no options.
    assert!(plan.command_line.is_empty());
    let declared: Vec<_> = checked.operations.iter().map(|op| op.module).collect();
    assert_eq!(declared, [2]);
}

#[test]
fn selection_reaches_the_blocks_of_declared_operations() {
    let selected = r#"@build(os): "darwin"
operation install:
    message "darwin"

@build(os): "linux"
operation install:
    @build(os): "darwin"
    param name: string = "a"
    @build(os): "linux"
    param name: string = "b"
    @build(os): "darwin"
    message "darwin"
    message name

install
"#;
    let active = r#"# The operation is removed.
# The operation is removed.
# The operation is removed.

# The operation is kept.
operation install:
    # The parameter is removed.
    # The parameter is removed.
    # The parameter is kept.
    param name: string = "b"
    # The step is removed.
    # The step is removed.
    message name

install
"#;
    assert_eq!(plan(selected), plan(active));
    // Nothing is left of the operation.
    let empty =
        "operation install:\n    @build(os): \"darwin\"\n    message \"a\"\n\nmessage \"b\"\n";
    let errors = check(empty, &[]).unwrap_err();
    let found: Vec<_> = errors.iter().map(|d| (d.code, d.position.line)).collect();
    assert_eq!(found, [(rcl_diag::Code::MissingPart, 1)]);
}

/// An error in an operation is reported in the file that declares it, once,
/// also when files name the operation.
#[test]
fn an_error_in_a_declared_operation_is_reported_once_at_its_place() {
    use rcl_diag::Code;
    let entry = "import \"./tools.rcl\" as tools\n\ntools.NAME \"a\"\ntools.NAME \"b\"\n";
    let tools = "operation NAME:\n    primary param name: string\n    message nme\n\nNAME \"c\"\n";
    // The name `run` is one of the language.
    for (name, code, line, column) in [
        ("start", Code::UnknownName, 3, 13),
        ("run", Code::DuplicateDeclaration, 1, 11),
    ] {
        let tools = tools.replace("NAME", name);
        let errors = check(&entry.replace("NAME", name), &[("tools.rcl", &tools)]).unwrap_err();
        let found: Vec<_> = errors
            .iter()
            .map(|d| (d.code, d.position.to_string()))
            .collect();
        assert_eq!(found, [(code, format!("tools.rcl:{line}:{column}"))]);
    }
}

#[test]
fn a_record_type_can_hold_the_arguments_of_its_module() {
    let entry = "type T:\n    all: Args\n\nparam a: int = 3\n\noutput: T = {all: args}\n";
    let checked = check(entry, &[]).unwrap();
    checked.plan.validate().unwrap();
}

/// A record type that embeds `Args` or `Params` gets the parameters with
/// their types and without defaults (language.md, sections 4.5 and 6.5).
#[test]
fn a_record_type_embeds_the_parameters_of_a_module() {
    const LIB: &str = "import \"./lib.rcl\"\n\n";
    const TWO: &str = "param a: string = \"a\"\nparam b: int\n\n";
    for (name, types, params, rest, want) in [
        (
            "Params",
            "type X:\n    embed Params\n    extra: int = 1\n\n",
            TWO,
            "values:\n    x: X {a: a, b: b}\n\nmessage \"$(x.a) $(x.b) $(x.extra)\"\n",
            "",
        ),
        (
            "Params without a default",
            "type X:\n    embed Params\n\n",
            TWO,
            "values:\n    x: X {b: b}\n",
            "RCL2203 at 8:8",
        ),
        (
            "Args",
            "type X:\n    embed Args\n\n",
            TWO,
            "values:\n    x: X {b: b}\n\nmessage x.a ?? \"none\"\n",
            "",
        ),
        (
            "Args with a field that can be missing",
            "type X:\n    embed Args\n\n",
            TWO,
            "values:\n    x: X {b: b}\n\nmessage x.a\n",
            "RCL2303 at 10:9",
        ),
        (
            "an inferred type",
            "type X:\n    embed Params\n\n",
            "param a = [1, 2]\n\n",
            "values:\n    x: X {a: [3]}\n\nmessage \"$(x.a[0] + 1)\"\n",
            "",
        ),
        (
            "a value that is not of the inferred type",
            "type X:\n    embed Params\n\n",
            "param a = [1, 2]\n\n",
            "values:\n    x: X {a: [\"one\"]}\n",
            "RCL2301 at 7:15",
        ),
        (
            "an inferred type through another parameter",
            "type X:\n    embed Params\n\n",
            "param a = b + 1\nparam b = 2\n\n",
            "values:\n    x: X {a: 1, b: 2}\n\nmessage \"$(x.a + x.b)\"\n",
            "",
        ),
        (
            "a default with an error",
            "type X:\n    embed Params\n\n",
            "param a = nothing\n\n",
            "message \"x\"\n",
            "RCL2001 at 4:11",
        ),
        (
            "a type inside another one",
            "type Y:\n    all: list[X]\n\ntype X:\n    embed Params\n\n",
            "param a = 1\n\n",
            "values:\n    y: Y {all: [{a: 2}]}\n\nmessage \"$(y.all[0].a + 1)\"\n",
            "",
        ),
        (
            "a type that embeds one that embeds Params",
            "type Y:\n    embed X\n\ntype X:\n    embed Params\n\n",
            "param a = 1\n\n",
            "values:\n    y: Y {a: 2}\n\nmessage \"$(y.a + 1)\"\n",
            "",
        ),
        (
            "a generic type",
            "type Box[T]:\n    embed Params\n    item: T\n\n",
            "param a = 1\n\n",
            "values:\n    x: Box[string] {a: 2, item: \"x\"}\n\nmessage \"$(x.a + 1) $(x.item)\"\n",
            "",
        ),
        (
            "a parameter of a template",
            "type X:\n    embed Params\n\n",
            "param a = 1\n\n",
            "template show:\n    param x: X\n    text: \"a is $(x.a)\"\n\nmessage render(show, x: params)\n",
            "",
        ),
        (
            "a parameter of the type",
            "type X:\n    embed Params\n\n",
            "param a: list[X]\n\n",
            "message \"x\"\n",
            "RCL2008 at 1:6",
        ),
        (
            "a parameter whose default has the type",
            "type X:\n    embed Params\n\n",
            "param a = X {a: 1}\n\n",
            "message \"x\"\n",
            "RCL2307 at 4:7",
        ),
        (
            "a field with the name of a parameter",
            "type X:\n    embed Params\n    a: int\n\n",
            TWO,
            "message \"x\"\n",
            "RCL2006 at 3:5",
        ),
        (
            "Params of a module",
            "type X:\n    embed lib.Params\n\n",
            "",
            "values:\n    x: X {root: \"/srv\", path: \"/etc\", mode: 1}\n\nmessage x.path\n",
            "",
        ),
        (
            "Params of a module without a constant default",
            "type X:\n    embed lib.Params\n\n",
            "",
            "values:\n    x: X {root: \"/srv\", path: \"/etc\"}\n",
            "RCL2203 at 7:8",
        ),
        (
            "a typed record of Params of a module",
            "",
            "",
            "values:\n    x: lib.Params {root: \"/srv\", path: \"/etc\"}\n",
            "RCL2203 at 4:8",
        ),
        (
            "a type of a module that embeds Params",
            "",
            "",
            "values:\n    x: lib.All {root: \"/srv\", path: \"/etc\", mode: 1}\n\nmessage x.path\n",
            "",
        ),
        (
            "a generic type of a module that embeds Params",
            "",
            "param root: int = 1\n\n",
            "values:\n    x: lib.Box[int] {root: \"/srv\", path: \"/etc\", mode: 1, item: root}\n\nmessage x.root + x.path\n",
            "",
        ),
        (
            "a generic type of a module without a default",
            "",
            "",
            "values:\n    x: lib.Box[int] {root: \"/srv\", item: 1}\n",
            "RCL2203 at 4:8",
        ),
        (
            "a parameter block",
            "",
            "params:\n    embed lib.Params\n\n",
            "message \"$path $mode\"\n",
            "",
        ),
    ] {
        let module = "type All:\n    embed Params\n\ntype Box[T]:\n    embed Params\n    item: T\n\nparam root: string\nparam path: string = \"$root/etc\"\nparam mode = 3\n\nmessage path\n";
        let used = [types, params, rest]
            .iter()
            .any(|part| part.contains("lib."));
        let import = if used { LIB } else { "" };
        let entry = format!("{import}{types}{params}{rest}");
        let got = match check(&entry, &[("lib.rcl", module)]) {
            Ok(checked) => {
                checked
                    .plan
                    .validate()
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
                String::new()
            }
            Err(errors) => errors
                .iter()
                .map(|d| format!("{} at {}:{}", d.code, d.position.line, d.position.column))
                .collect::<Vec<_>>()
                .join(", "),
        };
        assert_eq!(got, want, "{name}");
    }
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
    // The files of the tool are no files of the project (tool.md, section
    // "The lines").
    let sources: Vec<_> = checked.plan.sources.iter().map(|s| &*s.path).collect();
    assert_eq!(sources, ["main.rcl"]);
}

/// `./std/...` names a file of the project, and `std/...` a standard package
/// (language.md, section 13.2). The two can have the same path.
#[test]
fn a_directory_std_of_a_project_is_not_the_standard_library() {
    let own = "param name: string\n\nmessage \"my own key $name\"\n";
    let code = "param name: string\n\nfail \"no\", code: \"RCL4005\"\n";
    let greet = "template hello:\n    text: \"Hello\"\n";
    let both = r#"import "./std/apt/key.rcl" as mine
import "std/apt"
import "./std/greet.rcl"

mine name: render(greet.hello)
apt.key "docker":
    key: "k"
"#;
    let checked = check(both, &[("std/apt/key.rcl", own), ("std/greet.rcl", greet)]);
    let plan = checked.unwrap().plan;
    plan.validate().unwrap();
    let json = plan.to_json();
    for text in ["my own key", "/etc/apt/keyrings/"] {
        assert!(json.contains(text), "{text}: {json}");
    }
    // Only a module of the standard library names the code of `fail`.
    let errors = check(
        "import \"./std/apt/key.rcl\"\n\nkey name: \"x\"\n",
        &[("std/apt/key.rcl", code)],
    )
    .unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::UnknownArgument);
    assert_eq!(
        (errors[0].position.line, errors[0].position.column),
        (3, 12)
    );
}

#[test]
fn an_operation_of_a_standard_package_works_on_the_session_of_its_step() {
    let entry = r#"import "std/apt"

sessions:
    web: ssh host: "w", user: "u", agent: true

web.apt.key "docker":
    key: "-----BEGIN PGP PUBLIC KEY BLOCK-----\nmQINBFit\n-----END PGP PUBLIC KEY BLOCK-----\n"
"#;
    let plan = check(entry, &[]).unwrap().plan;
    let op = plan.scenario.steps.iter().find_map(|step| match step {
        rcl_plan::Step::Operation(op) => Some(op),
        _ => None,
    });
    let op = op.expect("the scenario has an operation");
    assert_eq!(op.module.as_ref().expect("a module").name, "apt.key");
    assert_eq!(op.target, Some(plan.scenario.sessions[0].id));
}

#[test]
fn an_import_of_a_package_that_std_does_not_have_is_rcl2102() {
    let errors = check("import \"std/nothing\"\n", &[]).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code, Code::PackageNotAvailable);
    assert_eq!((errors[0].position.line, errors[0].position.column), (1, 8));
}

#[test]
fn a_manifest_names_parameters_of_the_module_that_manages_a_thing() {
    let entry = "import \"std/fixture\"\n\nfixture.line \"/etc/hosts\"\n";
    let line = "primary param path: string\n\nmessage path\n";
    let check_key = |key: &str| {
        let manifest = format!(
            "package: std/fixture\nlanguage: 1\noperations:\n  line:\n    module: ./line.rcl\n    manages: {{kind: file, key: [{key}], part: true}}\n"
        );
        let files = [
            ("std/fixture/package.yaml", manifest.as_str()),
            ("std/fixture/line.rcl", line),
        ];
        check(entry, &files)
    };
    let plan = check_key("path").unwrap().plan;
    let op = plan.scenario.steps.iter().find_map(|step| match step {
        rcl_plan::Step::Operation(op) => op.module.as_ref(),
        _ => None,
    });
    let manages = op
        .expect("an invocation")
        .manages
        .as_ref()
        .expect("a thing");
    assert_eq!(
        (manages.kind.as_str(), manages.key.as_slice(), manages.part),
        ("file", ["path".to_owned()].as_slice(), true)
    );
    let errors = check_key("path, name").unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::PackageNotAvailable);
    assert_eq!((errors[0].position.line, errors[0].position.column), (1, 8));
    assert!(
        errors[0].message.contains("\"name\""),
        "{}",
        errors[0].message
    );
}

#[test]
fn an_alias_of_every_import_is_a_name_of_its_own() {
    // Each row: the source, and the line and the column of the second name.
    for (source, line, column) in [
        (
            "import \"std/apt\" as conf\nparam conf: string\n\nmessage conf\n",
            2,
            7,
        ),
        ("import \"std/apt\" as target\n\nmessage \"x\"\n", 1, 21),
        ("import \"std/prelude\" as args\n\nmessage \"x\"\n", 1, 25),
        (
            "import \"std/apt\" as conf\nimport \"std/yum\" as conf\n\nconf.key \"x\":\n    key: \"k\"\n",
            2,
            21,
        ),
        (
            "import \"std/apt\" as conf\nsessions:\n    conf: sudo\n\nconf.exec \"id\"\n",
            3,
            5,
        ),
    ] {
        let errors = check(source, &[]).unwrap_err();
        let d = &errors[0];
        assert_eq!(
            (d.code, d.position.line, d.position.column),
            (Code::DuplicateDeclaration, line, column),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn a_program_has_the_modules_of_the_prelude_that_its_heads_reach() {
    let module = "primary param name: string\n\nmessage name\n";
    // Each row: the source, and the modules of the plan.
    for (source, want) in [
        ("package \"nginx\"\n", &["std/prelude/package.rcl"][..]),
        (
            "import \"./lib.rcl\" as package\n\npackage \"nginx\"\n",
            &["lib.rcl"],
        ),
        (
            "import \"std/prelude\" as p\nimport \"./lib.rcl\" as package\n\npackage \"nginx\"\nsudo.p.package \"nginx\"\n",
            &["lib.rcl", "std/prelude/package.rcl"],
        ),
        // The session of the group is no name outside of it.
        (
            "group \"g\":\n    sessions:\n        package: sudo\n    steps:\n        package.exec \"id\"\n\npackage \"nginx\"\n",
            &["std/prelude/package.rcl"],
        ),
        (
            "import \"std/prelude\"\n\ndefaults for prelude.package: state: \"latest\"\n\nprelude.package \"nginx\"\n",
            &["std/prelude/package.rcl"],
        ),
    ] {
        let plan = check(source, &[("lib.rcl", module)])
            .unwrap_or_else(|e| panic!("{source}: {e:?}"))
            .plan;
        let mut files: Vec<_> = plan
            .modules
            .iter()
            .map(|m| m.scenario.file.to_string())
            .collect();
        files.sort();
        // An operation of the prelude can use others.
        files.retain(|name| !name.starts_with("std/") || name.ends_with("package.rcl"));
        assert_eq!(files, want, "{source}");
    }
}

#[test]
fn an_error_names_what_hides_an_operation_and_how_to_reach_it() {
    let module = "primary param name: string\n\nmessage name\n";
    for (source, text) in [
        (
            "import \"./lib.rcl\" as fs\n\nfs.read \"/etc/hosts\"\n",
            "after import \"std/prelude\" as p, write p.fs.read",
        ),
        (
            "import \"std/prelude\"\nimport \"./lib.rcl\" as fs\n\nfs.read \"/etc/hosts\"\n",
            "write prelude.fs.read",
        ),
        (
            "sessions:\n    fs: sudo\n\nfs.read \"/etc/hosts\"\n",
            "write p.fs.read",
        ),
        (
            "import \"./lib.rcl\" as exec\n\ndefaults for exec: workdir: \"/srv\"\n",
            "write p.exec",
        ),
        ("values: sudo: 1\n\nsudo.exec \"id\"\n", "no session here"),
    ] {
        let errors = check(source, &[("lib.rcl", module)]).unwrap_err();
        assert_eq!(errors[0].code, Code::UnknownCommand, "{source}");
        assert!(errors[0].message.contains(text), "{source}: {errors:?}");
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

#[test]
fn an_operation_of_the_prelude_works_on_the_session_of_its_step() {
    let entry = "group \"g\":\n    sessions:\n        web: ssh host: \"w\", user: \"u\", agent: true, os: OS\n    steps:\n        web.file.line \"/etc/environment\":\n            line: \"LANG=C.UTF-8\"\n";
    let contracts = rcl_contract::spec();
    let all = Profile::all(&contracts);
    let mut without = all.clone();
    without.prelude.retain(|name| name != "file.line");
    let named = |name: &str, profile: &Profile| Profile {
        name: name.to_owned(),
        ..profile.clone()
    };
    // Only the profile of the machine counts, and not that of the program.
    for (os, program, want) in [("linux", &without, None), ("darwin", &all, Some((5, 13)))] {
        let profiles = rcl_contract::Profiles {
            program: named("program", program),
            named: vec![named("linux", &all), named("darwin", &without)],
            fallback: None,
            target: None,
        };
        let source = entry.replace("OS", &format!("{os:?}"));
        let project = Project::memory(&source, &[], &linux(), Limits::default()).unwrap();
        let got = project.check_profiles(&contracts, &profiles);
        match want {
            None => {
                let plan = got.unwrap().plan;
                let Some(rcl_plan::Step::Group(group)) = plan.scenario.steps.first() else {
                    panic!("the first step is a group");
                };
                let step = group.steps.steps.iter().find_map(|step| match step {
                    rcl_plan::Step::Operation(op) => Some(op),
                    _ => None,
                });
                let op = step.expect("the group has an operation");
                assert!(op.module.as_ref().is_some_and(|m| m.operation));
                assert_eq!(op.target, Some(group.steps.sessions[0].id));
            }
            Some(at) => {
                let first = &got.unwrap_err()[0];
                assert_eq!(first.code, Code::NotSupported, "{first}");
                assert_eq!((first.position.line, first.position.column), at);
            }
        }
    }
}

/// The parameters of the entry scenario, all at one position: a default
/// stays at its place in the module.
fn params(checked: &Checked) -> Vec<Param> {
    fn place(expr: &mut Expr) {
        expr.at = Pos::new("main.rcl", 1, 1);
        expr.children_mut().into_iter().for_each(place);
    }
    checked.plan.validate().unwrap();
    let mut params = checked.plan.scenario.params.clone();
    params
        .iter_mut()
        .filter_map(|p| p.default.as_mut())
        .for_each(place);
    params
}

/// A parameter block takes the defaults of the module over, also those that
/// read other parameters (language.md, sections 6.2 and 6.5).
#[test]
fn an_embedded_default_reads_the_parameters_of_the_block() {
    let wrapped = "import \"./db.rcl\" as db\n\nparams:\n    embed db.Params\n    host: string = \"main\"\n\noutput: url\n";
    let twice = [
        "import \"./mid.rcl\" as mid\n\nparams:\n    embed mid.Params\n    host: string = \"main\"\n\noutput: url\n",
        "import \"./db.rcl\" as db\n\nparams:\n    embed db.Params\n\nmessage \"mid\"\n",
    ];
    for (name, defaults) in [
        (
            "a value and an argument",
            "param url: string = \"http://$server:$port\"\nparam port: int = 80 if args.server is missing else 8080\nparam server: string = \"db\"\n",
        ),
        (
            "a chain with an inferred type",
            "param url = \"http://$server\"\nparam server = \"$name.local\"\nparam name: string\n",
        ),
        (
            "a collection",
            "param url: list[string] = [\"$name.$domain\" for name in names when name != domain]\nparam names: list[string]\nparam domain: string = args[\"domain\"] ?? \"local\"\n",
        ),
        ("a constant", "param url: string = \"http://\" + \"db\"\n"),
    ] {
        let module = format!("{defaults}\nmessage \"x\"\n");
        let direct = format!("{defaults}param host: string = \"main\"\n\noutput: url\n");
        let want = params(&check(&direct, &[]).unwrap_or_else(|d| panic!("{name}: {d:?}")));
        let once = check(wrapped, &[("db.rcl", &module)]);
        assert_eq!(params(&once.unwrap()), want, "{name}");
        let files = [("mid.rcl", twice[1]), ("db.rcl", module.as_str())];
        assert_eq!(params(&check(twice[0], &files).unwrap()), want, "{name}");
    }
}

#[test]
fn an_embedded_default_keeps_the_scope_of_its_module() {
    let entry = "import \"./lib.rcl\" as lib\n\ntype Server:\n    other: int\n\nparams:\n    embed lib.Params\n    extra: int = 1\n\noutput: [text, count, server.name]\n";
    let module = "type Server:\n    name: string\n\nparam count: string = json(args)\nparam name: string = \"db\"\nparam text: string = render(greeting, name: name)\nparam server: Server = {name: name}\n\ntemplate greeting:\n    param name: string\n    text: \"Hello, $name\"\n\nmessage text\n";
    let checked = check(entry, &[("lib.rcl", module)]).unwrap();
    checked.plan.validate().unwrap();
    // The record args of the module has no field for a parameter of the block.
    let count = checked.plan.scenario.params[0].default.as_ref().unwrap();
    assert_eq!(&*count.at.file, "lib.rcl");
    let ExprKind::Call { args, .. } = &count.kind else {
        panic!("a call: {count:?}")
    };
    let given = &args[0];
    assert_eq!(given.ty, Type::Record("module.1.args".into()));
    assert_eq!(given.children().len(), 4);
}

#[test]
fn a_parameter_that_the_block_declares_again_is_one_error() {
    let entry = "import \"./db.rcl\" as db\n\nparams:\n    embed db.Params\n    server: string\n\nmessage url\n";
    let module = "param url: string = \"http://$server:$(args.server ?? \"none\")\"\nparam server: string = \"db\"\n\nmessage url\n";
    let errors = check(entry, &[("db.rcl", module)]).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, Code::DuplicateDeclaration);
}

/// A template is right for its other callers, so the argument of `render`
/// that brings the secret has the error, and the message names the key
/// (secrets.md, section 5).
#[test]
fn a_secret_that_becomes_a_key_in_a_template_is_an_error_at_the_argument() {
    const LIB: &str = r#"template direct returns map[string]:
    param name: string
    param value: string = "1"

    data:
        "TOOL_$name": value

template chain returns map[string]:
    param name: string
    param other: string = ""

    values:
        full: "$other$name"

    data: render(direct, upper(full))

template listed returns map[string]:
    param names: list[string]
    param on: bool = true

    data: collect
        each: name in names
        when: on
        key: name
        item: "1"

template usual returns map[string]:
    param name: string
    param key: string = "TOOL_$name"
    param extra: map[string] = {"$name": "1"}

    data:
        "$key": render(text, extra)

template text:
    param rows: map[string]

    text: "$(json(rows))"
"#;
    // The call of each row with `|` before the error, the key and the
    // parameter that the message names.
    let rows = [
        ("direct, name: \"TOKEN\", value: token", None),
        ("direct, |token", Some(("6:9", "name"))),
        (
            "direct, value: \"1\", name: |\"x\" + token",
            Some(("6:9", "name")),
        ),
        ("chain, \"x\"", None),
        ("chain, |token", Some(("6:9", "name"))),
        ("chain, \"x\", other: |token", Some(("6:9", "other"))),
        ("listed, [\"a\", |token]", Some(("24:14", "names"))),
        ("listed, [\"a\"], token == \"\"", None),
        // The defaults of key and extra read name.
        ("usual, |token", Some(("30:33", "name"))),
        ("usual, |token, extra: {}", Some(("33:9", "name"))),
        ("usual, token, extra: {}, key: \"a\"", None),
        ("usual, \"a\", key: |token", Some(("33:9", "key"))),
    ];
    for (call, want) in rows {
        let source = format!(
            "import \"./lib.rcl\"\nsecret token: string\n\nexec \"tool\", env: render(lib.{call})\n"
        );
        let column = source.lines().last().and_then(|line| line.find('|'));
        let got = check(&source.replace('|', ""), &[("lib.rcl", LIB)]);
        let Some((key, param)) = want else {
            assert!(got.is_ok(), "{call}: {got:?}");
            continue;
        };
        let errors = got.expect_err(call);
        let [error] = errors.as_slice() else {
            panic!("{call}: {errors:?}");
        };
        let at = error.position.offset as usize - source.find("exec").expect("a step");
        assert_eq!(
            (error.code, &*error.position.file, Some(at)),
            (Code::SensitiveValueDisclosed, "main.rcl", column),
            "{call}: {}",
            error.message
        );
        assert!(
            error.message.contains(&format!("lib.rcl:{key},"))
                && error.message.contains(&format!("parameter {param} of")),
            "{call}: {}",
            error.message
        );
    }
}
