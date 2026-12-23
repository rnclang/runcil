//! Tests of the lexer: the lexical cases of slice 1, and tables of tokens.

use rcl_syntax::{Kind, Lexed, StrPart, lex};

/// The codes that only the lexer reports.
const LEXICAL: [&str; 6] = [
    "RCL1001", "RCL1003", "RCL1004", "RCL1005", "RCL1007", "RCL1008",
];

fn first_error(lexed: &Lexed) -> Option<(String, u32, u32)> {
    lexed
        .diagnostics
        .first()
        .map(|d| (d.code.to_string(), d.position.line, d.position.column))
}

#[test]
fn lexical_errors_of_slice_1() {
    let path = rcl_spec::dir().join("conformance/syntax/slice1.yaml");
    let cases = rcl_conformance::syntax_cases(&path).expect("the cases of slice 1");
    let mut lexical = 0;
    for case in &cases {
        let lexed = lex("main.rcl", case.source.as_bytes());
        let got = first_error(&lexed);
        let want = case
            .error
            .as_ref()
            .map(|e| (e.code.clone(), e.line, e.column));
        // An error of the lexer is the first error of the case.
        if got.is_some() {
            assert_eq!(got, want, "{}", case.name);
        }
        // The lexer finds every error of the lexical codes.
        if let Some(want) = want.filter(|w| LEXICAL.contains(&w.0.as_str())) {
            assert_eq!(got, Some(want), "{}", case.name);
            lexical += 1;
        }
    }
    assert!(lexical >= 15, "only {lexical} lexical cases");
}

/// The tokens of a source as short words, with `IN`, `OUT` and `NL`.
fn kinds(source: &str) -> Vec<String> {
    let lexed = lex("main.rcl", source.as_bytes());
    assert_eq!(lexed.diagnostics, [], "{source:?}");
    lexed
        .tokens
        .iter()
        .map(|t| match &t.kind {
            Kind::Ident => format!("id:{}", lexed.text(t.span)),
            Kind::Int => format!("int:{}", lexed.text(t.span)),
            Kind::Float => format!("float:{}", lexed.text(t.span)),
            Kind::Duration => format!("dur:{}", lexed.text(t.span)),
            Kind::Str(_) => format!("str:{}", lexed.text(t.span)),
            Kind::Raw(_) => format!("raw:{}", lexed.text(t.span)),
            Kind::Newline => "NL".to_owned(),
            Kind::Indent => "IN".to_owned(),
            Kind::Dedent => "OUT".to_owned(),
            Kind::Eof => "EOF".to_owned(),
            _ => lexed.text(t.span).to_owned(),
        })
        .collect()
}

#[test]
fn pipeline_lines_belong_to_the_original_statement() {
    let source = "values:\n  a: text\n     |> trim\n\n    # step\n   |> lines\n  b: 1\n";
    assert_eq!(
        kinds(source).join(" "),
        "id:values : NL IN id:a : id:text |> id:trim |> id:lines NL id:b : int:1 NL OUT EOF"
    );
    for (source, at) in [
        ("  |> f\n", (1, 3)),
        ("values:\n  a: x\n  |> f\n", (3, 3)),
        ("message x\n|> f\n", (2, 1)),
        ("values:\n  a:\n    - b: c\n      |> f\n", (4, 7)),
    ] {
        let tokens = lex("main.rcl", source.as_bytes());
        let d = &tokens.diagnostics[0];
        assert_eq!(d.code.to_string(), "RCL1101");
        assert_eq!((d.position.line, d.position.column), at);
    }
}

#[test]
fn tokens() {
    let rows: [(&str, &str); 14] = [
        ("", "EOF"),
        ("a\n", "id:a NL EOF"),
        ("a", "id:a NL EOF"),
        (
            "a:\n    b: 1\nc\n",
            "id:a : NL IN id:b : int:1 NL OUT id:c NL EOF",
        ),
        (
            "a:\n    b:\n        c\n",
            "id:a : NL IN id:b : NL IN id:c NL OUT OUT EOF",
        ),
        // Empty lines and comment lines do not close a block.
        (
            "a:\n    b\n\n# x\n    c\n",
            "id:a : NL IN id:b NL id:c NL OUT EOF",
        ),
        // Line breaks inside brackets have no meaning.
        (
            "exec [\n    \"a\",\n  b,\n]\nc\n",
            "id:exec [ str:\"a\" , id:b , ] NL id:c NL EOF",
        ),
        ("a == b != c = d", "id:a == id:b != id:c = id:d NL EOF"),
        (
            "- * / % < <= > >= ? ?? | |>",
            "- * / % < <= > >= ? ?? | |> NL EOF",
        ),
        (
            "0 0o644 9223372036854775807 1.5 0.25",
            "int:0 int:0o644 int:9223372036854775807 float:1.5 float:0.25 NL EOF",
        ),
        (
            "1h30m 1.5s 5ms 2us 3ns 05s",
            "dur:1h30m dur:1.5s dur:5ms dur:2us dur:3ns dur:05s NL EOF",
        ),
        // A number followed by a dot and a name.
        ("1.h", "int:1 . id:h NL EOF"),
        (
            "\"a\" 'b''c' \"$$\"",
            "str:\"a\" raw:'b''c' str:\"$$\" NL EOF",
        ),
        ("a\r\nb\r\n", "id:a NL id:b NL EOF"),
    ];
    for (source, want) in rows {
        assert_eq!(kinds(source).join(" "), want, "{source:?}");
    }
}

