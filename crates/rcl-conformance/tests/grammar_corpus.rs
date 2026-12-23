//! The grammar corpus of the pinned specification:
//! `conformance/grammar/corpus.json`, which `conformance/README.md` of the
//! specification describes. rcl-syntax must accept and reject each input as
//! the reference review does, report the first error with the same code at
//! the same position, and build no node that crosses a node of the reference
//! reading.

#[path = "../../rcl-fmt/tests/support/structure.rs"]
mod structure;

use std::{env, fs};

use rcl_diag::{Diagnostic, Span};
use rcl_syntax::Kind;
use serde_json::Value;

/// The path of the corpus in the specification.
const CORPUS: &str = "conformance/grammar/corpus.json";
/// The version of the format that this test reads.
const VERSION: u64 = 2;
/// The pin, which lists the corpus once its commit has one.
const LOCK: &str = include_str!("../../../spec.lock");
/// The inputs where rcl-syntax and the reference differ today, as
/// `root<TAB>source`, the source as a JSON string.
const FAILURES: &str = include_str!("../../../conformance/grammar-corpus-failures.txt");

/// The result of the reference review.
#[derive(Debug, Clone, PartialEq)]
enum Expected {
    /// Accepted, with the first and last token of every node of two tokens
    /// or more, as offsets in code points.
    Accept(Vec<(usize, usize)>),
    /// Rejected, with the code and the line and column of the first error.
    /// A rejection by the scanner has none.
    Reject(Option<(String, u32, u32)>),
}

/// One input of the corpus.
#[derive(Debug, Clone)]
struct Case {
    root: String,
    source: String,
    expected: Expected,
}

impl Case {
    fn id(&self) -> String {
        format!("{}\t{}", self.root, Value::from(self.source.as_str()))
    }
}

/// Reads the corpus.
fn cases(text: &str) -> Result<Vec<Case>, String> {
    let data: Value = serde_json::from_str(text).map_err(|e| format!("{CORPUS}: {e}"))?;
    let version = data["version"].as_u64();
    if version != Some(VERSION) {
        return Err(format!("{CORPUS}: version {version:?}, expected {VERSION}"));
    }
    let list = data["cases"].as_array().ok_or("the corpus has no cases")?;
    list.iter().map(case).collect()
}

fn case(value: &Value) -> Result<Case, String> {
    let text = |key: &str| {
        value[key]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("a case without {key}: {value}"))
    };
    let root = text("root")?;
    if root != "File" && root != "Expr" {
        return Err(format!("an unknown root: {value}"));
    }
    let expected = match text("result")?.as_str() {
        "accept" => {
            let shape = value["shape"]
                .as_array()
                .ok_or_else(|| format!("an accepted case without a shape: {value}"))?;
            let pair = |p: &Value| match (p[0].as_u64(), p[1].as_u64()) {
                (Some(a), Some(b)) if a < b => Ok((a as usize, b as usize)),
                _ => Err(format!("a pair that is no first and last token: {p}")),
            };
            Expected::Accept(shape.iter().map(pair).collect::<Result<_, _>>()?)
        }
        "reject" => Expected::Reject(match &value["error"] {
            Value::Null => None,
            error => {
                let code = error["code"].as_str();
                let at = error["at"].as_str().and_then(|at| at.split_once(':'));
                match (code, at.map(|(l, c)| (l.parse(), c.parse()))) {
                    (Some(code), Some((Ok(line), Ok(column)))) => {
                        Some((code.to_owned(), line, column))
                    }
                    _ => return Err(format!("an error without a code and a position: {value}")),
                }
            }
        }),
        other => return Err(format!("an unknown result {other:?}: {value}")),
    };
    Ok(Case {
        root,
        source: text("source")?,
        expected,
    })
}

/// The constraints of section 33.15 come after the grammar, and the corpus
/// does not model them, with one exception: a statement that starts with a
/// reserved word is `RCL1205` in place of an error of the grammar (section
/// 3.3). `RCL1205` counts as an error of the grammar where the corpus names
/// it. Elsewhere it is a constraint, such as a reserved word as the name of a
/// loop variable, which the corpus reads as the grammar does.
fn is_constraint(diagnostic: &Diagnostic, expected: &Expected) -> bool {
    let named = matches!(expected, Expected::Reject(Some((code, ..))) if code == "RCL1205");
    match diagnostic.code.number() {
        1205 => !named,
        number => (1201..=1204).contains(&number),
    }
}

