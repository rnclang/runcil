//! The owners of advice, the paths of their properties in every layout, and
//! the matching of advice to the entries of `@nolint` (language.md, section
//! 40.6).

use rcl_diag::Position;
use rcl_lint::{Finding, Kind, Registry, Unit, locate, owners, suppress, validate};

/// The canonical paths of the properties of the owners of `source`.
fn paths(source: &str) -> Vec<(Kind, Vec<String>)> {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    owners(&Unit::new(&parsed, &rcl_contract::spec()))
        .into_iter()
        .map(|o| (o.kind, o.properties.into_iter().map(|(p, _)| p).collect()))
        .collect()
}

#[test]
fn a_property_has_one_path_in_every_layout() {
    let layouts = [
        "@[policy.timeout]: 2h\nexec \"migrate\"\n",
        "exec \"migrate\", policy.timeout: 2h\n",
        "exec \"migrate\":\n    policy.timeout: 2h\n",
        "exec \"migrate\":\n    policy:\n        timeout: 2h\n",
    ];
    for source in layouts {
        let owners = paths(source);
        let [(Kind::Invoke, properties)] = owners.as_slice() else {
            panic!("{source}: {owners:?}");
        };
        assert!(
            properties.contains(&"policy.timeout".to_owned()),
            "{source}: {properties:?}"
        );
        assert!(
            properties.contains(&"cmd".to_owned()),
            "{source}: {properties:?}"
        );
    }
}

#[test]
fn short_forms_give_the_paths_of_their_expanded_forms() {
    let owners = paths(
        "param enabled: bool = true\n\nexec.read \"uname\" when enabled\n\n\
         @[env.PATH]: \"/bin\"\nexec \"make\":\n    env.HOME: \"/root\"\n",
    );
    let [
        (Kind::Param, param),
        (Kind::Invoke, read),
        (Kind::Invoke, make),
    ] = owners.as_slice()
    else {
        panic!("{owners:?}");
    };
    assert!(param.is_empty());
    for path in ["readOnly", "cmd", "when"] {
        assert!(read.contains(&path.to_owned()), "{path}: {read:?}");
    }
    for path in ["env", "env.PATH", "env.HOME"] {
        assert!(make.contains(&path.to_owned()), "{path}: {make:?}");
    }
}

/// A property whose value is a name or a word has a path too.
#[test]
fn the_properties_about_handlers_have_paths() {
    let source = "handler restart:\n    message \"restart\"\n\n\
                  exec \"make\":\n    notify: [restart]\n\n\
                  @[deferHandlers]: true\ngroup \"Deploy\":\n    steps:\n        exec \"make\"\n";
    let owners = paths(source);
    let has = |path: &str| {
        let mut all = owners.iter().flat_map(|(_, paths)| paths);
        all.any(|p| p == path)
    };
    assert!(has("notify") && has("deferHandlers"), "{owners:?}");
}

/// The advice of `findings` on `source` with the fixture rules `rules`.
fn advice(source: &str, rules: &[&str], findings: &[(&str, u32, u32)]) -> Vec<(String, u32, u32)> {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let registry = Registry::with(rules.iter().map(|r| (*r).to_owned()));
    let owners = owners(&Unit::new(&parsed, &rcl_contract::spec()));
    let (errors, failed) = validate(&owners, &registry, &parsed.source);
    assert!(errors.is_empty(), "{errors:?}");
    let findings: Vec<_> = findings
        .iter()
        .map(|&(rule, line, column)| {
            let (owner, property) = locate(&owners, &parsed.source, line, column);
            Finding {
                rule: rule.into(),
                at: Position {
                    file: "main.rcl".into(),
                    line,
                    column,
                    offset: 0,
                },
                message: String::new(),
                owner,
                property,
                fix: None,
            }
        })
        .collect();
    suppress(&owners, &failed, &findings, |_| true, &parsed.source)
        .into_iter()
        .map(|f| (f.rule, f.at.line, f.at.column))
        .collect()
}

#[test]
fn an_entry_matches_its_owner_and_its_selector_only() {
    let source = "@nolint(path-rule)[env.PATH]: \"Vendor search path\"\n\
                  exec \"tool\":\n    env.HOME: \"/home\"\n    env.PATH: \"/opt/bin\"\n\
                  exec \"other\"\n";
    let got = advice(
        source,
        &["path-rule"],
        &[
            ("path-rule", 3, 15),
            ("path-rule", 4, 15),
            ("path-rule", 5, 1),
        ],
    );
    assert_eq!(
        got,
        [
            ("path-rule".to_owned(), 3, 15),
            ("path-rule".to_owned(), 5, 1)
        ]
    );
}