#[test]
fn positions_of_layout_tokens() {
    // NL after the last token, before a comment; IN at the first character;
    // OUT at the first character of the line that is indented less, or at
    // the end of the file.
    let lexed = lex("main.rcl", b"a:  # c\n    b  \nd\n    ");
    let got: Vec<(String, u32)> = lexed
        .tokens
        .iter()
        .map(|t| (format!("{:?}", t.kind), t.span.start))
        .collect();
    let want: Vec<(String, u32)> = [
        ("Ident", 0),
        ("Colon", 1),
        ("Newline", 2),
        ("Indent", 12),
        ("Ident", 12),
        ("Newline", 13),
        ("Dedent", 16),
        ("Ident", 16),
        ("Newline", 17),
        ("Eof", 22),
    ]
    .into_iter()
    .map(|(k, s)| (k.to_owned(), s))
    .collect();
    assert_eq!(got, want);
}

#[test]
fn escapes_keep_the_position_of_their_source() {
    let lexed = lex("main.rcl", "a \"x\\ty\\u00e9$$$n$(b.c)\"".as_bytes());
    assert_eq!(lexed.diagnostics, []);
    let Kind::Str(lit) = &lexed.tokens[1].kind else {
        panic!("not a string: {:?}", lexed.tokens[1]);
    };
    let parts: Vec<String> = lit
        .parts
        .iter()
        .map(|p| match p {
            StrPart::Text { text, span } => format!("text {text:?} {}", span.start),
            StrPart::Escape { ch, span } => format!("escape {ch:?} {}..{}", span.start, span.end),
            StrPart::Name { span } => format!("name {}", lexed.text(*span)),
            StrPart::Expr { tokens, span } | StrPart::Fragments { tokens, span, .. } => {
                format!("expr {} with {} tokens", lexed.text(*span), tokens.len())
            }
        })
        .collect();
    assert_eq!(
        parts,
        [
            "text \"x\" 3",
            "escape '\\t' 4..6",
            "text \"y\" 6",
            "escape 'é' 7..13",
            "escape '$' 13..15",
            "name $n",
            "expr $(b.c) with 4 tokens",
        ]
    );
    assert_eq!(lit.text(), None);
    let pair = lex("main.rcl", "\"\\uD83D\\uDE00\"".as_bytes());
    let Kind::Str(lit) = &pair.tokens[0].kind else {
        panic!("not a string");
    };
    assert_eq!(lit.text().as_deref(), Some("😀"));
}

