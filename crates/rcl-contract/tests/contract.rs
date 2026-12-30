//! Tests of the contracts and profiles of the specification.

use rcl_contract::{Change, Contract, Limit, Literal, Profile, Profiles, SessionProfile, Value};

#[test]
fn the_contracts_of_the_specification_load() {
    let contracts = rcl_contract::spec();
    let core = contracts
        .iter()
        .find(|c| c.name == "core")
        .expect("the contract core");
    let exec = core.operation("exec").expect("exec");
    assert_eq!(exec.interface.as_deref(), Some("host"));
    assert_eq!(exec.primary.as_deref(), Some("cmd"));
    let cmd = exec.arg("cmd").expect("cmd");
    assert_eq!(
        (cmd.ty.as_str(), cmd.required, cmd.min_items, cmd.literal),
        ("list[string]", true, Some(1), Some(Literal::Command))
    );
    assert_eq!(exec.changed, Change::Unknown);
    assert_eq!(exec.arg("stdin").unwrap().ty, "stream");
    let stream = core.operation("fs.stream").unwrap();
    assert_eq!(stream.result[0].ty, "stream");
    let probe = core.operation("probe").unwrap();
    assert_eq!(probe.form_of.as_deref(), Some("exec"));
    assert_eq!(probe.changed, Change::Never);
    assert_eq!(core.operation("reboot").unwrap().changed, Change::Always);
    let sh = core.operation("sh").unwrap();
    assert_eq!(sh.arg("script").unwrap().literal, Some(Literal::Script));
    let sleep = core.operation("sleep").unwrap();
    assert_eq!(sleep.timeout.as_deref(), Some("none"));
    assert_eq!(
        sleep.arg("duration").unwrap().minimum,
        Some(Limit::Duration("0s".into()))
    );
    let fields: Vec<&str> = exec.result.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(fields, ["stdout", "stderr", "exitCode", "text"]);
    let message = core.operation("message").expect("message");
    assert_eq!(message.interface, None);
    assert_eq!(
        core.interface("host").and_then(|i| i.default.as_deref()),
        Some("local")
    );
    assert_eq!(core.types[0].name, "Error");
    let functions = contracts
        .iter()
        .find(|c| c.name == "functions")
        .expect("the contract functions");
    assert!(functions.function("trim").is_some());
    let parse = &functions.function("parse").unwrap().signatures[0];
    assert_eq!(parse.parameters[0].constraint.as_deref(), Some("scalar"));
    assert!(parse.parameters[0].explicit);
    assert_eq!(parse.returns, parse.parameters[0].name);
    assert_eq!(parse.arguments[0].name, "text");
    assert_eq!(parse.arguments[0].ty, "string");
    let len = &functions.function("len").unwrap().signatures;
    assert_eq!(len.len(), 4);
    assert_eq!(len[0].arguments[0].ty, "string");
    assert_eq!(len[3].arguments[0].ty, "map[T]");
    let render = functions.function("render").unwrap();
    assert!(render.signatures.is_empty());
    assert_eq!(render.rule.as_deref(), Some("render"));
    let indent = &functions.function("json").unwrap().signatures[0].arguments[1];
    assert!(indent.named);
    assert_eq!(indent.default.as_deref(), Some("0"));
    assert_eq!(indent.maximum, Some(16));
    assert_eq!(functions.operations, []);
}

#[test]
fn the_profiles_of_the_specification_load() {
    let names: Vec<String> = rcl_contract::profiles()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["darwin", "linux"]);
    let linux = rcl_contract::profile("linux").expect("linux");
    assert!(linux.has_operation("core", "exec"));
    assert!(linux.has_session("core", "local"));
    assert!(linux.has_operation("core", "fs.read"));
    assert!(!linux.has_operation("other", "exec"));
    let all = Profile::all(&rcl_contract::spec());
    assert!(all.has_operation("core", "message"));
}

