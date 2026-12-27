//! Tests of the parser: the syntax cases of slice 1, the tree, short forms,
//! recovery and limits.

use rcl_diag::Span;
use rcl_syntax::ast::{ArgValue, Body, Expr, Item, Key, Piece, Property};
use rcl_syntax::parser::MAX_DEPTH;
use rcl_syntax::{Parsed, parse};

fn errors(parsed: &Parsed) -> Vec<(String, u32, u32)> {
    parsed
        .diagnostics
        .iter()
        .map(|d| (d.code.to_string(), d.position.line, d.position.column))
        .collect()
}

fn text(parsed: &Parsed, span: Span) -> &str {
    &parsed.source.text()[span.start as usize..span.end as usize]
}

#[test]
fn syntax_cases_of_slice_1() {
    let path = rcl_spec::dir().join("conformance/syntax/slice1.yaml");
    let cases = rcl_conformance::syntax_cases(&path).expect("the cases of slice 1");
    assert!(cases.len() >= 100, "only {} cases", cases.len());
    let mut failed = Vec::new();
    for case in &cases {
        let parsed = parse("main.rcl", case.source.as_bytes());
        let got = errors(&parsed).into_iter().next();
        let want = case
            .error
            .as_ref()
            .map(|e| (e.code.clone(), e.line, e.column));
        if got != want {
            failed.push(format!("{}: got {got:?}, want {want:?}", case.name));
        }
    }
    assert!(
        failed.is_empty(),
        "{} cases fail:\n{}",
        failed.len(),
        failed.join("\n")
    );
}

const SCENARIO: &str = r#"param host: string = "localhost"
values:
    port: 8080
# The title of the next step stands before it.
@[title]: "Reading $host"
fs.read "/etc/hosts" as hosts, when: port != 0, mode: "text"
http.get url as page:
    headers:
        Accept: "text/html"
        "X-Port": "$port"
    output: string = result.body
output: [hosts, page.body + "!"]
"#;

#[test]
fn tree_of_a_scenario() {
    let parsed = parse("main.rcl", SCENARIO.as_bytes());
    assert_eq!(parsed.diagnostics, []);
    let file = &parsed.file;

    let params: Vec<_> = file.params().collect();
    let [param] = params.as_slice() else {
        panic!("{params:?}")
    };
    assert_eq!(param.name.name, "host");
    assert_eq!(param.ty.as_ref().unwrap().name, "string");
    assert_eq!(
        text(&parsed, param.span),
        r#"param host: string = "localhost""#
    );

    let [Item::Values(values), Item::Invoke(read), Item::Invoke(get)] = &file.items[..] else {
        panic!("{:?}", file.items)
    };
    assert!(!values.line);
    assert_eq!(values.bindings[0].name.name, "port");
    assert_eq!(text(&parsed, values.span), "values:\n    port: 8080");

    // The title before the step is a prefix property; the block has none.
    let [prefix] = &read.prefixes[..] else {
        panic!("{:?}", read.prefixes)
    };
    let Property::Title {
        value: Expr::Str(title),
        ..
    } = &prefix.property
    else {
        panic!("{:?}", prefix.property)
    };
    assert_eq!(text(&parsed, title.span), r#""Reading $host""#);
    assert!(matches!(&title.pieces[1], Piece::Name(id) if id.name == "host"));
    assert!(read.line);
    assert_eq!(
        read.head
            .iter()
            .map(|id| id.name.as_str())
            .collect::<Vec<_>>(),
        ["fs", "read"]
    );
    assert_eq!(
        read.alias.as_ref().map(|id| id.name.as_str()),
        Some("hosts")
    );
    assert!(matches!(read.props[0], Property::When { .. }));
    assert!(matches!(&read.props[1], Property::Arg { name, .. } if name.name == "mode"));
    assert_eq!(
        text(&parsed, read.span),
        r#"fs.read "/etc/hosts" as hosts, when: port != 0, mode: "text""#
    );

    assert!(!get.line);
    assert!(get.prefixes.is_empty());
    assert!(text(&parsed, get.span).ends_with("output: string = result.body"));
    let Property::Arg {
        value: ArgValue::Fields(headers),
        ..
    } = &get.props[0]
    else {
        panic!("{:?}", get.props[0])
    };
    assert!(!headers.line);
    assert!(matches!(&headers.fields[0].key, Key::Name(id) if id.name == "Accept"));
    assert!(matches!(&headers.fields[1].key, Key::Str(_)));
    let Property::Output(output) = &get.props[1] else {
        panic!("{:?}", get.props[1])
    };
    assert_eq!(output.ty.as_ref().map(|t| t.name.as_str()), Some("string"));
    assert_eq!(text(&parsed, output.value.span()), "result.body");

    let output = file.output.as_ref().expect("an output");
    assert_eq!(
        text(&parsed, output.span),
        r#"output: [hosts, page.body + "!"]"#
    );
    let Expr::List { items, .. } = &output.value else {
        panic!("{:?}", output.value)
    };
    assert_eq!(text(&parsed, items[1].span()), r#"page.body + "!""#);
}

#[test]
fn required_and_configured_sessions_keep_their_types_and_settings() {
    use rcl_syntax::ast::Decl;

    let source = "session remote: net.host\nsessions:\n    here: local\n    admin: sudo via: remote\n    db: ssh:\n        host: \"db\"\n        port: 22\n";
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let [Decl::Session(required), Decl::Sessions(head, entries)] = &p.file.declarations[..] else {
        panic!("session declarations")
    };
    assert_eq!(text(&p, required.header), "session remote: net.host");
    assert_eq!(required.ty.to_string(), "net.host");
    assert!(required.settings.is_none());
    assert_eq!(text(&p, *head), "sessions:");
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].name.name, "here");
    assert!(entries[0].settings.is_none());
    assert_eq!(text(&p, entries[1].header), "admin: sudo");
    let one = entries[1].settings.as_ref().unwrap();
    assert!(one.line);
    assert_eq!(one.fields.len(), 1);
    let two = entries[2].settings.as_ref().unwrap();
    assert!(!two.line);
    assert_eq!(two.fields.len(), 2);
}

#[test]
fn session_errors_point_at_the_missing_type_or_unexpected_settings() {
    for (source, at) in [
        ("sessions:\n    here:\n", (2, 10)),
        ("session remote:\n", (1, 16)),
        ("primary session target: host\n", (1, 9)),
        ("session target: host: via: here\n", (1, 21)),
        // A block of settings needs the colon, and settings on the line of
        // the type have none.
        ("sessions:\n    web: ssh: host: \"a\"\n", (2, 15)),
        ("session web: ssh:\n    host: \"a\"\n", (1, 17)),
    ] {
        let p = parse("main.rcl", source.as_bytes());
        assert_eq!(errors(&p)[0], ("RCL1101".into(), at.0, at.1), "{source}");
    }
}

#[test]
fn keys_are_names_or_strings() {
    // Each row: a source, and the text of each key of `env` with its kind.
    let rows: [(&str, &[(&str, &str)]); 4] = [
        (
            "exec \"a\":\n    env:\n        A: \"1\"\n        \"B$c\": \"2\"\n        \"$(d.e)f\": \"3\"\n",
            &[
                ("A", "name"),
                ("\"B$c\"", "string"),
                ("\"$(d.e)f\"", "string"),
            ],
        ),
        (
            "exec \"a\":\n    env: \"$g\": \"4\", 'h': \"5\", \"$(i)\": \"6\"\n",
            &[
                ("\"$g\"", "string"),
                ("'h'", "string"),
                ("\"$(i)\"", "string"),
            ],
        ),
        (
            "exec \"a\":\n    env: \"$(j)\": \"7\"\n",
            &[("\"$(j)\"", "string")],
        ),
        ("exec \"a\":\n    env: (k)\n", &[]),
    ];
    for (source, keys) in rows {
        let parsed = parse("main.rcl", source.as_bytes());
        assert_eq!(parsed.diagnostics, [], "{source:?}");
        let [Item::Invoke(invoke)] = &parsed.file.items[..] else {
            panic!("{source:?}")
        };
        let Property::Arg { value, .. } = &invoke.props[0] else {
            panic!("{source:?}")
        };
        let got: Vec<(&str, &str)> = match value {
            ArgValue::Fields(fields) => fields
                .fields
                .iter()
                .map(|f| {
                    let kind = match &f.key {
                        Key::Name(_) => "name",
                        Key::Str(_) => "string",
                    };
                    (text(&parsed, f.key.span()), kind)
                })
                .collect(),
            ArgValue::Expr(expr) => {
                assert_eq!(text(&parsed, expr.span()), "(k)");
                Vec::new()
            }
        };
        assert_eq!(got, keys, "{source:?}");
    }
}

#[test]
fn groups_keep_parts_in_source_order_and_allow_batch_limits() {
    use rcl_syntax::ast::GroupPart;
    let source = r#"group "Deploy $env" as deployment:
    concurrency: 2
    policy.timeout: 1m
    policy.allowFail: false
    values: name: "test"
    handler reload:
        message name
    steps:
        group "Check":
            steps:
                message name
    always:
        message "done"
    outputs.id: 1
"#;
    let parsed = parse("steps.rcl", source.as_bytes());
    assert_eq!(parsed.diagnostics, []);
    let [Item::Group(group)] = &parsed.file.items[..] else {
        panic!()
    };
    assert_eq!(group.alias.as_ref().unwrap().name, "deployment");
    assert!(matches!(&group.title, Some(Expr::Str(title)) if title.has_insertion()));
    let [
        GroupPart::Property(limit),
        GroupPart::Property(policy),
        GroupPart::Values(_),
        GroupPart::Handler(_),
        GroupPart::Steps(body),
        GroupPart::Property(hook),
        GroupPart::Property(outputs),
    ] = &group.parts[..]
    else {
        panic!()
    };
    assert!(matches!(limit.as_ref(), Property::Limit { .. }));
    assert!(matches!(policy.as_ref(), Property::Fields { fields, .. } if fields.fields.len() == 2));
    assert!(matches!(body.items.as_slice(), [Item::Group(_)]));
    assert!(matches!(hook.as_ref(), Property::Hook { .. }));
    assert!(matches!(outputs.as_ref(), Property::Fields { name, .. } if name.name == "outputs"));
}