#[test]
fn comments_are_kept_beside_the_tokens() {
    let lexed = lex("main.rcl", b"## doc\nparam a: int # end\n# own\nb\n");
    let got: Vec<(&str, bool, bool, String)> = lexed
        .comments
        .iter()
        .map(|c| {
            let next = &lexed.tokens[c.token as usize];
            (
                lexed.text(c.span),
                c.doc,
                c.own_line,
                format!("{:?}", next.kind),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("## doc", true, true, "Ident".to_owned()),
            ("# end", false, false, "Newline".to_owned()),
            ("# own", false, true, "Ident".to_owned()),
        ]
    );
}

/// A code, a line and a column.
type Error = (&'static str, u32, u32);

#[test]
fn errors_and_recovery() {
    let rows: [(&str, &[Error]); 13] = [
        (
            "a 08\nb 1x\nc \"d\n",
            &[("RCL1003", 1, 3), ("RCL1003", 2, 3), ("RCL1004", 3, 3)],
        ),
        ("a \"\\q\" \"$\" 'b\n", &[("RCL1004", 1, 4)]),
        ("a\n\"$\"\n'x\n", &[("RCL1005", 2, 2), ("RCL1004", 3, 1)]),
        ("a !\n", &[("RCL1007", 1, 3)]),
        ("a\tb\n", &[("RCL1007", 1, 2)]),
        ("é\n", &[("RCL1007", 1, 1)]),
        ("a [)\n", &[("RCL1008", 1, 4), ("RCL1008", 1, 3)]),
        ("a (b\n", &[("RCL1008", 1, 3)]),
        ("a \"$(b\n", &[("RCL1004", 1, 3)]),
        ("a \"$(\"b\")\"\n", &[]),
        ("a \"$(b # c)\"\n", &[("RCL1007", 1, 8)]),
        ("a\n\u{0}b\n", &[("RCL1001", 2, 1)]),
        ("a [\n\tb]\n", &[("RCL1002", 2, 1)]),
    ];
    for (source, want) in rows {
        let lexed = lex("main.rcl", source.as_bytes());
        let got: Vec<(String, u32, u32)> = lexed
            .diagnostics
            .iter()
            .map(|d| (d.code.to_string(), d.position.line, d.position.column))
            .collect();
        let want: Vec<(String, u32, u32)> = want
            .iter()
            .map(|(c, l, k)| ((*c).to_owned(), *l, *k))
            .collect();
        assert_eq!(got, want, "{source:?}");
        assert_eq!(lexed.tokens.last().map(|t| &t.kind), Some(&Kind::Eof));
    }
}

#[test]
fn insertions_inside_each_other_have_a_limit() {
    let deep = |n: usize| format!("a {}x{}\n", "\"$(".repeat(n), ")\"".repeat(n));
    let ok = lex(
        "main.rcl",
        deep(rcl_syntax::lexer::MAX_INSERTION_DEPTH).as_bytes(),
    );
    assert_eq!(ok.diagnostics, []);
    let deeper = lex(
        "main.rcl",
        deep(rcl_syntax::lexer::MAX_INSERTION_DEPTH + 1).as_bytes(),
    );
    let got: Vec<String> = deeper
        .diagnostics
        .iter()
        .map(|d| d.code.to_string())
        .collect();
    assert_eq!(got, ["RCL1102"]);
}

#[test]
fn bytes_that_are_not_utf8() {
    let lexed = lex("main.rcl", b"a\nb \xff\xfe c\n");
    let got: Vec<(String, u32, u32)> = lexed
        .diagnostics
        .iter()
        .map(|d| (d.code.to_string(), d.position.line, d.position.column))
        .collect();
    assert_eq!(got, [("RCL1001".to_owned(), 2, 3)]);
}

#[test]
fn block_list_marks_only_a_separated_leading_dash() {
    let source = b"output:\n    - -1\n    - f(a: 2)\n    - x: 3\n      y: 4\n    -5\n";
    let lexed = lex("elements.rcl", source);
    assert_eq!(lexed.diagnostics, []);
    let kinds: Vec<_> = lexed.tokens.into_iter().map(|t| t.kind).collect();
    use Kind::*;
    assert_eq!(
        kinds,
        [
            Ident, Colon, Newline, Indent, Dash, Minus, Int, Newline, Dash, Ident, LParen, Ident,
            Colon, Int, RParen, Newline, Dash, Newline, Indent, Ident, Colon, Int, Newline, Ident,
            Colon, Int, Newline, Dedent, Minus, Int, Newline, Dedent, Eof,
        ]
    );
}

#[test]
fn a_line_break_in_braces_ends_a_field() {
    // Each row: a source, and the line and the column of each comma that
    // the source does not write.
    for (source, want) in [
        ("x {\n    a: 1\n    b: 2\n}\n", &[(2, 9), (3, 9)][..]),
        // A line without a token, an opening brace and a written comma end
        // nothing.
        ("x {\n\n    # note\n    a: 1,\n    b: 2, # end\n}\n", &[]),
        ("x {a: 1\n}\n", &[(1, 8)]),
        ("x {a: 1 # note\n, b: 2}\n", &[(1, 8)]),
        // The value goes on after an operator at the end of the line.
        ("x {\n    a: 1 +\n        2\n}\n", &[(3, 10)]),
        ("x {\n    a:\n        1\n}\n", &[(2, 7), (3, 10)]),
        (
            "x {\n    a: b if c\n        else d\n}\n",
            &[(2, 14), (3, 15)],
        ),
        // Only the innermost bracket counts.
        ("x {a: [\n    1\n]\n}\n", &[(3, 2)]),
        ("x [\n    {a: 1\n    }\n]\n", &[(2, 10)]),
        ("x (1\n    + 2)\n", &[]),
    ] {
        let lexed = lex("braces.rcl", source.as_bytes());
        assert_eq!(lexed.diagnostics, [], "{source}");
        let commas: Vec<_> = lexed
            .tokens
            .iter()
            .filter(|t| t.kind == Kind::Comma && t.span.start == t.span.end)
            .map(|t| {
                let at = lexed.source.position(t.span.start);
                (at.line, at.column)
            })
            .collect();
        assert_eq!(commas, want, "{source}");
    }
}
