//! Tests of the generator: golden modules, every accepted source of slice 1
//! through `llvm-as`, the same bytes for the same plan, a pack that does
//! not know a name of the plan, and the steps of a build up to `lld`.
//!
//! `tests/pack` holds `pack.json`, `abi.json` and `abi.ll` of the pack
//! `darwin-arm64` of rnclang/runtime at 7b639a9d5913. `RCL_UPDATE=1`
//! writes the golden files again.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rcl_contract::Profile;
use rcl_llvm::{
    BITCODE, IR, Library, LinkMode, Pack, Stop, Tools, build, build_library, generate,
    generate_library, library_args, link_args,
};
use rcl_plan::Plan;

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

fn pack() -> Pack {
    Pack::load(&dir().join("pack")).expect("the pack of the tests")
}

/// A pack whose `abi.json` is changed by `edit`.
fn pack_with(edit: impl Fn(&mut serde_json::Value)) -> Pack {
    let read = |f: &str| std::fs::read_to_string(dir().join("pack").join(f)).expect("a file");
    let mut abi: serde_json::Value = serde_json::from_str(&read("abi.json")).expect("JSON");
    edit(&mut abi);
    Pack::from_parts(
        "broken",
        &read("pack.json"),
        &abi.to_string(),
        &read("abi.ll"),
    )
    .expect("the pack")
}

fn plan(source: &str) -> Plan {
    plan_with_folding(source, rcl_check::Folding::On)
}

/// The plan of a project: `main.rcl` with `source`, and `files`.
fn project_plan(source: &str, files: &[(&str, &str)]) -> Plan {
    let files: Vec<(String, String)> = files
        .iter()
        .map(|(n, t)| ((*n).to_owned(), (*t).to_owned()))
        .collect();
    let target = rcl_contract::Target::new("linux", "amd64").expect("a target");
    let project =
        rcl_project::Project::memory(source, &files, &target, rcl_project::Limits::default())
            .expect("the project");
    let profiles = rcl_contract::Profiles::spec("linux").expect("the profile linux");
    project
        .check_profiles(&rcl_contract::spec(), &profiles)
        .unwrap_or_else(|d| panic!("{source:?}: {d:?}"))
        .plan
}

fn plan_with_folding(source: &str, folding: rcl_check::Folding) -> Plan {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let contracts = rcl_contract::spec();
    rcl_check::check_with_folding(&parsed, &contracts, &Profile::all(&contracts), folding)
        .unwrap_or_else(|d| panic!("{source:?}: {d:?}"))
        .plan
}

/// `llvm-as` of the Rust toolchain (the component `llvm-tools`).
fn llvm_as() -> PathBuf {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let run = |args: &[&str]| {
        let out = Command::new(&rustc)
            .args(args)
            .output()
            .expect("rustc runs");
        String::from_utf8(out.stdout).expect("UTF-8")
    };
    let sysroot = run(&["--print", "sysroot"]);
    let host = run(&["-vV"])
        .lines()
        .find_map(|l| l.strip_prefix("host: ").map(str::to_owned))
        .expect("the host of rustc");
    let path = Path::new(sysroot.trim())
        .join("lib/rustlib")
        .join(host)
        .join("bin/llvm-as");
    assert!(
        path.exists(),
        "{} is missing: rust-toolchain.toml installs the component llvm-tools",
        path.display()
    );
    path
}

