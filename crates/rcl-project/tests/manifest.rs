//! `runcil.yaml`, the manifest of a project.

use rcl_lint::Level;
use rcl_project::{Manifest, SecretSource, VaultField, parse_size};

/// The example of project.md, section 2, with more sources of secrets.
const FULL: &str = r#"language: 1

packages:
  acme/login:
    git: https://git.example.com/acme/runcil-login
    version: "^1.2"
  ops/common:
    path: ./packages/common

allow:
  native: [acme/login]

secrets:
  registryToken:
    env: REGISTRY_TOKEN
  deployKey:
    file: keys/deploy
  vaultToken:
    command: ["pass", "show", "infrastructure/vault"]

limits:
  maxFileSize: 64MiB
  maxProjectSize: 1000000

lint:
  unused-nolint: error
  camel-case: off
  shell-in-exec: "advice"
"#;

#[test]
fn every_key() {
    let manifest = Manifest::parse(FULL.as_bytes()).expect("a valid manifest");
    let secrets: Vec<_> = manifest.secrets.into_iter().collect();
    let command = ["pass", "show", "infrastructure/vault"].map(str::to_owned);
    assert_eq!(
        secrets,
        [
            ("deployKey".into(), SecretSource::File("keys/deploy".into())),
            (
                "registryToken".into(),
                SecretSource::Env("REGISTRY_TOKEN".into())
            ),
            ("vaultToken".into(), SecretSource::Command(command.into())),
        ]
    );
    assert_eq!(manifest.max_file_size, Some(64 << 20));
    assert_eq!(manifest.max_project_size, Some(1_000_000));
    assert_eq!(manifest.lint.len(), 3);
    assert_eq!(manifest.lint["unused-nolint"], Level::Error);
    assert_eq!(manifest.lint["camel-case"], Level::Off);
    assert_eq!(manifest.lint["shell-in-exec"], Level::Advice);
}

#[test]
fn only_the_language_is_required() {
    for text in [
        "language: 1",
        "{language: +1}\n",
        "# text\n---\nlanguage: 0x1\n...\n",
    ] {
        assert_eq!(
            Manifest::parse(text.as_bytes()),
            Ok(Manifest::default()),
            "{text:?}"
        );
    }
}

#[test]
fn a_field_of_vault() {
    for (more, kv) in [("", 2), (", kv: 1", 1), (", kv: 2", 2)] {
        let text = format!(
            "language: 1\nsecrets:\n  token:\n    \
             vault: {{mount: team/secret, path: app/db, field: password{more}}}\n"
        );
        let manifest = Manifest::parse(text.as_bytes()).expect("a valid manifest");
        let want = VaultField {
            mount: "team/secret".into(),
            path: "app/db".into(),
            field: "password".into(),
            kv,
        };
        assert_eq!(
            manifest.secrets["token"],
            SecretSource::Vault(want),
            "{more}"
        );
    }
}

#[test]
fn an_alias_stands_for_its_node() {
    let text = "language: 1\nsecrets:\n  one: &source\n    env: ONE\n  two: *source\n";
    let manifest = Manifest::parse(text.as_bytes()).expect("a valid manifest");
    assert_eq!(manifest.secrets["two"], SecretSource::Env("ONE".into()));
}

#[test]
fn a_quoted_or_tagged_scalar_is_a_string() {
    for value in [
        "\"true\"",
        "'5'",
        "!!str 1.4",
        "! 7",
        "yes",
        "off",
        "|-\n      a b",
    ] {
        let text = format!("language: 1\nsecrets:\n  token:\n    env: {value}\n");
        assert!(Manifest::parse(text.as_bytes()).is_ok(), "{value}");
    }
}

/// Each row has the manifest after `language: 1` and the start of each
/// error, with its line, its column, its code and a part of its message.
type Row = (&'static str, &'static [(&'static str, &'static str)]);

fn errors(rows: &[Row]) {
    for (rest, want) in rows {
        let text = format!("language: 1\n{rest}\n");
        let errors = Manifest::parse(text.as_bytes()).expect_err(rest);
        let shown: Vec<_> = errors.iter().map(ToString::to_string).collect();
        assert_eq!(errors.len(), want.len(), "{rest}: {shown:#?}");
        for (shown, (start, part)) in shown.iter().zip(*want) {
            assert!(shown.starts_with(start), "{rest}: {shown}");
            assert!(shown.contains(part), "{rest}: {shown}");
        }
    }
}

