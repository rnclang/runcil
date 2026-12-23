//! Tests of the commands check, fmt, version, run, test and build: they start the
//! binary in a directory of sources and compare standard output, standard
//! error and the exit status.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A directory with sources, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("commands-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in SOURCES {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write a source");
        }
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The sources of every test.
const SOURCES: [(&str, &str); 5] = [
    ("good.rcl", "message \"hi\"\n"),
    ("quote.rcl", "exec \"echo 'a b\"\n"),
    ("syntax.rcl", "message \"x\n"),
    ("dir/ugly.rcl", "message   \"hi\"\n"),
    ("dir/sub/good.rcl", "message \"hi\"\n"),
];

/// The output of `runcil` with `args` and `stdin` in `dir`: the status,
/// standard output and standard error.
fn runcil(dir: &Path, args: &[&str], stdin: &str) -> (i32, String, String) {
    runcil_with(dir, args, stdin, &[])
}

/// [`runcil`] with the variables `env`. The cache is a directory below
/// `dir`, and no variable of the environment of the test sets the toolchain
/// or the link mode.
fn runcil_with(
    dir: &Path,
    args: &[&str],
    stdin: &str,
    env: &[(&str, &str)],
) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_runcil"))
        .args(args)
        .current_dir(dir)
        .env_remove("RUNCIL_TOOLCHAIN")
        .env_remove("RUNCIL_FOLD")
        .env_remove("RUNCIL_LINK")
        .env_remove("RUNCIL_OFFLINE")
        .env("RUNCIL_CACHE", dir.join("cache"))
        .env("RUNCIL_HISTORY", "off")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start runcil");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait for runcil");
    (
        out.status.code().expect("an exit status"),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

const QUOTE: &str = "quote.rcl:1:12: error RCL2501: the quote is not closed
1 | exec \"echo 'a b\"
  |            ^
";

const SYNTAX: &str = "syntax.rcl:1:9: error RCL1004: the string is not closed on its line
1 | message \"x
  |         ^
";

const DIFF: &str = "--- dir/ugly.rcl (as it is)
+++ dir/ugly.rcl (canonical)
@@ -1 +1 @@
-message   \"hi\"
+message \"hi\"
";

#[test]
fn commands_give_their_output_and_status() {
    let temp = Temp::new("table");
    // The last two lines come from toolchain.lock, once it names released
    // parts.
    let lock = rcl_toolchain::Lock::parse(rcl_toolchain::LOCK).expect("the lock of this runcil");
    let released: String = [("runtime", lock.runtime), ("rust", lock.rust)]
        .into_iter()
        .filter_map(|(key, value)| Some(format!("{key} {}\n", value?)))
        .collect();
    let version = format!(
        "runcil {}\nlanguage 1\nspecification {}\n{released}",
        env!("CARGO_PKG_VERSION"),
        rcl_llvm::SPEC_COMMIT
    );
    let stdin_syntax = SYNTAX.replace("syntax.rcl", "<stdin>");
    // Each row: the arguments, standard input, the status, standard output,
    // and standard error. A standard error that ends with "..." is compared
    // up to there, because the usage text follows.
    let host = rcl_toolchain::Target::host().expect("the host");
    let no_toolchain = format!(
        "{}...",
        no_toolchain(host.name(), &temp.0.join("cache"), false)
    );
    let rows: Vec<(&[&str], &str, i32, &str, &str)> = vec![
        (&["check", "good.rcl"], "", 0, "", ""),
        (&["check", "quote.rcl"], "", 3, "", QUOTE),
        (&["check", "syntax.rcl"], "", 3, "", SYNTAX),
        (&["check", "good.rcl", "quote.rcl"], "", 3, "", QUOTE),
        (&["check", "dir"], "", 0, "", ""),
        (
            &["check", "missing.rcl"],
            "",
            2,
            "",
            "runcil: missing.rcl: No such file or directory (os error 2)\n",
        ),
        (&["check"], "", 2, "", "runcil: check needs a path\n..."),
        (
            &["check", "--fast", "good.rcl"],
            "",
            2,
            "",
            "runcil: unknown option \"--fast\" of check\n...",
        ),
        (
            &["fmt", "--check", "good.rcl", "dir"],
            "",
            1,
            "dir/ugly.rcl\n",
            "",
        ),
        (&["fmt", "--check", "good.rcl"], "", 0, "", ""),
        (
            &["fmt", "--check", "syntax.rcl", "dir"],
            "",
            3,
            "dir/ugly.rcl\n",
            SYNTAX,
        ),
        (&["fmt", "--diff", "dir"], "", 0, DIFF, ""),
        (&["fmt", "-"], "message   \"x\"\n", 0, "message \"x\"\n", ""),
        (&["fmt", "-"], "message \"x\n", 3, "", &stdin_syntax),
        (
            &["fmt", "-", "good.rcl"],
            "",
            2,
            "",
            "runcil: fmt -: - must be the only argument\n...",
        ),
        (&["version"], "", 0, &version, ""),
        (&["--version"], "", 0, &version, ""),
        (
            &["licenses", "--target", "plan9/mips"],
            "",
            2,
            "",
            "runcil: unknown target \"plan9/mips\"; the targets are linux/amd64, linux/arm64, darwin/arm64, darwin/amd64\n...",
        ),
        (
            &["licenses", "musl"],
            "",
            2,
            "",
            "runcil: licenses takes --target os/arch or --self, not [\"musl\"]\n...",
        ),
        (
            &["licenses", "--self"],
            "",
            1,
            "",
            "runcil: this runcil is no release, and only a release holds the license texts of its crates\n",
        ),
        (&["run", "--offline", "good.rcl"], "", 1, "", &no_toolchain),
        (&["run", "quote.rcl"], "", 3, "", QUOTE),
        (&["build", "quote.rcl"], "", 3, "", QUOTE),
        (
            &["build", "--lang", "native", "quote.rcl"],
            "",
            3,
            "",
            QUOTE,
        ),
        (
            &["build", "--lang", "c", "good.rcl"],
            "",
            2,
            "",
            "runcil: --lang c: the option is reserved for other target languages; native is its only value\n...",
        ),
        (
            &["build", "--lang=wasm", "good.rcl"],
            "",
            2,
            "",
            "runcil: --lang wasm: the option is reserved for other target languages; native is its only value\n...",
        ),
        (&[], "", 2, "", "runcil: no command\n..."),
        (
            &["bogus"],
            "",
            2,
            "",
            "runcil: unknown command \"bogus\"\n...",
        ),
    ];
    for (args, stdin, status, stdout, stderr) in rows {
        let (got_status, got_stdout, got_stderr) = runcil(&temp.0, args, stdin);
        assert_eq!(got_status, status, "{args:?}: {got_stderr}");
        assert_eq!(got_stdout, stdout, "{args:?}");
        match stderr.strip_suffix("...") {
            Some(start) => assert!(got_stderr.starts_with(start), "{args:?}: {got_stderr}"),
            None => assert_eq!(got_stderr, stderr, "{args:?}"),
        }
    }
    // Nothing above changed a file.
    for (path, text) in SOURCES {
        assert_eq!(fs::read_to_string(temp.0.join(path)).expect("read"), text);
    }
}

#[test]
fn help_goes_to_standard_output() {
    let temp = Temp::new("help");
    for args in [
        &["--help"][..],
        &["help"],
        &["check", "--help"],
        &["fmt", "-h"],
        &["test", "--help"],
        &["doc", "--help"],
        &["history", "--help"],
        &["licenses", "--help"],
        &["toolchain", "--help"],
    ] {
        let (status, stdout, stderr) = runcil(&temp.0, args, "");
        assert_eq!(status, 0, "{args:?}");
        assert!(stdout.starts_with("usage: runcil"), "{args:?}: {stdout}");
        assert_eq!(stderr, "", "{args:?}");
    }
}

#[test]
fn fmt_rewrites_files_that_are_not_canonical() {
    let temp = Temp::new("write");
    let (status, stdout, stderr) = runcil(&temp.0, &["fmt", "dir", "syntax.rcl"], "");
    assert_eq!(status, 3);
    assert_eq!(stdout, "dir/ugly.rcl\n");
    assert_eq!(stderr, SYNTAX);
    let read = |p: &str| fs::read_to_string(temp.0.join(p)).expect("read");
    assert_eq!(read("dir/ugly.rcl"), "message \"hi\"\n");
    assert_eq!(read("syntax.rcl"), "message \"x\n");

    let (status, stdout, _) = runcil(&temp.0, &["fmt", "dir"], "");
    assert_eq!((status, stdout.as_str()), (0, ""));
}

#[test]
fn fmt_writes_canonical_property_commas() {
    let temp = Temp::new("commas");
    let path = temp.0.join("dir/commas.rcl");
    fs::write(
        &path,
        "exec \"ls\" as listing readOnly: true workdir: \"/tmp\"\nmessage, \"x\"\n",
    )
    .expect("write a source");
    // A comma after a bare head stands before a property, not an argument.
    let (status, _, stderr) = runcil(&temp.0, &["fmt", "--check", "dir/commas.rcl"], "");
    assert_eq!(status, 3);
    assert!(
        stderr.contains("commas.rcl:2:10: error RCL1101"),
        "{stderr}"
    );

    fs::write(
        &path,
        "exec \"ls\" as listing readOnly: true workdir: \"/tmp\"\nmessage, text: \"x\"\n",
    )
    .expect("write a source");
    let check = |temp: &Temp| runcil(&temp.0, &["fmt", "--check", "dir/commas.rcl"], "");
    assert_eq!(
        check(&temp),
        (1, "dir/commas.rcl\n".to_owned(), String::new())
    );
    let (status, stdout, stderr) = runcil(&temp.0, &["fmt", "dir/commas.rcl"], "");
    assert_eq!(
        (status, stdout.as_str(), stderr.as_str()),
        (0, "dir/commas.rcl\n", "")
    );
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "exec \"ls\" as listing, readOnly: true, workdir: \"/tmp\"\nmessage text: \"x\"\n"
    );
    assert_eq!(check(&temp), (0, String::new(), String::new()));
}

