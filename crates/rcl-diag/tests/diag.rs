//! Tests of codes, positions, sorting and rendering.

use rcl_diag::{Code, Diagnostic, Source, sort};

#[test]
fn the_table_is_the_list_of_diagnostics_yaml() {
    let path = rcl_spec::dir().join("spec/diagnostics.yaml");
    let text = std::fs::read_to_string(&path).expect("diagnostics.yaml");
    // Every code is a key at the start of a line: `RCL1001:`.
    let listed: Vec<String> = text
        .lines()
        .filter(|l| l.starts_with("RCL") && l.ends_with(':'))
        .map(|l| l.trim_end_matches(':').to_owned())
        .collect();
    let table: Vec<String> = Code::ALL.iter().map(Code::to_string).collect();
    assert_eq!(table, listed);
}

#[test]
fn codes_parse_and_print() {
    let rows: [(&str, Option<(u16, &str)>); 8] = [
        ("RCL1001", Some((1001, "InvalidText"))),
        ("RCL1101", Some((1101, "UnexpectedToken"))),
        ("RCL5506", Some((5506, "DigestMismatch"))),
        // Not in diagnostics.yaml.
        ("RCL9999", None),
        ("RCL2207", None),
        ("RCL101", None),
        ("rcl1001", None),
        ("RCL+101", None),
    ];
    for (text, want) in rows {
        let got = text.parse::<Code>().ok();
        assert_eq!(got.map(|c| (c.number(), c.name())), want, "{text}");
        if let Some(code) = got {
            assert_eq!(code.to_string(), text);
            assert_eq!(Code::from_number(code.number()), Some(code));
        }
    }
    assert_eq!(Code::from_number(9999), None);
    assert_eq!(Code::InvalidText.title(), "The source is not valid text");
}

#[test]
fn positions_count_code_points() {
    let text = "ab\nä€x\r\n\tz\n\n𝄞y";
    let source = Source::new("dir/main.rcl", text);
    let rows: [(u32, (u32, u32)); 11] = [
        (0, (1, 1)),
        (1, (1, 2)),
        // The line feed ends line 1.
        (2, (1, 3)),
        (3, (2, 1)),
        // "ä" has two bytes, "€" three.
        (5, (2, 2)),
        (8, (2, 3)),
        // The carriage return before the line feed.
        (9, (2, 4)),
        // A tab is one column.
        (12, (3, 2)),
        (14, (4, 1)),
        // "𝄞" has four bytes.
        (19, (5, 2)),
        // An offset past the end is the end.
        (99, (5, 3)),
    ];
    for (offset, (line, column)) in rows {
        let p = source.position(offset);
        assert_eq!((p.line, p.column), (line, column), "offset {offset}");
        assert_eq!(&*p.file, "dir/main.rcl");
    }
    assert_eq!(source.position(5).to_string(), "dir/main.rcl:2:2");
    assert_eq!(source.line(2), "ä€x");
    assert_eq!(source.line(4), "");
    assert_eq!(source.line(5), "𝄞y");
    assert_eq!(source.line(6), "");
}

#[test]
fn diagnostics_sort_by_file_position_and_code() {
    let a = Source::new("a.rcl", "one\ntwo\n");
    let b = Source::new("b.rcl", "one\n");
    let mut list = vec![
        Diagnostic::new(Code::UnexpectedToken, b.position(0), "4"),
        Diagnostic::new(Code::UnexpectedToken, a.position(4), "3"),
        Diagnostic::new(Code::InvalidString, a.position(4), "2"),
        Diagnostic::new(Code::UnexpectedToken, a.position(1), "1"),
    ];
    sort(&mut list);
    let order: Vec<&str> = list.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(order, ["1", "2", "3", "4"]);
}

/// The diagnostic of the golden files: a string that is not closed, with a
/// second position in the same file and a tab before the column.
fn golden_case() -> (Diagnostic, Vec<Source>) {
    let text = "values:\n\tgreeting = \"hello\nmessage greeting\n";
    let source = Source::new("examples/hello.rcl", text);
    let diagnostic = Diagnostic::new(
        Code::InvalidString,
        source.position(20),
        "the string is not closed",
    )
    .with_second(source.position(0), "in this block");
    (diagnostic, vec![source])
}

#[test]
fn rendering_matches_the_golden_files() {
    let (diagnostic, sources) = golden_case();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    for (file, color) in [("render.txt", false), ("render-color.txt", true)] {
        let got = diagnostic.render(&sources, color);
        let path = dir.join(file);
        let want = std::fs::read_to_string(&path).expect("golden file");
        assert_eq!(got, want, "{}; the output was:\n{got}", path.display());
    }
}

#[test]
fn a_position_in_another_file_has_no_excerpt() {
    let (diagnostic, _) = golden_case();
    let got = diagnostic.render(&[], false);
    assert_eq!(
        got,
        "examples/hello.rcl:2:13: error RCL1004: the string is not closed\n\
         examples/hello.rcl:1:1: note: in this block\n"
    );
    assert_eq!(
        diagnostic.to_string(),
        "examples/hello.rcl:2:13: error RCL1004: the string is not closed"
    );
}

#[test]
fn conversion_errors_do_not_echo_the_input() {
    let source = Source::new("source.rcl", "output: parse[int](\"sensitive\")");
    let diag = Diagnostic::new(
        Code::ConversionFailed,
        source.position(8),
        "invalid integer",
    )
    .with_second(source.position(19), "in this argument");
    for color in [false, true] {
        let text = diag.render(std::slice::from_ref(&source), color);
        assert!(text.contains("source.rcl:1:9"));
        assert!(text.contains("RCL4006"));
        assert!(!text.contains("sensitive"));
    }
}

#[test]
fn a_mark_stands_under_its_column_after_characters_that_are_not_shown() {
    // Each row: the text before the place, and how it is shown.
    for (before, shown) in [
        ("\tab ", "\tab "),
        ("a\x1b[2Jb\x07 ", "a\\u{1b}[2Jb\\u{7} "),
        ("a\rb ", "a\\rb "),
        ("a\u{9b}2J ", "a\\u{9b}2J "),
        ("a\u{202e}b\u{2066} ", "a\\u{202e}b\\u{2066} "),
    ] {
        let source = Source::new("a\x1b\n.rcl", format!("{before}x\n"));
        let at = source.position(before.len() as u32);
        let text = Diagnostic::new(Code::UnexpectedToken, at, "an \x1b\n")
            .render(std::slice::from_ref(&source), false);
        let column = before.chars().count() + 1;
        let pad: String = shown
            .chars()
            .map(|c| if c == '\t' { '\t' } else { ' ' })
            .collect();
        assert_eq!(
            text,
            format!(
                "a\\u{{1b}}\\n.rcl:1:{column}: error RCL1101: an \\u{{1b}}\\n\n1 | {shown}x\n  | {pad}^\n"
            )
        );
    }
}