#[test]
fn errors_of_the_document() {
    errors(&[
        ("lint: {camel-case: off", &[("3:1: error RCL6101: ", "")]),
        ("limits:\n\tmaxFileSize: 1", &[("3:", "error RCL6101")]),
        ("allow: *none", &[("2:8: error RCL6101: ", "")]),
        (
            "language: 1\nlint:\n  camel-case: off\n  camel-case: error",
            &[
                ("2:1: error RCL6102: ", "language"),
                ("5:3: error RCL6102: ", "camel-case"),
            ],
        ),
        ("---\nlanguage: 1", &[("2:1: error RCL6105: ", "document")]),
        ("? [a]\n: 1", &[("2:3: error RCL6105: ", "scalar")]),
        (
            "secrets:\n  a:\n    env: !secret A\n  b:\n    env: !!seq A",
            &[
                ("4:10: error RCL6105: ", "secret"),
                ("6:10: error RCL6105: ", "another kind"),
            ],
        ),
    ]);
}

#[test]
fn errors_of_the_keys() {
    errors(&[
        (
            "secret:\n  a: {env: A}\nlimit: 1",
            &[
                ("2:1: error RCL6103: ", "secret; the keys are"),
                ("4:1: error RCL6103: ", "limit;"),
            ],
        ),
        (
            "secrets: [a]\nlimits: 5\npackages: x\nallow: 1\nlint: [camel-case]",
            &[
                ("2:10: error RCL6103: ", "secrets is a mapping"),
                ("3:9: error RCL6103: ", "limits"),
                ("4:11: error RCL6103: ", "packages"),
                ("5:8: error RCL6103: ", "allow"),
                ("6:7: error RCL6103: ", "lint"),
            ],
        ),
        // A section without a value is null, not an empty mapping. The place
        // of a value that is not there is the colon.
        ("lint:", &[("2:5: error RCL6103: ", "lint is a mapping")]),
    ]);
}

#[test]
fn errors_of_secrets() {
    errors(&[
        (
            "secrets:\n  a: {}\n  b: {env: B, file: b}\n  c: {keychain: c}",
            &[
                ("3:6: error: ", "one key"),
                ("4:6: error: ", "one key"),
                ("5:7: error RCL6103: ", "env, file, command and vault"),
            ],
        ),
        (
            "secrets:\n  a: {vault: c}\n  b: {vault: {mount: m, name: n}}",
            &[
                ("3:14: error RCL6103: ", "vault is a mapping"),
                ("4:14: error RCL6103: ", "needs the key path"),
                ("4:14: error RCL6103: ", "needs the key field"),
                ("4:25: error RCL6103: ", "mount, path, field and kv"),
            ],
        ),
        (
            "secrets:\n  a: {vault: {mount: /m, path: a//b, field: \"\", kv: 3}}\n  b: {vault: {mount: .., path: a/, field: f, kv: \"2\"}}",
            &[
                ("3:22: error: ", "mount is a path of Vault"),
                ("3:32: error: ", "path is a path of Vault"),
                ("3:45: error: ", "field is empty"),
                ("3:53: error RCL6103: ", "1 or 2"),
                ("4:22: error: ", "mount is a path of Vault"),
                ("4:32: error: ", "path is a path of Vault"),
                ("4:50: error RCL6103: ", "1 or 2"),
            ],
        ),
        (
            "secrets:\n  a-b: {env: A}\n  1a: {env: A}",
            &[("3:3: error: ", "a-b"), ("4:3: error: ", "1a")],
        ),
        (
            "secrets:\n  a: {env: 1}\n  b: {file: true}\n  c: {env: }\n  d: {file: \"\"}\n  e: {env: [A]}",
            &[
                ("3:12: error RCL6103: ", "put 1 in quotes"),
                ("4:13: error RCL6103: ", "put true in quotes"),
                ("5:", "not null"),
                ("6:13: error: ", "empty"),
                ("7:12: error RCL6103: ", "string"),
            ],
        ),
        (
            "secrets:\n  a: {command: pass}\n  b: {command: []}\n  c: {command: [pass, 5]}",
            &[
                ("3:16: error RCL6103: ", "list of strings"),
                ("4:16: error: ", "no program"),
                ("5:23: error RCL6103: ", "put 5 in quotes"),
            ],
        ),
    ]);
}