#[test]
fn build_preserves_its_source() {
    let temp = Temp::new("source");
    let input = temp.0.join("good.rcl");
    let source = fs::read(&input).expect("source");
    fs::write(temp.0.join("no_extension"), &source).expect("extensionless");
    fs::hard_link(&input, temp.0.join("same")).expect("alias");
    for (path, output) in [
        ("good.rcl", Some("good.rcl")),
        ("good.rcl", Some("./dir/../good.rcl")),
        ("good.rcl", Some("same")),
        ("no_extension", None),
    ] {
        let mut args = vec!["build", path];
        if let Some(output) = output {
            args.extend(["--emit=plan", "-o", output]);
        }
        let (status, _, error) = runcil_with(&temp.0, &args, "", &[("RUNCIL_OFFLINE", "1")]);
        assert_eq!(
            fs::read(temp.0.join(path)).expect("source"),
            source,
            "{args:?}"
        );
        assert_eq!(status, 2, "{args:?}: {error}");
        assert!(error.contains("same file"), "{error}");
    }
}

#[test]
fn missing_dynamic_output_suggests_a_fallback_only_for_the_whole_untyped_result() {
    let dir = Temp::new("missing-output");
    let source = dir.0.join("lookup.rcl");
    let rows = [
        (
            r#"param raw: string = '{"releases":[{"name":"api"}]}'

output: json.decode[any](raw).releases[0].name
"#,
            "3:9: error RCL2303",
            true,
        ),
        (
            "param data: any\noutput: data.name\n",
            "2:9: error RCL2303",
            true,
        ),
        (
            "param data: any\noutput: (data[0])\n",
            "2:10: error RCL2303",
            true,
        ),
        (
            "param data: any\noutput: string = data.name\n",
            "2:18: error RCL2303",
            false,
        ),
        (
            "param data: any\noutput: trim(data.name)\n",
            "2:14: error RCL2301",
            false,
        ),
        (
            "param data: any\noutput: data[true]\n",
            "2:14: error RCL2301",
            false,
        ),
        (
            "param data: any\noutput: unknown.a\n",
            "2:9: error RCL2001",
            false,
        ),
        (
            "param data: map[string]\noutput: data['item']\n",
            "2:9: error RCL2303",
            false,
        ),
    ];
    for (text, diagnostic, hint) in rows {
        fs::write(&source, text).unwrap();
        let (status, out, err) = runcil(&dir.0, &["check", "lookup.rcl"], "");
        assert_eq!(status, 3, "{text}: {err}");
        assert!(out.is_empty(), "{text}: {out}");
        assert!(
            err.starts_with(&format!("lookup.rcl:{diagnostic}:")),
            "{text}: {err}"
        );
        assert_eq!(
            err.lines().next().unwrap().contains("?? null"),
            hint,
            "{text}: {err}"
        );
    }
    for text in [
        "param data: any\noutput: data.name ?? null\n",
        "param data: any\noutput:\n    name: data.name\n",
    ] {
        fs::write(&source, text).unwrap();
        assert_eq!(
            runcil(&dir.0, &["check", "lookup.rcl"], ""),
            (0, String::new(), String::new()),
            "{text}"
        );
    }
}

