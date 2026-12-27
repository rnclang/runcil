//! Tests of annotations and prefix properties: where they attach, how prefix
//! properties join the properties of their owner, and their errors.

use rcl_diag::Span;
use rcl_syntax::ast::{
    Annotation, ArgValue, Decl, Fields, Item, Key, ParamEntry, Property, Values,
};
use rcl_syntax::{Parsed, parse};

fn text(parsed: &Parsed, span: Span) -> &str {
    &parsed.source.text()[span.start as usize..span.end as usize]
}

fn first_error(parsed: &Parsed) -> Option<(String, u32, u32)> {
    parsed
        .diagnostics
        .first()
        .map(|d| (d.code.to_string(), d.position.line, d.position.column))
}

/// `@name(args): payload` of each annotation, from the tree. `@tags` has no
/// payload.
fn spell(parsed: &Parsed, annotations: &[Annotation]) -> Vec<String> {
    annotations
        .iter()
        .map(|d| {
            let name: Vec<&str> = d.name.iter().map(|id| id.name.as_str()).collect();
            let args = d.args.as_ref().map_or(String::new(), |args| {
                let symbols: Vec<&str> = args.symbols.iter().map(|s| s.name.as_str()).collect();
                format!("({})", symbols.join(","))
            });
            let payload = d.payload.as_ref().map_or(String::new(), |payload| {
                format!(": {}", text(parsed, payload.span()))
            });
            format!("@{}{args}{payload}", name.join("."))
        })
        .collect()
}

/// Each owner with annotations, and its annotations.
fn owners(parsed: &Parsed) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut add = |owner: String, annotations: &[Annotation]| {
        if !annotations.is_empty() {
            out.push((owner, spell(parsed, annotations)));
        }
    };
    let file = &parsed.file;
    add("file".into(), &file.annotations);
    let bindings = |values: &Values, add: &mut dyn FnMut(String, &[Annotation])| {
        for binding in &values.bindings {
            add(
                format!("binding {}", binding.name.name),
                &binding.annotations,
            );
        }
    };
    for decl in &file.declarations {
        match decl {
            Decl::Import(import) => {
                add(format!("import {}", import.alias.name), &import.annotations)
            }
            Decl::Params(params) => {
                add("params".into(), &params.annotations);
                for entry in &params.entries {
                    if let ParamEntry::Named(param) = entry {
                        add(format!("param {}", param.name.name), &param.annotations);
                    }
                }
            }
            Decl::Record(record) => add(format!("type {}", record.name.name), &record.annotations),
            Decl::Defaults(defaults) => add("defaults".into(), &defaults.annotations),
            Decl::Template(template) => add(
                format!("template {}", template.name.name),
                &template.annotations,
            ),
            Decl::Test(test) => add("test".into(), &test.annotations),
            Decl::Handler(handler) => add(
                format!("handler {}", handler.name.name),
                &handler.annotations,
            ),
            Decl::Secret(secret) => {
                add(format!("secret {}", secret.name.name), &secret.annotations)
            }
            Decl::Operation(operation) => add(
                format!("operation {}", operation.name.name),
                &operation.annotations,
            ),
            Decl::Session(_) | Decl::Sessions(..) => {}
        }
    }
    for item in &file.items {
        match item {
            Item::Values(values) => bindings(values, &mut add),
            Item::Invoke(invoke) => add(
                format!("invoke {}", invoke.head[0].name),
                &invoke.annotations,
            ),
            Item::Group(group) => add("group".into(), &group.annotations),
            Item::Match(step) => add("match".into(), &step.annotations),
        }
    }
    out
}

/// An owner and the annotations it holds, as written.
type Attached<'a> = (&'a str, &'a [&'a str]);