#[test]
fn errors_of_limits_and_levels() {
    errors(&[
        (
            "limits:\n  maxFileSize: 0\n  maxProjectSize: 5MB",
            &[
                ("3:16: error RCL6103: ", "maxFileSize"),
                ("4:19: error RCL6103: ", "maxProjectSize"),
            ],
        ),
        (
            "limits:\n  maxFileSize: -1\n  maxProjectSize: 1.5\n  maxSize: 1",
            &[
                ("3:16: error RCL6103: ", "maxFileSize"),
                ("4:19: error RCL6103: ", "maxProjectSize"),
                ("5:3: error RCL6103: ", "maxSize"),
            ],
        ),
        (
            "lint:\n  no-such-rule: error\n  camel-case: warn\n  RCL7013: off\n  shell-in-exec: [off]",
            &[
                ("3:3: error: ", "no-such-rule"),
                ("4:15: error: ", "camel-case"),
                ("5:3: error: ", "RCL7013"),
                ("6:18: error: ", "shell-in-exec"),
            ],
        ),
    ]);
}

#[test]
fn errors_of_packages() {
    errors(&[
        (
            "packages:\n  std/apt: {path: ./apt}\n  Acme/login: {path: ./a}\n  login: {path: ./a}\n  a/b/c: {path: ./a}",
            &[
                ("3:3: error: ", "standard package"),
                ("4:3: error: ", "Acme/login"),
                ("5:3: error: ", "login"),
                ("6:3: error: ", "a/b/c"),
            ],
        ),
        (
            "packages:\n  a/a: {git: x}\n  a/b: {git: x, version: \"1\", path: ./x}\n  a/c: {path: x}\n  a/d: {url: x}",
            &[
                ("3:8: error: ", "git and version, or path"),
                ("4:8: error: ", "git and version, or path"),
                ("4:26: error: ", "range"),
                ("5:15: error: ", "./ or ../"),
                ("6:8: error: ", "git and version, or path"),
                ("6:9: error RCL6103: ", "url"),
            ],
        ),
        (
            "packages:\n  a/a: {git: x, version: 1.4}\n  a/b: {git: x, version: ^01}\n  a/c: {git: x, version: ^1.2.3.4}\n  a/d: {git: x, version: 1.4.2}",
            &[
                ("3:26: error RCL6103: ", "put 1.4 in quotes"),
                ("4:26: error: ", "^01"),
                ("5:26: error: ", "^1.2.3.4"),
            ],
        ),
        (
            "allow:\n  native: [acme/login, acme/login, std/apt]\n  foreign: []",
            &[
                ("3:24: error: ", "twice"),
                ("3:36: error: ", "standard package"),
                ("4:3: error RCL6103: ", "foreign"),
            ],
        ),
    ]);
}

#[test]
fn errors_of_the_language() {
    // Rows: the manifest and the start of its only error.
    let rows = [
        ("", "1:1: error RCL6103: the manifest is a mapping"),
        (
            "# no keys\n",
            "1:1: error RCL6103: the manifest is a mapping",
        ),
        (
            "- language\n",
            "1:1: error RCL6103: the manifest is a mapping",
        ),
        (
            "lint: {}\n",
            "1:1: error RCL6103: the key language is missing",
        ),
        ("language: 2\n", "1:11: error: runcil implements"),
        (
            "language: \"1\"\n",
            "1:11: error RCL6103: language is an integer",
        ),
        (
            "language: 1.0\n",
            "1:11: error RCL6103: language is an integer",
        ),
        ("language:\n", "1:9: error RCL6103: language is an integer"),
        (
            "language: 1\ntool: 0.3\n",
            "2:7: error RCL6103: tool is a string: put 0.3 in quotes",
        ),
        (
            "language: 1\ntool: \">=0.3\"\n",
            "2:7: error: \">=0.3\" is no range of versions",
        ),
    ];
    for (text, want) in rows {
        let errors = Manifest::parse(text.as_bytes()).expect_err(text);
        assert_eq!(errors.len(), 1, "{text:?}: {errors:?}");
        let shown = errors[0].to_string();
        assert!(shown.starts_with(want), "{text:?}: {shown}");
    }
    let errors = Manifest::parse(b"language: 1\n# \xff\n").expect_err("no UTF-8");
    assert_eq!(
        errors[0].to_string(),
        "2:3: error RCL6101: the file is not valid UTF-8"
    );
}