/// Assembles `ir` and gives the error of `llvm-as`, if any.
fn assemble(llvm_as: &Path, name: &str, ir: &str) -> Result<(), String> {
    // Case names repeat across suites in the same process. Each assembler
    // owns its input and output pipes, even when two cases have the same name.
    let mut child = Command::new(llvm_as)
        .args(["-", "-o", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("llvm-as runs");
    let written = child
        .stdin
        .take()
        .expect("piped input")
        .write_all(ir.as_bytes());
    let result = child.wait_with_output().expect("llvm-as finishes");
    if !result.status.success() {
        return Err(format!(
            "{name}: {}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    written.map_err(|e| format!("{name}: {e}"))?;
    if result.stdout.is_empty() {
        return Err(format!("{name}: llvm-as produced no bitcode"));
    }
    Ok(())
}

/// Modules of the golden projects, by the name of the golden file.
const MODULES: [(&str, &str, &str); 4] = [
    (
        "module",
        "retention.rcl",
        "primary param dir: string\nparam keep: int = 3\n\nhandler report:\n    message \"Pruned $dir\"\n\nexec [\"prune\", dir, \"$keep\"] as pruned:\n    notify: report\n    output: result.text\n\noutput: pruned.output\n",
    ),
    (
        "secrets",
        "login.rcl",
        "primary param user: string\nsecret password: string\n\nexec [\"login\", user]:\n    stdin: password\n",
    ),
    (
        "sessions",
        "archive.rcl",
        "primary param path: string\n\nsession backup: host\n\nexec [\"tar\", \"-czf\", \"/tmp/app.tar.gz\", path]\nbackup.exec \"ls /srv/backup\"\n",
    ),
    (
        "deferred-handlers",
        "retention.rcl",
        "primary param dir: string\n\nhandler report:\n    message \"Pruned $dir\"\n\nexec [\"prune\", dir]:\n    notify: report\n",
    ),
];

const GOLDEN: [(&str, &str); 23] = [
    (
        "sessions",
        "import \"./archive.rcl\"\n\nparam server: string\nsecret pass: string\n\nsessions:\n    web: ssh:\n        host: server\n        user: \"deploy\"\n        password: pass\n    root: sudo via: web\n\nroot.exec \"systemctl restart app\"\n\ngroup \"As the app\":\n    values:\n        user: \"app\"\n\n    sessions:\n        app: sudo via: root, user: user\n\n    on: app\n\n    steps:\n        exec \"id -un\"\n\nsudo.archive \"/var/lib/app\":\n    using:\n        backup: web\n\narchive \"/etc/app\":\n    using:\n        backup: target\n",
    ),
    (
        "secrets",
        "import \"./login.rcl\" as login\n\nparam host: string\n## The token of the registry.\nsecret token: string\nsecret key: bytes\n\nvalues:\n    header: \"Bearer $token\"\n\nexec [\"curl\", \"-H\", expose(header), host] as answer:\n    env:\n        TOKEN: token\n        HOST: host\n\nlogin \"web\":\n    using:\n        password: token\n\nfile \"/etc/app/key\":\n    content: key\n    sensitive: true\n",
    ),
    (
        "group",
        "param fresh: bool\n\ngroup \"Install\" as install:\n    when: fresh\n\n    values:\n        dir: \"/opt/app\"\n\n    steps:\n        exec [\"mkdir\", \"-p\", dir] as made\n\n    output: made.changed\n\n    on failure:\n        message \"The installation failed: $(result.status)\"\n\noutput: install.status\n",
    ),
    (
        "match-step",
        "param family: string\n\nmatch family as packages:\n    \"debian\", \"ubuntu\":\n        exec \"apt-get update\"\n        output: \"apt\"\n\n    else:\n        exec \"dnf makecache\"\n        output: \"dnf\"\n\noutput: packages.status\n",
    ),
    (
        "handler",
        "param config: string\n\nhandler reload:\n    exec \"systemctl reload nginx\"\n\ngroup \"Configure\":\n    steps:\n        exec [\"write\", config]:\n            notify: reload\n",
    ),
    (
        "deferred-handlers",
        "import \"./retention.rcl\" as retention\n\nretention \"/opt/releases\", deferHandlers: true\n\ngroup \"Configure\":\n    deferHandlers: true\n    handler reload:\n        exec \"systemctl reload nginx\"\n\n    steps:\n        exec \"make\":\n            notify: reload\n",
    ),
    (
        "repeated",
        "param hosts: list[string]\n\nexec [\"ping\", \"-c\", \"1\", host] as pings:\n    each: host in hosts\n    concurrency: 4\n    output: result.text\n\noutput: pings.items\n",
    ),
    (
        "repeated-group",
        "param sites: map[int]\n\ngroup \"Sites\" as deployed:\n    each: name, port in sites\n    maxFailures: 1\n\n    steps:\n        message \"$name on $port\"\n\n    output: port\n\noutput: deployed.iterations\n",
    ),
    (
        "policies",
        "exec \"make\" as built:\n    title: \"Build\"\n    policy:\n        timeout: 5m\n        attempts: 3\n        delay: 1s\n        allowFail: true\n        changedWhen: result.exitCode == 0\n        failedWhen: result.stderr != \"\"\n\n    on failure:\n        message \"failed: $(result.status)\"\n\n    always:\n        message \"done\"\n\noutput: built.attempts\n",
    ),
    (
        "module",
        "import \"./retention.rcl\" as retention\n\nretention \"/opt/releases\" as cleanup:\n    keep: 5\n\nretention \"/opt/logs\"\n\noutput: cleanup.status\n",
    ),
    (
        "arguments",
        "param name: string\nparam port: int = 80\n\nvalues:\n    input: args\n    bound: params\n\nmessage input.name\n\noutput: bound\n",
    ),
    (
        "message",
        "## Who to greet.\nparam name: string = \"world\"\nmessage \"Hello, $name\"\n",
    ),
    (
        "exec",
        "param unit: string\nparam skipRestart: bool = false\n\nexec \"systemctl restart $unit\" as restart:\n    title: \"Restarting $unit\"\n    when: not skipRestart\n    output: result.text\n\noutput: restart.skipped\n",
    ),
    (
        "operators",
        "values:\n    a: 1 + 2\n    b: a == 3 and not false\n    c: [\"x\", \"y\"]\n\noutput: b or a != 0\n",
    ),
    (
        "command",
        "param x: string\nexec \"echo 'a  b' \\\"$x\\\" --v=$x\"\n",
    ),
    (
        "results",
        "exec [\"true\"] as t\n@[title]: \"Exit $(t.exitCode == 0)\"\nmessage t.text + t.stderr\n",
    ),
    (
        "maps",
        "param stage: string\nparam variable: string\n\nexec \"make install\":\n    env:\n        \"PREFIX\": \"/opt/app\"\n        \"$variable\": \"2\"\n        \"$(stage)_DIR\": \"/srv/$stage\"\n    workdir: \"/srv/app\"\n",
    ),
    (
        "spread",
        "values:\n    packages: [\"nginx\", \"lib x\"]\n\nexec \"apt-get install $packages --yes $packages\"\n",
    ),
    (
        "fragments",
        "template t:\n    param lines: list[string]\n    text: f|\n        first\n          $[lines]\n        last\n\noutput: render(t, [\"a\", \"b\"])\n",
    ),
    (
        "match",
        "param n: int\nparam text: string\n\noutput: match n\n    -1, 0: 0\n    else: match text\n        \"skip\": 1\n        else: parse[int](text)\n",
    ),
    (
        "collect",
        "param xs: list[int]\nvalues:\n    offset: 2\n    mapped: collect\n        each: i, x in xs\n        when: x != 0\n        key: \"k$i\"\n        item: x + offset\noutput: mapped\n",
    ),
    (
        "output",
        "exec \"nproc\" as cpus:\n    output: result\n\nmessage \"Status \" + cpus.output.status\n\noutput: cpus.output.outcome + cpus.stdout\n",
    ),
    // An entry that a dry run does not know leaves the others known.
    (
        "outputs",
        "exec \"nproc\" as cpus\n\noutputs:\n    name: \"web\"\n    count: cpus.text\n",
    ),
];

/// The plan of a golden file, with its modules.
fn golden_plan(name: &str, source: &str) -> Plan {
    let files: Vec<(&str, &str)> = MODULES
        .iter()
        .filter(|(n, _, _)| *n == name)
        .map(|(_, file, text)| (*file, *text))
        .collect();
    project_plan(source, &files)
}

#[test]
fn concurrent_assemblies_keep_same_named_modules_separate() {
    // The golden modules and the conformance suite both include "message".
    // Mix good and bad IR so reading a peer's input cannot pass unnoticed.
    let tool = &llvm_as();
    let ready = &std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for i in 0..4 {
            scope.spawn(move || {
                let valid = i % 2 == 0;
                let ir = if valid {
                    "define void @f() { ret void }"
                } else {
                    "invalid instruction"
                };
                ready.wait();
                let result = assemble(tool, "message", ir);
                if valid {
                    assert!(result.is_ok(), "{result:?}");
                } else {
                    let err = result.unwrap_err();
                    assert!(err.contains("invalid instruction"), "{err}");
                }
            });
        }
    });
}

#[test]
fn golden_modules() {
    let pack = pack();
    let update = std::env::var_os("RCL_UPDATE").is_some();
    let mut failed = Vec::new();
    for (name, source) in GOLDEN {
        let ir =
            generate(&golden_plan(name, source), &pack).unwrap_or_else(|e| panic!("{name}: {e}"));
        let path = dir().join("golden").join(format!("{name}.ll"));
        if update {
            std::fs::write(&path, &ir).expect("the golden file");
            continue;
        }
        let want = std::fs::read_to_string(&path).unwrap_or_default();
        if ir != want {
            failed.push(name);
        }
    }
    assert!(
        failed.is_empty(),
        "{failed:?} differ; RCL_UPDATE=1 writes them"
    );
}

#[test]
fn golden_modules_assemble() {
    let llvm_as = llvm_as();
    for (name, _) in GOLDEN {
        let ir = std::fs::read_to_string(dir().join("golden").join(format!("{name}.ll")))
            .expect("the golden file");
        assemble(&llvm_as, name, &ir).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

/// Every source of slice 1 that the checker accepts gives a module that
/// `llvm-as` accepts, the same bytes twice.
#[test]
fn accepted_sources_of_slice_1_assemble() {
    let spec = rcl_spec::dir();
    let mut sources = rcl_conformance::sources(&spec.join("conformance/check/slice1.yaml"))
        .expect("the check cases");
    sources.extend(
        rcl_conformance::sources(&spec.join("conformance/run/slice1.yaml")).expect("the run cases"),
    );
    let contracts = rcl_contract::spec();
    let all = Profile::all(&contracts);
    let pack = pack();
    let llvm_as = llvm_as();
    let (mut built, mut failed) = (0, Vec::new());
    for (name, source) in &sources {
        let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
        let Ok(plan) = rcl_check::check(&parsed, &contracts, &all) else {
            continue;
        };
        match generate(&plan, &pack) {
            Ok(ir) => {
                built += 1;
                if generate(&plan, &pack).as_ref() != Ok(&ir) {
                    failed.push(format!("{name}: other bytes the second time"));
                }
                if let Err(e) = assemble(&llvm_as, name, &ir) {
                    failed.push(format!("{name}: {e}"));
                }
            }
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    assert!(built >= 40, "only {built} modules");
}

#[test]
fn a_name_that_the_pack_does_not_know_stops_the_build() {
    let source = "sessions:\n    web: ssh host: \"a\", user: \"b\", agent: true\n\nweb.exec \"make\":\n    workdir: \"/srv\"\n";
    let remove = |field: &'static str, name: &'static str| {
        move |abi: &mut serde_json::Value| {
            let ops = abi["operations"].as_array_mut().expect("operations");
            let exec = ops
                .iter_mut()
                .find(|o| o["name"] == "core/exec")
                .expect("exec");
            let list = exec[field].as_array_mut().expect("a list");
            list.retain(|a| a != name);
        }
    };
    let rows: [(&str, Pack, &str); 7] = [
        (
            "an argument",
            pack_with(remove("args", "workdir")),
            "the argument workdir of core/exec",
        ),
        (
            "a result field",
            pack_with(remove("result", "exitCode")),
            "the result field exitCode of core/exec",
        ),
        (
            "an operation",
            pack_with(|abi| {
                abi["operations"]
                    .as_array_mut()
                    .expect("operations")
                    .retain(|o| o["name"] != "core/exec");
            }),
            "the operation core/exec",
        ),
        (
            "a field of a table",
            pack_with(|abi| {
                let tables = abi["tables"].as_array_mut().expect("tables");
                let step = tables
                    .iter_mut()
                    .find(|t| t["name"] == "rcl_step")
                    .expect("rcl_step");
                step["fields"]
                    .as_array_mut()
                    .expect("fields")
                    .retain(|f| f["name"] != "props");
            }),
            "the field props of the table rcl_step",
        ),
        (
            "a session type",
            pack_with(|abi| {
                abi["sessions"]
                    .as_array_mut()
                    .expect("sessions")
                    .retain(|s| s["name"] != "ssh/ssh");
            }),
            "the session type ssh/ssh",
        ),
        (
            "a setting",
            pack_with(|abi| {
                abi["sessions"]
                    .as_array_mut()
                    .expect("sessions")
                    .iter_mut()
                    .find(|s| s["name"] == "ssh/ssh")
                    .expect("ssh")["settings"]
                    .as_array_mut()
                    .expect("settings")
                    .retain(|s| s != "agent");
            }),
            "the setting agent of the session type ssh/ssh",
        ),
        (
            "a kind of a session",
            pack_with(|abi| {
                abi["session_kinds"]
                    .as_object_mut()
                    .expect("session_kinds")
                    .remove("managed");
            }),
            "the kind managed of a session",
        ),
    ];
    let plan = plan(source);
    for (case, pack, what) in rows {
        let error = generate(&plan, &pack).expect_err(case).0;
        let want = format!(
            "the pack broken does not know {what}; the pack pins the specification at {}, runcil at {}",
            pack.spec_commit,
            rcl_llvm::SPEC_COMMIT
        );
        assert_eq!(error, want, "{case}");
    }
}

/// The run compares the kernel of the profile of an `ssh` session with
/// that of the machine. Every other row leaves both out, so a module that
/// is invoked on machines of two profiles is one table.
#[test]
fn a_module_on_two_profiles_is_one_table() {
    let ssh = |name: &str, os: &str| {
        format!("    {name}: ssh host: \"{name}\", user: \"deploy\", agent: true{os}\n")
    };
    let source = format!(
        "import \"./uptime.rcl\"\n\nsessions:\n{}{}\nweb.uptime\nmac.uptime\nsudo.uptime\n",
        ssh("web", ""),
        ssh("mac", ", os: \"darwin\"")
    );
    let plan = project_plan(
        &source,
        &[("uptime.rcl", "exec \"uptime\"\nsudo.exec \"id\"\n")],
    );
    let ir = generate(&plan, &pack()).expect("a module on three sessions");
    for text in ["linux", "Linux", "darwin", "Darwin"] {
        assert_eq!(ir.matches(&format!("c\"{text}\"")).count(), 1, "{text}");
    }
    let lines = |start: &str| ir.lines().filter(|l| l.starts_with(start)).count();
    assert_eq!(lines("@module."), 1, "{ir}");
    assert_eq!(lines("@seq."), 1, "{ir}");
    // One table for the scenario, and one for the module.
    assert_eq!(lines("@ses."), 2, "{ir}");
    assert!(
        !ir.lines()
            .any(|l| l.starts_with("@ses.") && l.contains("unnamed_addr"))
    );
    assemble(&llvm_as(), "profiles", &ir).expect("a module on three sessions");
}

/// A pack without a function that a scenario needs stops the build.
#[test]
fn the_build_names_the_pack_and_the_missing_function() {
    let rows = [
        ("rcl_frame_arg", "param n: int = 1\noutput: args\n"),
        ("rcl_rec_new", "output: params\n"),
        ("rcl_match", "param n: int\noutput: match n\n    0: false\n"),
        (
            "rcl_map_new",
            "exec \"env\":\n    env:\n        \"A\": \"1\"\n",
        ),
        (
            "rcl_list_concat",
            "values:\n    a: [\"x\"]\n\nexec \"echo $a\"\n",
        ),
    ];
    for (function, source) in rows {
        let pack = pack_with(|abi| {
            abi["functions"]
                .as_array_mut()
                .expect("functions")
                .retain(|f| f["name"] != function);
        });
        let error = generate(&plan(source), &pack).expect_err(function).0;
        let want = format!(
            "the pack broken does not know the function {function}; the pack pins the specification at {}, runcil at {}",
            pack.spec_commit,
            rcl_llvm::SPEC_COMMIT
        );
        assert_eq!(error, want, "{function}");
        generate(&plan(source), &self::pack()).expect(function);
    }
}

#[test]
fn nested_parameter_types_use_shared_descriptions_and_the_tags_of_the_pack() {
    let source = "param a: map[list[int?]]\nparam b: list[int?]\nparam c: int\noutput: args\n";
    let p = plan(source);
    let pack = pack_with(|abi| abi["type_kinds"]["int"] = 73.into());
    let ir = generate(&p, &pack).expect("nested parameter types");
    let types: Vec<_> = ir.lines().filter(|l| l.starts_with("@type.")).collect();
    assert_eq!(types.len(), 4);
    assert!(types[0].ends_with("{ i64 73, ptr null, ptr null, ptr null }"));
    for (n, kind) in [(1, "nullable"), (2, "list"), (3, "map")] {
        assert!(
            types[n].ends_with(&format!(
                "{{ i64 {}, ptr @type.{}, ptr null, ptr null }}",
                pack.abi.type_kinds[kind],
                n - 1
            )),
            "{}",
            types[n]
        );
    }
    assert!(ir.contains("map[list[int?]]"));
    assemble(&llvm_as(), "descriptions", &ir).expect("a module");
}

#[test]
fn binding_requires_the_type_tag_and_the_pointer_field() {
    let p = plan("param n: int\noutput: n\n");
    let no_tag = pack_with(|abi| {
        abi["type_kinds"]
            .as_object_mut()
            .expect("tags")
            .remove("int");
    });
    let missing = generate(&p, &no_tag).expect_err("missing tag").0;
    assert!(missing.contains("the type kind int"), "{missing}");
    let no_ref = pack_with(|abi| {
        let params = abi["tables"]
            .as_array_mut()
            .expect("tables")
            .iter_mut()
            .find(|t| t["name"] == "rcl_param")
            .expect("parameters");
        params["fields"]
            .as_array_mut()
            .expect("fields")
            .retain(|f| f["name"] != "type_ref");
    });
    let missing = generate(&p, &no_ref).expect_err("missing field").0;
    assert!(
        missing.contains("the field type_ref of the table rcl_param"),
        "{missing}"
    );
}

/// The parameters keep the order of their declarations, also when a
/// default reads a parameter that is declared after it: the row of the
/// default lists that parameter in `reads`.
#[test]
fn parameter_records_keep_declaration_order() {
    let pack = pack();
    for record in ["args", "params"] {
        let p = plan(&format!(
            "param z: string = a + \"bc\"\nparam a: string = \"a\"\noutput: {record}\n"
        ));
        assert_eq!(p.scenario.params[0].reads, [1]);
        let ir = generate(&p, &pack).expect("a parameter record");
        assert!(
            ir.contains("@reads.1 = private unnamed_addr constant [1 x i64] [i64 1]"),
            "{ir}"
        );
        let read = if record == "args" {
            "rcl_frame_arg"
        } else {
            "rcl_frame_get"
        };
        // The function of the output reads the record last.
        let slots: Vec<_> = ir
            .lines()
            .filter(|l| l.contains(&format!("@{read}(ptr %frame")))
            .collect();
        let [.., first, second] = slots.as_slice() else {
            panic!("{ir}");
        };
        assert!(first.contains("i64 0, i64 0"), "{first}");
        assert!(second.contains("i64 0, i64 1"), "{second}");
        assemble(&llvm_as(), record, &ir).expect("valid module");
    }
}

/// A field of a result has one index, whether the value comes from a step
/// with an output or from `result` in an output.
#[test]
fn a_field_of_a_result_has_the_index_of_the_pack() {
    let pack = pack();
    let exec = pack.operation("core/exec").expect("exec");
    let text = exec.result.iter().position(|f| f == "text").expect("text");
    let call = format!("@rcl_rec_get(ptr %v.1, i64 {text}, ptr %out)");
    let sources = [
        "exec \"true\" as t\n\noutput: t.text\n",
        "exec \"true\" as t:\n    output: result.text\n\noutput: t.text\n",
        "exec \"true\":\n    output: result.text\n",
    ];
    for source in sources {
        let ir = generate(&plan(source), &pack).expect(source);
        assert!(ir.contains(&call), "{source:?}:\n{ir}");
    }
}

/// A work directory of a test, removed at the end.
struct Work(PathBuf);

impl Work {
    fn new(name: &str) -> Work {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("rcl-llvm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a work directory");
        Work(dir)
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn build_writes_the_same_bitcode_in_every_directory() {
    let tools = Tools {
        llvm_as: llvm_as(),
        lld: PathBuf::from("rust-lld that a build to bitcode does not run"),
    };
    let ir = generate(&plan("message \"Hello, world\"\n"), &pack()).expect("the module");
    let mut outputs = Vec::new();
    for name in ["first", "second"] {
        let work = Work::new(name);
        let built = build(
            &ir,
            &pack(),
            &tools,
            LinkMode::Merged,
            Stop::Bitcode,
            &work.0,
        )
        .expect("the bitcode");
        assert_eq!(built, work.0.join(BITCODE));
        assert!(work.0.join(IR).exists());
        outputs.push(std::fs::read(&built).expect("the bitcode"));
    }
    assert_eq!(outputs[0], outputs[1]);
}

#[test]
fn relative_pack_paths_are_resolved_before_linking() {
    let pack = Pack::load(Path::new("tests/pack")).expect("relative pack");
    assert!(pack.dir.expect("directory").is_absolute());
}

#[test]
fn directory_names_are_not_link_placeholders() {
    let mut pack = pack();
    let dir = dir().join("{input} {output}");
    pack.dir = Some(dir.clone());
    let args = link_args(&pack, LinkMode::Objects).expect("arguments");
    assert!(args.contains(&format!("{}/rt.a", dir.display())));
}

#[test]
fn link_arguments_come_from_the_pack() {
    let pack = pack();
    let dir = pack.dir.clone().expect("a loaded pack has a directory");
    let args = link_args(&pack, LinkMode::Objects).expect("the arguments");
    assert_eq!(
        args[..2],
        ["-S", "-x"],
        "a darwin link leaves out debug sections and local symbols"
    );
    let rest: Vec<String> = pack
        .link
        .objects
        .iter()
        .map(|a| {
            a.replace("{pack}", &dir.display().to_string())
                .replace("{input}", "scenario.bc")
                .replace("{output}", "program")
        })
        .collect();
    assert_eq!(args[2..], rest[..]);
    assert!(args.contains(&format!("{}/rt.a", dir.display())));
    let merged = link_args(&pack, LinkMode::Merged).expect("the arguments");
    assert!(merged.contains(&format!("{}/rt.bc", dir.display())));

    let mut gnu = pack.clone();
    gnu.link.flavor = "gnu".to_owned();
    assert_eq!(
        link_args(&gnu, LinkMode::Merged).expect("gnu")[0],
        "--strip-all"
    );

    let mut wasm = pack.clone();
    wasm.link.flavor = "wasm".to_owned();
    let e = link_args(&wasm, LinkMode::Merged).expect_err("an unknown flavor");
    assert!(e.0.contains("\"wasm\""), "{e}");

    let parts = pack_with(|_| {});
    assert_eq!(parts.dir, None);
    let e = link_args(&parts, LinkMode::Merged).expect_err("no directory");
    assert!(e.0.contains("has no directory"), "{e}");
}

#[test]
fn a_library_exports_the_name_that_it_gets() {
    let pack = pack();
    let library = Library {
        symbol: "site_library",
        file: "libsite.dylib",
    };
    let args = library_args(&pack, library).expect("the arguments");
    for text in ["-dylib", "_site_library", "@rpath/libsite.dylib"] {
        assert!(args.iter().any(|arg| arg == text), "{text} {args:?}");
    }
    assert!(!args.iter().any(|arg| arg.contains('{')), "{args:?}");

    // The name of a file can contain the text of a placeholder.
    let odd = Library {
        symbol: "site_library",
        file: "libsite.{pack}",
    };
    let args = library_args(&pack, odd).expect("the arguments");
    assert!(
        args.contains(&"@rpath/libsite.{pack}".to_owned()),
        "{args:?}"
    );

    // A pack for glibc links only libraries, and an old pack links none.
    let mut glibc = pack.clone();
    glibc.link.merged.clear();
    let e = link_args(&glibc, LinkMode::Merged).expect_err("no program");
    assert!(e.0.ends_with(" links no program"), "{e}");
    let mut old = pack.clone();
    old.link.library.clear();
    let e = library_args(&old, library).expect_err("no library");
    assert!(e.0.ends_with(" links no library"), "{e}");
}

#[test]
fn a_library_has_a_table_in_the_place_of_main() {
    let pack = pack();
    let module = |source: &str| {
        let store = rcl_plan::ResourceStore::default();
        let ir = generate_library(&plan(source), &pack, &store, "site_library").expect("a module");
        assert!(!ir.contains("@main("), "{ir}");
        ir.split_once("@library.description")
            .expect("the part of a library")
            .1
            .to_owned()
    };
    let own = module("message \"Hello, world\"\n");
    assert_eq!(own.matches("\ndefine ptr @site_library()").count(), 1);
    assert_eq!(own.matches("\ndefine internal ").count(), 3);
    assert!(own.contains("ptr @rcl_library_create(ptr @program, ptr null, ptr %request)"));
    // Only then the library holds the code that reads an inventory.
    let over = module("param inventory: Inventory\n\nmessage \"$(len(inventory.hosts))\"\n");
    assert!(over.contains("(ptr @program, ptr @rcl_library_hosts, ptr %request)"));

    let work = Work::new("library");
    let store = rcl_plan::ResourceStore::default();
    let ir = generate_library(&plan("message \"x\"\n"), &pack, &store, "x_library").unwrap();
    let tools = Tools {
        llvm_as: llvm_as(),
        lld: work.0.join("missing-lld"),
    };
    let library = Library {
        symbol: "x_library",
        file: "libx.dylib",
    };
    // The module is one for llvm-as, and only the next tool is not there.
    let e = build_library(&ir, &pack, &tools, library, &work.0).expect_err("no lld");
    assert!(e.0.starts_with("missing-lld ("), "{e}");
    assert!(work.0.join(BITCODE).exists());
}

#[test]
fn a_tool_that_fails_gives_its_message() {
    let work = Work::new("fails");
    let tools = Tools {
        llvm_as: work.0.join("missing-llvm-as"),
        lld: work.0.join("missing-lld"),
    };
    let ir = generate(&plan("message \"x\"\n"), &pack()).expect("the module");
    let e = build(
        &ir,
        &pack(),
        &tools,
        LinkMode::Objects,
        Stop::Program,
        &work.0,
    )
    .expect_err("no llvm-as");
    assert!(e.0.starts_with("missing-llvm-as ("), "{e}");
    assert!(e.0.contains("did not start"), "{e}");
}

#[test]
fn a_conditional_emits_separate_paths_for_the_two_calls() {
    let source = "param a: int\nparam b: int\noutput: 1 / b if a > 0 else b - a\n";
    let ir = generate(&plan(source), &pack()).unwrap();
    let guard = ir.find("call void @rcl_gt(").unwrap();
    let left = ir.find("call i32 @rcl_int_div(").unwrap();
    let right = ir.find("call i32 @rcl_int_sub(").unwrap();
    assert!(ir[guard..left].contains("br i1 "));
    assert!(ir[left..right].contains("br label "));
    assemble(&llvm_as(), "conditional", &ir).expect("conditional module");
}

#[test]
fn parse_and_multiply_use_the_packs_fallible_operations() {
    let p = plan("param raw: string\noutput: parse[int](text: raw) * 2\n");
    let ir = generate(&p, &pack()).unwrap();
    assert!(ir.contains("call i32 @rcl_fn_parse("));
    assert!(ir.contains("call i32 @rcl_int_mul("));
    assemble(&llvm_as(), "parse-int", &ir).unwrap();
}

#[test]
fn help_uses_the_source_of_the_default() {
    let source = r#"param width: int = (1 + 2) * 3
param code: int = 0o640
param port: int = parse[int](text: "80") # outside the default
param required: string
"#;
    let ir = generate(&plan(source), &pack()).unwrap();
    for spelling in ["(1 + 2) * 3", "0o640", r"parse[int](text: \2280\22)"] {
        assert!(ir.contains(&format!("c\"{spelling}\"")), "{spelling}");
    }
    assert!(!ir.contains("outside the default"));
}

#[test]
fn reachable_templates_have_one_body_and_tests_have_no_ordinary_code() {
    let source = r#"template a:
    param resultText: string = render(b)
    text: "[$resultText]"

template b:
    text: "used"

template c:
    text: "test only"

test "fails separately":
    template: c
    expect: "mismatch"

output: render(a) + render(a)
"#;
    let ir = generate(&plan(source), &pack()).unwrap();
    assert_eq!(ir.matches("call i32 @rcl_render(").count(), 3);
    assert_eq!(
        ir.lines().filter(|l| l.starts_with("@template.")).count(),
        2
    );
    assert!(ir.contains("used"));
    for text in [
        "test only",
        "fails separately",
        "mismatch",
        "call i32 @rcl_run_tests",
    ] {
        assert!(!ir.contains(text), "{text}");
    }
    assemble(&llvm_as(), "templates", &ir).unwrap();
}

#[test]
fn the_suite_keeps_each_projects_templates_and_excludes_the_scenario() {
    use rcl_llvm::{TestFile, generate_tests};

    let pack = pack();
    let check = |label: &str| {
        let source = format!(
            r#"param required: string

template label:
    text: "{label}"

test "check label":
    template: label
    expect: "{label}"

message "scenario message"
output: "scenario output"
"#
        );
        let parsed = rcl_syntax::parse("config.rcl", source.as_bytes());
        let contracts = rcl_contract::spec();
        rcl_check::check_with_tests(&parsed, &contracts, &Profile::all(&contracts))
            .expect("a template test")
    };
    let store = rcl_plan::ResourceStore::default();
    let web = check("front end");
    let db = check("data store");
    let files = [
        TestFile {
            plan: &web.plan,
            store: &store,
            tests: &web.tests,
            prefix: "web",
        },
        TestFile {
            plan: &db.plan,
            store: &store,
            tests: &db.tests,
            prefix: "db",
        },
    ];
    let ir = generate_tests(&files, &pack).expect("one suite");
    assert_eq!(ir, generate_tests(&files, &pack).expect("same suite"));
    assert_eq!(ir.matches("call i32 @rcl_run_tests(").count(), 1);
    assert_eq!(ir.matches("@rcl_render(ptr %ctx, i32 -1,").count(), 2);
    for text in [
        "web/config.rcl",
        "db/config.rcl",
        "front end",
        "data store",
        "@template.0 =",
        "@template.1 =",
    ] {
        assert!(ir.contains(text), "{text}");
    }
    for text in [
        "call i32 @rcl_run(",
        "scenario message",
        "scenario output",
        "required",
    ] {
        assert!(!ir.contains(text), "{text}");
    }
    assemble(&llvm_as(), "suite", &ir).expect("the suite assembles");
    let mut broken = check("another");
    broken.tests[0].at.file = "wrong.rcl".into();
    assert!(
        generate_tests(
            &[TestFile {
                plan: &broken.plan,
                store: &store,
                tests: &broken.tests,
                prefix: "",
            }],
            &pack
        )
        .is_err()
    );
    assert!(generate_tests(&[], &pack).is_err());
}

/// The record of a run names every file that the program was built from, with
/// the SHA-256 of its bytes.
#[test]
fn a_program_names_its_files_with_their_digests() {
    let p = project_plan(
        "import \"./lib.rcl\" as lib\n\nlib\n",
        &[("lib.rcl", "output: 1\n")],
    );
    let ir = generate(&p, &pack()).expect("a program");
    let digest: Vec<&str> = ir.lines().filter(|l| l.starts_with("@digest.")).collect();
    assert_eq!(digest.len(), 2, "{ir}");
    assert!(
        digest[0].ends_with(
            "constant [32 x i8] c\"\\ba\\bf\\4c\\50\\eb\\0a\\22\\d3\\de\\fb\\40\\e3\\0f\\52\\8e\\dc\\52\\6d\\7b\\d8\\9c\\0d\\e3\\ba\\e9\\fb\\0c\\0f\\50\\40\\14\\56\""
        ),
        "{}",
        digest[0]
    );
    let sources: Vec<&str> = ir
        .lines()
        .skip_while(|l| !l.starts_with("@sources = "))
        .skip(1)
        .take(2)
        .collect();
    for (row, name) in sources.iter().zip(["lib.rcl", "main.rcl"]) {
        let text = ir
            .lines()
            .find(|l| l.ends_with(&format!("c\"{name}\"")))
            .and_then(|l| l.split(' ').next())
            .expect("the name of the file");
        assert!(row.contains(&format!("{{ ptr {text}, ")), "{row}");
    }
    assemble(&llvm_as(), "sources", &ir).expect("the module assembles");
}

/// The runtime follows the rows that a default reads, because the arguments
/// of a call decide which defaults run (language.md, section 22.7).
#[test]
fn the_defaults_of_a_template_keep_their_order_and_name_what_they_read() {
    let source = "template t:\n    param s: string\n    param a: string = s + b\n    param b: string = c\n    param c: string = \"c\"\n    text: \"$a\"\noutput: render(t, s: \"x\")\n";
    let ir = generate(&plan(source), &pack()).expect("a program");
    // The rows are a, b and c. The parameter s has no default and no row.
    let reads: Vec<_> = ir.lines().filter(|l| l.starts_with("@reads.")).collect();
    assert_eq!(reads.len(), 2, "{ir}");
    for (line, row) in reads.iter().zip([1, 2]) {
        assert!(line.ends_with(&format!("[1 x i64] [i64 {row}]")), "{line}");
    }
    let rows = ir
        .lines()
        .skip_while(|l| !l.starts_with("@bindings."))
        .skip(1)
        .take(3);
    for (line, slot) in rows.zip([1, 2, 3]) {
        assert!(line.contains(&format!("{{ i64 {slot}, ptr @e.")), "{line}");
    }
    assemble(&llvm_as(), "template-defaults", &ir).expect("the module assembles");
}

/// Two sources with one record name and different fields.
const SERVERS: [&str; 2] = [
    "type Server:\n    host: string\nparam server: Server\noutput: server.host\n",
    "type Server:\n    port: int\n    host: string\nparam server: Server\noutput: server.port\n",
];

#[test]
fn a_program_of_cases_has_one_table_of_programs() {
    use rcl_llvm::{Case, generate_cases};

    let pack = pack();
    let store = rcl_plan::ResourceStore::default();
    let plans: Vec<_> = SERVERS
        .into_iter()
        .chain(["template t:\n    text: \"x\"\noutput: render(t)\n"])
        .map(plan)
        .collect();
    let cases: Vec<_> = plans
        .iter()
        .map(|plan| Case {
            plan,
            store: &store,
        })
        .collect();
    let ir = generate_cases(&cases, &pack).expect("a program");
    assert_eq!(ir, generate_cases(&cases, &pack).expect("the same program"));
    assert_eq!(ir.matches("call i32 @rcl_run_case(").count(), 1);
    assert!(!ir.contains("call i32 @rcl_run("));
    assert!(ir.contains(
        "@programs = private unnamed_addr constant [3 x ptr] \
         [ptr @program.0, ptr @program.1, ptr @program.2]"
    ));
    // The records of the two plans have the same name and other fields.
    let records = ir.lines().filter(|l| l.starts_with("@record."));
    assert_eq!(records.count(), 2, "{ir}");
    assemble(&llvm_as(), "cases", &ir).expect("the program assembles");
    assert!(generate_cases(&[], &pack).is_err());
}

#[test]
fn the_inventory_reader_depends_on_all_case_entries() {
    use rcl_llvm::{Case, generate_cases};

    let mut current = pack();
    let add_parameter = |pack: &mut Pack, entry: &str, param: &str| {
        let f = pack
            .abi
            .functions
            .iter_mut()
            .find(|f| f.name == entry)
            .unwrap();
        f.params.push(param.to_owned());
    };
    // The pinned pack now takes the reader. Model the previous signature
    // by removing just that argument from both descriptions.
    let mut old = current.clone();
    let entry = old
        .abi
        .functions
        .iter_mut()
        .find(|f| f.name == "rcl_run_case")
        .unwrap();
    assert_eq!(entry.params.pop().as_deref(), Some("ptr"));
    old.abi_ll = old.abi_ll.replace(
        "@rcl_run_case(i32, ptr, ptr, i64, ptr)",
        "@rcl_run_case(i32, ptr, ptr, i64)",
    );
    let plain = plan("param hosts: string\noutput: hosts\n");
    let inventory = plan("param hosts: Inventory\noutput: hosts.hosts\n");
    let store = rcl_plan::ResourceStore::default();
    let generate = |pack: &Pack, plans: [&Plan; 2]| {
        let cases = plans.map(|plan| Case {
            plan,
            store: &store,
        });
        generate_cases(&cases, pack)
    };
    for (plans, operand) in [
        ([&plain, &plain], "null"),
        ([&plain, &inventory], "@rcl_library_hosts"),
        ([&inventory, &plain], "@rcl_library_hosts"),
        ([&inventory, &inventory], "@rcl_library_hosts"),
    ] {
        for (pack, tail) in [
            (&old, ")".to_owned()),
            (&current, format!(", ptr {operand})")),
        ] {
            let ir = generate(pack, plans).expect("a program of cases");
            let call = ir
                .lines()
                .find(|s| s.contains("call i32 @rcl_run_case("))
                .unwrap();
            assert!(
                call.ends_with(&format!("ptr @programs, i64 2{tail}")),
                "{call}"
            );
            assemble(&llvm_as(), "case-inventory", &ir).expect("the program assembles");
        }
    }

    let mut wrong = current.clone();
    add_parameter(&mut wrong, "rcl_library_hosts", "ptr");
    let err = generate(&wrong, [&plain, &inventory]).unwrap_err();
    assert!(err.to_string().contains("rcl_library_hosts"), "{err}");

    current
        .abi
        .functions
        .retain(|f| f.name != "rcl_library_hosts");
    generate(&current, [&plain, &plain]).expect("no reader is needed");
    let err = generate(&current, [&inventory, &plain]).unwrap_err();
    assert!(err.to_string().contains("rcl_library_hosts"), "{err}");

    let mut wrong = old;
    add_parameter(&mut wrong, "rcl_run_case", "i64");
    let err = generate(&wrong, [&plain, &plain]).unwrap_err();
    assert!(err.to_string().contains("rcl_run_case"), "{err}");
}

#[test]
fn resources_require_the_exact_contents_and_text_requires_utf8() {
    use rcl_llvm::generate_with_resources;
    use rcl_plan::{ExprKind, ResourceStore, Type};
    let pack = pack();
    let mut plan = plan("output: \"x\"\n");
    let mut store = ResourceStore::default();
    plan.resources
        .push(store.insert("binary".into(), b"\0\xff"[..].into()));
    let output = plan.scenario.output.as_mut().unwrap();
    output.kind = ExprKind::Resource {
        path: "binary".into(),
    };
    assert!(
        generate_with_resources(&plan, &pack, &store)
            .unwrap_err()
            .0
            .contains("UTF-8")
    );
    plan.scenario.output.as_mut().unwrap().ty = Type::Bytes;
    assert!(generate(&plan, &pack).is_err());
    let ir = generate_with_resources(&plan, &pack, &store).unwrap();
    assert!(ir.contains(r#"c"\00\FF""#));
    assert!(ir.contains("call void @rcl_v_bytes("));
    assemble(&llvm_as(), "binary", &ir).expect("a binary constant");
    plan.resources[0].size = 7;
    assert!(generate_with_resources(&plan, &pack, &store).is_err());
    plan.resources.clear();
    assert!(plan.validate().is_err());
}

#[test]
fn fallback_checks_one_input_and_branches_before_conversion() {
    for (expr, null_checks) in [
        ("m[\"k\"] ?? parse[int](raw)", 1),
        ("default(m[\"k\"], parse[int](raw))", 0),
    ] {
        let source = format!("param m: map[int?]\nparam raw: string\noutput: {expr}\n");
        let ir = generate(&plan(&source), &pack()).unwrap();
        for op in ["rcl_map_index", "rcl_is_missing"] {
            assert_eq!(ir.matches(&format!("call void @{op}(")).count(), 1, "{op}");
        }
        assert_eq!(ir.matches("call void @rcl_is_null(").count(), null_checks);
        let (_, after_read) = ir.split_once("call void @rcl_map_index(").unwrap();
        let (_, on_right) = after_read.split_once("br i1").unwrap();
        assert!(on_right.contains("call i32 @rcl_fn_parse("));
        assemble(&llvm_as(), "fallback", &ir).expect("fallback module");
    }
}

#[test]
fn parameter_help_spells_the_fields_of_an_inferred_record() {
    let source = r#"type Local:
    host: string
    port?: int
type Remote:
    port: int
    host?: string

param localServer: Local
param remoteServer: Remote
param allServers = [localServer, remoteServer]

output: allServers
"#;
    let ir = generate(&plan(source), &pack()).unwrap();
    assert!(ir.contains("list[{host?: string, port?: int}]"));
}

/// A type of the prelude has its plain name in the help, and not its fields.
#[test]
fn parameter_help_names_the_types_of_the_prelude() {
    let source = "param hosts: Inventory\nparam main: Host? = null\noutput: hosts.hosts\n";
    let ir = generate(&plan(source), &pack()).unwrap();
    assert!(ir.contains("c\"Inventory"));
    assert!(ir.contains("c\"Host?"));
}

#[test]
fn record_declarations_emit_one_layout_per_parameter_type() {
    let source = "type T:\n    key: int\n    extra?: string?\n\nparam a: T\nparam b: map[list[T]]\noutput: a.key\n";
    let p = plan(source);
    let ir = generate(&p, &pack()).unwrap();
    assert_eq!(
        ir.lines()
            .filter(|l| l.starts_with("@record.type."))
            .count(),
        1
    );
    assert_eq!(
        ir.lines()
            .filter(|l| l.starts_with("@members.type."))
            .count(),
        1
    );
    assemble(&llvm_as(), "record-type", &ir).expect("record parameter");
    let mut invalid = p;
    invalid
        .types
        .iter_mut()
        .find(|r| r.name == "T")
        .unwrap()
        .fields[1]
        .ty = rcl_plan::Type::Record("T".into());
    assert!(generate(&invalid, &pack()).is_err());
}

#[test]
fn inferred_null_only_fields_survive_record_reordering() {
    let source = "values:\n    a: id: 1, empty: null\n    b: empty: null, id: 2\noutput: [a, b]\n";
    let ir = generate(&plan(source), &pack()).unwrap();
    assert_eq!(ir.matches("call void @rcl_narrow(").count(), 1);
    assemble(&llvm_as(), "null-field", &ir).expect("a shared record with an inferred null");

    // Null has no source spelling as a declared parameter type.
    let mut invalid = plan("param a: string\noutput: 1\n");
    let id = invalid.scenario.params[0].var;
    invalid.variables[id as usize].ty = rcl_plan::Type::Null;
    assert!(generate(&invalid, &pack()).is_err());
}

#[test]
fn inferred_null_only_fields_work_in_sort_and_flow_narrowing() {
    let sources = [
        (
            "sort",
            "values:\n    one:\n        id: 1\n        a: 1\n        b: null\n        empty: null\n    two:\n        id: 2\n        a: null\n        b: 2\n        empty: null\n    items: [one, two]\noutput: sortBy(items, \"id\")\n",
        ),
        (
            "flow",
            "param c: bool\nvalues:\n    one:\n        a: 1\n        b: null\n        empty: null\n    two:\n        a: null\n        b: 2\n        empty: null\n    joined: one if c else two\n    maybe: joined if c else null\noutput: maybe if maybe has value else null\n",
        ),
    ];
    for (name, source) in sources {
        let ir = generate(&plan(source), &pack()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assemble(&llvm_as(), name, &ir).expect("valid module with inferred null field");
    }
}

#[test]
fn a_presence_test_evaluates_its_operand_once() {
    let source = "param title: string? = null\nparam m: map[int]\noutput: [m[\"k\"] has value, args.title is present]\n";
    let ir = generate(&plan(source), &pack()).unwrap();
    for op in ["rcl_map_index", "rcl_is_null", "rcl_frame_arg"] {
        assert_eq!(ir.matches(&format!("call void @{op}(")).count(), 1, "{op}");
    }
    assert_eq!(ir.matches("call void @rcl_is_missing(").count(), 2);
    assemble(&llvm_as(), "presence", &ir).expect("presence module");
}

#[test]
fn nullable_values_use_the_null_constructor_and_no_conversion() {
    let source = "param n: int? = null\n\noutput: [n, null, 2 + 3]\n";
    for (mode, additions) in [(rcl_check::Folding::On, 0), (rcl_check::Folding::Off, 1)] {
        let ir = generate(&plan_with_folding(source, mode), &pack()).unwrap();
        assert_eq!(ir.matches("call void @rcl_v_null(").count(), 2);
        assert_eq!(ir.matches("call i32 @rcl_int_add(").count(), additions);
        assemble(&llvm_as(), "nullable", &ir).expect("a module with nulls");
    }
}

/// A stream made of a value is the bytes of the value, which the pack takes
/// as standard input. A stream of a file is the output of `fs.stream`.
#[test]
fn a_stream_of_a_value_passes_its_bytes() {
    for source in [
        "param text: string\nparam raw: bytes\n\nexec \"cat\", stdin: text\nexec \"cat\", stdin: raw\nexec \"cat\", stdin: \"ok\"\n",
        "fs.stream \"/a\" as a\n\nexec \"cat\", stdin: a.output\n",
    ] {
        let ir = generate(&plan(source), &pack()).unwrap();
        assemble(&llvm_as(), "stream", &ir).expect("a module with stream arguments");
    }
}

/// A probe is an operation of its own in the pack, and `sh` is an `exec`
/// (design/runtime.md, section 3.3).
#[test]
fn a_probe_has_its_own_operation_and_a_script_has_none() {
    for (source, probes, processes) in [
        ("probe \"id\" as account\noutput: account.ok\n", 1, 0),
        ("param name: string\nsh \"echo $name\"\n", 0, 1),
        ("exec.read \"id\"\n", 0, 1),
    ] {
        let ir = generate(&plan(source), &pack()).unwrap();
        assemble(&llvm_as(), "forms", &ir).expect(source);
        let steps = |symbol: &str| ir.matches(&format!("ptr {symbol},")).count();
        let got = (steps("@rcl_op_probe"), steps("@rcl_op_exec"));
        assert_eq!(got, (probes, processes), "{source}\n{ir}");
    }
}

#[test]
fn the_record_run_comes_from_the_engine() {
    let ir = rcl_llvm::generate(
        &plan("message \"$(run.id) $(run.started) $(run.dryRun)\"\n"),
        &pack(),
    )
    .unwrap();
    assert_eq!(
        ir.matches("@rcl_run_record(ptr %ctx, ptr").count(),
        3,
        "{ir}"
    );
}

#[test]
fn collection_access_uses_one_native_call_for_each_operation() {
    let source = "param n: int\nparam xs: list[int]\nparam m: map[int?]\noutput: [xs[n] in xs, \"k\" not in m]\n";
    let ir = generate(&plan(source), &pack()).unwrap();
    for call in [
        "i32 @rcl_list_index(",
        "void @rcl_in_list(",
        "void @rcl_in_map(",
        "void @rcl_not(",
    ] {
        assert_eq!(ir.matches(&format!("call {call}")).count(), 1, "{call}");
    }
    assemble(&llvm_as(), "collection-access", &ir).expect("collection access module");
}

#[test]
fn integer_and_ordered_operators_select_their_pack_functions() {
    let source = "param a: int\nparam b: int\n\noutput:\n    n: [a - b, a / b, a % b, -a]\n    c: [a < b, a <= b, a > b, a >= b]\n";
    let ir = generate(&plan(source), &pack()).unwrap();
    for op in ["sub", "div", "rem", "neg"] {
        assert_eq!(ir.matches(&format!("call i32 @rcl_int_{op}(")).count(), 1);
    }
    for op in ["lt", "le", "gt", "ge"] {
        assert_eq!(ir.matches(&format!("call void @rcl_{op}(")).count(), 1);
    }
    assemble(&llvm_as(), "arithmetic", &ir).expect("arithmetic module");
}

/// A module that is an operation of a package has `operation` and its
/// default deadline in its row. The same module under another head or as
/// a plain module gets a row of its own, and its tables are written once.
#[test]
fn an_operation_that_is_a_module_marks_its_row() {
    let (_, file, text) = MODULES[0];
    let mut p = project_plan(
        "import \"./retention.rcl\" as retention\n\nretention \"/a\"\n\nretention \"/b\"\n",
        &[(file, text)],
    );
    let invocations: Vec<&mut rcl_plan::Operation> = p
        .scenario
        .steps
        .iter_mut()
        .filter_map(|step| match step {
            rcl_plan::Step::Operation(op) => Some(op.as_mut()),
            _ => None,
        })
        .collect();
    let [first, _] = invocations
        .try_into()
        .unwrap_or_else(|_| panic!("two invocations"));
    let invoked = first.module.as_mut().expect("a module invocation");
    invoked.operation = true;
    invoked.name = "files/prune".to_owned();
    invoked.manages = Some(rcl_plan::Manages {
        kind: "directory".to_owned(),
        key: vec!["dir".to_owned()],
        part: true,
    });
    invoked.timeout = Some(rcl_plan::Expr {
        ty: rcl_plan::Type::Duration,
        at: first.at.clone(),
        level: rcl_plan::Level::Public,
        kind: rcl_plan::ExprKind::Duration {
            nanos: 30_000_000_000,
        },
    });
    p.validate().expect("a valid plan");
    let ir = generate(&p, &pack()).expect("an operation that is a module");
    let rows: Vec<&str> = ir.lines().filter(|l| l.starts_with("@module.")).collect();
    assert_eq!(rows.len(), 2, "{ir}");
    assert!(rows[0].contains(", i64 1, ptr @e.0, "), "{}", rows[0]);
    assert!(
        rows[1].contains(", ptr @seq.2, i64 0, i64 0, "),
        "{}",
        rows[1]
    );
    assert!(
        ir.contains("call void @rcl_v_duration(i64 30000000000, ptr %out)"),
        "{ir}"
    );
    assert_eq!(ir.matches("@params.m0 = ").count(), 1);
    // One table names the thing: its kind, and the first parameter.
    let things: Vec<&str> = ir.lines().filter(|l| l.contains("@manages.")).collect();
    assert_eq!(things.len(), 2, "{things:?}");
    assert!(things[0].ends_with(", i64 1, i64 1 }"), "{}", things[0]);
    let name = things[0].split(' ').next().unwrap();
    assert!(
        rows[0].ends_with(&format!(", ptr {name} }}")),
        "{}",
        rows[0]
    );
    assert!(rows[1].ends_with(", i64 0 }"), "{}", rows[1]);
    assert!(ir.contains("constant [1 x i64] [i64 0]"), "{ir}");
    assemble(&llvm_as(), "operation-module", &ir).expect("valid module");
}

/// The tables of the selection: one row for each row of the steps, the
/// tables of a module once, and nothing in a program without a tag.
#[test]
fn a_program_with_tags_has_the_tables_of_the_selection() {
    let module = "@unit.tags(web)\n\nparam site: string\n\n@tags(configure)\nmessage site\n";
    let source = "import \"./web.rcl\"\n\n@tags(always)\nexec.read \"uname\" as system\n\nvalues:\n    name: system.text\n    changed: system.changed\n\n@tags(site)\nweb site: name\n@tags(site)\nweb site: \"b\"\n";
    let files = [("web.rcl", module)];
    let ir = generate(&project_plan(source, &files), &pack()).expect("a program with tags");
    let lines = |start: &str| ir.lines().filter(|l| l.starts_with(start)).count();
    // The scenario and the module, which two steps invoke.
    assert_eq!(lines("@seq."), 1, "{ir}");
    assert_eq!(lines("@sel.steps."), 2, "{ir}");
    assert_eq!(lines("@tags = "), 1, "{ir}");
    let program = ir.lines().find(|l| l.starts_with("@program = ")).unwrap();
    assert!(program.contains("ptr @rcl_selection"), "{program}");
    // An address names a step, so equal tables of steps are not merged.
    let steps: Vec<_> = ir.lines().filter(|l| l.starts_with("@steps.")).collect();
    assert_eq!(steps.len(), 2);
    assert!(
        steps.iter().all(|l| !l.contains("unnamed_addr")),
        "{steps:?}"
    );
    assemble(&llvm_as(), "tags", &ir).expect("a program with tags");

    let strip = |text: &str| {
        let lines = text
            .lines()
            .filter(|l| !l.starts_with('@') || l.starts_with("@["));
        lines.collect::<Vec<_>>().join("\n") + "\n"
    };
    let files = [("web.rcl", strip(module))];
    let files = files.each_ref().map(|(name, text)| (*name, text.as_str()));
    let ir = generate(&project_plan(&strip(source), &files), &pack()).expect("without tags");
    assert!(
        !ir.lines()
            .any(|l| l.starts_with("@sel.") || l.starts_with("@tags"))
    );
    let program = ir.lines().find(|l| l.starts_with("@program = ")).unwrap();
    assert!(!program.contains("rcl_selection"), "{program}");
}