#[test]
fn a_secret_a_type_and_a_session_own_their_annotations() {
    let source = "@nolint(rule-a): \"Reason\"\nsecret token: string\n\n\
                  @nolint(rule-a): \"Reason\"\ntype Host:\n    rack: int\n\n\
                  @nolint(rule-a): \"Reason\"\nsession store: host\n\
                  sessions:\n    @nolint(rule-a): \"Reason\"\n    web: sudo\n\n\
                  group \"Deploy\":\n    sessions:\n        @nolint(rule-a): \"Reason\"\n        \
                  db: sudo\n    steps:\n        exec \"make\"\n";
    let owners = [(2, 1), (5, 1), (9, 1), (12, 5), (17, 9)];
    let findings = owners.map(|(line, column)| ("rule-a", line, column));
    assert_eq!(advice(source, &["rule-a"], &findings), []);
    let unused = [(1, 9), (4, 9), (8, 9), (11, 13), (16, 17)];
    let unused = unused.map(|(line, column)| ("unused-nolint".to_owned(), line, column));
    assert_eq!(advice(source, &["rule-a"], &[]), unused);
}

#[test]
fn an_entry_that_matches_nothing_is_reported_at_its_symbol() {
    let source = "@nolint(rule-a, rule-b): \"Reason\"\nexec \"make\"\n";
    let got = advice(source, &["rule-a", "rule-b"], &[("rule-a", 2, 1)]);
    assert_eq!(got, [("unused-nolint".to_owned(), 1, 17)]);
}

#[test]
fn a_annotation_names_registered_rules_and_given_properties() {
    let source = "@nolint(missing-title, unused-nolint, RCL7016)[env.HOME]: \"Reason\"\n\
                  @[env.PATH]: \"/bin\"\nexec \"make\"\n";
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let owners = owners(&Unit::new(&parsed, &rcl_contract::spec()));
    let (errors, failed) = validate(&owners, &Registry::standard(), &parsed.source);
    let at: Vec<_> = errors
        .iter()
        .map(|d| (d.code.to_string(), d.position.column))
        .collect();
    assert_eq!(
        at,
        [
            ("RCL2010".to_owned(), 24),
            ("RCL2010".to_owned(), 39),
            ("RCL2010".to_owned(), 52),
        ]
    );
    assert!(failed[0].contains(&0));
}