#[test]
fn folding_switch_only_changes_the_plan() {
    use rcl_plan::{ExprKind, Plan, Step};
    let temp = Temp::new("fold");
    let source = temp.0.join("fold.rcl");
    let build =
        |env: &[(&str, &str)]| runcil_with(&temp.0, &["build", "--emit=plan", "fold.rcl"], "", env);
    fs::write(&source, "values:\n    a: 1 + 2\noutput: a\n").unwrap();
    let off = [("RUNCIL_FOLD", "off")];
    for (env, folded) in [(&[][..], true), (&off[..], false)] {
        let (status, _, err) = build(env);
        assert_eq!(status, 0, "{err}");
        let json = fs::read_to_string(temp.0.join("fold.plan.json")).unwrap();
        let p = Plan::from_json(&json).unwrap();
        let Step::Values(values) = &p.scenario.steps[0] else {
            panic!("values")
        };
        let a = &values.entries[0].value;
        if folded {
            assert!(matches!(a.kind, ExprKind::Int { value: 3 }));
        } else {
            assert!(matches!(
                a.kind,
                ExprKind::Binary {
                    op: rcl_plan::BinaryOp::Add,
                    ..
                }
            ));
        }
    }
    fs::write(source, "output: 1 / 0\n").unwrap();
    let bad = build(&[]);
    assert_eq!(bad, build(&off));
    assert_eq!(bad.0, 3);
    assert!(bad.2.contains("RCL4002"), "{bad:?}");
}

#[test]
fn plan_uses_the_entry_name_and_errors_use_the_input_path() {
    let temp = Temp::new("entry");
    let build = |path| runcil(&temp.0, &["build", "--emit=plan", path], "");
    let plan = temp.0.join("good.plan.json");
    assert_eq!(build("good.rcl").0, 0);
    let first = fs::read(&plan).expect("first plan");
    let other = temp.0.join("dir/sub/good.rcl");
    assert_eq!(build(other.to_str().expect("path")).0, 0);
    assert_eq!(fs::read(plan).expect("second plan"), first);

    let bad = temp.0.join("quote.rcl");
    let (status, _, error) = build(bad.to_str().expect("path"));
    assert_eq!(status, 3);
    assert!(error.contains(&format!("{}:", bad.display())), "{error}");
}

