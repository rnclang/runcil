//! The harness rejects broken data before comparing implementation results.

use rcl_conformance::{check_cases, convert_cases, history_cases, syntax_cases, tool_cases, yaml};
use std::{fs, path::Path};

fn check<T>(path: &Path, read: fn(&Path) -> Result<Vec<T>, String>, rows: &[(&str, &str)]) {
    for (yaml, want) in rows {
        fs::write(path, yaml).unwrap();
        let err = read(path)
            .err()
            .unwrap_or_else(|| panic!("accepted {yaml}"));
        assert!(err.contains(want), "{yaml}: {err}, expected {want}");
    }
}

#[test]
fn invalid_cases_do_not_become_known_failures() {
    let path =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("case-{}.yaml", std::process::id()));
    check(
        &path,
        syntax_cases,
        &[
            ("cases: []\nextra: 1", "unknown key"),
            ("cases: [{name: x, source: demo, typo: 42}]", "unknown key"),
            (
                "cases: [{name: x, source: demo, formatted: [], error: {}}]",
                "code",
            ),
            (
                "cases: [{name: x, source: demo, formatted: demo, error: {code: RCL1101, at: '1:2'}}]",
                "formatted",
            ),
            (
                "cases: [{name: x, source: demo, error: {code: RCL1101, at: '0:2'}}]",
                "positive",
            ),
            (
                "cases: [{name: x, source: demo, error: {code: bad, at: '1:2'}}]",
                "diagnostic code",
            ),
            (
                "cases: [{name: x, source: demo, error: {code: RCL1101, at: '1:2', file: x}}]",
                "unknown key",
            ),
            (
                "cases: [{name: x, source: a}, {name: x, source: b}]",
                "duplicate case name",
            ),
            ("cases: [{name: x, name: y, source: z}]", "duplicate key"),
            ("cases: []\n---\ncases: []", "StreamEnd"),
        ],
    );
    check(
        &path,
        check_cases,
        &[
            (
                "cases: [{name: x, source: a, files: {}, ok: true}]",
                "either source or files",
            ),
            (
                "cases: [{name: x, files: {lib.rcl: a}, ok: true}]",
                "no main.rcl",
            ),
            ("cases: [{name: x, source: a, ok: 'true'}]", "ok: true"),
            (
                "cases: [{name: x, source: a, ok: true, error: {code: RCL2001, at: '1:1'}}]",
                "ok: true",
            ),
            (
                "cases: [{name: x, source: a, error: {code: RCL2001, at: '1:1', offset: 0}}]",
                "unknown key",
            ),
        ],
    );
    check(
        &path,
        tool_cases,
        &[
            (
                "cases: [{name: x, source: a, argv: [], args: {}, status: 0}]",
                "either an args",
            ),
            (
                "cases: [{name: x, source: a, argv: [], status: 3}]",
                "either an args",
            ),
            (
                "cases: [{name: x, source: a, argv: [], status: 0, argsFile: {path: x}}]",
                "unknown key",
            ),
            (
                "cases: [{name: x, source: a, argv: [], status: 2, argsFile: {name: ../x, text: x}}]",
                "invalid argument file",
            ),
            (
                "cases: [{name: x, source: a, argv: [], args: {}, stdout: a}]",
                "stdout stands with a status",
            ),
            (
                "cases: [{name: x, source: a, argv: [], status: 0, error: {code: RCL2012, at: '1:1'}}]",
                "an error stands with the status 2",
            ),
        ],
    );
    check(
        &path,
        convert_cases,
        &[
            (
                "cases: [{name: x, files: {}, paths: [a.yml], status: 1}]",
                "the status 0 or 1 with reported",
            ),
            (
                "cases: [{name: x, files: {}, paths: [a.yml], status: 2, reported: []}]",
                "the status 0 or 1 with reported",
            ),
            (
                "cases: [{name: x, files: {}, paths: [a.yml], status: 0, reported: [], extra: 1}]",
                "unknown key",
            ),
        ],
    );
    check(
        &path,
        history_cases,
        &[
            (
                "cases: [{name: x, files: {}, argv: [], status: 0}]",
                "the status 0 with runs",
            ),
            (
                "cases: [{name: x, files: {}, argv: [], status: 2, runs: []}]",
                "the status 0 with runs",
            ),
            (
                "cases: [{name: x, files: {}, argv: [], status: 1}]",
                "the status 0 with runs",
            ),
            (
                "cases: [{name: x, files: {}, argv: [[]], status: 2}]",
                "a string in argv",
            ),
            (
                "cases: [{name: x, files: {}, argv: [], status: 0, runs: a}]",
                "a list of runs",
            ),
            (
                "cases: [{name: x, files: {}, argv: [], status: 2, stdout: x}]",
                "unknown key",
            ),
        ],
    );
    fs::remove_file(path).unwrap();
}

#[test]
fn contracts_can_reuse_a_list_and_project_errors_keep_their_file() {
    let path =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("project-{}.yaml", std::process::id()));
    fs::write(
        &path,
        r#"cases:
  - name: one
    source: "message 1\r\n"
    contracts: &shared [{name: c, contract: 1}]
    ok: true
  - name: two
    files: {main.rcl: demo, a.rclt: "$"}
    contracts: *shared
    error: {file: a.rclt, code: RCL1005, at: "1:1"}
"#,
    )
    .unwrap();
    let cases = check_cases(&path).unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(cases[0].source, "message 1\r\n");
    assert_eq!(cases[1].contracts, cases[0].contracts);
    assert_eq!(cases[1].files, [("a.rclt".into(), "$".into())]);
    assert_eq!(cases[1].error.as_ref().unwrap().file, "a.rclt");
    assert!(yaml::parse("a: &recursive [*recursive]").is_err());
}

