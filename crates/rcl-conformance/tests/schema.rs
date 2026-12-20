//! The harness rejects broken data before comparing implementation results.

use rcl_conformance::{check_cases, syntax_cases, tool_cases, yaml};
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