/// The first line of the error of an offline build for `target` with an
/// empty cache. It depends on the lock that the binary was built with,
/// which `cargo xtask lock --from` can change: a lock without archives says
/// that this runcil has no released toolchain, and a lock with archives
/// names the archives to install or the part that it lacks. The library
/// gives the message.
fn no_toolchain(target: &str, cache: &Path, pack_only: bool) -> String {
    let toolchain = rcl_toolchain::Toolchain {
        lock: rcl_toolchain::Lock::parse(rcl_toolchain::LOCK).expect("the lock of this runcil"),
        development: Vec::new(),
        release: None,
        cache: cache.join("toolchain"),
        offline: true,
    };
    let target = rcl_toolchain::Target::parse(target).expect("a target");
    let err = if pack_only {
        toolchain.pack(target).expect_err("no pack")
    } else {
        toolchain.resolve(target).expect_err("no toolchain")
    };
    format!("runcil: {}", err.0.lines().next().unwrap_or_default())
}

/// A row of [`build_without_a_toolchain`]: the arguments, the variables,
/// the status and the beginning of standard error.
type BuildRow<'a> = (&'static [&'static str], Env, i32, &'a str);

/// Variables of the environment.
type Env = &'static [(&'static str, &'static str)];

#[test]
fn build_without_a_toolchain() {
    let temp = Temp::new("build");
    let host = rcl_toolchain::Target::host().expect("the host");
    let cache = temp.0.join("cache");
    let no_arm64 = &no_toolchain("linux/arm64", &cache, false);
    let no_pack = &no_toolchain(host.name(), &cache, true);
    let no_toolchain = &no_toolchain(host.name(), &cache, false);
    // Each row: the arguments, the variables, the status and the beginning
    // of standard error. Standard output stays empty. Every row runs
    // offline, so a lock with archives does not reach the network.
    let rows: Vec<BuildRow<'_>> = vec![
        (&["build", "--emit", "plan", "good.rcl"], &[], 0, ""),
        (
            &["build", "--emit=plan", "-o", "out.json", "dir/ugly.rcl"],
            &[],
            0,
            "",
        ),
        (&["build", "good.rcl"], &[], 1, no_toolchain),
        (&["build", "--emit", "llvm-ir", "good.rcl"], &[], 1, no_pack),
        (
            &[
                "build",
                "--target",
                "linux/arm64",
                "--link",
                "objects",
                "good.rcl",
            ],
            &[],
            1,
            no_arm64,
        ),
        (&["build", "--offline", "good.rcl"], &[], 1, no_toolchain),
        (&["build", "syntax.rcl"], &[], 3, SYNTAX),
        (
            &["build"],
            &[],
            2,
            "runcil: build needs the path of a scenario\n",
        ),
        (
            &["build", "good.rcl", "dir/ugly.rcl"],
            &[],
            2,
            "runcil: build takes one scenario\n",
        ),
        (
            &["build", "missing.rcl"],
            &[],
            2,
            "runcil: missing.rcl: No such file or directory",
        ),
        (
            &["build", "--emit", "exe", "good.rcl"],
            &[],
            2,
            "runcil: --emit exe: the kind is plan, llvm-ir, llvm-bc or bin\n",
        ),
        (
            &["build", "--link=fast", "good.rcl"],
            &[],
            2,
            "runcil: --link fast: the mode is merged or objects\n",
        ),
        (
            &["build", "--target", "windows/amd64", "good.rcl"],
            &[],
            2,
            "runcil: ",
        ),
        (&["build", "-o"], &[], 2, "runcil: -o needs a value\n"),
        (
            &["build", "--fast", "good.rcl"],
            &[],
            2,
            "runcil: unknown option \"--fast\" of build\n",
        ),
        (
            &["build", "good.rcl"],
            &[("RUNCIL_LINK", "fast")],
            2,
            "runcil: RUNCIL_LINK=fast: the mode is merged or objects\n",
        ),
        (
            &["build", "good.rcl"],
            &[("RUNCIL_LINK", "objects")],
            1,
            no_toolchain,
        ),
    ];
    for (args, env, status, stderr) in rows {
        let env: Vec<(&str, &str)> = env
            .iter()
            .copied()
            .chain([("RUNCIL_OFFLINE", "1")])
            .collect();
        let (got_status, got_stdout, got_stderr) = runcil_with(&temp.0, args, "", &env);
        assert_eq!(got_status, status, "{args:?}: {got_stderr}");
        assert_eq!(got_stdout, "", "{args:?}");
        assert!(got_stderr.starts_with(stderr), "{args:?}: {got_stderr}");
    }
    let plan = |p: &str| {
        let text = fs::read_to_string(temp.0.join(p)).expect("the plan");
        rcl_plan::Plan::from_json(&text).unwrap_or_else(|e| panic!("{p}: {e:?}"))
    };
    plan("good.plan.json");
    plan("out.json");
    for missing in ["good", "good.ll", "good.bc", "syntax"] {
        assert!(!temp.0.join(missing).exists(), "{missing}");
    }
}