#[test]
fn invalid_group_parts_report_the_keyword_or_the_group_name() {
    for (parts, error) in [
        ("    when: true\n", ("RCL1202", 1, 7)),
        (
            "    steps:\n        a\n    steps:\n        b\n",
            ("RCL1201", 4, 5),
        ),
        (
            "    when: true\n    when: false\n    steps:\n        a\n",
            ("RCL1201", 3, 5),
        ),
        (
            "    on: a\n    steps:\n        b\n    on: a\n",
            ("RCL1201", 5, 5),
        ),
        ("    on a\n    steps:\n        b\n", ("RCL1101", 2, 8)),
        ("    sessions:\n    steps:\n        b\n", ("RCL1002", 2, 14)),
        ("    notify: a\n    steps:\n        b\n", ("RCL1101", 2, 5)),
        (
            "    steps:\n        a\n    output: 1\n    outputs.n: 2\n",
            ("RCL1203", 5, 5),
        ),
    ] {
        let p = parse("group.rcl", format!("group \"g\":\n{parts}").as_bytes());
        assert_eq!(
            errors(&p)[0],
            (error.0.to_owned(), error.1, error.2),
            "{parts}"
        );
    }
}

#[test]
fn nested_group_suites_share_the_depth_limit() {
    let mut source = String::new();
    let mut indent = String::new();
    for _ in 0..=MAX_DEPTH {
        source.push_str(&format!("{indent}group \"next\":\n{indent}    steps:\n"));
        indent.push_str("        ");
    }
    source.push_str(&format!("{indent}a\n"));
    let p = parse("group.rcl", source.as_bytes());
    assert_eq!(p.diagnostics[0].code.to_string(), "RCL1102");
}

#[test]
fn header_guards_start_at_the_word_when_and_use_the_property_tree() {
    for (source, argument, guard) in [
        ("message when ok", None, Some("ok")),
        ("message when[0] == x", None, Some("[0] == x")),
        ("message when - 1 < x", None, Some("- 1 < x")),
        ("message when (ok)", None, Some("(ok)")),
        ("exec when enabled, cmd: [\"true\"]", None, Some("enabled")),
        (
            "exec when not blocked, cmd: [\"true\"]",
            None,
            Some("not blocked"),
        ),
        ("exec as x when (ok), cmd: [\"true\"]", None, Some("(ok)")),
        ("ops.check arg as x when flag", Some("arg"), Some("flag")),
        (
            "message a if p else b when q if r else s",
            Some("a if p else b"),
            Some("q if r else s"),
        ),
        (
            "message note when note has value, each: note in notes",
            Some("note"),
            Some("note has value"),
        ),
    ] {
        let p = parse("main.rcl", source.as_bytes());
        assert_eq!(p.diagnostics, [], "{source}");
        let [Item::Invoke(inv)] = &p.file.items[..] else {
            panic!()
        };
        assert_eq!(
            inv.primary.as_ref().map(|arg| text(&p, arg.span())),
            argument,
            "{source}"
        );
        let condition = inv.props.iter().find_map(|prop| match prop {
            Property::When { value, .. } => Some(text(&p, value.span())),
            _ => None,
        });
        assert_eq!(condition, guard, "{source}");
    }
}

/// The primary argument, alias, header guard and property names of the only
/// invocation of a source, separated by `|`, with `-` for a missing part.
/// A final `| block` marks properties in a block.
fn invocation_parts(p: &Parsed) -> String {
    let [Item::Invoke(inv)] = &p.file.items[..] else {
        panic!("{:?}", p.file.items)
    };
    let (guard, props) = match &inv.props[..] {
        [Property::When { value, .. }, rest @ ..] if inv.header_guard => {
            (Some(text(p, value.span())), rest)
        }
        props => (None, props),
    };
    let names: Vec<&str> = props
        .iter()
        .map(|prop| match prop {
            Property::When { key, .. }
            | Property::Title { key, .. }
            | Property::Notify { key, .. } => text(p, *key),
            Property::Each(each) => text(p, each.key),
            Property::Output(output) => text(p, output.key),
            Property::Fields { name, .. }
            | Property::Limit { name, .. }
            | Property::Arg { name, .. } => name.name.as_str(),
            other => panic!("{other:?}"),
        })
        .collect();
    let mut parts = format!(
        "{} | {} | {} | {}",
        inv.primary.as_ref().map_or("-", |arg| text(p, arg.span())),
        inv.alias.as_ref().map_or("-", |alias| alias.name.as_str()),
        guard.unwrap_or("-"),
        names.join(" ")
    );
    if !inv.line {
        parts.push_str(" | block");
    }
    parts
}

#[test]
fn inline_properties_take_an_optional_comma() {
    for (source, want) in [
        (
            "deploy host: server release: tag",
            "- | - | - | host release",
        ),
        (
            "deploy, host: server, release: tag",
            "- | - | - | host release",
        ),
        (
            "deploy ,host: server,release: tag",
            "- | - | - | host release",
        ),
        ("deploy server release: tag", "server | - | - | release"),
        ("deploy as job host: server", "- | job | - | host"),
        ("deploy when enabled host: server", "- | - | enabled | host"),
        ("deploy when: enabled", "- | - | - | when"),
        ("deploy server when: enabled", "server | - | - | when"),
        ("deploy as: 42", "- | - | - | as"),
        ("deploy server as: 42", "server | - | - | as"),
        ("deploy as job as: 42", "- | job | - | as"),
        (
            "deploy config.server env.PATH: \"/bin\"",
            "config.server | - | - | env",
        ),
        ("deploy host.name: x", "- | - | - | host"),
        (
            "app.deploy server env.PATH: \"/bin\"",
            "server | - | - | env",
        ),
        (
            "deploy host: a and b release: x",
            "- | - | - | host release",
        ),
        (
            "deploy a: b and: c or: d is: e as: f",
            "- | - | - | a and or is as",
        ),
        (
            "deploy arg: a if: b or: c and.option: d in: e",
            "- | - | - | arg if or and in",
        ),
        ("deploy a: x has: y", "- | - | - | a has"),
        (
            "deploy host: resolve(name, region: region) release: tag",
            "- | - | - | host release",
        ),
        (
            "deploy host: list[i] notify: [a, b] concurrency: 2 each: i, x in xs",
            "- | - | - | host notify concurrency each",
        ),
        (
            "deploy host: {name: x, port: 1} release: [x for x in xs when x > 0]",
            "- | - | - | host release",
        ),
        (
            "deploy host: a if enabled else b release: tag",
            "- | - | - | host release",
        ),
        (
            "deploy status: input |> trim changed: result.changed",
            "- | - | - | status changed",
        ),
        ("deploy list[i] release: tag", "list[i] | - | - | release"),
        (
            "deploy {host: srv, port: 80} release: tag",
            "{host: srv, port: 80} | - | - | release",
        ),
        (
            "deploy a |> upper release: tag",
            "a |> upper | - | - | release",
        ),
        (
            "deploy a if b else c release: tag",
            "a if b else c | - | - | release",
        ),
        (
            "exec \"ls\" as listing when on readOnly: true output: result.text",
            "\"ls\" | listing | on | readOnly output",
        ),
        (
            "deploy host:\n    release: tag",
            "host | - | - | release | block",
        ),
    ] {
        let p = parse("main.rcl", format!("{source}\n").as_bytes());
        assert_eq!(p.diagnostics, [], "{source}");
        assert_eq!(invocation_parts(&p), want, "{source}");
    }
}

#[test]
fn inline_properties_reject_glued_keys_and_misplaced_separators() {
    for (source, at) in [
        ("exec \"ls\"readOnly: true", (1, 10)),
        ("deploy host: f(x)release: tag", (1, 18)),
        ("deploy host: [\"a\"]release: tag", (1, 19)),
        ("deploy when f(x)host: y", (1, 17)),
        ("deploy when", (1, 12)),
        ("deploy when host: server", (1, 19)),
        ("deploy when:", (1, 13)),
        ("deploy when when host: server", (1, 13)),
        ("deploy when not in xs", (1, 17)),
        ("deploy host: server,, release: tag", (1, 21)),
        ("deploy,, host: server", (1, 8)),
        ("deploy host: server,", (1, 21)),
        ("deploy host: x release:", (1, 24)),
        ("exec \"ls\": readOnly: true", (1, 12)),
        ("deploy as job: host: x", (1, 16)),
        ("deploy server 1", (1, 15)),
        // Function arguments, lists and records keep their commas, and a
        // word inside them keeps its meaning as an operator.
        ("deploy host: f(x y) release: tag", (1, 18)),
        ("deploy host: [a b] release: tag", (1, 17)),
        ("deploy host: {a: x b: y} release: tag", (1, 20)),
        ("message f(a and: 1)", (1, 16)),
        ("message \"$(a and: 1)\"", (1, 17)),
        // The rule is one of invocations, not of other lines with colons.
        ("values: a: b and: c", (1, 17)),
        ("match os:\n    \"linux\": deploy x:\n", (2, 22)),
    ] {
        let p = parse("main.rcl", format!("{source}\n").as_bytes());
        assert_eq!(
            errors(&p).first(),
            Some(&("RCL1101".to_owned(), at.0, at.1)),
            "{source}"
        );
    }
}

