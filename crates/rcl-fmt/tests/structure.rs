//! Round-trip the entire syntax corpus with the same comparison as the fuzzer.

#[path = "support/structure.rs"]
mod support;

use rcl_syntax::{Kind, parse};
use support::structure;

/// The syntax cases that the conformance stage lists as known failures.
const FAILURES: &str = include_str!("../../../conformance/expected-failures.txt");

/// The names and the sources of the syntax cases that runcil accepts.
fn accepted() -> Vec<(String, String)> {
    let dir = rcl_spec::dir().join("conformance/syntax");
    let mut sources = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "yaml") {
            continue;
        }
        let file = format!("syntax/{}", path.file_name().unwrap().to_str().unwrap());
        for case in rcl_conformance::syntax_cases(&path).unwrap() {
            let known = format!("{file}\t{}", case.name);
            // The issue of a known failure stands after its name.
            let mut failures = FAILURES.lines().filter_map(|line| line.rsplit_once('\t'));
            if case.error.is_none() && failures.all(|(case, _)| case != known) {
                sources.push((case.name, case.source));
            }
        }
    }
    assert!(sources.len() >= 100);
    sources
}

#[test]
fn formatting_preserves_the_structure_of_all_accepted_cases() {
    for (name, source) in accepted() {
        let once = rcl_fmt::format("main.rcl", source.as_bytes()).unwrap();
        let twice = rcl_fmt::format("main.rcl", once.as_bytes()).unwrap();
        assert_eq!(once, twice, "{name}");
        assert_eq!(
            structure(parse("main.rcl", source.as_bytes())),
            structure(parse("main.rcl", once.as_bytes())),
            "{name}\n{source}\n{once}",
        );
    }
}

/// The text of the comments of a source, in their order.
fn comments(parsed: &rcl_syntax::Parsed) -> Vec<&str> {
    let text = parsed.source.text();
    let spans = parsed.comments.iter().map(|c| c.span);
    spans
        .map(|s| text[s.start as usize..s.end as usize].trim_end())
        .collect()
}

/// The source with an annotation before each element of its list blocks, or
/// `None` if it has no such element or does not parse then.
fn directed(source: &str) -> Option<String> {
    let mut text = String::new();
    for line in source.split_inclusive('\n') {
        let code = line.trim_start_matches(' ');
        if code.starts_with("- ") || code == "-\n" {
            let pad = &line[..line.len() - code.len()];
            text.push_str(&format!("{pad}@nolint(unused): \"why\"\n"));
        }
        text.push_str(line);
    }
    let valid = parse("main.rcl", text.as_bytes()).diagnostics.is_empty();
    (valid && text != source).then_some(text)
}

#[test]
fn a_comment_after_any_token_keeps_the_structure() {
    let mut count = 0;
    let mut sources = accepted();
    let directed: Vec<_> = sources
        .iter()
        .filter_map(|(name, source)| Some((format!("{name}, directed"), directed(source)?)))
        .collect();
    assert!(directed.len() >= 10, "only {} directed", directed.len());
    sources.extend(directed);
    for (name, source) in sources {
        let case = parse("main.rcl", source.as_bytes());
        let mut ends = case
            .tokens
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Newline | Kind::Eof))
            .map(|t| t.span.end as usize)
            .collect::<Vec<_>>();
        ends.dedup();
        for (at, comment) in ends
            .into_iter()
            .flat_map(|at| [(at, "  # why\n"), (at, "\n# why\n"), (at, "\n    ## why\n")])
        {
            let (before, after) = source.split_at(at);
            let source = format!("{before}{comment}{after}");
            let parsed = parse("main.rcl", source.as_bytes());
            // Not every token can stand before a line break.
            if !parsed.diagnostics.is_empty() {
                continue;
            }
            count += 1;
            let once = rcl_fmt::format("main.rcl", source.as_bytes()).unwrap();
            let again = parse("main.rcl", once.as_bytes());
            assert_eq!(again.diagnostics, [], "{name}\n{source}\n{once}");
            assert_eq!(comments(&parsed), comments(&again), "{name}\n{once}");
            let twice = rcl_fmt::format("main.rcl", once.as_bytes()).unwrap();
            assert_eq!(once, twice, "{name}\n{source}");
            assert_eq!(structure(parsed), structure(again), "{name}\n{once}");
        }
    }
    assert!(count >= 1000, "only {count} sources");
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