/// The table of project.md, section 2.1, with the versions around it.
#[test]
fn the_versions_of_the_tool_that_a_project_accepts() {
    for (range, inside, outside) in [
        ("^1.4", &["1.4.0", "1.99.0"][..], &["1.3.9", "2.0.0"][..]),
        ("^1", &["1.0.0", "1.9.9"], &["0.9.9", "2.0.0"]),
        ("^0.4", &["0.4.0", "0.4.17"], &["0.3.9", "0.5.0", "1.4.0"]),
        ("^0.0.3", &["0.0.3"], &["0.0.2", "0.0.4", "0.1.3"]),
        ("^0.0", &["0.0.0", "0.0.9"], &["0.1.0", "1.0.0"]),
        ("^0", &["0.0.0", "0.9.0"], &["1.0.0"]),
        ("^1.2.3", &["1.2.3", "1.3.0"], &["1.2.2", "2.2.3"]),
        (
            "1.4.2",
            &["1.4.2", "1.4.2-rc.1", "1.4.2+x-y"],
            &["1.4.1", "1.4.3"],
        ),
    ] {
        let text = format!("language: 1\ntool: \"{range}\"\n");
        let parse = |version| Manifest::parse_for(text.as_bytes(), Some(version));
        for version in inside {
            assert!(parse(version).is_ok(), "{range} {version}");
        }
        for version in outside {
            let errors = parse(version).expect_err(version);
            let want = format!(
                "2:7: error RCL2111: the project needs the version {range} of runcil, and this is \
                 {version}"
            );
            let shown: Vec<_> = errors.iter().map(ToString::to_string).collect();
            assert_eq!(shown, [want]);
        }
        // A program that was built before has its tool in it.
        assert!(Manifest::parse_for(text.as_bytes(), None).is_ok());
    }
}

#[test]
fn a_document_that_grows_by_its_aliases_is_too_large() {
    // Every level doubles the nodes of the one before.
    let mut text = String::from("language: 1\nlint:\n  a0: &a0 [x, x]\n");
    for i in 1..40 {
        text.push_str(&format!("  a{i}: &a{i} [*a{0}, *a{0}]\n", i - 1));
    }
    // Every level nests the one before.
    let mut deep = String::from("language: 1\nlint:\n  a0: &a0 [x]\n");
    for i in 1..200 {
        deep.push_str(&format!("  a{i}: &a{i} [*a{}]\n", i - 1));
    }
    let brackets = format!("language: 1\nlint: {}", "[".repeat(100_000));
    for text in [text, deep, brackets] {
        let errors = Manifest::parse(text.as_bytes()).expect_err("too large");
        let code = errors.last().and_then(|e| e.code);
        assert_eq!(code, Some(rcl_diag::Code::LimitExceeded), "{errors:?}");
    }
}

#[test]
fn sizes() {
    let rows = [
        ("1", Some(1)),
        ("1000000", Some(1_000_000)),
        ("7B", Some(7)),
        ("64MiB", Some(64 << 20)),
        ("2TiB", Some(2 << 40)),
        ("0", None),
        ("0MiB", None),
        ("", None),
        ("MiB", None),
        ("1 MiB", None),
        ("1mib", None),
        ("1MB", None),
        ("-1", None),
        ("99999999999999999999", None),
        ("99999999TiB", None),
    ];
    for (text, want) in rows {
        assert_eq!(parse_size(text), want, "{text:?}");
    }
}

#[test]
fn package_ranges_compare_components_without_a_machine_integer_limit() {
    use rcl_project::version_matches;
    for (range, version, expected) in [
        ("^1", "1.9999999999999999999999999.0", true),
        ("^0.0", "0.0.15", true),
        ("^0.0.3", "0.0.4", false),
        ("^0", "0.2.3", true),
        ("^0.00", "0.0.1", false),
        ("^1.10", "1.9.9", false),
        ("^1.10", "1.10.0", true),
        ("^1", "1.0.0-beta", false),
        ("1.2.3", "1.2.03", false),
        (
            "1.18446744073709551616.0",
            "1.18446744073709551617.0",
            false,
        ),
        ("^18446744073709551616", "18446744073709551617.0.0", false),
        ("^1.18446744073709551617", "1.18446744073709551616.0", false),
    ] {
        assert_eq!(
            version_matches(range, version),
            expected,
            "{range} {version}"
        );
    }
}