#[test]
fn short_forms_give_the_same_nodes() {
    let block = parse(
        "a.rcl",
        b"exec \"a\":\n    when: b\n    workdir: \"/\"\n    sensitive: true\n    using.token: t\n",
    );
    let line = parse(
        "b.rcl",
        b"exec \"a\", when: b, workdir: \"/\", sensitive: true, using.token: t\n",
    );
    assert_eq!(block.diagnostics, []);
    assert_eq!(line.diagnostics, []);
    let [Item::Invoke(block)] = &block.file.items[..] else {
        panic!()
    };
    let [Item::Invoke(line)] = &line.file.items[..] else {
        panic!()
    };
    assert!(!block.line);
    assert!(line.line);
    let kinds = |props: &[Property]| -> Vec<String> {
        props
            .iter()
            .map(|p| match p {
                Property::When { .. } => "when".to_owned(),
                Property::Title { .. } => "title".to_owned(),
                Property::Output(_) => "output".to_owned(),
                Property::Forward(_) => "forward".to_owned(),
                Property::Hook { kind, .. } => kind.text().to_owned(),
                Property::Each(_) => "each".to_owned(),
                Property::Notify { .. } => "notify".to_owned(),
                Property::DeferHandlers { .. } => "deferHandlers".to_owned(),
                Property::Sensitive { .. } => "sensitive".to_owned(),
                Property::Fields { name, .. }
                | Property::Limit { name, .. }
                | Property::Arg { name, .. } => name.name.clone(),
            })
            .collect()
    };
    assert_eq!(kinds(&block.props), kinds(&line.props));
}