#[test]
fn an_entry_of_an_element_matches_the_advice_inside_it() {
    // Each row: a source, the advice of rule-a and rule-b, and the advice
    // that is reported.
    type At<'a> = &'a [(&'a str, u32, u32)];
    let rows: &[(&str, &str, At, At)] = &[
        (
            "every line of the element, and nothing after it",
            "exec \"a\":\n    rows:\n        @nolint(rule-a): \"Reason\"\n        - x: 1\n          y: 2\n        - z: 3\n",
            &[("rule-a", 4, 11), ("rule-a", 5, 14), ("rule-a", 6, 11)],
            &[("rule-a", 6, 11)],
        ),
        (
            "only the rules that it names",
            "values:\n    rows:\n        @nolint(rule-a): \"Reason\"\n        - x: 1\n",
            &[("rule-b", 4, 11)],
            &[("unused-nolint", 3, 17), ("rule-b", 4, 11)],
        ),
        (
            "an element before the selector of its property",
            "@nolint(rule-a)[rows]: \"Property\"\nexec \"a\":\n    rows:\n        @nolint(rule-a): \"Element\"\n        - x: 1\n",
            &[("rule-a", 5, 11)],
            &[("unused-nolint", 1, 9)],
        ),
        (
            "the inner of two elements, and the outer one without it",
            "output:\n    @nolint(rule-a, rule-b): \"Outer\"\n    - rows:\n          @nolint(rule-a): \"Inner\"\n          - x: 1\n",
            &[("rule-a", 5, 13), ("rule-b", 5, 13)],
            &[("unused-nolint", 2, 13)],
        ),
        (
            "the element of a typed list and of a value in a match",
            "output: match x\n    1: list[any]:\n        @nolint(rule-a): \"Reason\"\n        - 1\n    else:\n        @nolint(rule-a): \"Reason\"\n        - 2\n",
            &[("rule-a", 4, 11), ("rule-a", 7, 11)],
            &[],
        ),
        (
            "the output of a case and of the file",
            "match x:\n    1:\n        @nolint(rule-a): \"Case\"\n        output: 1\n    else:\n        output: 2\n@nolint(rule-b): \"File\"\noutput: 3\n",
            &[("rule-a", 4, 9), ("rule-a", 6, 9), ("rule-b", 8, 1)],
            &[("rule-a", 6, 9)],
        ),
        (
            "a binding of a template",
            "template t:\n    values:\n        @nolint(rule-a): \"Reason\"\n        x: 1\n    text: \"$x\"\n",
            &[("rule-a", 4, 9)],
            &[],
        ),
    ];
    for (name, source, found, want) in rows {
        let want: Vec<_> = want
            .iter()
            .map(|&(rule, line, column)| (rule.to_owned(), line, column))
            .collect();
        assert_eq!(advice(source, &["rule-a", "rule-b"], found), want, "{name}");
    }
}

#[test]
fn an_element_and_an_output_take_no_selector() {
    let source = "output:\n    @nolint(camel-case)[x.y]: \"Reason\"\n    - x.y: 1\n";
    for source in [
        source.to_owned(),
        format!("@nolint(camel-case)[x]: \"Reason\"\n{source}"),
    ] {
        let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let owners = owners(&Unit::new(&parsed, &rcl_contract::spec()));
        let (errors, _) = validate(&owners, &Registry::standard(), &parsed.source);
        let selectors = source.matches("@nolint").count();
        assert_eq!(errors.len(), selectors, "{errors:?}");
        for error in errors {
            assert_eq!(error.code.to_string(), "RCL2010");
            let rest = &source[error.position.offset as usize..];
            assert!(rest.starts_with('x'), "{rest}");
        }
    }
}

#[test]
fn a_rule_about_an_operation_means_the_operation_and_not_a_name_that_hides_it() {
    let prelude = "import \"std/prelude\" as p\n";
    let module = "import \"./lib.rcl\" as exec\n";
    for (source, rules) in [
        ("exec \"sh -c x\"\n".to_owned(), &["shell-in-exec"][..]),
        (
            format!("{prelude}p.exec \"sh -c x\"\n"),
            &["shell-in-exec"],
        ),
        (
            format!("{prelude}sudo.p.exec \"sh -c x\"\n"),
            &["shell-in-exec"],
        ),
        (format!("{module}exec \"sh -c x\"\n"), &[]),
        (format!("{module}sudo.exec \"sh -c x\"\n"), &[]),
        // The session of a group hides the operation in the group alone.
        (
            "group \"g\":\n    sessions:\n        exec: sudo\n    steps:\n        exec.exec \"sh -c x\"\n\nexec \"sh -c x\"\n"
                .to_owned(),
            &["shell-in-exec", "shell-in-exec"],
        ),
        (
            format!("{prelude}defaults for p.exec: readOnly: true\np.exec \"rm a\"\nexec \"git push\"\n"),
            &["suspicious-read-only", "suspicious-read-only"],
        ),
        (
            format!("{module}{prelude}defaults for p.exec: readOnly: true\nexec \"git push\"\n"),
            &[],
        ),
    ] {
        let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
        assert!(parsed.diagnostics.is_empty(), "{source}");
        let found: Vec<_> = rcl_lint::lint(
            &Unit::new(&parsed, &rcl_contract::spec()),
            &Registry::standard(),
            &|name| matches!(name, "shell-in-exec" | "suspicious-read-only"),
            Vec::new(),
        )
        .into_iter()
        .map(|finding| finding.rule)
        .collect();
        assert_eq!(found, rules, "{source}");
    }
}

#[test]
fn an_alias_behind_a_session_is_used() {
    let source =
        "import \"./a.rcl\"\nimport \"./b.rcl\"\nimport \"./read.rcl\"\n\nsudo.a\nfs.read \"x\"\n";
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let found: Vec<_> = rcl_lint::lint(
        &Unit::new(&parsed, &rcl_contract::spec()),
        &Registry::standard(),
        &|name| name == "unused",
        Vec::new(),
    )
    .into_iter()
    .map(|finding| finding.at.line)
    .collect();
    assert_eq!(found, [2, 3]);
}
