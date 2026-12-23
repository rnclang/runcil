//! Unknown values in every kind of expression (dry-run.md, section 3.2): an
//! expression that reads a value that a dry run does not have is unknown as
//! a whole, and an operand that is not evaluated is not read.

use serde_json::{Value, json};

use super::program::{Checked, Programs, Source, value};

/// The start of every scenario. A dry run leaves the first step out, so the
/// fields of its result are unknown, except those of a success.
const START: &str = r#"type Server:
    name: string
    tag?: string

template greeting:
    param name: string

    text: "Hello, $name"

exec ["build"] as build

"#;

/// The kind of an expression in the plan, and an expression of this kind
/// that reads an unknown value.
const UNKNOWN: &[(&str, &str)] = &[
    ("field", "output: build.stdout"),
    ("var", "output: build"),
    ("binary", "output: build == build"),
    ("var", "values:\n    text: build.stdout\n\noutput: text"),
    ("neg", "output: -len(build.stdout)"),
    ("not", "output: not (build.stdout == \"\")"),
    ("test", "output: build.exitCode is null"),
    ("test", "output: build.exitCode is present"),
    ("binary", "output: build.stdout + \"a\""),
    ("binary", "output: 1 + len(build.stdout)"),
    ("binary", "output: \"a\" == build.stdout"),
    ("binary", "output: build.stdout in [\"a\"]"),
    ("binary", "output: build.exitCode ?? 1"),
    ("binary", "output: true and build.stdout == \"\""),
    ("binary", "output: false or build.stdout == \"\""),
    ("list", "output: [\"a\", build.stdout]"),
    (
        "record",
        "values:\n    server: Server:\n        name: build.stdout\n\noutput: server",
    ),
    (
        "map",
        "values:\n    m: map[string]:\n        \"$(build.stdout)\": \"1\"\n\noutput: m",
    ),
    (
        "map",
        "values:\n    m: map[string]:\n        a: build.stdout\n\noutput: m",
    ),
    ("text", "output: \"built $(build.stdout)\""),
    ("text", "output: f|\n    built $(build.stdout)\n    done"),
    (
        "block",
        "output: f|\n    built\n    $[split(build.stdout, \",\")]\n    done",
    ),
    ("parse", "output: parse[int](build.stdout)"),
    ("call", "output: trim(build.stdout)"),
    ("call", "output: join([\"a\"], build.stdout)"),
    ("render", "output: render(greeting, build.stdout)"),
    ("conditional", "output: 1 if build.stdout == \"\" else 2"),
    (
        "conditional",
        "output: build.stdout if build.succeeded else \"a\"",
    ),
    (
        "match",
        "output: match build.stdout\n    \"a\": 1\n    else: 2",
    ),
    (
        "match",
        "output: match build.succeeded\n    true: build.stdout\n    false: \"a\"",
    ),
    (
        "collect",
        "output: [line for line in split(build.stdout, \",\")]",
    ),
    (
        "collect",
        "output: [n for n in [1, 2] when len(build.stdout) > n]",
    ),
    ("collect", "output: [\"$n$(build.stdout)\" for n in [1, 2]]"),
    (
        "narrow",
        "output: 0 if build.exitCode is null else build.exitCode",
    ),
    ("widen", "output: [build.exitCode, null]"),
    (
        "command",
        "exec.read \"echo $(build.stdout)\" as echo\n\noutput: echo.stdout",
    ),
];

/// Expressions that do not read the unknown value that they contain, and
/// their values.
const KNOWN: &[(&str, &str)] = &[
    ("output: build.succeeded", "true"),
    (
        "output: [build.status, build.outcome]",
        "[\"success\",\"completed\"]",
    ),
    ("output: build.failed and build.stdout == \"\"", "false"),
    ("output: build.succeeded or build.stdout == \"\"", "true"),
    (
        "output: \"a\" if build.succeeded else build.stdout",
        "\"a\"",
    ),
    (
        "output: match build.succeeded\n    true: \"a\"\n    false: build.stdout",
        "\"a\"",
    ),
    (
        "output: [build.stdout for n in [1, 2] when build.failed]",
        "[]",
    ),
];

/// Evaluates every expression in a dry run of a program of its own scenario.
pub fn check(programs: &Programs) {
    let host = programs.host();
    let rows = UNKNOWN
        .iter()
        .map(|(kind, tail)| (Some(*kind), *tail, json!({"$unknown": true})))
        .chain(
            KNOWN
                .iter()
                .map(|(tail, want)| (None, *tail, serde_json::from_str(want).expect("a value"))),
        )
        .collect::<Vec<(Option<&str>, &str, Value)>>();
    let mut problems = Vec::new();
    let mut cases: Vec<Checked> = Vec::new();
    for (kind, tail, _) in &rows {
        let case = Source {
            entry: &format!("{START}{tail}\n"),
            ..Source::default()
        };
        match programs.check(&case, &host) {
            Ok(case) => {
                let plan = serde_json::to_string(&case.plan).expect("the JSON of a plan");
                if let Some(kind) = kind
                    && !plan.contains(&format!("\"kind\":\"{kind}\""))
                {
                    problems.push(format!("the plan has no {kind} for\n{tail}"));
                }
                cases.push(case);
            }
            Err(e) => problems.push(format!("{e}\n{tail}")),
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
    let program = programs.build("unknown", &host, &cases).expect("a program");
    for (index, (_, tail, want)) in rows.iter().enumerate() {
        let output = program
            .run(index, &json!({}), &["--dry-run"])
            .expect("a run");
        match value(&output) {
            Ok(got) if output.status.success() && got == *want => {}
            got => problems.push(format!(
                "expected {want}, got {got:?} with {} from\n{tail}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )),
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}