/// A code, a line and a column.
type Error = (&'static str, u32, u32);

#[test]
fn the_error_stands_at_the_first_token_that_cannot_continue() {
    // language.md, section 33.13: a token that can still start a form of
    // the grammar is no error, the one after it is.
    let rows: [(&str, &str, Error); 13] = [
        (
            "not starts not in",
            "exec \"a\":\n    when: x not y\n",
            ("RCL1101", 2, 17),
        ),
        (
            "not starts not in, in a condition of the build",
            "@build: \"linux\" not [\"a\"]\nexec \"a\"\n",
            ("RCL1101", 1, 21),
        ),
        (
            "policy without a dot is the primary argument",
            "exec policy: x\n",
            ("RCL1101", 1, 14),
        ),
        (
            "always is the primary argument",
            "exec always: x\n",
            ("RCL1101", 1, 14),
        ),
        (
            "when starts a guard and is no dotted key",
            "exec when.x: 1\n",
            ("RCL1101", 1, 10),
        ),
        (
            "a key of a block of fields in the block",
            "exec \"a\":\n    policy: x\n",
            ("RCL1101", 2, 14),
        ),
        (
            "a key of a block of fields in a prefix",
            "@[args]: x\nexec \"a\"\n",
            ("RCL1101", 1, 11),
        ),
        (
            "no key of a block of fields in a prefix",
            "@[policy]: 1\nexec \"a\"\n",
            ("RCL1101", 1, 12),
        ),
        (
            "policy after the primary argument without braces",
            "exec \"a\", policy: x\n",
            ("RCL1101", 1, 19),
        ),
        (
            "outputs of the file without a colon",
            "outputs\n",
            ("RCL1101", 1, 8),
        ),
        ("a word after outputs", "outputs x: 1\n", ("RCL1101", 1, 9)),
        ("a dot after outputs", "outputs.x: 1\n", ("RCL1101", 1, 8)),
        (
            "a key of the outputs of the file",
            "outputs: x\n",
            ("RCL1101", 1, 11),
        ),
    ];
    for (name, source, error) in rows {
        let parsed = parse("main.rcl", source.as_bytes());
        let (code, line, column) = error;
        assert_eq!(errors(&parsed), [(code.into(), line, column)], "{name}");
    }
    // With the block that the colon opens, policy is the primary argument.
    let parsed = parse("main.rcl", b"exec policy:\n    workdir: \"/\"\n");
    assert_eq!(errors(&parsed), []);
    let Some(Item::Invoke(invoke)) = parsed.file.items.first() else {
        panic!("an invocation")
    };
    assert!(matches!(&invoke.primary, Some(Expr::Name(name)) if name.name == "policy"));
}

#[test]
fn policy_and_args_in_defaults_take_fields() {
    // language.md, section 33.15: the grammar takes any value after policy
    // and args in defaults; another value than a block of fields or braces is
    // RCL1202 at its first token, and the entry stays in the tree.
    let rows: [(&str, &str, &[Error]); 12] = [
        (
            "a block of fields on the line of the key",
            "defaults:\n    policy: attempts: 3, delay: 5s\n",
            &[],
        ),
        (
            "a block of fields below the key",
            "defaults for exec:\n    args:\n        workdir: \"/\"\n",
            &[],
        ),
        (
            "braces",
            "defaults for exec:\n    args: {workdir: \"/\"}\n    policy: {}\n",
            &[],
        ),
        (
            "dotted keys on the line of defaults",
            "defaults for exec: args.workdir: \"/\", policy.timeout: 30s\n",
            &[],
        ),
        (
            "an expression in the block",
            "defaults:\n    policy: strict\n",
            &[("RCL1202", 2, 13)],
        ),
        (
            "an expression on the line of defaults",
            "defaults for exec: args: options\n",
            &[("RCL1202", 1, 26)],
        ),
        (
            "a list",
            "defaults for exec:\n    args:\n        - \"a\"\n",
            &[("RCL1202", 3, 9)],
        ),
        (
            "a block literal",
            "defaults for exec:\n    args: |\n        text\n",
            &[("RCL1202", 2, 11)],
        ),
        (
            "a typed block",
            "defaults for exec:\n    args: Server:\n        host: \"a\"\n",
            &[("RCL1202", 2, 11)],
        ),
        (
            "collect",
            "defaults:\n    policy: collect\n        each: x in xs\n        item: x\n",
            &[("RCL1202", 2, 13)],
        ),
        (
            "match",
            "defaults:\n    policy: match x\n        1: 2\n",
            &[("RCL1202", 2, 13)],
        ),
        (
            "a structural property is no entry",
            "defaults for exec:\n    title: \"a\"\n",
            &[("RCL1101", 2, 5)],
        ),
    ];
    for (name, source, want) in rows {
        let parsed = parse("main.rcl", source.as_bytes());
        let want: Vec<_> = want.iter().map(|&(c, l, n)| (c.into(), l, n)).collect();
        assert_eq!(errors(&parsed), want, "{name}");
    }
}

#[test]
fn errors_and_recovery() {
    let rows: [(&str, &str, &[Error]); 10] = [
        (
            "three independent errors",
            "param p: string =\nfs.read \"a\": mode\nprint \"x\", 1\n",
            &[("RCL1101", 1, 18), ("RCL1101", 2, 14), ("RCL1101", 3, 12)],
        ),
        (
            "an error in a block, then a step",
            "a:\n    b: 1 +\n    c: ]\nd e\n",
            &[("RCL1101", 2, 11), ("RCL1008", 3, 8)],
        ),
        (
            "a block after a broken head is skipped",
            "a b c:\n    d: 1 2\ne f\n",
            &[("RCL1101", 1, 7)],
        ),
        (
            "end of the file after as",
            "fs.read \"a\" as",
            &[("RCL1101", 1, 15)],
        ),
        (
            "an error of the lexer stops no other",
            "a \"b\nc 1x\nd e f\n",
            &[("RCL1004", 1, 3), ("RCL1003", 2, 3), ("RCL1101", 3, 6)],
        ),
        (
            "parameters after a step",
            "a\nparam p: int\n",
            &[("RCL1101", 2, 1)],
        ),
        (
            "a word that is no type is the value of an output",
            "a:\n    output: null = 1\n",
            &[("RCL1101", 2, 18)],
        ),
        (
            "a statement after the output",
            "output: 1\na\n",
            &[("RCL1101", 2, 1)],
        ),
        (
            "a constraint before an error of the grammar on one line",
            "a when: b, when: c, d\n",
            &[("RCL1201", 1, 12), ("RCL1101", 1, 22)],
        ),
        (
            "constraints and grammar together",
            "a when: b, when: c\nd title: \"x\" +\n",
            &[("RCL1201", 1, 12), ("RCL1101", 2, 15)],
        ),
    ];
    for (name, source, want) in rows {
        let parsed = parse("main.rcl", source.as_bytes());
        let want: Vec<(String, u32, u32)> = want
            .iter()
            .map(|(c, l, k)| ((*c).to_owned(), *l, *k))
            .collect();
        assert_eq!(errors(&parsed), want, "{name}");
    }
}

#[test]
fn a_pipeline_keeps_explicit_arguments_and_the_optional_parentheses() {
    let source = "output: a if b else c |> trim\n    |> json.decode[list[int]]\n    |> reverse() |> take(n: 2)\n";
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let Expr::Pipeline {
        input,
        stages,
        span,
    } = &p.file.output.as_ref().unwrap().value
    else {
        panic!()
    };
    assert!(matches!(**input, Expr::Conditional { .. }));
    assert_eq!(stages.len(), 4);
    assert!(!stages[0].new_line);
    assert!(stages[1].new_line);
    assert_eq!(text(&p, stages[1].pipe), "|>");
    assert_eq!(stages[1].call.name(), "json.decode");
    assert_eq!(stages[1].call.types[0].to_string(), "list[int]");
    assert!(stages[1].call.parens.is_none());
    assert_eq!(text(&p, stages[2].call.parens.unwrap()), "()");
    assert_eq!(stages[3].call.args[0].name.as_ref().unwrap().name, "n");
    assert_eq!(text(&p, *span), source[8..].trim_end());
    let source = format!("output: a{}\n", " |> f".repeat(MAX_DEPTH));
    assert_eq!(
        errors(&parse("main.rcl", source.as_bytes()))[0].0,
        "RCL1102"
    );
}

#[test]
fn operator_precedence_and_associativity_follow_the_grammar() {
    use rcl_syntax::ast::BinOp;

    let source =
        "output: -a.x * b - c / d % e if not x not in y or z ?? p ?? q else b if c else d\n";
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let Expr::Conditional {
        value,
        condition,
        fallback,
        keyword,
        alternative,
    } = &p.file.output.as_ref().unwrap().value
    else {
        panic!()
    };
    assert_eq!(text(&p, *keyword), "if");
    assert_eq!(text(&p, *alternative), "else");
    assert!(matches!(**fallback, Expr::Conditional { .. }));
    let Expr::Binary {
        op: BinOp::Sub,
        left,
        right,
        ..
    } = value.as_ref()
    else {
        panic!()
    };
    assert!(matches!(**left, Expr::Binary { op: BinOp::Mul, .. }));
    let Expr::Binary {
        op: BinOp::Rem,
        left,
        ..
    } = right.as_ref()
    else {
        panic!()
    };
    assert_eq!(text(&p, left.span()), "c / d");
    let Expr::Binary {
        op: BinOp::Coalesce,
        left,
        right,
        ..
    } = condition.as_ref()
    else {
        panic!()
    };
    assert!(matches!(
        **right,
        Expr::Binary {
            op: BinOp::Coalesce,
            ..
        }
    ));
    let Expr::Binary {
        op: BinOp::Or,
        left,
        ..
    } = left.as_ref()
    else {
        panic!()
    };
    let Expr::Not { operand, .. } = left.as_ref() else {
        panic!()
    };
    let Expr::Binary {
        op: BinOp::NotIn,
        op_span,
        ..
    } = operand.as_ref()
    else {
        panic!()
    };
    assert_eq!(text(&p, *op_span), "not in");
}

#[test]
fn operator_errors_and_depth_are_bounded() {
    for expr in [
        "a has true",
        "a is not null",
        "a if b",
        "a if b else",
        "a < b == c",
        "x in y is present",
        "a ??",
        "a not b",
    ] {
        let source = format!("output: {expr}\n");
        assert_eq!(
            errors(&parse("main.rcl", source.as_bytes()))[0].0,
            "RCL1101",
            "{expr}"
        );
    }
    for prefix in ["-", "x ?? ", "x if c else "] {
        let source = |n| format!("output: {}1\n", prefix.repeat(n));
        assert!(errors(&parse("main.rcl", source(64).as_bytes())).is_empty());
        let p = parse("main.rcl", source(MAX_DEPTH + 1).as_bytes());
        assert_eq!(errors(&p)[0].0, "RCL1102", "{prefix}");
    }
}

#[test]
fn nesting_has_a_limit() {
    let parens = |n: usize| format!("a {}b{}\n", "(".repeat(n), ")".repeat(n));
    // values.md, section 18: at least 64 levels.
    assert_eq!(errors(&parse("main.rcl", parens(64).as_bytes())), []);
    let deep = parse("main.rcl", parens(MAX_DEPTH).as_bytes());
    // The argument is one level and each parenthesis one more, so the
    // expression in the innermost parenthesis, `b`, exceeds the limit.
    assert_eq!(
        errors(&deep),
        [("RCL1102".to_owned(), 1, (MAX_DEPTH + 3) as u32)]
    );
    let sum = format!("a b{}\n", " + b".repeat(MAX_DEPTH));
    assert_eq!(errors(&parse("main.rcl", sum.as_bytes())).len(), 1);
    let nots = format!("a {}b\n", "not ".repeat(MAX_DEPTH));
    assert_eq!(errors(&parse("main.rcl", nots.as_bytes())).len(), 1);
    // The operators of a condition count like those of an expression.
    for op in ["or", "and"] {
        let condition = |n: usize| {
            format!(
                "@build: true{}\nexec \"a\"\n",
                format!(" {op} true").repeat(n)
            )
        };
        assert_eq!(errors(&parse("main.rcl", condition(64).as_bytes())), []);
        for n in [MAX_DEPTH, 100_000] {
            let deep = parse("main.rcl", condition(n).as_bytes());
            assert_eq!(errors(&deep).len(), 1, "{op}");
            assert_eq!(errors(&deep)[0].0, "RCL1102", "{op}");
        }
    }
    // A much deeper text stops at the limit instead of the stack.
    let huge = parse("main.rcl", parens(100_000).as_bytes());
    assert_eq!(huge.diagnostics.len(), 1);
}

#[test]
fn parameter_defaults_keep_the_missing_annotation_and_the_written_spans() {
    let source = "param b = 1\nparams:\n    primary c = b + 1\n    primary = true\n    embed = 2\n";
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let params: Vec<_> = p.file.params().collect();
    assert_eq!(params.len(), 4);
    assert!(params.iter().all(|p| p.ty.is_none() && p.default.is_some()));
    assert_eq!(text(&p, params[1].span), "primary c = b + 1");
    assert_eq!(
        text(&p, params[1].default.as_ref().unwrap().span()),
        "b + 1"
    );
    assert_eq!(params[2].name.name, "primary");
    assert!(params[2].primary.is_none());
    assert_eq!(params[3].name.name, "embed");
    let missing = parse("main.rcl", b"param port\n");
    assert!(missing.diagnostics[0].message.contains(": int"));
}

#[test]
fn parameter_groups_and_type_arguments_keep_their_source() {
    let source = "params:\n    primary servers: lib.Host[map[string?], int,]?\n    primary: string\noutput: lib.Result[string] = servers\n";
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let params: Vec<_> = p.file.params().collect();
    let first = params[0];
    assert_eq!(text(&p, first.primary.unwrap()), "primary");
    assert_eq!(text(&p, first.group.unwrap()), "params:");
    assert_eq!(first.group, params[1].group);
    assert!(params[1].primary.is_none());
    let ty = first.ty.as_ref().unwrap();
    assert_eq!(ty.to_string(), "lib.Host[map[string?], int]?");
    assert_eq!(text(&p, ty.name_span), "lib.Host");
    assert_eq!(text(&p, ty.args[0].span), "map[string?]");
    assert_eq!(
        p.file.output.unwrap().ty.unwrap().to_string(),
        "lib.Result[string]"
    );
}

#[test]
fn primary_is_unique_across_blocks_and_declarations() {
    for source in [
        "primary param a: int\nparams:\n    primary b: string\n",
        "params:\n    primary a: int\nprimary param b: string\n",
    ] {
        let p = parse("main.rcl", source.as_bytes());
        assert_eq!(
            errors(&p),
            [(
                "RCL1201".into(),
                3,
                if source.starts_with("params:") { 1 } else { 5 }
            )]
        );
    }
}

#[test]
fn nested_types_stop_at_the_limit_and_the_parser_recovers() {
    let nested = |n: usize| {
        format!(
            "param a: {}int{}\nparam b: int\n",
            "list[".repeat(n),
            "]".repeat(n)
        )
    };
    assert_eq!(
        errors(&parse("main.rcl", nested(MAX_DEPTH - 1).as_bytes())),
        []
    );
    let p = parse("main.rcl", nested(10_000).as_bytes());
    assert_eq!(
        errors(&p),
        [("RCL1102".into(), 1, (10 + 5 * MAX_DEPTH) as u32)]
    );
    assert_eq!(p.file.params().next().unwrap().name.name, "b");
    for ty in ["list[]", "list[?]", "list[int,,]", "map[null]"] {
        let source = format!("param v: {ty}\n");
        assert_eq!(
            errors(&parse("main.rcl", source.as_bytes()))[0].0,
            "RCL1101"
        );
    }
}

#[test]
fn templates_keep_their_own_names_and_source_positions() {
    use rcl_syntax::ast::{Decl, SectionPart, TemplatePart};
    let source = r#"import "./lib.rcl" as lib

template greeting returns string:
    param name: string = @embed("./file")
    section lines:
        each: i, word in ["a", "b"]
        when: true
        separator: ", "
        text: "$word"
    text: "Hello, $name!"

test "greeting":
    template: lib.greeting
    input:
        name: "Ada"
    expect: "Hello, Ada!"
"#;
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let [
        Decl::Import(import),
        Decl::Template(template),
        Decl::Test(test),
    ] = p.file.declarations.as_slice()
    else {
        panic!("missing declaration: {:?}", p.file);
    };
    assert!(p.file.params().next().is_none());
    assert_eq!(import.alias.name, "lib");
    let [file] = &p.embeds[..] else {
        panic!("one file of the project: {:?}", p.embeds);
    };
    assert_eq!(file.path.literal().as_deref(), Some("./file"));
    assert_eq!(text(&p, file.span), r#"@embed("./file")"#);
    assert_eq!(template.result.as_ref().unwrap().name, "string");
    let [TemplatePart::Param(param), TemplatePart::Section(section)] = template.parts.as_slice()
    else {
        panic!("missing template part");
    };
    assert_eq!(param.name.name, "name");
    assert_eq!(section.name.name, "lines");
    let SectionPart::Each(each) = &section.parts[0] else {
        panic!("missing each");
    };
    assert_eq!(each.names[1].name, "word");
    assert_eq!(text(&p, test.header), r#"test "greeting":"#);
    assert_eq!(test.target[1].name, "greeting");
    assert_eq!(
        text(&p, test.input.as_ref().unwrap().value.span()),
        r#"name: "Ada""#
    );
}

#[test]
fn missing_repeated_and_dynamic_declaration_parts_have_positions() {
    let rows = [
        ("test \"a\":\n    template: t\n", "RCL1202", 1, 6),
        ("test \"a\":\n    expect: 1\n", "RCL1202", 1, 6),
        (
            "test \"a\":\n    template: t\n    template: t\n    expect: 1\n",
            "RCL1201",
            3,
            5,
        ),
        (
            "test \"a\":\n    template: t\n    input: a: 1\n    input: a: 2\n    expect: 1\n",
            "RCL1201",
            4,
            5,
        ),
        (
            "test \"a\":\n    template: t\n    expect: 1\n    expect: 2\n",
            "RCL1201",
            4,
            5,
        ),
        (
            "template t:\n    section s:\n        when: true\n    text: \"x\"\n",
            "RCL1202",
            2,
            13,
        ),
        (
            "template t:\n    section s:\n        text: \"x\"\n        text: \"y\"\n    text: \"z\"\n",
            "RCL1201",
            4,
            9,
        ),
        ("template t:\n    source: \"$file\"\n", "RCL1204", 2, 13),
        ("message @embed(\"$file\")\n", "RCL1204", 1, 16),
        (
            "test \"$name\":\n    template: t\n    expect: 1\n",
            "RCL1204",
            1,
            6,
        ),
        ("import \"$module\"\n", "RCL1204", 1, 8),
        ("import \"./lib.rcl\" as if\n", "RCL1205", 1, 23),
        (
            "template t:\n    text: \"x\"\nimport \"std/apt\"\n",
            "RCL1101",
            3,
            1,
        ),
    ];
    for (source, code, line, column) in rows {
        let p = parse("main.rcl", source.as_bytes());
        assert_eq!(errors(&p), [(code.to_owned(), line, column)], "{source}");
    }
    let p = parse("main.rcl", b"test \"a\":\n    template: t\nparam b: int\n");
    assert_eq!(p.file.params().next().unwrap().name.name, "b");
}

#[test]
fn calls_indexes_and_products_keep_their_source() {
    use rcl_syntax::ast::BinOp;
    let source =
        "output: 1 + json.decode[list[int]](body, at: \"/list\",)[i].port * parse[int](count)\n";
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let Expr::Binary {
        op: BinOp::Add,
        right,
        ..
    } = &p.file.output.as_ref().unwrap().value
    else {
        panic!("addition comes last");
    };
    let Expr::Binary {
        op: BinOp::Mul,
        op_span,
        left,
        right,
    } = right.as_ref()
    else {
        panic!("expected product");
    };
    assert_eq!(text(&p, *op_span), "*");
    assert_eq!(text(&p, right.span()), "parse[int](count)");
    let Expr::Field { base, name, dot } = left.as_ref() else {
        panic!("field")
    };
    assert_eq!(dot.end, name.span.start);
    assert_eq!(name.name, "port");
    let Expr::Index {
        base,
        index,
        brackets,
    } = base.as_ref()
    else {
        panic!("index")
    };
    assert_eq!(text(&p, *brackets), "[i]");
    assert_eq!(text(&p, index.span()), "i");
    let Expr::Call(call) = base.as_ref() else {
        panic!("call")
    };
    assert_eq!(call.name(), "json.decode");
    assert_eq!(text(&p, call.path[1].span), "decode");
    assert_eq!(text(&p, call.types[0].span), "list[int]");
    assert_eq!(text(&p, call.parens.unwrap()), "(body, at: \"/list\",)");
    assert!(call.args[0].name.is_none());
    assert_eq!(call.args[1].name.as_ref().unwrap().name, "at");
    assert_eq!(text(&p, call.args[1].value.span()), "\"/list\"");
}

#[test]
fn a_call_and_an_index_inside_a_string() {
    let source = r#"output: "$(parse[int](items[0]) * 2)""#;
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let Expr::Str(s) = &p.file.output.as_ref().unwrap().value else {
        panic!("string")
    };
    let [Piece::Insert { expr, .. }] = s.pieces.as_slice() else {
        panic!("insertion")
    };
    assert_eq!(text(&p, expr.span()), "parse[int](items[0]) * 2");
}

#[test]
fn calls_and_indexes_stop_at_the_nesting_limit() {
    for (open, close) in [("f(", ")"), ("a[", "]")] {
        let s = format!(
            "output: {}1{}\n",
            open.repeat(MAX_DEPTH + 1),
            close.repeat(MAX_DEPTH + 1)
        );
        let p = parse("main.rcl", s.as_bytes());
        assert_eq!(errors(&p)[0].0, "RCL1102");
    }
}

#[test]
fn comprehension_owns_the_brackets_binder_and_filter_spans() {
    let source = "output: [s.name for s in servers when s.enabled]\n";
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let Expr::Collect(c) = &p.file.output.as_ref().unwrap().value else {
        panic!("missing comprehension");
    };
    assert!(c.comprehension);
    assert_eq!(text(&p, c.span), "[s.name for s in servers when s.enabled]");
    assert_eq!(text(&p, c.marker), "[");
    let each = c.each.as_ref().unwrap();
    assert_eq!(text(&p, each.key), "for");
    assert_eq!(text(&p, each.names[0].span), "s");
    assert_eq!(text(&p, each.items.span()), "servers");
    let (at, filter) = c.when.as_ref().unwrap();
    assert_eq!(text(&p, *at), "when");
    assert_eq!(text(&p, filter.span()), "s.enabled");
    let Some(ArgValue::Expr(item)) = c.item.as_deref() else {
        panic!()
    };
    assert_eq!(text(&p, item.span()), "s.name");
    assert!(c.key.is_none());
    for bad in [
        "[n for n, m in xs]",
        "[n, y for y in xs]",
        "[n for n of xs]",
        "[n for n in xs when]",
    ] {
        let p = parse("main.rcl", format!("output: {bad}\n").as_bytes());
        assert_eq!(errors(&p)[0].0, "RCL1101", "{bad}");
    }
}

#[test]
fn collect_parts_and_local_names_are_parsed() {
    let source = "output: collect\n    each: i, x in items\n    when: x != 0\n    key: str(i)\n    item: x\n";
    let parsed = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&parsed), []);
    let Expr::Collect(collect) = &parsed.file.output.as_ref().unwrap().value else {
        panic!("collect value")
    };
    assert_eq!(
        text(&parsed, collect.span),
        source.trim_start_matches("output: ").trim_end()
    );
    let each = collect.each.as_ref().unwrap();
    assert_eq!(
        each.names
            .iter()
            .map(|n| n.name.as_str())
            .collect::<Vec<_>>(),
        ["i", "x"]
    );
    assert_eq!(text(&parsed, each.items.span()), "items");
    assert_eq!(
        text(&parsed, collect.when.as_ref().unwrap().1.span()),
        "x != 0"
    );
    assert_eq!(
        text(&parsed, collect.key.as_ref().unwrap().1.span()),
        "str(i)"
    );
    assert_eq!(text(&parsed, collect.item.as_ref().unwrap().span()), "x");
}

#[test]
fn a_collect_block_that_misses_a_part_stays_in_the_tree() {
    // RCL1202 at collect (section 33.15), and the tree still holds the
    // block with the parts that are written.
    // The name, the source, the position of the error, and whether each
    // and item are there.
    let rows = [
        (
            "without each",
            "output:\n    - collect\n        item: |\n            text\n",
            (2, 7),
            [false, true],
        ),
        (
            "without item",
            "output:\n    - 1\n    - collect\n        each: x in xs\n",
            (3, 7),
            [true, false],
        ),
    ];
    for (name, source, (line, column), [each, item]) in rows {
        let parsed = parse("main.rcl", source.as_bytes());
        assert_eq!(
            errors(&parsed),
            [("RCL1202".into(), line, column)],
            "{name}"
        );
        let Expr::Elements(block) = &parsed.file.output.as_ref().unwrap().value else {
            panic!("{name}: a list")
        };
        let Some(Expr::Collect(collect)) = block.values().last() else {
            panic!("{name}: the collect element is gone: {block:?}")
        };
        assert_eq!(collect.each.is_some(), each, "{name}");
        assert_eq!(collect.item.is_some(), item, "{name}");
        assert_eq!(block.span.end as usize, source.trim_end().len(), "{name}");
    }

    // An entry of defaults keeps its value too.
    let source = "defaults for exec:\n    workdir: 1\n    env: collect\n        item: 2\n";
    let parsed = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&parsed), [("RCL1202".into(), 3, 10)]);
    let Some(rcl_syntax::ast::Decl::Defaults(defaults)) = parsed.file.declarations.first() else {
        panic!("defaults")
    };
    assert_eq!(defaults.entries.len(), 2);
}