#[test]
fn annotations_attach_to_the_construct_after_them() {
    let rows: [(&str, &[Attached]); 6] = [
        (
            "@unit.build(os): [\"linux\", \"darwin\"]\n\
             @unit.build: build.arch == \"arm64\"\n\
             \n\
             @build(os): \"linux\"\n\
             @nolint(relative-import, hardcoded-path,): \"Vendored\"\n\
             import \"./linux.rcl\" as linux\n",
            &[
                (
                    "file",
                    &[
                        "@unit.build(os): [\"linux\", \"darwin\"]",
                        "@unit.build: build.arch == \"arm64\"",
                    ],
                ),
                (
                    "import linux",
                    &[
                        "@build(os): \"linux\"",
                        "@nolint(relative-import,hardcoded-path): \"Vendored\"",
                    ],
                ),
            ],
        ),
        (
            "@nolint(hardcoded-path): 'The vendor fixes it'\n\
             param prefix: string = \"/opt\"\n\
             @build(os): \"linux\"\n\
             params:\n\
             \x20   @build(arch): \"arm64\"\n\
             \x20   legacy: bool = false\n",
            &[
                (
                    "param prefix",
                    &["@nolint(hardcoded-path): 'The vendor fixes it'"],
                ),
                ("params", &["@build(os): \"linux\""]),
                ("param legacy", &["@build(arch): \"arm64\""]),
            ],
        ),
        (
            "@build(os): \"linux\"\ntype Unit:\n    name: string\n\
             @build: true\ndefaults for exec:\n    workdir: \"/srv\"\n\
             @build(os): \"darwin\"\nhandler reload:\n    exec \"launchctl\"\n",
            &[
                ("type Unit", &["@build(os): \"linux\""]),
                ("defaults", &["@build: true"]),
                ("handler reload", &["@build(os): \"darwin\""]),
            ],
        ),
        (
            "values:\n    @nolint(hardcoded-path): \"Fixed\"\n    dir: \"/etc\"\n    other: 1\n",
            &[("binding dir", &["@nolint(hardcoded-path): \"Fixed\""])],
        ),
        (
            "@build(os): \"linux\"\nmatch family:\n    \"debian\": message \"Debian\"\n\
             @nolint(exec-prefer-native): \"Legacy\"\ngroup \"Install\":\n    steps:\n        exec \"make\"\n",
            &[
                ("match", &["@build(os): \"linux\""]),
                ("group", &["@nolint(exec-prefer-native): \"Legacy\""]),
            ],
        ),
        (
            "@nolint(\n    rule1,    # a comment\n    rule2,\n): \"Legacy\"\n@build(os): \"linux\"\nexec \"make\"\n",
            &[(
                "invoke exec",
                &["@nolint(rule1,rule2): \"Legacy\"", "@build(os): \"linux\""],
            )],
        ),
    ];
    for (source, want) in rows {
        let parsed = parse("main.rcl", source.as_bytes());
        assert_eq!(parsed.diagnostics, [], "{source}");
        let want: Vec<(String, Vec<String>)> = want
            .iter()
            .map(|(owner, ds)| {
                (
                    owner.to_string(),
                    ds.iter().map(|d| d.to_string()).collect(),
                )
            })
            .collect();
        assert_eq!(owners(&parsed), want, "{source}");
    }
}

/// A property as a short word: its key, and the keys of a block of fields
/// in braces.
fn summary(prop: &Property) -> String {
    let fields = |name: &str, fields: &Fields| {
        let keys: Vec<&str> = fields
            .fields
            .iter()
            .map(|field| match &field.key {
                Key::Name(id) => id.name.as_str(),
                Key::Str(_) => "\"\"",
            })
            .collect();
        format!("{name}{{{}}}", keys.join(","))
    };
    match prop {
        Property::Fields {
            name, fields: f, ..
        }
        | Property::Arg {
            name,
            value: ArgValue::Fields(f),
        } => fields(&name.name, f),
        Property::Arg { name, .. } | Property::Limit { name, .. } => name.name.clone(),
        Property::When { .. } => "when".into(),
        Property::Title { .. } => "title".into(),
        Property::Each(_) => "each".into(),
        Property::Notify { .. } => "notify".into(),
        Property::DeferHandlers { .. } => "deferHandlers".into(),
        Property::Sensitive { .. } => "sensitive".into(),
        Property::Output(_) => "output".into(),
        Property::Forward(_) => "forward".into(),
        Property::Hook { kind, .. } => kind.text().into(),
    }
}

