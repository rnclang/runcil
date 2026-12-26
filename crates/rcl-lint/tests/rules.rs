//! The rules on sources that the conformance cases leave out or that the
//! check does not accept yet, and the annotations that suppress their
//! advice. The rules run here without the check.

use rcl_contract::Contract;
use rcl_lint::{Level, Registry, UNUSED, Unit, lint, runs};

/// The advice of `rule` and of unused entries on `source`, as the rule,
/// the line and the column.
fn advice(rule: &str, source: &str) -> Vec<(String, u32, u32)> {
    advice_with(rule, source, None)
}

/// [`advice`] with the contract `contract` added to those of the
/// specification.
fn advice_with(rule: &str, source: &str, contract: Option<&str>) -> Vec<(String, u32, u32)> {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let mut contracts = rcl_contract::spec();
    contracts.extend(contract.map(|text| Contract::parse(text).expect("a contract")));
    let runs = |name: &str| (name == rule || name == UNUSED) && runs(name, Level::Advice, true);
    lint(
        &Unit::new(&parsed, &contracts),
        &Registry::standard(),
        &runs,
        Vec::new(),
    )
    .into_iter()
    .map(|f| (f.rule, f.at.line, f.at.column))
    .collect()
}

/// A row: the rule, the source, and the positions of its advice.
type Row = (&'static str, &'static str, &'static [(u32, u32)]);

const ROWS: &[Row] = &[
    (
        "shell-in-exec",
        "exec.read \"sh -c 'uname -a'\"\nlocal.exec [\"/usr/bin/bash\", \"-c\", \"make\"]\n",
        &[(1, 1), (2, 1)],
    ),
    (
        "shell-in-exec",
        "exec:\n    cmd: list[string]:\n        - \"sh\"\n        - \"-c\"\n        - \"make\"\n",
        &[(1, 1)],
    ),
    (
        "shell-in-exec",
        "param shell: string\nparam script: string\n\nexec [shell, \"-c\", \"make\"]\nexec [\"sh\", \"-e\", \"-c\", script]\nexec \"zsh -c make\"\n",
        &[],
    ),
    (
        "shell-in-exec",
        "@[always]:\n    exec \"sh -c make\"\nexec \"make\"\n\n@[on failure]:\n    exec \"bash -c make\"\ngroup \"Build\":\n    steps:\n        exec \"make\"\n",
        &[(2, 5), (6, 5)],
    ),
    (
        "process-for-operation",
        "sh \"sed \\\"\\\\-i\\\" /etc/app.conf\"\n",
        &[],
    ),
    (
        "needless-shell",
        "sh 'make install'\nsh \"echo \\\"build done\\\"\"\nsh as notes:\n    script: \"git log --format=%h\"\n",
        &[(1, 1), (2, 1), (3, 1)],
    ),
    (
        "needless-shell",
        "param prog: string\n\nsh \"$prog --version\"\nsh \"export LANG=C\"\nsh \"echo \\\"$$HOME\\\"\"\nsh \"make ~/app\"\nsh \"echo 'unclosed\"\n",
        &[],
    ),
    (
        "process-for-operation",
        "exec \"/usr/sbin/useradd deploy\"\nexec [\"curl\", \"--output\", \"/tmp/a\", \"https://example.com/a\"]\nsh \"printf 'x\\n' >> /etc/app.conf\"\nexec.read \"systemctl is-active nginx\"\n",
        &[(1, 1), (2, 1), (3, 1), (4, 1)],
    ),
    (
        "process-for-operation",
        "sh 'echo>>/tmp/log'\nsh \"printf x|tee -a /tmp/log\"\n",
        &[(1, 1)],
    ),
    (
        "process-for-operation",
        "sh \"cd /opt && rm -rf build\"\nsh \"echo '>>' > /tmp/marker\"\nexec \"echo done\"\nprobe \"systemctl is-active nginx\"\n",
        &[],
    ),
    (
        "attempts-without-delay",
        "defaults for sh: policy.delay: 1s\n\nexec \"curl https://example.com\", policy.attempts: 3\n\n@[policy.attempts]: 0o5\nexec.read \"curl https://example.com\"\n",
        &[(3, 51), (5, 21)],
    ),
    (
        "attempts-without-delay",
        "defaults for exec: policy.delay: 1s\n\nexec.read \"curl https://example.com\", policy.attempts: 3\nsh \"curl https://example.com\", policy.attempts: 1\n\ngroup \"Check\":\n    defaults: policy.delay: 2s\n    steps:\n        sh \"curl https://example.com\", policy.attempts: 3\n",
        &[],
    ),
    (
        "attempts-without-delay",
        "defaults: policy: {delay: 1s}\n\nexec \"curl https://example.com\", policy: {attempts: 3}\nsh \"curl https://example.com\", policy: {attempts: 3}\n",
        &[],
    ),
    (
        "attempts-without-delay",
        "defaults for sh: policy: {delay: 1s}\n\nexec \"curl https://example.com\", policy: {attempts: 3}\nsh \"curl https://example.com\", policy: {attempts: 3}\nexec \"curl https://example.com\", policy: {attempts: 3, delay: 2s}\n",
        &[(3, 53)],
    ),
    (
        "attempts-without-delay",
        "import \"./check.rcl\"\n\ndefaults: policy.delay: 1s\n\ncheck policy.attempts: 3\nsudo.check policy.attempts: 3\n",
        &[(5, 24), (6, 29)],
    ),
    (
        "camel-case",
        "import \"./old_lib.rcl\"\n\nparams:\n    Region: string\n\ntemplate motd_text:\n    text: \"hi\"\n\nhandler Restart:\n    exec \"make\"\n\nexec \"make\":\n    each: build_dir in [\"a\"]\n",
        &[(1, 8), (4, 5), (6, 10), (9, 9), (13, 11)],
    ),
    (
        "camel-case",
        "values:\n    names: collect\n        each: build_dir in [\"a\"]\n        item: build_dir\n    dirs: [Dir for Dir in [\"b\"]]\n",
        &[(3, 15), (5, 20)],
    ),
    (
        "missing-title",
        "defaults for exec: readOnly: true\n\nexec \"make status\"\nexec \"make install\", readOnly: false\nsh \"make\"\n@[title]: \"Build\"\nexec \"make\"\n\ngroup \"Build\":\n    steps:\n        file \"/etc/app.conf\", content: \"x\"\n",
        &[(4, 1), (5, 1), (11, 9)],
    ),
    (
        "unconditional-process",
        "defaults for exec:\n    args:\n        creates: \"/opt/app\"\n\nexec \"make install\"\nsh \"make\", args.removes: \"/tmp/x\"\nsh \"make\"\n",
        &[(7, 1)],
    ),
    (
        "unconditional-process",
        "defaults for exec: creates: \"/opt/app\"\n\nexec \"make install\"\nsh \"make\", policy.changedWhen: false\nsh \"make\"\nexec \"make\", when: true\nprobe \"make check\"\n\ngroup \"Clean\":\n    defaults for sh: removes: \"/tmp/x\"\n    steps:\n        sh \"rm /tmp/x\"\n        exec \"make\", readOnly: false\n",
        &[(5, 1)],
    ),
    (
        "unused",
        "import \"./lib.rcl\" as lib\n\nvalues:\n    unused: 1\n    host: \"web\"\n\ngroup \"Build\" as build:\n    steps:\n        exec \"make\" as made:\n            env: HOST: host\n\nmessage \"Done\", when: made.succeeded\n",
        &[(1, 23), (4, 5), (7, 18)],
    ),
    (
        "unused",
        "import \"./types.rcl\"\nimport \"./lib.rcl\" as lib\n\nparam server: types.Server\n\nvalues:\n    host: \"web\"\n    port: 80\n\nexec \"make\" as made:\n    output: result.stdout\n\nlib \"$host and $(port)\"\nmessage made.output\n",
        &[],
    ),
    (
        "unused",
        "import \"./child.rcl\" as child\n\nvalues:\n    full: {release: \"r1\"}\n    some: {release: \"r2\"}\n\nchild:\n    forward full\n\nchild:\n    forward some except [release]\n    release: \"r3\"\n",
        &[],
    ),
    (
        "ignored-failure",
        "import \"./lib.rcl\" as lib\n\nexec \"make\" as made:\n    policy.allowFail: not false\n\nexec \"make\", policy.allowFail: false or false\nlib \"x\", policy.allowFail: true\n\ngroup \"Clean\" as clean:\n    policy.allowFail: true\n    steps:\n        exec \"rm -rf /tmp/x\"\n\nmessage \"ok\", when: clean.succeeded\n",
        &[(4, 23), (7, 28)],
    ),
    (
        "untrimmed-stdout",
        "exec \"make\":\n    policy.changedWhen: result.stdout != \"\"\n\nsh \"make\" as built\n\nmessage \"x\", when: (built.stdout) == \"done\"\n",
        &[(2, 25), (6, 20)],
    ),
    (
        "short-form",
        "exec \"make a\", workdir: \"/opt\", env.A: \"1\"\nexec \"make b\", workdir: \"/opt\", env.A: \"1\"\nexec \"make c\", workdir: \"/opt\", env.A: \"1\"\nexec \"make d\", workdir: \"/opt\"\n",
        &[(1, 25)],
    ),
    (
        "short-form",
        "param dir: string\n\nexec \"make a\", workdir: dir\nexec \"make b\", workdir: dir\nexec \"make c\", workdir: dir\nexec \"make a\" as runs:\n    each: d in [\"a\"]\n    output: \"x\"\n\nmessage runs.output.text\n",
        &[],
    ),
    (
        "constant-guard",
        "param enabled: bool\n\ngroup \"Build\":\n    when: len(\"abc\") > 2\n    steps:\n        exec \"make\" when enabled and true\n        exec \"make\", when: \"$enabled\" == \"true\"\n",
        &[(4, 11)],
    ),
    (
        "suspicious-read-only",
        "exec.read \"sed -i s/a/b/ /etc/app.conf\"\nexec.read \"curl -X POST https://example.com/hook\"\nexec.read [\"curl\", \"-O\", \"https://example.com/a.tgz\"]\nprobe \"/usr/bin/docker run --rm alpine true\"\nexec.read \"apt-get -y install nginx\"\n\ngroup \"Check\":\n    defaults for exec: readOnly: true\n    steps:\n        exec \"systemctl stop web\"\n",
        &[(1, 6), (2, 6), (3, 6), (4, 1), (5, 6), (10, 9)],
    ),
    // `args` gives an argument in every place that takes its name.
    (
        "suspicious-read-only",
        "defaults for exec: args.readOnly: true\n\nexec \"git push\"\nexec \"git pull\", readOnly: false\nexec \"git fetch\", args.readOnly: false\n\ngroup \"Nested\":\n    defaults for exec: readOnly: false\n    steps:\n        exec \"git push\"\n",
        &[(3, 1)],
    ),
    (
        "suspicious-read-only",
        "defaults for exec:\n    args:\n        readOnly: true\n\nexec \"git push\"\n",
        &[(5, 1)],
    ),
    (
        "suspicious-read-only",
        "exec \"git push\", args.readOnly: true\nexec:\n    args:\n        cmd: \"git push\"\n        readOnly: true\n",
        &[(1, 33), (5, 19)],
    ),
    (
        "suspicious-read-only",
        "defaults for exec: readOnly: true\n\nparam target: string\n\nexec.read \"apt-get install --simulate nginx\"\nexec.read \"kubectl --dry-run=server delete job demo\"\nexec.read \"curl -X GET https://example.com\"\nexec.read \"systemctl $target restart\"\nsh \"systemctl restart web\", readOnly: true\nexec \"git push\", readOnly: false\nexec.read \"sed s/a/b/ /etc/app.conf\"\n",
        &[],
    ),
    // The block of a declared operation sees no value and no `defaults` of
    // the file, and uses its imports.
    (
        "unused",
        "import \"./lib.rcl\" as lib\nimport \"./other.rcl\" as other\n\noperation build:\n    values:\n        name: \"a\"\n        unused: 1\n    lib.run name\n\nvalues: name: \"b\"\n\nbuild\n",
        &[(2, 25), (7, 9), (10, 9)],
    ),
    (
        "attempts-without-delay",
        "defaults for exec: policy.delay: 1s\n\noperation build:\n    exec \"make\", policy.attempts: 3\n\nexec \"make\", policy.attempts: 3\nbuild\n",
        &[(4, 35)],
    ),
    (
        "missing-title",
        "operation file:\n    directory \"/srv\"\n\nfile\n",
        &[(2, 5)],
    ),
    (
        "missing-title",
        "operation build:\n    @nolint(missing-title): \"The caller has one\"\n    directory \"/srv\"\n\nbuild\n",
        &[],
    ),
    (
        "camel-case",
        "@nolint(camel-case): \"An old name\"\noperation old_name:\n    param second_name: string\n    message second_name\n\nold_name second_name: \"a\"\n",
        &[(3, 11)],
    ),
];

/// A contract with a deprecated operation, a deprecated argument and an
/// argument that takes one item.
const CONTRACT: &str = "contract: 1\nname: case\ncommands:\n  extract:\n    primary: archive\n    changed: computed\n    arguments:\n      archive:\n        type: string\n        required: true\n      dir:\n        type: string\n        deprecated: true\n      names:\n        type: list[string]\n        single: true\n";

#[test]
fn rules_on_sources() {
    for (rule, source, want) in ROWS {
        let got = advice(rule, source);
        let want: Vec<_> = want
            .iter()
            .map(|&(line, column)| ((*rule).to_owned(), line, column))
            .collect();
        assert_eq!(got, want, "{rule} on\n{source}");
    }
}

#[test]
fn rules_that_read_a_contract() {
    let rows: &[Row] = &[(
        "deprecated",
        "extract \"/tmp/a.tgz\":\n    args:\n        dir: \"/opt\"\nextract \"/tmp/a.tgz\":\n    dir: \"/opt\"\n",
        &[(3, 14), (5, 10)],
    )];
    for (rule, source, want) in rows {
        let got = advice_with(rule, source, Some(CONTRACT));
        let want: Vec<_> = want
            .iter()
            .map(|&(line, column)| ((*rule).to_owned(), line, column))
            .collect();
        assert_eq!(got, want, "{rule} on\n{source}");
    }
}

#[test]
fn a_annotation_suppresses_advice_at_another_position_than_its_owner() {
    // camel-case reports at the name, and its advice is about the
    // parameter, which starts at `param`.
    let source = "@nolint(camel-case): \"The name follows the API\"\nparam api_key: string\nparam other_key: string\n\nvalues:\n    @nolint(camel-case): \"The name follows the API\"\n    Base_url: \"https://example.com\"\n";
    assert_eq!(
        advice("camel-case", source),
        [("camel-case".to_owned(), 3, 7)]
    );
}

#[test]
fn a_selector_suppresses_advice_about_its_property_only() {
    let source = "@nolint(attempts-without-delay)[policy.attempts]: \"The service restarts at once\"\nexec \"curl https://example.com\", policy.attempts: 3\n\n@nolint(attempts-without-delay)[cmd]: \"Wrong property\"\nexec \"curl https://example.com\", policy.attempts: 3\n";
    assert_eq!(
        advice("attempts-without-delay", source),
        [
            ("unused-nolint".to_owned(), 4, 9),
            ("attempts-without-delay".to_owned(), 5, 51),
        ]
    );
}

#[test]
fn a_selector_names_an_argument_by_the_path_that_the_source_gives() {
    let source = "@nolint(suspicious-read-only)[args.readOnly]: \"A dry run\"\nexec \"git push\":\n    args:\n        readOnly: true\n";
    assert_eq!(advice("suspicious-read-only", source), []);
}

#[test]
fn a_annotation_in_a_prefix_hook_has_its_owner() {
    let source = "@[always]:\n    @nolint(shell-in-exec): \"The hook needs a shell\"\n    exec \"sh -c make\"\nexec \"make\"\n";
    assert_eq!(advice("shell-in-exec", source), []);
}

#[test]
fn the_advice_of_suspicious_read_only_names_the_program_and_the_action_only() {
    let source = "exec.read \"curl -o /tmp/token-abc https://example.com/a\"\nexec.read \"git commit --message 'token-abc'\"\n";
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let runs = |name: &str| name == "suspicious-read-only";
    let messages: Vec<String> = lint(
        &Unit::new(&parsed, &rcl_contract::spec()),
        &Registry::standard(),
        &runs,
        Vec::new(),
    )
    .into_iter()
    .map(|f| f.message)
    .collect();
    assert_eq!(
        messages,
        [
            "the process is declared read-only, and curl changes a machine",
            "the process is declared read-only, and git commit changes a machine",
        ]
    );
}

#[test]
fn a_name_that_looks_like_a_type_gets_one_of_two_messages() {
    const VALUE: &str =
        "'Server' refers to a value, not a type. Use 'Server {}' to construct a typed record.";
    const FIELD: &str = "'Server' is a field name here, not a type. Quote the field name to make the intent explicit.";
    let types = "type Server:\n    host: string\nparam Server = \"web\"\n";
    for (source, want) in [
        // The value of a key is one name.
        ("values: web: Server\n", &[(4, 14, VALUE)][..]),
        ("deploy server: Server\n", &[(4, 16, VALUE)]),
        ("deploy:\n    env:\n        A: Server\n", &[(6, 12, VALUE)]),
        ("@[title]: Server\ndeploy\n", &[(4, 11, VALUE)]),
        ("output: Server\n", &[(4, 9, VALUE)]),
        (
            "output: {a: Server, b: [{c: Server}]}\n",
            &[(4, 13, VALUE), (4, 29, VALUE)],
        ),
        ("output: Page {first: Server}\n", &[(4, 22, VALUE)]),
        (
            "output: collect\n    each: x in xs\n    item: Server\n",
            &[(6, 11, VALUE)],
        ),
        // A key after a dash, or first on the line of another key.
        ("output:\n    - Server: \"foo\"\n", &[(5, 7, FIELD)]),
        (
            "output: list[any]:\n    - Server:\n          a: 1\n",
            &[(5, 7, FIELD)],
        ),
        (
            "values:\n    web: Server: 80, Client: 1\n",
            &[(5, 10, FIELD)],
        ),
        (
            "deploy:\n    env: Server: Server\n",
            &[(5, 10, FIELD), (5, 18, VALUE)],
        ),
        // Another reading is not the first one that a person expects.
        ("deploy Server\n", &[]),
        ("output: [Server, Server.host]\n", &[]),
        ("output: Server ?? \"a\"\n", &[]),
        ("output: string = Server\n", &[]),
        ("output: {Server}\n", &[]),
        ("output:\n    Server: 1\n", &[]),
        ("output:\n    - Server.port: 1\n", &[]),
        ("output:\n    - a.Server: 1\n", &[]),
        (
            "output:\n    - \"Server\": 1\n    - a: 1\n      Server: 2\n",
            &[],
        ),
        (
            "output: match x\n    \"db\": Server {}\n    else: Server:\n        host: \"a\"\n",
            &[],
        ),
        // The default of a parameter is no value of the rule.
        ("param a = {b: Server}\n", &[]),
    ] {
        let source = format!("{types}{source}");
        let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
        assert!(
            parsed.diagnostics.is_empty(),
            "{source}: {:?}",
            parsed.diagnostics
        );
        let got: Vec<_> = lint(
            &Unit::new(&parsed, &rcl_contract::spec()),
            &Registry::standard(),
            &|name| name == "misleading-type-reference",
            Vec::new(),
        )
        .into_iter()
        .map(|f| (f.at.line, f.at.column, f.message))
        .collect();
        let want: Vec<_> = want.iter().map(|&(l, c, m)| (l, c, m.to_owned())).collect();
        assert_eq!(got, want, "{source}");
    }
}

#[test]
fn a_selector_names_the_property_whose_value_holds_a_misleading_name() {
    let source = "type Server:\n    host: string\n@nolint(misleading-type-reference)[rows]: \"The format has this key\"\ndeploy:\n    rows:\n        - Server: 1\n    more:\n        - Server: 2\n";
    assert_eq!(
        advice("misleading-type-reference", source),
        [("misleading-type-reference".to_owned(), 8, 11)]
    );
}

/// A rule about something that is right in many scenarios is off until a
/// project asks for it (language.md, section 40.6).
#[test]
fn a_rule_has_a_default_level() {
    let off: Vec<&str> = rcl_lint::RULES
        .iter()
        .map(rcl_lint::Rule::name)
        .filter(|name| Level::default_of(name) == Level::Off)
        .collect();
    assert_eq!(off, ["prompt-without-default"]);
    assert_eq!(Level::default_of(UNUSED), Level::Advice);
}

/// The source of a `forward` can have the default of a prompt.
#[test]
fn a_prompt_with_forward_gets_no_advice() {
    let source = "param given: any\n\nprompt \"Name\":\n    forward given\n";
    assert_eq!(advice("prompt-without-default", source), []);
    let source = "prompt \"Name\"\n";
    let want = [("prompt-without-default".to_owned(), 1, 1)];
    assert_eq!(advice("prompt-without-default", source), want);
}
