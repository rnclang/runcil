//! The rules that need the syntax, on sources that the conformance cases
//! leave out, and the directives that suppress their advice.

use rcl_lint::{Level, Registry, UNUSED, lint, runs};

/// The advice of `rule` and of unused entries on `source`, as the rule,
/// the line and the column.
fn advice(rule: &str, source: &str) -> Vec<(String, u32, u32)> {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    let runs = |name: &str| (name == rule || name == UNUSED) && runs(name, Level::Advice, true);
    lint(
        &parsed,
        &rcl_contract::spec(),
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
        "import \"./check.rcl\"\n\ndefaults: policy.delay: 1s\n\ncheck policy.attempts: 3\nsudo.check policy.attempts: 3\n",
        &[(5, 24), (6, 29)],
    ),
    (
        "camel-case",
        "import \"./old_lib.rcl\"\n\nparams:\n    Region: string\n\ntemplate motd_text:\n    text: \"hi\"\n\nhandler Restart:\n    exec \"make\"\n\nexec \"make\":\n    each: build_dir in [\"a\"]\n",
        &[(1, 8), (4, 5), (6, 10), (9, 9), (13, 11)],
    ),
];

#[test]
fn rules_of_the_syntax() {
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
fn a_directive_suppresses_advice_at_another_position_than_its_owner() {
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
fn a_directive_in_a_prefix_hook_has_its_owner() {
    let source = "@[always]:\n    @nolint(shell-in-exec): \"The hook needs a shell\"\n    exec \"sh -c make\"\nexec \"make\"\n";
    assert_eq!(advice("shell-in-exec", source), []);
}