#[test]
fn the_root_follows_the_entry_and_imports_are_protected_build_inputs() {
    let dir = Temp::new("local-imports");
    let path = &dir.0;
    let entry = "import \"../lib.rcl\"\noutput: render(lib.greeting)\n";
    let library = "template greeting:\n    text: \"Hi\"\n";
    fs::write(path.join("dir/main.rcl"), entry).unwrap();
    fs::write(path.join("lib.rcl"), library).unwrap();
    let (status, _, err) = runcil(path, &["check", "dir/main.rcl"], "");
    assert_eq!(status, 3);
    assert!(err.contains("dir/main.rcl:1:8: error RCL2106"), "{err}");
    assert_eq!(
        runcil(path, &["check", "--project-root=.", "dir/main.rcl"], "").0,
        0
    );
    fs::write(path.join("runcil.yaml"), "language: 1\n").unwrap();
    assert_eq!(runcil(path, &["check", "dir/main.rcl"], "").0, 0);

    fs::hard_link(path.join("lib.rcl"), path.join("link")).unwrap();
    for file in ["lib.rcl", "link"] {
        let (status, _, err) = runcil(
            path,
            &["build", "--emit", "plan", "-o", file, "dir/main.rcl"],
            "",
        );
        assert_eq!(status, 2, "{err}");
        assert!(err.contains("same file"), "{err}");
        assert_eq!(fs::read_to_string(path.join(file)).unwrap(), library);
    }

    fs::write(path.join("lib.rcl"), "output: nope\n").unwrap();
    for command in ["check", "run", "build"] {
        let (status, _, err) = runcil(path, &[command, "--project-root", ".", "dir/main.rcl"], "");
        assert_eq!(status, 3, "{err}");
        assert!(err.contains("lib.rcl:1:9: error RCL2001"), "{err}");
    }
}

/// The files of `std/` are compiled into the tool. They are no input that an
/// output could replace, unlike a file of the project with the same path.
#[test]
fn a_build_replaces_its_output_also_with_the_standard_library() {
    let dir = Temp::new("standard-library");
    let path = &dir.0;
    fs::write(
        path.join("site.rcl"),
        "import \"std/apt\"\n\npackage \"nginx\"\nservice \"nginx\":\n    state: \"running\"\napt.key \"docker\":\n    key: \"k\"\n",
    )
    .unwrap();
    let build = |output: &str, source: &str| {
        let args = ["build", "--target=linux/amd64", "--emit=plan", "-o"];
        runcil(path, &[&args[..], &[output, source]].concat(), "")
    };
    for _ in 0..2 {
        let (status, _, err) = build("site.json", "site.rcl");
        assert_eq!((status, err.as_str()), (0, ""));
    }

    let own = "template hello:\n    text: \"Hello\"\n";
    let main = "import \"./std/prelude/service.rcl\" as own\n\nmessage render(own.hello)\n";
    fs::create_dir_all(path.join("std/prelude")).unwrap();
    fs::write(path.join("std/prelude/service.rcl"), own).unwrap();
    fs::write(path.join("main.rcl"), main).unwrap();
    let (status, _, err) = build("std/prelude/service.rcl", "main.rcl");
    assert_eq!(status, 2, "{err}");
    assert!(err.contains("same file"), "{err}");
    assert_eq!(
        fs::read_to_string(path.join("std/prelude/service.rcl")).unwrap(),
        own
    );
}

/// A directory selects no file of a package (project.md, section 6).
#[test]
fn a_directory_leaves_out_the_packages_of_the_project() {
    let dir = Temp::new("packages");
    let path = &dir.0;
    let package = path.join(".runcil/packages/x");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("ugly.rcl"), "message   \"fetched\"\n").unwrap();
    fs::write(package.join("broken.rcl"), "output: unknown\n").unwrap();
    fs::write(path.join("runcil.yaml"), "language: 1\n").unwrap();
    fs::remove_file(path.join("quote.rcl")).unwrap();
    fs::remove_file(path.join("syntax.rcl")).unwrap();
    for directory in [".", ".runcil", ".runcil/packages/x"] {
        for command in ["check", "test", "lint", "doc", "fmt"] {
            let (status, out, err) = runcil(path, &[command, directory], "");
            // Only doc needs a file.
            let none = if command == "doc" && directory != "." {
                2
            } else {
                0
            };
            assert_eq!(status, none, "{command} {directory}: {err}");
            assert!(!out.contains(".runcil"), "{command} {directory}: {out}");
        }
    }
    assert_eq!(
        fs::read_to_string(package.join("ugly.rcl")).unwrap(),
        "message   \"fetched\"\n"
    );
    // A command still takes a file that it names.
    let (status, _, err) = runcil(path, &["check", ".runcil/packages/x/broken.rcl"], "");
    assert_eq!(status, 3, "{err}");
}

#[test]
fn links_may_share_storage_but_cannot_leave_the_project() {
    use std::os::unix::fs::symlink;
    let dir = Temp::new("local-links");
    let path = &dir.0;
    let library = "template greeting:\n    text: \"Hi\"\n";
    let entry = "import \"./lib.rcl\" as a\nimport \"./linked.rcl\" as b\noutput: render(a.greeting) + render(b.greeting)\n";
    fs::write(path.join("dir/main.rcl"), entry).unwrap();
    fs::write(path.join("dir/lib.rcl"), library).unwrap();
    symlink("lib.rcl", path.join("dir/linked.rcl")).unwrap();
    let limit = entry.len() + library.len();
    let arg = format!("--max-project-size={limit}B");
    let (status, _, err) = runcil(path, &["build", "--emit=plan", &arg, "dir/main.rcl"], "");
    assert_eq!(status, 0, "{err}");
    let plan = fs::read_to_string(path.join("main.plan.json")).unwrap();
    for name in ["lib.rcl", "linked.rcl"] {
        assert!(plan.contains(name));
    }
    assert!(!plan.contains(&path.display().to_string()));
    symlink("../good.rcl", path.join("dir/out.rcl")).unwrap();
    fs::write(path.join("dir/main.rcl"), "import \"./out.rcl\"\n").unwrap();
    let (status, _, err) = runcil(path, &["check", "dir/main.rcl"], "");
    assert_eq!(status, 3);
    assert!(err.contains("RCL2106"), "{err}");
    fs::write(path.join("dir/main.rcl"), "import \"./Lib.rcl\"\n").unwrap();
    let (status, _, err) = runcil(path, &["check", "dir/main.rcl"], "");
    assert_eq!(status, 3);
    assert!(err.contains("RCL2101"), "{err}");
}

