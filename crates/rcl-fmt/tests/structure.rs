//! Round-trip the entire syntax corpus with the same comparison as the fuzzer.

#[path = "support/structure.rs"]
mod support;

use rcl_syntax::parse;
use support::structure;

/// The syntax cases that the conformance stage lists as known failures.
const FAILURES: &str = include_str!("../../../conformance/expected-failures.txt");

#[test]
fn formatting_preserves_the_structure_of_all_accepted_cases() {
    let dir = rcl_spec::dir().join("conformance/syntax");
    let mut count = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "yaml") {
            continue;
        }
        let file = format!("syntax/{}", path.file_name().unwrap().to_str().unwrap());
        for case in rcl_conformance::syntax_cases(&path).unwrap() {
            let known = format!("{file}\t{}", case.name);
            if case.error.is_some() || FAILURES.lines().any(|line| line == known) {
                continue;
            }
            count += 1;
            let source = case.source.as_bytes();
            let once = rcl_fmt::format("main.rcl", source).unwrap();
            let twice = rcl_fmt::format("main.rcl", once.as_bytes()).unwrap();
            assert_eq!(once, twice, "{}", case.name);
            assert_eq!(
                structure(parse("main.rcl", source)),
                structure(parse("main.rcl", once.as_bytes())),
                "{}\n{}\n{once}",
                case.name,
                case.source,
            );
        }
    }
    assert!(count >= 100);
}

#[test]
fn nested_hooks_do_not_need_a_one_line_probe_for_every_subtree() {
    let mut source = String::new();
    let mut indent = String::new();
    for _ in 0..18 {
        source.push_str(&format!("{indent}match true:\n{indent}    true:\n{indent}        exec \"x\":\n{indent}            always:\n"));
        indent.push_str("                ");
    }
    source.push_str(&format!("{indent}message \"ok\"\n"));
    let once = rcl_fmt::format("main.rcl", source.as_bytes()).unwrap();
    assert_eq!(once.matches("always:").count(), 18);
    assert_eq!(rcl_fmt::format("main.rcl", once.as_bytes()).unwrap(), once);
}

#[test]
fn comparison_rejects_changes_to_values_types_and_operation_order() {
    for (before, after) in [
        ("output: 1", "output: 2"),
        ("output: a + b", "output: b + a"),
        ("output: a + b", "output: a - b"),
        ("output: 2s", "output: 2m"),
        ("output: \"abc\"", "output: \"ABC\""),
        ("param port: int", "param port: int?"),
        (
            "message \"a\"\nmessage \"b\"",
            "message \"b\"\nmessage \"a\"",
        ),
        ("output: target.name", "output: name"),
    ] {
        let parsed = |text: &str| {
            let p = parse("main.rcl", format!("{text}\n").as_bytes());
            assert!(p.diagnostics.is_empty(), "{text}: {:?}", p.diagnostics);
            structure(p)
        };
        assert_ne!(parsed(before), parsed(after), "{before} vs. {after}");
    }
}