#[test]
fn every_session_type_says_where_its_profile_comes_from() {
    let contracts = rcl_contract::spec();
    let session = |name: &str| {
        contracts
            .iter()
            .flat_map(|c| &c.sessions)
            .find(|s| s.name == name)
            .map(|s| s.profile.clone())
    };
    assert_eq!(session("local"), Some(SessionProfile::Build));
    assert_eq!(session("sudo"), Some(SessionProfile::Session("via".into())));
    assert_eq!(session("ssh"), Some(SessionProfile::Argument("os".into())));
    let linux = rcl_contract::profile("linux").unwrap();
    assert_eq!(linux.kernel.as_deref(), Some("Linux"));
    let profiles = Profiles::spec("darwin").unwrap();
    assert_eq!(profiles.program.name, "darwin");
    assert_eq!(
        profiles.named("linux").map(|p| p.name.as_str()),
        Some("linux")
    );
    assert!(profiles.named("windows").is_none());

    let contract = |session: &str| {
        format!("contract: 1\nname: x\nsessions:\n  remote:\n    implements: [host]\n{session}")
    };
    let os = "    arguments:\n      via: {type: \"session[host]\"}\n      os: {type: string, default: a, enum: [a, b]}\n";
    let rows = [
        ("    profile: build\n", Ok(SessionProfile::Build)),
        (
            &format!("    profile: {{session: via}}\n{os}"),
            Ok(SessionProfile::Session("via".into())),
        ),
        (
            &format!("    profile: {{argument: os}}\n{os}"),
            Ok(SessionProfile::Argument("os".into())),
        ),
        ("", Err("the key profile is missing")),
        ("    profile: other\n", Err("must be build")),
        (
            &format!("    profile: {{session: os}}\n{os}"),
            Err("cannot take"),
        ),
        (
            &format!("    profile: {{argument: via}}\n{os}"),
            Err("cannot take"),
        ),
        (
            &format!("    profile: {{argument: host}}\n{os}"),
            Err("no setting"),
        ),
        (
            "    profile: {argument: os}\n    arguments:\n      os: {type: string, default: a}\n",
            Err("cannot take"),
        ),
    ];
    for (session, want) in rows {
        let text = contract(session);
        let got = Contract::parse(&text).map(|c| c.sessions[0].profile.clone());
        match (got, want) {
            (Ok(got), Ok(want)) => assert_eq!(got, want, "{text}"),
            (Err(err), Err(want)) => assert!(err.0.contains(want), "{text}: {err}"),
            (got, want) => panic!("{text}: got {got:?}, want {want:?}"),
        }
    }
}

#[test]
fn an_embedded_contract_preserves_single_on_a_list_argument() {
    let source = "contract: 1\nname: test\ncommands:\n  install:\n    changed: computed\n    arguments:\n      names:\n        type: list[string]\n        single: true\n";
    let node = rcl_contract::yaml::parse(source).unwrap();
    let contract = Contract::from_node(&node).unwrap();
    assert!(
        contract
            .operation("install")
            .unwrap()
            .arg("names")
            .unwrap()
            .single
    );
    assert_eq!(contract, Contract::parse(source).unwrap());
    assert!(Contract::parse(&source.replace("list[string]", "string")).is_err());
    assert!(Contract::parse(&source.replace("true", "yes")).is_err());
}

#[test]
fn broken_files_are_refused() {
    let rows = [
        ("contract: 2\nname: x\n", "format 1"),
        ("contract: 1\nname: x\nextra: 1\n", "unknown key \"extra\""),
        (
            "contract: 1\nname: x\ncommands:\n  a:\n    changed: false\n    primary: b\n",
            "primary argument \"b\"",
        ),
        (
            "contract: 1\nname: x\ncommands:\n  a:\n    changed: false\n    arguments:\n      b:\n        type: int\n        minimum: low\n",
            "a.b.minimum is not an integer",
        ),
        (
            "contract: 1\nname: x\ntypes: {a: 1, a: 2}\n",
            "occurs twice",
        ),
    ];
    for (text, want) in rows {
        let err = Contract::parse(text).expect_err(text);
        assert!(err.0.contains(want), "{text}: {err}");
    }
    let err = Profile::parse("profile: 1\nname: x\ncontracts:\n  core:\n    ops: []\n")
        .expect_err("an unknown key");
    assert!(err.0.contains("unknown key \"ops\""), "{err}");
}