#[test]
fn project_limits_are_checked_before_reading_or_building() {
    let dir = Temp::new("project-limits");
    let path = &dir.0;
    let source = "import \"./lib.rcl\"\n";
    fs::write(path.join("root.rcl"), source).unwrap();
    fs::write(path.join("lib.rcl"), "#".repeat(4096)).unwrap();
    for size in [
        "0",
        "1KB",
        "+1",
        "-1",
        "1.5MiB",
        "1 B",
        "",
        "18446744073709551615TiB",
    ] {
        for command in ["check", "run", "build"] {
            let (code, _, err) = runcil(path, &[command, "--max-file-size", size, "root.rcl"], "");
            assert_eq!(code, 2, "{size}: {err}");
            assert!(err.contains("positive size"), "{size}: {err}");
        }
    }
    let (status, _, err) = runcil(path, &["check", "--max-file-size=1", "root.rcl"], "");
    assert_eq!(status, 2, "{err}");
    for option in ["--max-project-size=4KiB", "--max-file-size=1KiB"] {
        let (status, _, err) = runcil(path, &["check", option, "root.rcl"], "");
        assert_eq!(status, 3, "{err}");
        assert!(err.contains("root.rcl:1:8: error RCL2107"), "{err}");
    }
    assert_eq!(
        runcil(path, &["check", "--max-file-size=4KiB", "root.rcl"], "").0,
        0
    );

    // The manifest sets a limit, and an option wins over it.
    for limit in ["maxFileSize: 1KiB", "maxProjectSize: 4096"] {
        let manifest = format!("language: 1\nlimits:\n  {limit}\n");
        fs::write(path.join("runcil.yaml"), manifest).unwrap();
        for command in ["check", "doc", "test", "lint", "run", "build"] {
            let (status, _, err) = runcil(path, &[command, "root.rcl"], "");
            assert_eq!(status, 3, "{command}, {limit}: {err}");
            assert!(err.contains("root.rcl:1:8: error RCL2107"), "{err}");
        }
        let options = ["--max-file-size=1MiB", "--max-project-size=1MiB"];
        let (status, _, err) = runcil(path, &["check", options[0], options[1], "root.rcl"], "");
        assert_eq!(status, 0, "{limit}: {err}");
    }
}

#[test]
fn an_error_of_the_manifest_is_an_error_of_every_command_that_loads_a_project() {
    let dir = Temp::new("manifest");
    let path = &dir.0;
    fs::create_dir(path.join("sub")).unwrap();
    // The errors of the scenario are not reported: nothing is checked.
    fs::write(path.join("sub/main.rcl"), "mesage \"Hello\"\n").unwrap();
    let manifest = "language: 1\nsecret:\n  token: {env: TOKEN}\nlimits: {maxFileSize: 0}\n";
    fs::write(path.join("runcil.yaml"), manifest).unwrap();
    for command in ["check", "doc", "test", "lint", "run", "build"] {
        let (status, out, err) = runcil(path, &[command, "sub/main.rcl"], "");
        assert_eq!((status, out.as_str()), (2, ""), "{command}: {err}");
        let lines: Vec<_> = err.lines().collect();
        assert_eq!(lines.len(), 2, "{command}: {err}");
        for (line, start) in lines.iter().zip([
            "runcil.yaml:2:1: error RCL6103: the manifest has no key secret",
            "runcil.yaml:4:23: error RCL6103: maxFileSize",
        ]) {
            assert!(line.starts_with(start), "{command}: {err}");
        }
    }
    // fmt loads no project.
    assert_eq!(runcil(path, &["fmt", "--check", "sub/main.rcl"], "").0, 0);

    // A valid scenario does not run either, above all not for a project that
    // needs a later tool.
    fs::write(path.join("sub/main.rcl"), "message \"Hello\"\n").unwrap();
    for (manifest, starts) in [
        ("language: 99\n", vec!["1:11: error: "]),
        (
            "language: 99\nnonsense: true\n",
            vec!["1:11: error: ", "2:1: error RCL6103: "],
        ),
        ("language: [\n", vec!["2:1: error RCL6101: "]),
        (
            "lint:\n  nosuchrule: error\n",
            vec!["1:1: error RCL6103: ", "2:3: error: "],
        ),
    ] {
        fs::write(path.join("runcil.yaml"), manifest).unwrap();
        for command in ["check", "doc", "test", "lint", "run", "build"] {
            let (status, out, err) = runcil(path, &[command, "sub/main.rcl"], "");
            assert_eq!((status, out.as_str()), (2, ""), "{command}: {err}");
            let lines: Vec<_> = err.lines().collect();
            assert_eq!(lines.len(), starts.len(), "{command}, {manifest:?}: {err}");
            for (line, start) in lines.iter().zip(&starts) {
                let start = format!("runcil.yaml:{start}");
                assert!(line.starts_with(&start), "{command}, {manifest:?}: {err}");
            }
        }
    }
}