#[test]
fn collect_item_can_be_a_block_of_fields() {
    let source = "output: collect\n    each: server in servers\n    item:\n        name: server.name\n        address: server.host\n";
    let parsed = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&parsed), []);
    let Expr::Collect(collect) = &parsed.file.output.as_ref().unwrap().value else {
        panic!("collect value")
    };
    let Some(rcl_syntax::ast::ArgValue::Fields(fields)) = collect.item.as_deref() else {
        panic!("record item")
    };
    assert!(!fields.line);
    assert_eq!(fields.fields.len(), 2);
    assert_eq!(text(&parsed, fields.fields[0].span), "name: server.name");
    assert_eq!(text(&parsed, fields.fields[1].span), "address: server.host");

    let nested = "output: collect\n    each: server in servers\n    item:\n        children: collect\n            each: child in server.children\n            item: child.name\n";
    assert_eq!(errors(&parse("main.rcl", nested.as_bytes())), []);

    let repeated = "output: collect\n    each: server in servers\n    item:\n        name: server.name\n    item: server.host\n";
    assert_eq!(
        errors(&parse("main.rcl", repeated.as_bytes()))[0].0,
        "RCL1201"
    );

    let empty = "output: collect\n    each: server in servers\n    item:\n";
    assert_eq!(errors(&parse("main.rcl", empty.as_bytes()))[0].0, "RCL1202");
}

#[test]
fn collect_requires_each_and_item_and_rejects_repeated_parts() {
    for source in [
        "output: collect\n    each: x in xs\n",
        "output: collect\n    item: x\n",
    ] {
        let parsed = parse("main.rcl", source.as_bytes());
        assert_eq!(errors(&parsed)[0].0, "RCL1202");
    }
    let parsed = parse(
        "main.rcl",
        b"output: collect\n    each: x in xs\n    each: y in ys\n    item: y\n",
    );
    assert_eq!(errors(&parsed)[0].0, "RCL1201");
}