#[test]
fn prefix_properties_come_first_in_the_properties_of_their_owner() {
    let rows = [
        // The header guard separates no dotted keys (section 39.12).
        (
            "@[policy.timeout]: 30s\nexec \"make\" when ready, policy.attempts: 3",
            &["@[policy.timeout]"][..],
            &["policy{timeout,attempts}", "when"][..],
        ),
        (
            "@[policy.timeout]: 30s\n@[policy.attempts]: 3\nexec \"make\"",
            &["@[policy.timeout]", "@[policy.attempts]"],
            &["policy{timeout,attempts}"],
        ),
        (
            "@[env.A]: a\nexec \"x\", workdir: w",
            &["@[env.A]"],
            &["env{A}", "workdir"],
        ),
        (
            "@[when]: ready\n@[on failure]:\n    message \"x\"\n@[output]: string = result.text\nexec.read \"make\" as build",
            &["@[when]", "@[on failure]", "@[output]"],
            &["when", "on failure", "output"],
        ),
        (
            "@[each]: server in servers\n@[concurrency]: 2\nexec [\"deploy\", server]:\n    maxFailures: 1",
            &["@[each]", "@[concurrency]"],
            &["each", "concurrency", "maxFailures"],
        ),
        (
            "@[ policy . timeout ]: 30s\n@[on   failure]:\n    message \"x\"\nexec \"make\"",
            &["@[ policy . timeout ]", "@[on   failure]"],
            &["policy{timeout}", "on failure"],
        ),
        // The key is an ArgKey: as is an argument, which the check refuses
        // (rnclang/rnclang#245).
        ("@[as]: build\nexec \"make\"", &["@[as]"], &["as"]),
        (
            "@[as.name]: build\nexec \"make\"",
            &["@[as.name]"],
            &["as{name}"],
        ),
    ];
    for (source, keys, props) in rows {
        let parsed = parse("main.rcl", format!("{source}\n").as_bytes());
        assert_eq!(parsed.diagnostics, [], "{source}");
        let [Item::Invoke(invoke)] = &parsed.file.items[..] else {
            panic!("{source}: {:?}", parsed.file.items)
        };
        let written: Vec<String> = invoke
            .prefixes
            .iter()
            .map(|p| format!("@{}", text(&parsed, p.key)))
            .collect();
        assert_eq!(written, keys, "{source}");
        let sequence: Vec<String> = invoke.properties().iter().map(summary).collect();
        assert_eq!(sequence, props, "{source}");
        // The prefixes stay out of the properties of the line or block.
        assert!(
            invoke
                .props
                .iter()
                .all(|p| p.span().start > invoke.head[0].span.start),
            "{source}"
        );
    }
}

#[test]
fn group_prefixes_stay_before_the_group() {
    let source = "@[when]: ready\n@[outputs]: host: server\n@[policy.timeout]: 30m\ngroup \"Install\":\n    policy.attempts: 3\n    steps:\n        exec \"make\"\n";
    let parsed = parse("main.rcl", source.as_bytes());
    assert_eq!(parsed.diagnostics, []);
    let [Item::Group(group)] = &parsed.file.items[..] else {
        panic!("{:?}", parsed.file.items)
    };
    let keys: Vec<String> = group
        .prefixes
        .iter()
        .map(|p| summary(&p.property))
        .collect();
    assert_eq!(keys, ["when", "outputs{host}", "policy{timeout}"]);
    // Another entry between two dotted keys of one policy separates them.
    let separated = source.replace(
        "@[outputs]: host: server\n@[policy.timeout]: 30m",
        "@[policy.timeout]: 30m\n@[outputs]: host: server",
    );
    let parsed = parse("main.rcl", separated.as_bytes());
    assert_eq!(first_error(&parsed), Some(("RCL1201".into(), 5, 5)));
}