#[test]
fn check_doc_and_build_select_the_source_for_the_build_target() {
    let temp = Temp::new("target");
    let dir = temp.0.join("targets");
    fs::create_dir_all(&dir).expect("mkdir");
    let files = [
        (
            "mac.rcl",
            "@unit.build(os): \"darwin\"\n\nmessage \"macOS only\"\n",
        ),
        (
            "linux.rcl",
            "## Linux only.\n\n@build(os): \"linux\"\nparam release: string = \"stable\"\n\n\
             @build(os): \"linux\"\nexec.read \"uname\" as info\n\n@build(arch): \"arm64\"\n\
             message \"arm\"\n",
        ),
    ];
    for (name, text) in files {
        fs::write(dir.join(name), text).expect("write a source");
    }
    // A directory leaves out the file that the target excludes. A file
    // that the command names is an error.
    assert_eq!(
        runcil(&temp.0, &["check", "--target=linux/amd64", "targets"], "").0,
        0
    );
    let (status, _, err) = runcil(
        &temp.0,
        &["check", "--target", "linux/amd64", "targets/mac.rcl"],
        "",
    );
    assert_eq!(status, 3, "{err}");
    assert!(err.contains("targets/mac.rcl:1:1: error RCL2108"), "{err}");
    assert_eq!(
        runcil(&temp.0, &["check", "--target=darwin/arm64", "targets"], "").0,
        0
    );
    for target in [
        "--target=windows/amd64",
        "--target=linux",
        "--target=Linux/amd64",
    ] {
        let (status, _, err) = runcil(&temp.0, &["check", target, "targets"], "");
        assert_eq!(status, 2, "{target}: {err}");
    }

    // doc lists no parameter that the target removes, and a selection
    // whose files are all left out is empty.
    let (status, linux, err) = runcil(
        &temp.0,
        &[
            "doc",
            "--format=json",
            "--target=linux/amd64",
            "targets/linux.rcl",
        ],
        "",
    );
    assert_eq!(status, 0, "{err}");
    assert!(linux.contains("\"release\""), "{linux}");
    let (status, darwin, err) = runcil(
        &temp.0,
        &[
            "doc",
            "--format=json",
            "--target=darwin/amd64",
            "targets/linux.rcl",
        ],
        "",
    );
    assert_eq!(status, 0, "{err}");
    assert!(!darwin.contains("\"release\""), "{darwin}");
    fs::remove_file(dir.join("linux.rcl")).expect("remove a source");
    let (status, _, err) = runcil(&temp.0, &["doc", "--target=linux/arm64", "targets"], "");
    assert_eq!(status, 2, "{err}");

    // The plan holds the steps of the target only.
    fs::write(
        dir.join("steps.rcl"),
        "@build(os): \"linux\"\nexec.read \"uname\"\n\n@build(arch): \"arm64\"\nmessage \"arm\"\n",
    )
    .expect("write a source");
    let steps = |target: &str| {
        let args = [
            "build",
            "--emit",
            "plan",
            "--target",
            target,
            "-o",
            "steps.json",
            "targets/steps.rcl",
        ];
        let (status, _, err) = runcil(&temp.0, &args, "");
        assert_eq!(status, 0, "{err}");
        let plan = fs::read_to_string(temp.0.join("steps.json")).expect("a plan");
        fs::remove_file(temp.0.join("steps.json")).expect("remove the plan");
        plan.matches("\"kind\": \"operation\"").count()
    };
    assert_eq!(steps("linux/arm64"), 2);
    assert_eq!(steps("linux/amd64"), 1);
    assert_eq!(steps("darwin/amd64"), 0);
}

#[test]
fn check_test_and_doc_take_the_profile_of_the_target() {
    let temp = Temp::new("os");
    fs::write(temp.0.join("site.rcl"), "exec \"uptime\"\n").expect("write a source");
    let rows: [(&[&str], i32); 8] = [
        (&["check", "--os=linux", "site.rcl"], 0),
        (
            &[
                "check",
                "--os",
                "darwin",
                "--target=linux/amd64",
                "site.rcl",
            ],
            0,
        ),
        (&["doc", "--os=linux", "site.rcl"], 0),
        (&["test", "--os", "darwin", "site.rcl"], 0),
        (&["check", "--os=windows", "site.rcl"], 2),
        (&["check", "--os=Linux", "site.rcl"], 2),
        (&["doc", "--os=", "site.rcl"], 2),
        (&["test", "--os=solaris", "site.rcl"], 2),
    ];
    for (args, want) in rows {
        let (status, _, err) = runcil(&temp.0, args, "");
        assert_eq!(status, want, "{args:?}: {err}");
        if want == 2 {
            assert!(err.contains("--os"), "{args:?}: {err}");
        }
    }
}