/// The form of a typed record, its type and the text of its fields or
/// elements. Fields have braces or not.
fn construct(p: &Parsed, value: &Expr) -> String {
    let Expr::Construct(construct) = value else {
        return format!("no typed record: {value:?}");
    };
    let fields = |f: &rcl_syntax::ast::Fields| {
        let keys: Vec<_> = f.fields.iter().map(|f| text(p, f.key.span())).collect();
        keys.join(" ")
    };
    let (form, body) = match &construct.body {
        Body::Braces(f) => ("braces", fields(f)),
        Body::Fields(f) => ("fields", fields(f)),
        Body::Elements(list) => ("elements", list.items.len().to_string()),
    };
    format!("{form} | {} | {body}", construct.ty)
}

#[test]
fn a_typed_record_keeps_its_type_and_its_form() {
    for (source, want) in [
        ("output: Server {}\n", "braces | Server | "),
        (
            "output: Server {host, port: 1}\n",
            "braces | Server | host port",
        ),
        (
            "output: Server {\n    host\n    port: 1\n}\n",
            "braces | Server | host port",
        ),
        (
            "output: lib.Page[int] {a: 1}\n",
            "braces | lib.Page[int] | a",
        ),
        ("output: map[int] {a: 1}\n", "braces | map[int] | a"),
        (
            "output: Server:\n    host\n    port: 1\n",
            "fields | Server | host port",
        ),
        (
            "output: list[Server]:\n    - host: 1\n    - 2\n",
            "elements | list[Server] | 2",
        ),
        (
            "output: Page = Server:\n    host: 1\n",
            "fields | Server | host",
        ),
    ] {
        let p = parse("main.rcl", source.as_bytes());
        assert_eq!(errors(&p), [], "{source}");
        let output = p.file.output.as_ref().unwrap();
        assert_eq!(construct(&p, &output.value), want, "{source}");
    }
}

#[test]
fn a_name_and_a_colon_after_a_key_or_a_dash_are_a_field() {
    // The parser reads each value the same whether a type has the name.
    for types in ["", "type Server:\n    host: int\n"] {
        for (source, line) in [
            ("values: web: Server: 80\n", true),
            ("values:\n    web: Server: 80\n", true),
            ("values:\n    web:\n        Server: 80\n", false),
        ] {
            let source = format!("{types}{source}");
            let p = parse("main.rcl", source.as_bytes());
            if source.contains("values: web") {
                // A line holds one level of fields.
                assert_eq!(errors(&p)[0].0, "RCL1101", "{source}");
                continue;
            }
            assert_eq!(errors(&p), [], "{source}");
            let Some(Item::Values(block)) = p.file.items.last() else {
                panic!("{source}")
            };
            let Expr::Fields(fields) = &block.bindings[0].value else {
                panic!("{source}")
            };
            assert_eq!(fields.line, line, "{source}");
            assert_eq!(text(&p, fields.fields[0].key.span()), "Server");
        }
        for element in [
            "- Server: \"foo\"",
            "- Server:\n          host: 1",
            "- Server: {host: 1}",
        ] {
            let source = format!("{types}output:\n    {element}\n");
            let p = parse("main.rcl", source.as_bytes());
            assert_eq!(errors(&p), [], "{source}");
            let list = p.file.output.as_ref().unwrap().value.elements().unwrap();
            let Some(Expr::Fields(fields)) = list.first() else {
                panic!("{source}")
            };
            assert_eq!(text(&p, fields.fields[0].key.span()), "Server");
        }
    }
}

#[test]
fn annotations_before_elements_and_outputs_belong_to_them() {
    let source = "match os:\n    1:\n        @nolint(a): \"x\"\n        output: 1\n    else:\n        output: 2\n@nolint(b): \"x\"\n@nolint(c): \"x\"\noutput: list[int]:\n    - 1\n    @nolint(d): \"x\"\n    @nolint(e): \"x\"\n    - 2\n";
    let p = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let output = p.file.output.as_ref().unwrap();
    assert_eq!(output.annotations.len(), 2);
    let Expr::Construct(typed) = &output.value else {
        panic!("{:?}", output.value)
    };
    let Body::Elements(list) = &typed.body else {
        panic!("{:?}", typed.body)
    };
    let counts: Vec<_> = list.items.iter().map(|e| e.annotations.len()).collect();
    assert_eq!(counts, [0, 2]);
    assert_eq!(
        text(&p, list.span),
        "- 1\n    @nolint(d): \"x\"\n    @nolint(e): \"x\"\n    - 2"
    );
}

#[test]
fn collect_can_be_nested_in_an_item_and_record_field() {
    let nested = "values:\n    nested: collect\n        each: row in rows\n        item: collect\n            each: value in row\n            item: value\n";
    assert_eq!(errors(&parse("main.rcl", nested.as_bytes())), []);
    let field = "template t:\n    data:\n        nested: collect\n            each: value in values\n            item: value\n";
    assert_eq!(errors(&parse("main.rcl", field.as_bytes())), []);
}

#[test]
fn the_words_of_a_collection_name_fields_and_no_values() {
    for word in ["when", "for", "each", "collect"] {
        for (source, error) in [
            (format!("output: {{{word}: 1}}\n"), None),
            (format!("output:\n    {word}: 1\n"), None),
            (format!("output: result.{word}\n"), None),
            (format!("type T:\n    {word}: int\n"), None),
            (
                format!("param {word}: int = 1\n"),
                Some(("RCL1205".to_owned(), 1, 7)),
            ),
            (
                format!("values: {word}: 1\n"),
                Some(("RCL1205".to_owned(), 1, 9)),
            ),
            (
                format!("output: 1 + {word}\n"),
                Some(("RCL1101".to_owned(), 1, 13)),
            ),
            // After a key, the word can be a key of its own.
            (
                format!("output: {word} + 1\n"),
                Some(("RCL1101".to_owned(), 1, 10 + word.len() as u32)),
            ),
        ] {
            let parsed = parse("main.rcl", source.as_bytes());
            assert_eq!(errors(&parsed).first(), error.as_ref(), "{source}");
        }
    }
    let parsed = parse("main.rcl", b"param new = 1\noutput: new\n");
    assert_eq!(errors(&parsed), []);
}

#[test]
fn collect_can_be_the_output_of_an_invocation() {
    let source = "message:\n    output: collect\n        each: x in xs\n        item: x\n";
    let parsed = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&parsed), []);
}

#[test]
fn field_values_are_bounded_and_do_not_consume_the_next_statement() {
    let source =
        "values:\n    config:\n        port: 80\n    next: config.port\noutput: port: next\n";
    let parsed = parse("fields.rcl", source.as_bytes());
    assert!(errors(&parsed).is_empty());
    let Item::Values(block) = &parsed.file.items[0] else {
        panic!("values")
    };
    assert_eq!(block.bindings.len(), 2);
    assert!(matches!(block.bindings[0].value, Expr::Fields(ref f) if !f.line));
    assert!(matches!(parsed.file.output.unwrap().value, Expr::Fields(ref f) if f.line));

    let mut deep = String::from("output:\n");
    for i in 1..=MAX_DEPTH + 1 {
        deep.push_str(&format!("{}key:\n", " ".repeat(i)));
    }
    let parsed = parse("deep.rcl", deep.as_bytes());
    assert!(errors(&parsed).iter().any(|e| e.0 == "RCL1102"));
}

#[test]
fn handlers_and_hooks_contain_suites_in_source_order() {
    use rcl_syntax::ast::{Decl, Hook};
    let source = b"handler h:\n    values: v: 1\n    message v\nexec \"a\":\n    on: 1\n    on failure:\n        message \"error\"\n    always:\n        message \"done\"\n";
    let p = parse("steps.rcl", source);
    assert_eq!(p.diagnostics, []);
    let [Decl::Handler(handler)] = &p.file.declarations[..] else {
        panic!()
    };
    assert_eq!(handler.name.name, "h");
    assert!(matches!(
        &handler.body.items[..],
        [Item::Values(_), Item::Invoke(_)]
    ));
    let [Item::Invoke(inv)] = &p.file.items[..] else {
        panic!()
    };
    let [
        Property::Arg { name, .. },
        Property::Hook {
            kind: Hook::OnFailure,
            body,
        },
        Property::Hook {
            kind: Hook::Always, ..
        },
    ] = &inv.props[..]
    else {
        panic!()
    };
    assert_eq!(name.name, "on");
    assert_eq!(text(&p, body.header), "on failure:");
    assert_eq!(
        text(&p, body.span),
        "on failure:\n        message \"error\""
    );
}

#[test]
fn hooks_require_an_indented_suite_without_a_final_output() {
    for (source, code) in [
        ("handler h:\n", "RCL1002"),
        ("handler h:\n    output: 1\n", "RCL1101"),
        ("a:\n    on failure: b\n", "RCL1101"),
        ("a:\n    always:\n        output: 1\n", "RCL1101"),
        (
            "a:\n    on failure:\n        b\n    on failure:\n        c\n",
            "RCL1201",
        ),
    ] {
        let p = parse("hook.rcl", source.as_bytes());
        assert_eq!(p.diagnostics[0].code.to_string(), code, "{source}");
    }
}

#[test]
fn hooks_are_charged_against_the_nesting_limit() {
    let mut source = String::new();
    let mut margin = String::new();
    for _ in 0..=MAX_DEPTH {
        source.push_str(&format!("{margin}a:\n{margin}    always:\n"));
        margin.push_str("        ");
    }
    source.push_str(&format!("{margin}b\n"));
    let p = parse("nested.rcl", source.as_bytes());
    assert_eq!(p.diagnostics[0].code.to_string(), "RCL1102");
}

#[test]
fn repetition_and_notifications_retain_names_and_positions() {
    let source = b"exec \"test\", concurrency: 2, each: k, v in labels, notify: [a, b,]\n";
    let p = parse("step.rcl", source);
    assert_eq!(p.diagnostics, []);
    let [Item::Invoke(step)] = &p.file.items[..] else {
        panic!()
    };
    let [
        Property::Limit { name, .. },
        Property::Each(each),
        Property::Notify {
            names,
            span,
            bracketed,
            ..
        },
    ] = &step.props[..]
    else {
        panic!()
    };
    assert_eq!(name.name, "concurrency");
    assert_eq!(each.names[0].name, "k");
    assert_eq!(each.names[1].name, "v");
    assert_eq!(text(&p, each.items.span()), "labels");
    assert!(*bracketed);
    assert_eq!(names[0].name, "a");
    assert_eq!(names[1].name, "b");
    assert_eq!(text(&p, *span), "notify: [a, b,]");
}