/// What rcl-syntax gives a case: its first error, or the nodes of its tree as
/// byte spans with the byte offsets where its tokens start.
struct Actual {
    error: Option<Diagnostic>,
    scanned: bool,
    nodes: Vec<Span>,
    tokens: Vec<u32>,
}

fn actual(case: &Case) -> Actual {
    let bytes = case.source.as_bytes();
    let first = |all: &[Diagnostic]| {
        all.iter()
            .find(|d| !is_constraint(d, &case.expected))
            .cloned()
    };
    if case.root == "File" {
        let parsed = rcl_syntax::parse("main.rcl", bytes);
        return Actual {
            error: first(&parsed.diagnostics),
            scanned: rcl_syntax::lex("main.rcl", bytes).diagnostics.is_empty(),
            nodes: spans(&format!("{:?}", parsed.file)),
            tokens: starts(&parsed.tokens),
        };
    }
    // An Expr is the insertion of a template file, $(...). Its tokens are
    // those of the same text with a space for the dollar sign, without the
    // brackets of the insertion. The lexer of a template is not public, so
    // any error stands for a rejection by the scanner.
    let template = rcl_syntax::parse_template("main.rclt", bytes);
    let mut tokens =
        starts(&rcl_syntax::lex("main.rcl", format!(" {}", &case.source[1..]).as_bytes()).tokens);
    tokens.retain(|&t| t > 1);
    tokens.pop();
    Actual {
        scanned: template.diagnostics.is_empty(),
        error: first(&template.diagnostics),
        nodes: spans(&format!("{:?}", template.body)),
        tokens,
    }
}

/// The byte offsets where the tokens that cover bytes start.
fn starts(tokens: &[rcl_syntax::Token]) -> Vec<u32> {
    tokens
        .iter()
        .filter(|t| {
            // The comma that a line break stands for in braces is empty.
            t.span.start < t.span.end
                && !matches!(
                    t.kind,
                    Kind::Newline | Kind::Indent | Kind::Dedent | Kind::Eof
                )
        })
        .map(|t| t.span.start)
        .collect()
}