#[test]
fn process_metadata_is_checked_at_load_time() {
    let contract = |fields: &str| format!("contract: 1\nname: x\ncommands:\n  a: {{{fields}}}\n");
    let good =
        contract("changed: computed, timeout: 1m0.5s, arguments: {a: {type: bytes, utf8: true}}");
    let parsed = Contract::parse(&good).unwrap();
    let op = parsed.operation("a").unwrap();
    assert_eq!(op.changed, Change::Computed);
    assert_eq!(op.timeout.as_deref(), Some("1m0.5s"));
    for fields in [
        "timeout: 1m",
        "changed: yes",
        "changed: false, formOf: other",
        "changed: false, timeout: 0.0ms",
        "changed: false, timeout: 1.2",
        "changed: false, arguments: {x: {type: bytes, utf8: false}}",
        "changed: false, arguments: {x: {type: string, utf8: true}}",
        "changed: false, arguments: {x: {type: string, literal: command}}",
        "changed: false, arguments: {x: {type: int, literal: script}}",
        "changed: false, arguments: {x: {type: int, required: true, default: 1}}",
        "changed: false, arguments: {x: {type: duration, minimum: {$duration: 3q}}}",
        "changed: false, arguments: {x: {type: int, default: one}}",
        "changed: false, arguments: {x: {type: bool, default: 1}}",
        "changed: false, arguments: {x: {type: duration, default: 3s}}",
        "changed: false, arguments: {x: {type: duration, default: {$duration: 3q}}}",
        "changed: false, arguments: {x: {type: \"list[int]\", default: 1}}",
        "changed: false, arguments: {x: {type: \"list[int]\", default: [one]}}",
        "changed: false, arguments: {x: {type: \"map[int]\", default: {a: 1}}}",
    ] {
        assert!(Contract::parse(&contract(fields)).is_err(), "{fields}");
    }
}

#[test]
fn the_prelude_lists_modules_that_exist() {
    let manifest = rcl_contract::manifest::prelude();
    assert_eq!(manifest.package, "std/prelude");
    assert!(manifest.operation("file.line").is_some());
    for op in &manifest.operations {
        assert!(
            rcl_contract::manifest::prelude_file(&op.module).is_some(),
            "{}: no module {}",
            op.name,
            op.module
        );
    }
    // Every operation of the prelude that a profile lists is in the
    // manifest.
    for profile in rcl_contract::profiles() {
        for name in &profile.prelude {
            assert!(
                manifest.operation(name).is_some(),
                "{}: {name}",
                profile.name
            );
        }
    }
}

