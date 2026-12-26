//! The lint rules that read what the check found out, and the annotations
//! that name an argument of a module.

use rcl_contract::{Contract, Profile, Profiles};
use rcl_lint::{Level, Registry, UNUSED};
use rcl_project::{Limits, Project};

const CONTRACT: &str = "contract: 1\nname: case\ncommands:\n  extract:\n    primary: archive\n    changed: computed\n    arguments:\n      archive:\n        type: string\n        required: true\n      names:\n        type: list[string]\n        single: true\n      rows:\n        type: list[any]\n        single: true\n";

const MODULE: &str = "primary param single names: list[string]\nparam single more: list[string]? = null\nparam single rows: list[any] = []\nparam plain: list[string] = []\n\noutput: len(names) + len(rows) + len(plain) + len(more ?? [])\n";

/// The advice of `rule` and of unused entries on `source`, which can import
/// `install.rcl`, as the lines and the columns.
fn advice(rule: &str, source: &str) -> Vec<(String, u32, u32)> {
    let mut contracts = rcl_contract::spec();
    contracts.push(Contract::parse(CONTRACT).expect("a contract"));
    let target = rcl_contract::Target::new("linux", "amd64").expect("a build target");
    let files = [("install.rcl".to_owned(), MODULE.to_owned())];
    let project = Project::memory(source, &files, &target, Limits::default()).expect("a project");
    let registry = Registry::standard();
    let profiles = Profiles::single(Profile::all(&contracts));
    let checked = project
        .check_with(&contracts, &profiles, &registry)
        .unwrap_or_else(|e| panic!("{e:?} in\n{source}"));
    let runs =
        |name: &str| (name == rule || name == UNUSED) && rcl_lint::runs(name, Level::Advice, true);
    let unit = project.unit(&contracts, Some(&checked));
    rcl_lint::lint(&unit, &registry, &runs, Vec::new())
        .into_iter()
        .map(|f| (f.rule, f.at.line, f.at.column))
        .collect()
}

#[test]
fn rules_that_read_what_the_check_found_out() {
    type Row<'a> = (&'a str, &'a str, &'a [(u32, u32)]);
    let rows: &[Row] = &[
        // S7: an argument of a contract, of a module, of the prelude and of
        // a standard package.
        (
            "short-form",
            "extract \"/tmp/a\", names: [\"a\"]\nextract \"/tmp/a\", names: [\"a\", \"b\"]\nextract \"/tmp/a\":\n    names:\n        - \"a\"\n",
            &[(1, 26)],
        ),
        (
            "short-form",
            "import \"./install.rcl\"\n\ninstall [\"a\"]\nsudo.install [\"a\"], more: [\"b\"], plain: [\"c\"]\ninstall [\"a\", \"b\"], more: null\ninstall:\n    names: [\"a\"]\n",
            &[(3, 9), (4, 14), (4, 27), (7, 12)],
        ),
        (
            "short-form",
            "package [\"nginx\"]\npackage \"nginx\"\n",
            &[(1, 9)],
        ),
        // An element that is a list for the argument needs its brackets.
        (
            "short-form",
            "param names: list[string]\n\nextract \"/tmp/a\", rows: [names]\nextract \"/tmp/a\", rows: [[]]\nextract \"/tmp/a\", rows: [1]\n",
            &[(5, 25)],
        ),
        (
            "exposed-secret",
            "secret token: string\nparam user: string\n\nexec [\"tool\", expose(token), expose(user)]\nexec \"tool $(token |> expose) $(expose(user))\"\nsh \"tool $(expose(\"--token=$token\")) | cat\"\nsudo.exec [\"tool\", (expose(token) if user == \"\" else \"x\")]\n",
            &[(4, 15), (5, 23), (6, 12), (7, 21)],
        ),
        // A mark in a protected sink puts nothing into an argument.
        (
            "exposed-secret",
            "secret token: string\n\nexec \"tool\":\n    env:\n        TOKEN: expose(token)\n",
            &[],
        ),
        (
            "local-in-group",
            "session web: host\n\ngroup \"Outer\":\n    on: web\n    always:\n        local.exec \"date\"\n    steps:\n        group \"Inner\":\n            steps:\n                match 1:\n                    1:\n                        local.exec \"date\"\n                    else:\n                        exec \"date\"\n        exec \"date\"\n\ngroup \"Other\":\n    steps:\n        local.exec \"date\"\n",
            &[(12, 25)],
        ),
    ];
    for (rule, source, want) in rows {
        let want: Vec<_> = want
            .iter()
            .map(|&(line, column)| ((*rule).to_owned(), line, column))
            .collect();
        assert_eq!(advice(rule, source), want, "{rule} on\n{source}");
    }
}

#[test]
fn a_selector_names_the_primary_argument_of_a_module() {
    for source in [
        "import \"./install.rcl\"\n\n@nolint(short-form)[names]: \"One line for each name\"\ninstall [\"a\"]\n",
        "@nolint(short-form)[names]: \"One line for each name\"\npackage [\"a\"]\n",
        "import \"std/apt\"\n\n@nolint(missing-title)[url]: \"Not of this rule\"\napt.repository \"https://example.com\", suite: \"stable\"\n",
        "secret token: string\n\n@nolint(exposed-secret)[cmd]: \"The tool reads no other place\"\nexec [\"tool\", expose(token)]\n",
    ] {
        let rule = if source.contains("exposed") {
            "exposed-secret"
        } else {
            "short-form"
        };
        assert_eq!(advice(rule, source), [], "{source}");
    }
}
