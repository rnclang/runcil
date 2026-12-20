//! Block strings and external templates share the insertion grammar.

use rcl_syntax::ast::{Expr, Piece, Str};
use rcl_syntax::{Kind, lex, parse, parse_template};

fn output(src: &str) -> Str {
    let source = format!("output: {src}");
    let parsed = parse("main.rcl", source.as_bytes());
    assert_eq!(parsed.diagnostics, [], "{source:?}");
    let Expr::Str(literal) = parsed.file.output.unwrap().value else {
        panic!("expected a block literal in {src:?}");
    };
    *literal
}

#[test]
fn margin_and_chomping() {
    for (src, text) in [
        ("|\n", ""),
        ("|+\n", ""),
        ("|+\n \n\n", "\n\n"),
        ("|-\n \n\n", ""),
        ("|\n     \n \n", " \n"),
        ("|\n\n    a\n\n", "\na\n"),
        ("|-\n\n    a\n\n", "\na"),
        ("|+\n\n    a\n\n", "\na\n\n"),
        ("|+\n    a", "a\n"),
        (
            "| # more\r\n    # x  \r\n    \t $a\\n  \t",
            "# x  \n\t $a\\n  \t\n",
        ),
        ("f|-\n    # $$a\\n\n", "# $a\\n"),
        (">-\n    a\n    b\n\n    c\n\n\n    d", "a b\nc\n\nd"),
        (
            ">\n    a\n     b\n    c\n    \td\n    e",
            "a\n b\nc\n\td\ne\n",
        ),
        ("f>+\n\n    a\n    b\n    \n\n", "\na b\n\n\n"),
    ] {
        let s = output(src);
        assert!(s.block.is_some());
        assert_eq!(s.literal().as_deref(), Some(text), "{src:?}");
    }
}

#[test]
fn a_dash_and_a_key_have_their_own_margins() {
    let l = lex("a.rcl", b"- a: |\n      x\n- |\n    y\n");
    assert_eq!(l.diagnostics, []);
    let bodies: Vec<_> = l
        .tokens
        .iter()
        .filter_map(|token| match &token.kind {
            Kind::Block(b) => b.literal.text(),
            _ => None,
        })
        .collect();
    assert_eq!(bodies, ["x\n", "y\n"]);
}

#[test]
fn fragments_own_their_line_break_and_never_fold() {
    let text = output("f>-\n    a\n    $[parts[1]]  \n    b\n      $[(more)]");
    let [
        Piece::Text { .. },
        Piece::Escape { ch: '\n', .. },
        Piece::Fragments {
            indent: first,
            line_feed: true,
            expr: Expr::Index { .. },
            ..
        },
        Piece::Text { .. },
        Piece::Escape { ch: '\n', .. },
        Piece::Fragments {
            indent: second,
            line_feed: false,
            expr: Expr::Paren { .. },
            ..
        },
    ] = text.pieces.as_slice()
    else {
        panic!("{text:?}");
    };
    assert!(first.is_empty());
    assert_eq!(second, "  ");
    assert!(text.has_insertion());
    assert_eq!(text.literal(), None);
}

#[test]
fn a_marker_needs_a_whole_value() {
    for source in [
        "a: b: |\n    x",
        "a:\n    when: f>\n        x",
        "param a: string = |-\n    x",
        "values: a: |\n    x",
        "a:\n    b: c: |\n        x",
        "output: 1 + f|\n    x",
    ] {
        let parsed = parse("a.rcl", source.as_bytes());
        let diagnostic = &parsed.diagnostics[0];
        let offset = source.find(['|', 'f']).unwrap() as u32;
        assert_eq!(diagnostic.code.to_string(), "RCL1101", "{source:?}");
        assert_eq!(diagnostic.position.offset, offset, "{source:?}");
    }
    let lexed = lex("a.rcl", b"output: (a >\n b)\n");
    assert!(lexed.tokens.iter().any(|t| t.kind == Kind::Gt));
    assert_eq!(output("string = |-\n    x").literal().as_deref(), Some("x"));
}

#[test]
fn files_keep_their_final_line_break_and_original_offsets() {
    for (source, text) in [
        ("", ""),
        ("  a\r\n\r\n", "  a\n\n"),
        ("  a\n\n  $$x\\n", "  a\n\n  $x\\n"),
        ("\t\r\n# $$(x)", "\t\n# $(x)"),
    ] {
        let t = parse_template("body.rclt", source.as_bytes());
        assert_eq!(t.diagnostics, []);
        assert_eq!(t.body.unwrap().literal().as_deref(), Some(text));
    }
    let t = parse_template("body.rclt", b"$(\"$x\")\r\n  $[items]");
    let s = t.body.unwrap();
    let [
        Piece::Insert { .. },
        Piece::Escape { ch: '\n', .. },
        Piece::Fragments {
            indent,
            line_feed: false,
            span,
            ..
        },
    ] = s.pieces.as_slice()
    else {
        panic!("{s:?}");
    };
    assert_eq!(indent, "  ");
    let p = t.source.position(span.start);
    assert_eq!((p.line, p.column), (2, 3));
}

#[test]
fn errors_in_template_files_point_inside_the_file() {
    for (src, code, line, col) in [
        (&b"\xef\xbb\xbftext"[..], "RCL1007", 1, 1),
        (b"x\r", "RCL1001", 1, 2),
        (b"x\0", "RCL1001", 1, 2),
        (b"x\r\n\xff", "RCL1001", 2, 1),
        (b"one\n $[x\n", "RCL1005", 2, 2),
        (b"\t$[x]", "RCL1005", 1, 2),
        (b"  $[x]  # y", "RCL1005", 1, 9),
        (b"x$(f('x')\n", "RCL1005", 1, 2),
        (b"  $[a b]", "RCL1101", 1, 7),
    ] {
        let t = parse_template("body.rclt", src);
        assert!(t.body.is_none(), "{src:?}");
        let d = &t.diagnostics[0];
        assert_eq!(d.code.to_string(), code, "{src:?}");
        assert_eq!((d.position.line, d.position.column), (line, col), "{src:?}");
    }
}