#[test]
fn a_manifest_exports_only_unambiguous_named_strings() {
    use rcl_contract::manifest::Manifest;
    let base = "package: acme/tools\nlanguage: 1\noperations:\n  file.read: {module: ./read.rcl}\n";
    assert!(Manifest::parse(base).unwrap().constants.is_empty());
    let read = |s: &str| Manifest::parse(&format!("{base}constants: {s}\n"));
    let manifest = read("{manager: 'apt', name2: '$name', empty: ''}").unwrap();
    assert_eq!(manifest.constants["manager"], "apt");
    assert_eq!(manifest.constants["name2"], "$name");
    assert_eq!(manifest.constants["empty"], "");
    assert!(manifest.operation("file.read").is_some());
    for bad in [
        "scalar",
        "[]",
        "{x: []}",
        "{x: {}}",
        "{x: a, x: b}",
        "{file: shadow}",
        "{file.read: dotted}",
        "{_x: hidden}",
        "{X: capital}",
        "{x-y: dash}",
        "{1x: digit}",
    ] {
        assert!(read(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_manifest_takes_the_keys_of_std_readme() {
    use rcl_contract::manifest::Manifest;
    let text = "package: acme/tools\nlanguage: 1\noperations:\n  facts:\n    module: ./facts.rcl\n    once: session\n  package:\n    module: ./package.rcl\n    timeout: 30m\n    manages: {kind: acme/tools/tool, key: [user, name], part: true}\n";
    let manifest = Manifest::parse(text).unwrap();
    let facts = manifest.operation("facts").unwrap();
    assert_eq!(
        (facts.module.as_str(), facts.once, facts.timeout.as_deref()),
        ("facts.rcl", true, None)
    );
    let package = manifest.operation("package").unwrap();
    assert_eq!(
        (package.once, package.timeout.as_deref()),
        (false, Some("30m"))
    );
    let manages = package.manages.as_ref().unwrap();
    assert_eq!(
        (manages.kind.as_str(), manages.key.join(" "), manages.part),
        ("acme/tools/tool", "user name".to_owned(), true)
    );
    assert_eq!(facts.manages, None);
    let managing = |value: &str| {
        Manifest::parse(&format!(
            "package: a/b\nlanguage: 1\noperations:\n  x:\n    module: ./x.rcl\n    manages: {value}\n"
        ))
    };
    for good in ["{kind: file, key: [path]}", "{kind: a/b/rule, key: []}"] {
        assert!(managing(good).is_ok(), "{good}");
    }
    for bad in [
        "{kind: rule, key: [path]}",
        "{kind: a/c/rule, key: [path]}",
        "{kind: a/b, key: [path]}",
        "{kind: a/b/, key: [path]}",
        "{kind: a/b/c/d, key: [path]}",
        "{kind: file}",
        "{kind: file, key: path}",
        "{kind: file, key: [path, path]}",
        "{kind: file, key: [path], part: some}",
        "{kind: file, key: [path], whole: true}",
        "file",
    ] {
        assert!(managing(bad).is_err(), "{bad}");
    }
    for bad in [
        "package: a/b\nlanguage: 2\n",
        "package: a/b\nlanguage: 1\nextra: 1\n",
        "package: a/b\nlanguage: 1\noperations:\n  x:\n    module: x.rcl\n",
        "package: a/b\nlanguage: 1\noperations:\n  x:\n    module: ./x.rcl\n    timeout: soon\n",
        "package: a/b\nlanguage: 1\noperations:\n  x:\n    module: ./x.rcl\n    once: run\n",
    ] {
        assert!(Manifest::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_default_has_the_type_of_its_argument() {
    let contracts = rcl_contract::spec();
    for (contract, op, arg, default) in [
        ("core", "exec", "readOnly", Value::Bool(false)),
        ("core", "exec", "okCodes", Value::List(vec![Value::Int(0)])),
        ("core", "sh", "shell", Value::String("sh".to_owned())),
        ("core", "fs.bytes", "limit", Value::Int(1_048_576)),
        (
            "net",
            "http.get",
            "connectTimeout",
            Value::Duration("30s".to_owned()),
        ),
    ] {
        let found = contracts.iter().find(|c| c.name == contract).unwrap();
        let arg = found.operation(op).unwrap().arg(arg).unwrap();
        assert_eq!(arg.default, Some(default), "{op}.{}", arg.name);
    }
}

#[test]
fn a_field_of_a_record_has_a_default_of_its_type() {
    let contracts = rcl_contract::spec();
    let core = contracts.iter().find(|c| c.name == "core").unwrap();
    let host = core.types.iter().find(|t| t.name == "Host").unwrap();
    let defaults: Vec<_> = host
        .fields
        .iter()
        .filter_map(|f| Some((f.name.as_str(), f.default.clone()?)))
        .collect();
    let expected = [
        ("port", Value::Int(22)),
        ("groups", Value::List(Vec::new())),
        ("vars", Value::EmptyMap),
    ];
    assert_eq!(defaults, expected);

    let contract =
        "contract: 1\nname: x\ntypes:\n  T:\n    fields:\n      a: {type: int, default: x}\n";
    assert!(Contract::parse(contract).is_err());
}

#[test]
fn a_field_of_a_record_has_the_limits_of_its_type() {
    let contracts = rcl_contract::spec();
    let core = contracts.iter().find(|c| c.name == "core").unwrap();
    let host = core.types.iter().find(|t| t.name == "Host").unwrap();
    let limits: Vec<_> = host
        .fields
        .iter()
        .filter_map(|f| Some((f.name.as_str(), f.minimum.clone()?, f.maximum.clone()?)))
        .collect();
    assert_eq!(limits, [("port", Limit::Int(1), Limit::Int(65535))]);

    let field = |field: &str| {
        let text =
            format!("contract: 1\nname: x\ntypes:\n  T:\n    fields:\n      a: {{{field}}}\n");
        Contract::parse(&text)
    };
    let contract = field("type: duration, minimum: {$duration: 0s}").unwrap();
    let limit = &contract.types[0].fields[0];
    assert_eq!(limit.minimum, Some(Limit::Duration("0s".into())));
    assert_eq!(limit.maximum, None);
    for (text, want) in [
        ("type: int, minimum: low", "a.minimum is not an integer"),
        (
            "type: duration, maximum: {$duration: 3q}",
            "a.maximum is not a duration",
        ),
        ("type: duration, maximum: 3", "a.maximum is not a mapping"),
    ] {
        let error = field(text).unwrap_err();
        assert!(error.0.contains(want), "{text}: {error}");
    }
}