#[test]
fn a_check_case_names_the_profiles_of_its_sessions() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("profiles-{}.yaml", std::process::id()));
    let profile = "{profile: 1, name: small, kernel: Linux, contracts: {}}";
    let target = "target: {os: linux, arch: amd64}";
    let rows = [
        (
            format!("{target}, profiles: {{small: {profile}}}, os: small"),
            Ok((1, Some("small"))),
        ),
        (format!("{target}, profiles: {{}}"), Ok((0, None))),
        (
            format!("{target}, os: linux"),
            Err("a case with os has profiles"),
        ),
        ("profiles: {}".to_owned(), Err("has target and no profile")),
        (
            format!("{target}, profile: {profile}, profiles: {{}}"),
            Err("has target and no profile"),
        ),
        (
            format!("{target}, profiles: [{profile}]"),
            Err("profiles by their names"),
        ),
        (
            format!("{target}, profiles: {{}}, os: [linux]"),
            Err("the name of a profile"),
        ),
    ];
    for (fields, want) in rows {
        fs::write(
            &path,
            format!("cases: [{{name: x, source: a, ok: true, {fields}}}]"),
        )
        .unwrap();
        let got = check_cases(&path).map(|cases| {
            let case = &cases[0];
            (case.profiles.as_ref().map_or(0, Vec::len), case.os.clone())
        });
        match (got, want) {
            (Ok(got), Ok((count, os))) => {
                assert_eq!(got, (count, os.map(str::to_owned)), "{fields}")
            }
            (Err(err), Err(want)) => assert!(err.contains(want), "{fields}: {err}"),
            (got, want) => panic!("{fields}: got {got:?}, want {want:?}"),
        }
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn an_expanded_alias_has_the_same_depth_limit_as_inline_data() {
    let nested = |n: usize| format!("{}x{}", "[".repeat(n), "]".repeat(n));
    let tree = nested(127);
    yaml::parse(&format!("a: &a {tree}\nb: *a\n")).unwrap();
    yaml::parse(&format!("a: &a {}\nb: &b [*a]\nc: *b\n", nested(126))).unwrap();
    for doc in [
        format!("a: &a {tree}\nb: [*a]\n"),
        format!("a: &a {}\nb: &b [*a]\nc: {{d: *b}}\n", nested(126)),
        format!("b: [{tree}]\n"),
    ] {
        assert!(yaml::parse(&doc).unwrap_err().contains("nested too deeply"));
    }
}

#[test]
fn the_test_stage_requires_project_paths_and_consistent_results() {
    let path =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("test-{}.yaml", std::process::id()));
    for (fields, want) in [
        (
            "files: {../x: text}, paths: [], status: 0, failed: []",
            "invalid project path",
        ),
        (
            "files: {x: code, x/y: data}, paths: [], status: 0, failed: []",
            "both a file",
        ),
        (
            "files: {}, paths: [a/../../x], status: 0, failed: []",
            "invalid project path",
        ),
        (
            "files: {}, paths: [/x], status: 0, failed: []",
            "invalid project path",
        ),
        (
            "files: {}, paths: [], status: 1, failed: []",
            "nonempty failed",
        ),
        ("files: {}, paths: [], status: 3, failed: []", "diagnostic"),
        ("files: {}, paths: [], status: 4, failed: []", "status"),
        (
            "files: {}, paths: [], status: 1, failed: [{file: x, at: '2:1', name: x}]",
            "unknown project file",
        ),
        (
            "files: {x: text}, paths: [], status: 1, failed: [{file: x, at: '0:1', name: x}]",
            "positive",
        ),
        (
            "files: {}, paths: [], status: 0, failed: [], extra: true",
            "unknown key",
        ),
    ] {
        check(
            &path,
            rcl_conformance::test_cases,
            &[(&format!("cases: [{{name: x, {fields}}}]"), want)],
        );
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn the_doc_stage_rejects_bad_project_paths_and_mismatched_expectations() {
    let path =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("doc-{}.yaml", std::process::id()));
    for (fields, want) in [
        (
            "files: {../x: text}, paths: [], status: 2, showDefaults: false",
            "invalid project path",
        ),
        (
            "files: {}, paths: [../x], status: 2, showDefaults: false",
            "invalid project path",
        ),
        (
            "files: {}, paths: [], status: 3, showDefaults: false",
            "diagnostic",
        ),
        (
            "files: {}, paths: [], status: 0, showDefaults: false",
            "document",
        ),
        (
            "files: {}, paths: [], status: 2, showDefaults: 'false'",
            "boolean",
        ),
        (
            "files: {}, paths: [], status: 2, showDefaults: false, document: {}",
            "document",
        ),
        (
            "files: {}, paths: [], status: 1, showDefaults: false",
            "status 1",
        ),
        (
            "files: {}, paths: [], status: 0, showDefaults: false, document: {version: 2}",
            "version 1",
        ),
    ] {
        check(
            &path,
            rcl_conformance::doc_cases,
            &[(&format!("cases: [{{name: x, {fields}}}]"), want)],
        );
    }
    fs::remove_file(path).unwrap();
}