/// The extent of every node of a tree, read from its debug form: a struct or
/// a tuple covers the spans inside it. This needs no walker that every new
/// node would have to join, and it also gives the extent of a node, such as
/// a binary expression, that keeps no span of its own. A list is no node.
///
/// The tree holds a dotted key `a.b: v` as the block `a` that holds `b: v`,
/// its canonical form (language.md, section 39.4), and marks that block
/// `dotted`. Such a block and its entries are no nodes of the source, whose
/// reading has the key `a.b` there; the nodes in their values count.
fn spans(debug: &str) -> Vec<Span> {
    /// An open struct, tuple or list of the debug form.
    struct Open {
        kind: u8,
        extent: Option<Span>,
        node: bool,
        dotted: bool,
    }
    let mut found = vec![];
    let mut open: Vec<Open> = vec![];
    let join = |a: Option<Span>, b: Span| Some(a.map_or(b, |a| a.to(b)));
    let bytes = debug.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(rest) = debug[i..].strip_prefix("Span { start: ") {
            let (start, rest) = rest.split_once(", end: ").expect("a span");
            let (end, _) = rest.split_once(" }").expect("a span");
            let span = Span::new(
                start.parse().expect("an offset"),
                end.parse().expect("an offset"),
            );
            if let Some(top) = open.last_mut() {
                top.extent = join(top.extent, span);
            }
            i += debug[i..].find(" }").expect("a span") + 2;
            continue;
        }
        if debug[i..].starts_with("dotted: true") {
            // The struct Fields, and the tuple of the variant around it.
            let n = open.len();
            open[n - 1].node = false;
            open[n - 1].dotted = true;
            if n > 1 && open[n - 2].kind == b'(' {
                open[n - 2].node = false;
            }
        }
        match bytes[i] {
            b'"' => {
                i += 1;
                while bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'\'' => {
                i += if bytes[i + 1] == b'\\' { 2 } else { 1 };
                while bytes[i + 1] != b'\'' {
                    i += 1;
                }
                i += 1;
            }
            b'{' | b'(' | b'[' => {
                // An entry of the list of a dotted block is no node.
                let n = open.len();
                let entry = n > 1 && open[n - 1].kind == b'[' && open[n - 2].dotted;
                open.push(Open {
                    kind: bytes[i],
                    extent: None,
                    node: bytes[i] != b'[' && !entry,
                    dotted: false,
                });
            }
            b'}' | b')' | b']' => {
                let closed = open.pop().expect("balanced debug output");
                if let Some(extent) = closed.extent {
                    if closed.node {
                        found.push(extent);
                    }
                    if let Some(top) = open.last_mut() {
                        top.extent = join(top.extent, extent);
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    found
}

/// Compares a case; `None` when rcl-syntax gives what the reference gives.
fn compare(case: &Case, actual: &Actual) -> Option<String> {
    let got = actual
        .error
        .as_ref()
        .map(|d| format!("{} at {}:{}", d.code, d.position.line, d.position.column));
    match &case.expected {
        Expected::Reject(None) => actual.scanned.then(|| {
            format!(
                "expected a rejection by the scanner, got {}",
                got.map_or_else(
                    || "acceptance".into(),
                    |got| format!("{got} after the lexer")
                )
            )
        }),
        Expected::Reject(Some((code, line, column))) => {
            let want = format!("{code} at {line}:{column}");
            (got.as_ref() != Some(&want)).then(|| {
                format!(
                    "expected {want}, got {}",
                    got.unwrap_or_else(|| "acceptance".into())
                )
            })
        }
        Expected::Accept(shape) => {
            if let Some(got) = got {
                return Some(format!("expected acceptance, got {got}"));
            }
            crossing(&case.source, shape, actual).or_else(|| formatting(case))
        }
    }
}

/// An accepted file formats to a text that formats to itself and has the
/// same tree, spans aside. A file that breaks a constraint is not formatted.
fn formatting(case: &Case) -> Option<String> {
    if case.root != "File"
        || !rcl_syntax::parse("main.rcl", case.source.as_bytes())
            .diagnostics
            .is_empty()
    {
        return None;
    }
    let format = |source: &str| rcl_fmt::format("main.rcl", source.as_bytes());
    let once = match format(&case.source) {
        Ok(once) => once,
        Err(errors) => return Some(format!("the formatter fails with {}", errors[0].code)),
    };
    if format(&once).as_ref() != Ok(&once) {
        return Some(format!("formatting {once:?} again changes it"));
    }
    // The normalizer of the formatter tests: it drops the spans and the
    // layout, and keeps the spelling of numbers.
    let tree =
        |source: &str| structure::structure(rcl_syntax::parse("main.rcl", source.as_bytes()));
    (tree(&case.source) != tree(&once)).then(|| format!("formatting gives another tree: {once:?}"))
}

/// The first node of rcl-syntax that crosses a pair of the reference: one
/// starts inside the other and ends after it.
fn crossing(source: &str, shape: &[(usize, usize)], actual: &Actual) -> Option<String> {
    let point = |byte: u32| source[..byte as usize].chars().count();
    for span in &actual.nodes {
        let inside: Vec<u32> = actual
            .tokens
            .iter()
            .copied()
            .filter(|&t| span.start <= t && t < span.end)
            .collect();
        let (Some(&first), Some(&last)) = (inside.first(), inside.last()) else {
            continue;
        };
        let (a, b) = (point(first), point(last));
        for &(c, d) in shape {
            if (a < c && c <= b && b < d) || (c < a && a <= d && d < b) {
                let text =
                    |x: usize, y: usize| source.chars().skip(x).take(y - x + 1).collect::<String>();
                return Some(format!(
                    "the node {:?} at {a}..{b} crosses the reference node {:?} at {c}..{d}",
                    text(a, b),
                    text(c, d)
                ));
            }
        }
    }
    None
}

/// The known failures, each once.
fn failures(text: &str) -> Vec<String> {
    let lines: Vec<String> = text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect();
    for line in &lines {
        let (root, source) = line
            .split_once('\t')
            .expect("a root and a source separated by a tab");
        assert!(
            (root == "File" || root == "Expr") && serde_json::from_str::<String>(source).is_ok(),
            "invalid known failure {line:?}"
        );
    }
    let mut sorted = lines.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), lines.len(), "a known failure is listed twice");
    lines
}

/// Compares every case. A difference that is not a known failure, a known
/// failure that passes, and a known failure that is no case are problems.
fn problems(cases: &[Case], known: &[String]) -> Vec<String> {
    let mut pending: Vec<&String> = known.iter().collect();
    let mut found = vec![];
    for case in cases {
        let id = case.id();
        let listed = pending
            .iter()
            .position(|k| **k == id)
            .map(|i| pending.remove(i))
            .is_some();
        match (compare(case, &actual(case)), listed) {
            (Some(reason), false) => found.push(format!("{id}\t{reason}")),
            (None, true) => found.push(format!("{id}\texpected a known failure, got a pass")),
            _ => {}
        }
    }
    found.extend(
        pending
            .into_iter()
            .map(|k| format!("{k}\texpected a known failure, found no case")),
    );
    found
}

#[test]
fn grammar_corpus_of_the_specification() {
    let path = rcl_spec::dir().join(CORPUS);
    let Ok(text) = fs::read_to_string(&path) else {
        assert!(
            !LOCK.contains(&format!(" {CORPUS}\n")),
            "spec.lock lists {CORPUS}, but {} is missing",
            path.display()
        );
        failures(FAILURES);
        println!("the pinned specification has no {CORPUS}: nothing to compare");
        return;
    };
    let cases = cases(&text).unwrap_or_else(|e| panic!("{e}"));
    assert!(!cases.is_empty(), "the corpus has no cases");
    let found = problems(&cases, &failures(FAILURES));
    let pin = env::var("RUNCIL_SPEC_DIR").map_or_else(
        |_| {
            let commit = LOCK
                .lines()
                .find_map(|l| l.strip_prefix("commit "))
                .unwrap_or("?");
            format!("rnclang/rnclang@{commit} of spec.lock")
        },
        |dir| format!("RUNCIL_SPEC_DIR {dir}"),
    );
    println!(
        "grammar corpus: {} cases, {} problems",
        cases.len(),
        found.len()
    );
    assert!(
        found.is_empty(),
        "{} unexpected results against {pin}:\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
fn a_disagreement_with_the_corpus_fails() {
    let corpus = r#"{"version": 2, "cases": [
{"root": "Expr", "source": "$(a + b * c)\n", "result": "accept", "shape": [[6, 10]]},
{"root": "File", "source": "exec \"a\"\n", "result": "accept", "shape": []},
{"root": "File", "source": "exec \"a\" ~\n", "result": "reject"},
{"root": "File", "source": "params:\n", "result": "reject", "error": {"code": "RCL1002", "at": "1:8"}}
]}"#;
    let mut cases = cases(corpus).unwrap();
    assert_eq!(problems(&cases, &[]), Vec::<String>::new());

    // Each injected difference is found: a node that groups a + b, an error
    // where the reference accepts, an acceptance of a rejected input, and
    // another position.
    cases[0].expected = Expected::Accept(vec![(2, 6)]);
    cases[1].expected = Expected::Reject(None);
    cases[2].expected = Expected::Accept(vec![]);
    cases[3].expected = Expected::Reject(Some(("RCL1002".into(), 1, 7)));
    let found = problems(&cases, &[]);
    assert_eq!(found.len(), 4, "{found:#?}");
    assert!(
        found[0].contains("crosses the reference node \"a + b\""),
        "{}",
        found[0]
    );
    assert!(found[1].ends_with("expected a rejection by the scanner, got acceptance"));
    assert!(
        found[2].contains("expected acceptance, got RCL"),
        "{}",
        found[2]
    );
    assert!(
        found[3].contains("expected RCL1002 at 1:7, got RCL1002 at 1:8"),
        "{}",
        found[3]
    );

    // An error of the parser is no rejection by the scanner.
    let mut parsed = cases[3].clone();
    parsed.expected = Expected::Reject(None);
    let found = problems(&[parsed], &[]);
    assert!(
        found[0]
            .ends_with("expected a rejection by the scanner, got RCL1002 at 1:8 after the lexer"),
        "{found:?}"
    );

    // A listed difference passes, and a listed case that agrees or is gone
    // is a problem.
    let known = vec![cases[1].id(), "File\t\"gone\\n\"".to_owned()];
    let found = problems(&cases[1..2], &known);
    assert_eq!(
        found,
        vec!["File\t\"gone\\n\"\texpected a known failure, found no case".to_owned()]
    );
    cases[1].expected = Expected::Accept(vec![]);
    assert_eq!(problems(&cases[1..2], &known[..1]).len(), 1);
}

#[test]
fn rcl1205_is_an_error_of_the_grammar_where_the_corpus_names_it() {
    // A statement that starts with a reserved word is RCL1205 in the corpus.
    // A reserved word as the name of a loop variable is a constraint: the
    // corpus has the next error of the grammar.
    let corpus = r#"{"version": 2, "cases": [
{"root": "File", "source": "use\n", "result": "reject", "error": {"code": "RCL1205", "at": "1:1"}},
{"root": "File", "source": "x each : in x\n", "result": "reject", "error": {"code": "RCL1101", "at": "1:13"}}
]}"#;
    let mut cases = cases(corpus).unwrap();
    assert_eq!(problems(&cases, &[]), Vec::<String>::new());

    // Where the corpus names RCL1205, its position is compared.
    cases[0].expected = Expected::Reject(Some(("RCL1205".into(), 1, 2)));
    let found = problems(&cases, &[]);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(
        found[0].ends_with("expected RCL1205 at 1:2, got RCL1205 at 1:1"),
        "{}",
        found[0]
    );
}

#[test]
fn the_blocks_of_a_dotted_key_are_no_nodes() {
    // The reference reads the key policy.x as one node; the tree holds the
    // block policy with the entry x : a + b * c. The nodes of the value
    // still count: a reading of a + b as a node crosses b * c.
    let corpus = r#"{"version": 2, "cases": [
{"root": "File", "source": "x policy . x : a + b * c\n", "result": "accept", "shape": [[2, 11], [2, 23], [15, 23], [19, 23]]},
{"root": "File", "source": "x :\n    a . b . c : 1\n    a . d : 2\n", "result": "accept", "shape": [[2, 34], [8, 16], [8, 20], [26, 30], [26, 34]]}
]}"#;
    let mut cases = cases(corpus).unwrap();
    assert_eq!(problems(&cases, &[]), Vec::<String>::new());
    cases[0].expected = Expected::Accept(vec![(2, 11), (15, 19)]);
    let found = problems(&cases[..1], &[]);
    assert!(
        found.len() == 1 && found[0].contains("crosses the reference node \"a + b\""),
        "{found:?}"
    );
}

#[test]
fn a_corpus_of_another_version_or_with_broken_data_is_refused() {
    for (text, want) in [
        (r#"{"version": 1, "cases": []}"#, "version"),
        (
            r#"{"version": 2, "cases": [{"root": "Item", "source": "x", "result": "accept", "shape": []}]}"#,
            "root",
        ),
        (
            r#"{"version": 2, "cases": [{"root": "File", "source": "x", "result": "accept"}]}"#,
            "shape",
        ),
        (
            r#"{"version": 2, "cases": [{"root": "File", "source": "x", "result": "reject", "error": {"code": "RCL1101"}}]}"#,
            "position",
        ),
        (
            r#"{"version": 2, "cases": [{"root": "File", "source": "x", "result": "accept", "shape": [[3, 1]]}]}"#,
            "pair",
        ),
    ] {
        let error = cases(text)
            .err()
            .unwrap_or_else(|| panic!("accepted {text}"));
        assert!(error.contains(want), "{text}: {error}");
    }
}