#[test]
fn property_grammar_is_distinct_from_ordinary_arguments() {
    for source in [
        "a notify: []\n",
        "a notify: [a, true + 1]\n",
        "a each: x, y, z in a\n",
        "a args: when: false\n",
        "a:\n    policy: 3\n",
        "a:\n    outputs: true\n",
    ] {
        let p = parse("step.rcl", source.as_bytes());
        assert_eq!(p.diagnostics[0].code.to_string(), "RCL1101", "{source}");
    }
    for (parts, code) in [
        ("each: x in xs, each: y in ys", "RCL1201"),
        ("notify: a, notify: b", "RCL1201"),
        ("maxFailures: 1", "RCL1202"),
        ("outputs.x: 1, output: 1", "RCL1203"),
    ] {
        let p = parse("step.rcl", format!("a {parts}\n").as_bytes());
        assert_eq!(p.diagnostics[0].code.to_string(), code, "{parts}");
    }
}

#[test]
fn match_values_allow_nested_blocks_and_contextual_field_names() {
    let source = r#"values:
    tree:
        match: "name"
    selected: match tree.match
        "a", 'b':
            - 1
            - 2
        else: match count
            -1, 0:
                code: 404
            else: []
output: selected
"#;
    let parsed = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&parsed), []);
    let Item::Values(vars) = &parsed.file.items[0] else {
        panic!("values")
    };
    let Expr::Match(value) = &vars.bindings[1].value else {
        panic!("match")
    };
    assert_eq!(text(&parsed, value.subject.span()), "tree.match");
    assert_eq!(value.arms.len(), 2);
    assert_eq!(value.arms[0].head.patterns.len(), 2);
    assert!(matches!(value.arms[0].value, Expr::Elements(_)));
    let Expr::Match(inner) = &value.arms[1].value else {
        panic!("nested match")
    };
    assert!(matches!(inner.arms[0].value, Expr::Fields(_)));
    assert!(inner.arms[1].head.patterns.is_empty());
    assert!(text(&parsed, value.span).ends_with("else: []"));
    assert!(parsed.file.output.is_some());
}

#[test]
fn match_values_respect_the_expression_depth_limit() {
    let mut source = "output: ".to_owned();
    for level in 1..=MAX_DEPTH + 1 {
        source.push_str("match system\n");
        source.push_str(&" ".repeat(level));
        source.push_str("1: ");
    }
    source.push_str("true\n");
    let parsed = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&parsed)[0].0, "RCL1102");
}

#[test]
fn match_cases_keep_patterns_aliases_and_the_written_form() {
    let source = r#"match family as site:
    - 1, true, 'red': exec "probe" as probe, when: ready
    0:
        values: name: "Ada"
        message name
    else:
        match version:
            1.5:
                output: true
"#;
    let parsed = parse("main.rcl", source.as_bytes());
    assert_eq!(errors(&parsed), []);
    let [Item::Match(step)] = parsed.file.items.as_slice() else {
        panic!("match")
    };
    assert_eq!(text(&parsed, step.header), "match family as site:");
    assert_eq!(step.alias.as_ref().unwrap().name, "site");
    assert_eq!(step.cases.len(), 3);
    let first = &step.cases[0];
    assert!(first.line);
    assert_eq!(first.head.patterns.len(), 3);
    assert_eq!(text(&parsed, first.head.patterns[0].minus.unwrap()), "-");
    assert_eq!(text(&parsed, first.head.span), "- 1, true, 'red':");
    let [Item::Invoke(inv)] = first.items.as_slice() else {
        panic!("invoke")
    };
    assert_eq!(inv.alias.as_ref().unwrap().name, "probe");
    assert!(inv.line);
    assert!(!step.cases[1].line);
    assert!(matches!(
        step.cases[1].items.as_slice(),
        [Item::Values(_), Item::Invoke(_)]
    ));
    assert!(step.cases[2].head.patterns.is_empty());
    let [Item::Match(inner)] = step.cases[2].items.as_slice() else {
        panic!("nested match")
    };
    assert!(inner.cases[0].output.is_some());
    assert_eq!(text(&parsed, step.span), source.trim_end());
}

#[test]
fn match_rejects_an_inline_block_or_a_string() {
    for tail in [
        "values: x: 1",
        "group \"group\":",
        "match x:",
        "\"text\"",
        "else:",
    ] {
        let source = format!("match a:\n    1: {tail}\n");
        let p = parse("main.rcl", source.as_bytes());
        assert_eq!(errors(&p)[0], ("RCL1101".into(), 2, 8), "{source}");
    }
    let source = "match a:\n    1: exec \"cmd\":\n        when: true\n";
    assert_eq!(
        errors(&parse("main.rcl", source.as_bytes()))[0].0,
        "RCL1101"
    );
}

#[test]
fn match_step_nesting_is_bounded() {
    fn nested(depth: usize) -> Parsed {
        let mut source = String::new();
        for level in 0..depth {
            let pad = "  ".repeat(level);
            source.push_str(&format!("{pad}match a:\n{pad} 1:\n"));
        }
        source.push_str(&format!("{}message \"ok\"\n", "  ".repeat(depth)));
        parse("main.rcl", source.as_bytes())
    }
    assert_eq!(errors(&nested(64)), []);
    assert_eq!(errors(&nested(MAX_DEPTH + 1))[0].0, "RCL1102");
}

#[test]
fn record_and_parameter_entries_keep_their_declaration_spans() {
    use rcl_syntax::ast::{Decl, Member, ParamEntry};

    let source = include_bytes!("../../../fuzz/seeds/record.rcl");
    let parsed = parse("record.rcl", source);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let [
        Decl::Record(pair),
        Decl::Record(service),
        Decl::Params(params),
    ] = parsed.file.declarations.as_slice()
    else {
        panic!()
    };
    assert_eq!(text(&parsed, pair.header), "type Pair[A, B]:");
    assert_eq!(pair.formals[1].name, "B");
    let Member::Field(f) = &pair.members[1] else {
        panic!()
    };
    assert_eq!(text(&parsed, f.optional.unwrap()), "?");
    assert!(f.ty.nullable);
    let Member::Embed(e) = &service.members[0] else {
        panic!()
    };
    assert_eq!(text(&parsed, e.span), "embed base.Endpoint[string]");
    let Member::Field(f) = &service.members[1] else {
        panic!()
    };
    assert_eq!(f.name.name, "embed");
    assert_eq!(text(&parsed, f.default.as_ref().unwrap().span()), "\"api\"");
    let ParamEntry::Embed(header, e) = &params.entries[0] else {
        panic!()
    };
    assert_eq!(text(&parsed, *header), "params:");
    assert_eq!(e.ty.name, "Service");
    assert_eq!(
        parsed
            .file
            .params()
            .map(|p| p.name.name.as_str())
            .collect::<Vec<_>>(),
        ["name", "embed"]
    );
}

#[test]
fn malformed_declarations_recover_at_the_next_field() {
    for source in [
        "type T[]:\n    x: int\n",
        "type T[A B]:\n    x: int\n",
        "type T:\n    embed\n",
        "params:\n    embed\n",
        "type T:\n    x: int =\n",
    ] {
        assert!(
            !parse("invalid.rcl", source.as_bytes())
                .diagnostics
                .is_empty(),
            "{source}"
        );
    }
    let source = "type T:\n    a?: int = 1\n    b?: string = \"x\"\n";
    assert_eq!(
        errors(&parse("invalid.rcl", source.as_bytes())),
        [("RCL1203".to_owned(), 2, 5), ("RCL1203".to_owned(), 3, 5)]
    );
    let source = format!(
        "type T:\n    embed {}int{}\n",
        "list[".repeat(MAX_DEPTH + 1),
        "]".repeat(MAX_DEPTH + 1)
    );
    assert_eq!(
        errors(&parse("deep.rcl", source.as_bytes()))[0].0,
        "RCL1102"
    );
}

#[test]
fn defaults_are_declarations_with_qualified_heads_and_dotted_entries() {
    use rcl_syntax::ast::Decl;
    let source = "defaults for util.install, deploy: config.port: 22, config.host: \"web\"\n";
    let p = parse("defaults.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let [Decl::Defaults(block)] = &p.file.declarations[..] else {
        panic!("defaults")
    };
    assert!(block.line);
    assert_eq!(block.operations.len(), 2);
    assert_eq!(block.operations[0][1].name, "install");
    assert_eq!(block.entries.len(), 1);
    assert!(
        matches!(&block.entries[0], Property::Arg { value: ArgValue::Fields(fields), .. } if fields.dotted && fields.fields.len() == 2)
    );
    for source in [
        "defaults for exec,: readOnly: true\n",
        "defaults for exec: when: false\n",
        "defaults for exec:\n    output: 1\n",
        "exec \"echo\"\ndefaults for exec: readOnly: true\n",
    ] {
        assert!(
            !parse("invalid.rcl", source.as_bytes())
                .diagnostics
                .is_empty(),
            "{source}"
        );
    }
}

#[test]
fn nested_fields_on_one_line_suggest_a_dotted_key_in_the_enclosing_block() {
    for source in [
        "deploy config: server: 1\n",
        "deploy:\n    config: server: port: 1\n",
    ] {
        let parsed = parse("main.rcl", source.as_bytes());
        let d = &parsed.diagnostics[0];
        assert_eq!(d.code.to_string(), "RCL1101");
        assert!(d.message.contains("dotted key"), "{d:?}");
        assert_eq!(d.position.offset as usize, source.rfind(':').unwrap());
    }
}