#[test]
fn run_checks_the_options_of_a_run_over_an_inventory_before_it_needs_a_kit() {
    let temp = Temp::new("inventory");
    fs::write(temp.0.join("site.rcl"), "exec \"uptime\"\n").expect("write a source");
    fs::write(temp.0.join("hosts.rcl"), "param inventory: Inventory\n").expect("write a source");
    fs::write(temp.0.join("linux.rcl"), "service \"nginx\"\n").expect("write a source");
    fs::write(temp.0.join("hosts.yaml"), "hosts:\n  web01: {}\n").expect("write a file");
    // Each row: the arguments, the status, and a part of the message.
    let rows: [(&[&str], i32, &str); 14] = [
        (
            &["run", "--become", "site.rcl"],
            2,
            "--become needs --inventory",
        ),
        (
            &["run", "--os=linux", "site.rcl"],
            2,
            "--os needs --inventory",
        ),
        (
            &["run", "--forks=3", "site.rcl"],
            2,
            "--forks needs --inventory",
        ),
        (
            &["run", "--limit=web", "site.rcl"],
            2,
            "--limit needs --inventory",
        ),
        (
            &["run", "--become-user=app", "site.rcl"],
            2,
            "needs --become",
        ),
        (
            &["run", "--ask-become-password", "site.rcl"],
            2,
            "needs --become",
        ),
        (&["run", "--verify=all", "site.rcl"], 2, "--verify"),
        (&["run", "--os=windows", "site.rcl"], 2, "--os"),
        (
            &["run", "--max-failures=0", "site.rcl"],
            2,
            "--max-failures",
        ),
        (&["run", "--forks", "two", "site.rcl"], 2, "--forks"),
        (&["run", "--user=a", "--user=b", "site.rcl"], 2, "twice"),
        (&["run", "--become=yes", "site.rcl"], 2, "takes no value"),
        (
            &["run", "--inventory=hosts.yaml", "--become", "hosts.rcl"],
            2,
            "parameter of the type Inventory",
        ),
        // The scenario is checked with the profile of the hosts.
        (
            &["run", "--inventory=hosts.yaml", "--os=darwin", "linux.rcl"],
            3,
            "RCL2104",
        ),
    ];
    for (args, want, part) in rows {
        let (status, _, err) = runcil(&temp.0, args, "");
        assert_eq!(status, want, "{args:?}: {err}");
        assert!(err.contains(part), "{args:?}: {err}");
    }
}

#[test]
fn test_checks_its_options_and_all_sources_before_it_needs_a_kit() {
    let temp = Temp::new("test");
    let dir = temp.0.join("dir");
    assert_eq!(
        runcil(&dir, &["test", "--offline"], ""),
        (0, String::new(), String::new())
    );
    assert!(!dir.join("cache").exists());
    for args in [
        &["test", "--link", "unknown"][..],
        &["test", "--target=linux/x86_64"],
        &["test", "--offline=yes"],
        &["test", "--max-file-size=0"],
        &["test", "--project-root"],
        &["test", "--no-cache", "absent.rcl"],
    ] {
        assert_eq!(runcil(&dir, args, "").0, 2, "{args:?}");
    }
    assert_eq!(
        runcil_with(&dir, &["test"], "", &[("RUNCIL_LINK", "unknown")]).0,
        2
    );
    assert_eq!(
        runcil_with(
            &dir,
            &["test", "--link=objects"],
            "",
            &[("RUNCIL_LINK", "unknown")]
        )
        .0,
        0
    );
    fs::write(dir.join("test.rcl"), "template label:\n    text: \"x\"\n\ntest \"name\":\n    template: label\n    expect: \"y\"\n").expect("write test");
    let (status, out, err) = runcil(
        &temp.0,
        &[
            "test",
            "--offline",
            "dir",
            "syntax.rcl",
            "./syntax.rcl",
            "quote.rcl",
        ],
        "",
    );
    assert_eq!(
        (status, out, err),
        (3, String::new(), format!("{SYNTAX}{QUOTE}"))
    );
    assert!(!temp.0.join("cache").exists());
}

#[test]
fn discovery_reports_broken_scenario_links_before_any_file_is_processed() {
    let temp = Temp::new("dangling");
    let dir = temp.0.join("dir");
    std::os::unix::fs::symlink("missing.rcl", dir.join("absent.rcl")).expect("link");
    for command in ["test", "check", "fmt"] {
        let (code, out, err) = runcil(&temp.0, &[command, "dir"], "");
        assert_eq!(code, 2, "{command}: {err}");
        assert!(
            out.is_empty() && err.contains("dir/absent.rcl"),
            "{command}: {err}"
        );
    }
    assert_eq!(
        fs::read_to_string(dir.join("ugly.rcl")).expect("scenario"),
        "message   \"hi\"\n"
    );
}

#[test]
fn resource_contents_are_read_once_and_protected_from_build_output() {
    let temp = Temp::new("resources");
    let path = &temp.0;
    fs::write(path.join("data"), b"\x00\xff").unwrap();
    fs::hard_link(path.join("data"), path.join("alias")).unwrap();
    fs::write(
        path.join("bytes.rcl"),
        "resources:\n    data: bytes \"./data\"\n\noutput: len(data: resources.data)\n",
    )
    .unwrap();
    assert_eq!(runcil(path, &["check", "bytes.rcl"], "").0, 0);
    for dest in ["data", "alias"] {
        let (code, _, err) = runcil(
            path,
            &["build", "--emit", "plan", "-o", dest, "bytes.rcl"],
            "",
        );
        assert_eq!(code, 2, "{err}");
        assert!(err.contains("same file"), "{err}");
        assert_eq!(fs::read(path.join(dest)).unwrap(), b"\x00\xff");
    }
    fs::write(
        path.join("text.rcl"),
        "resources:\n    note: text \"./data\"\n\noutput: resources.note\n",
    )
    .unwrap();
    let (code, _, err) = runcil(path, &["check", "text.rcl"], "");
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("text.rcl:2:16: error RCL1001"), "{err}");
}