#[test]
fn errors_of_annotations_and_prefixes_stand_at_the_first_token_that_does_not_fit() {
    for (source, code, line, column) in [
        // Owners that take no annotation or no prefix property.
        (
            "params:\n    @build(os): \"x\"\n    embed Base\n",
            "RCL1101",
            3,
            5,
        ),
        ("values:\n    @[when]: ready\n    dir: 1\n", "RCL1101", 2, 6),
        ("@build(os): \"x\"\nsession web: ssh\n", "RCL1206", 1, 2),
        (
            "@nolint(rule): \"x\"\ndefaults for exec:\n    workdir: \"/\"\n",
            "RCL1206",
            1,
            2,
        ),
        (
            "@[when]: ready\n\"Building\"\nexec \"make\"\n",
            "RCL1101",
            2,
            1,
        ),
        ("@[when]: ready\nparam x: int\n", "RCL1101", 2, 1),
        (
            "group \"g\":\n    @build(os): \"x\"\n    steps:\n        exec \"make\"\n",
            "RCL1101",
            2,
            5,
        ),
        ("exec \"make\"\n@unit.build: true\n", "RCL1101", 2, 2),
        ("message \"$(@x)\"\n", "RCL1101", 1, 14),
        ("message \"$(@x())\"\n", "RCL1206", 1, 13),
        (
            "@[notify]: reload\ngroup \"g\":\n    steps:\n        exec \"make\"\n",
            "RCL1101",
            2,
            1,
        ),
        // An annotation and a prefix property each end their line.
        (
            "@build(os): \"x\" exec \"make\"\nexec \"make\"\n",
            "RCL1101",
            1,
            17,
        ),
        ("@[when]: ready exec\nexec \"make\"\n", "RCL1101", 1, 16),
        // Keys and arguments.
        ("@[\"workdir\"]: \"/\"\nexec \"make\"\n", "RCL1101", 1, 3),
        ("@[env.\"PATH\"]: \"/\"\nexec \"make\"\n", "RCL1101", 1, 7),
        ("@[when.ready]: true\nexec \"make\"\n", "RCL1101", 1, 7),
        ("@[$key]: \"/\"\nexec \"make\"\n", "RCL1007", 1, 3),
        ("@[policy]: 30s\nexec \"make\"\n", "RCL1101", 1, 12),
        ("@nolint(a, b c): \"x\"\nexec \"make\"\n", "RCL1101", 1, 14),
        ("@nolint(a -b): \"x\"\nexec \"make\"\n", "RCL1101", 1, 11),
        ("@build(): true\nexec \"make\"\n", "RCL1101", 1, 8),
        // Prefix properties are the first properties of their owner.
        (
            "@[policy.timeout]: 30s\n@[workdir]: \"/\"\nexec \"make\", policy.attempts: 3\n",
            "RCL1201",
            3,
            14,
        ),
        (
            "@[policy]:\n    timeout: 30s\nexec \"make\", policy.attempts: 3\n",
            "RCL1201",
            3,
            14,
        ),
        (
            "@[when]: ready\nexec \"make\" when done\n",
            "RCL1201",
            2,
            13,
        ),
        (
            "@[output]: string = result.text\n@[outputs]: a: 1\nexec \"make\"\n",
            "RCL1203",
            2,
            3,
        ),
        // The lines of a block belong to the prefix, and the owner follows.
        (
            "@[policy]:\n    timeout: 30s\n\nexec \"make\"\n",
            "RCL1202",
            1,
            1,
        ),
        (
            "@[when]: ready\n    # indented comment\nexec \"make\"\n",
            "RCL1202",
            1,
            1,
        ),
    ] {
        let parsed = parse("main.rcl", source.as_bytes());
        assert_eq!(
            first_error(&parsed),
            Some((code.to_owned(), line, column)),
            "{source}"
        );
    }
}

#[test]
fn a_dropped_prefix_attaches_to_nothing() {
    for source in [
        "@[when]: false\n123\nexec \"make\"\n",
        "@[when] ready\nexec \"make\"\n",
        "@build(os) \"linux\"\nexec \"make\"\n",
        "@[when]: ready\n\nexec \"make\"\n",
    ] {
        let parsed = parse("main.rcl", source.as_bytes());
        assert_eq!(
            parsed.diagnostics.len(),
            1,
            "{source}: {:?}",
            parsed.diagnostics
        );
        let invokes: Vec<_> = parsed
            .file
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Invoke(invoke) => Some(invoke),
                _ => None,
            })
            .collect();
        let last = invokes.last().expect("the invocation");
        assert_eq!(text(&parsed, last.head[0].span), "exec", "{source}");
        if source.contains("\n\n") {
            // A gap is reported, and the prefix still belongs to its owner.
            assert_eq!(last.prefixes.len(), 1, "{source}");
        } else {
            assert!(
                last.prefixes.is_empty() && last.annotations.is_empty(),
                "{source}"
            );
        }
    }
}
