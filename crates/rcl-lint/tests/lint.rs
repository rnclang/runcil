//! The owners of advice, the paths of their properties in every layout, and
//! the matching of advice to the entries of `@nolint` (language.md, section
//! 40.6).

use rcl_diag::Position;
use rcl_lint::{Finding, Kind, Registry, locate, owners, suppress, validate};

/// The canonical paths of the properties of the owners of `source`.
fn paths(source: &str) -> Vec<(Kind, Vec<String>)> {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    owners(&parsed.file, &rcl_contract::spec())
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

/// The advice of `findings` on `source` with the fixture rules `rules`.
fn advice(source: &str, rules: &[&str], findings: &[(&str, u32, u32)]) -> Vec<(String, u32, u32)> {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let registry = Registry::with(rules.iter().map(|r| (*r).to_owned()));
    let owners = owners(&parsed.file, &rcl_contract::spec());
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
fn an_entry_that_matches_nothing_is_reported_at_its_symbol() {
    let source = "@nolint(rule-a, rule-b): \"Reason\"\nexec \"make\"\n";
    let got = advice(source, &["rule-a", "rule-b"], &[("rule-a", 2, 1)]);
    assert_eq!(got, [("unused-nolint".to_owned(), 1, 17)]);
}

#[test]
fn a_directive_names_registered_rules_and_given_properties() {
    let source = "@nolint(missing-title, unused-nolint, RCL7016)[env.HOME]: \"Reason\"\n\
                  @[env.PATH]: \"/bin\"\nexec \"make\"\n";
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let owners = owners(&parsed.file, &rcl_contract::spec());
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