#[test]
fn dotted_arguments_group_adjacent_prefixes_at_each_level() {
    let source = "deploy config.web.host: 1, config.web.port: 2, config.db: 3\n";
    let parsed = parse("keys.rcl", source.as_bytes());
    assert_eq!(errors(&parsed), []);
    let Item::Invoke(invoke) = &parsed.file.items[0] else {
        panic!("invoke")
    };
    let [
        Property::Arg {
            name,
            value: ArgValue::Fields(fields),
        },
    ] = &invoke.props[..]
    else {
        panic!("argument")
    };
    assert_eq!(name.name, "config");
    assert!(fields.dotted);
    assert_eq!(fields.fields.len(), 2);
    let web = &fields.fields[0];
    assert_eq!(text(&parsed, web.span), "web.host: 1, config.web.port: 2");
    let Expr::Fields(block) = &web.value else {
        panic!("web")
    };
    assert_eq!(block.fields.len(), 2);
    assert_eq!(text(&parsed, block.fields[1].key.span()), "port");

    for (source, code, line, column) in [
        (
            "output:\n    a.b.c: 1\n    a.z: 2\n    a.b.d: 3\n",
            "RCL1201",
            4,
            7,
        ),
        ("output:\n    a.b: 1\n    a: 2\n", "RCL1201", 3, 5),
        ("deploy x.a: 1, when: true, x.b: 2\n", "RCL1201", 1, 28),
        // A dotted name on a line is a member access or a type (language.md,
        // sections 11.2 and 39.4), and the block of a type is not on its line.
        ("output:\n    x: a.b: 1\n", "RCL1101", 2, 13),
    ] {
        let parsed = parse("keys.rcl", source.as_bytes());
        assert_eq!(
            errors(&parsed),
            [(code.to_string(), line, column)],
            "{source}"
        );
    }

    let deep = format!("output:\n    {}z: 0\n", "x.".repeat(MAX_DEPTH + 1));
    let parsed = parse("deep.rcl", deep.as_bytes());
    assert!(errors(&parsed).iter().any(|e| e.0 == "RCL1102"));
}

#[test]
fn forward_keeps_dotted_sources_filters_and_the_span_of_the_entry() {
    for filter in ["", " only [host, port,]", " except [host, port]"] {
        let entry = format!("forward config.server{filter}");
        let source = format!("values:\n    x: Target:\n        {entry}\n        forward: 3\n");
        let p = parse("f.rcl", source.as_bytes());
        assert_eq!(errors(&p), []);
        let Item::Values(block) = &p.file.items[0] else {
            panic!()
        };
        let Expr::Construct(construct) = &block.bindings[0].value else {
            panic!()
        };
        let fields = construct.fields().unwrap();
        assert_eq!(fields.fields.len(), 1);
        let fwd = fields.forward.as_ref().unwrap();
        assert_eq!(text(&p, fwd.span), entry);
        assert_eq!(text(&p, fwd.source.span()), "config.server");
        assert_eq!(fwd.names.len(), if filter.is_empty() { 0 } else { 2 });
        assert_eq!(fwd.except, filter.contains("except"));
        assert_eq!(
            text(&p, fields.span),
            format!("{entry}\n        forward: 3")
        );
    }
    for line in [
        "forward x only []",
        "forward x[0]",
        "forward x()",
        "forward x except y",
        "forward a.b.",
    ] {
        let source = format!("values:\n    x: T:\n        {line}\n");
        assert_eq!(
            errors(&parse("f.rcl", source.as_bytes()))[0].0,
            "RCL1101",
            "{line}"
        );
    }
    let source = "values:\n    x: T:\n        forward a\n        forward b\n";
    assert_eq!(
        errors(&parse("f.rcl", source.as_bytes())),
        [("RCL1201".into(), 4, 9)]
    );
    let deep = format!(
        "values:\n    x: T:\n        forward {}item\n",
        "a.".repeat(MAX_DEPTH + 1)
    );
    assert!(
        errors(&parse("f.rcl", deep.as_bytes()))
            .iter()
            .any(|e| e.0 == "RCL1102")
    );
}

/// The words of the entry are names in every other place (language.md,
/// appendix A.22).
#[test]
fn forward_on_a_line_and_between_braces_needs_a_name_after_it() {
    let rows = [
        ("deploy forward", ("forward", "")),
        ("deploy forward params", ("", "forward params")),
        (
            "deploy forward, forward params",
            ("forward", "forward params"),
        ),
        ("deploy forward when only[a]", ("forward", "")),
        ("deploy forward a.b only: [c]", ("", "forward a.b")),
        ("deploy forward a.b except.c: 1", ("", "forward a.b")),
        (
            "deploy forward only only [c]",
            ("", "forward only only [c]"),
        ),
    ];
    for (source, (primary, entry)) in rows {
        let p = parse("f.rcl", format!("{source}\n").as_bytes());
        assert_eq!(errors(&p), [], "{source}");
        let Item::Invoke(invoke) = &p.file.items[0] else {
            panic!("{source} is an invocation");
        };
        let argument = invoke.primary.as_ref().map_or("", |e| text(&p, e.span()));
        assert_eq!(argument, primary, "{source}");
        let forward = invoke.props.iter().find_map(|prop| match prop {
            Property::Forward(forward) => Some(text(&p, forward.span)),
            _ => None,
        });
        assert_eq!(forward.unwrap_or_default(), entry, "{source}");
    }
    let source = "output: T {forward, port: 1, forward a.b only [port]}\n";
    let p = parse("f.rcl", source.as_bytes());
    assert_eq!(errors(&p), []);
    let Some(Expr::Construct(construct)) = p.file.output.as_ref().map(|o| &o.value) else {
        panic!("a typed record");
    };
    let fields = construct.fields().unwrap();
    assert_eq!(fields.fields.len(), 2);
    let forward = fields.forward.as_ref().unwrap();
    assert_eq!(text(&p, forward.span), "forward a.b only [port]");
}

#[test]
fn typed_blocks_need_an_indent_and_preserve_index_expressions() {
    let source = "values:\n    a: map[int]:\n        x: 1\n    b: map[int]\noutput: map[int] = a\n";
    let parsed = parse("maps.rcl", source.as_bytes());
    assert_eq!(errors(&parsed), []);
    let Item::Values(block) = &parsed.file.items[0] else {
        panic!("values")
    };
    let Expr::Construct(construct) = &block.bindings[0].value else {
        panic!("a typed block")
    };
    assert_eq!(construct.ty.to_string(), "map[int]");
    let Body::Fields(fields) = &construct.body else {
        panic!("fields")
    };
    assert_eq!(fields.fields.len(), 1);
    assert!(!fields.line);
    assert!(matches!(block.bindings[1].value, Expr::Index { .. }));
    let output = parsed.file.output.as_ref().unwrap();
    assert_eq!(output.ty.as_ref().unwrap().to_string(), "map[int]");
    assert!(matches!(output.value, Expr::Name(_)));

    let mut source = String::from("output: map[string]:\n");
    for i in 1..=MAX_DEPTH + 1 {
        source.push_str(&format!("{}name: map[string]:\n", " ".repeat(i)));
    }
    let parsed = parse("deep.rcl", source.as_bytes());
    assert!(errors(&parsed).iter().any(|e| e.0 == "RCL1102"));
}

#[test]
fn block_list_allows_nested_elements_and_rejects_bad_indents() {
    let source = "output:\n    -\n        - 1\n        - 2\n    - [3]\n";
    let parsed = parse("list.rcl", source.as_bytes());
    assert_eq!(errors(&parsed), []);
    let Expr::Elements(block) = &parsed.file.output.as_ref().unwrap().value else {
        panic!("list")
    };
    assert_eq!(
        text(&parsed, block.span),
        source.trim_end().strip_prefix("output:\n    ").unwrap()
    );
    assert!(matches!(block.items[0].value, Expr::Elements(_)));
    assert!(matches!(block.items[1].value, Expr::List { .. }));

    for source in [
        "output:\n    - name: 1\n     other: 2\n",
        "output:\n    - 1\n    a: 2\n",
        "output:\n    -\n",
    ] {
        assert!(
            !parse("invalid.rcl", source.as_bytes())
                .diagnostics
                .is_empty(),
            "{source}"
        );
    }
    let mut deep = String::from("output:\n");
    for i in 1..=MAX_DEPTH + 1 {
        deep.push_str(&format!("{}-\n", " ".repeat(i)));
    }
    let parsed = parse("deep.rcl", deep.as_bytes());
    assert!(errors(&parsed).iter().any(|e| e.0 == "RCL1102"));
}

#[test]
fn a_marker_stands_before_another_name_and_is_a_name_alone() {
    use rcl_syntax::ast::{Decl, MarkerKind, ParamEntry};
    let source = "primary param single names: list[string]\nparam utf8: bool\n\
                  params:\n    command validate: list[string] = []\n    primary: int = 1\n";
    let parsed = parse("main.rcl", source.as_bytes());
    assert!(errors(&parsed).is_empty(), "{:?}", errors(&parsed));
    let params: Vec<_> = parsed
        .file
        .declarations
        .iter()
        .filter_map(|d| match d {
            Decl::Params(p) => Some(&p.entries),
            _ => None,
        })
        .flatten()
        .map(|e| match e {
            ParamEntry::Named(p) => (
                p.name.name.as_str(),
                p.marker.map(|m| (m.kind, text(&parsed, m.span))),
            ),
            ParamEntry::Embed(..) => panic!("an embed"),
        })
        .collect();
    assert_eq!(
        params,
        [
            ("names", Some((MarkerKind::Single, "single"))),
            ("utf8", None),
            ("validate", Some((MarkerKind::Command, "command"))),
            ("primary", None),
        ]
    );
    let template = parse(
        "main.rcl",
        b"template t:\n    param single names: list[string]\n    text: \"x\"\n",
    );
    assert_eq!(errors(&template), [("RCL1101".to_owned(), 2, 18)]);
}
