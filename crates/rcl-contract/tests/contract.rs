//! Tests of the contracts and profiles of the specification.

use rcl_contract::{Contract, Profile};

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
        (cmd.ty.as_str(), cmd.required, cmd.min_items, cmd.command),
        ("list[string]", true, Some(1), true)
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
    assert!(functions.functions.iter().any(|f| f == "trim"));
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
    assert!(!linux.has_operation("core", "fs.read"));
    let all = Profile::all(&rcl_contract::spec());
    assert!(all.has_operation("core", "message"));
}

#[test]
fn an_embedded_contract_preserves_single_on_a_list_argument() {
    let source = "contract: 1\nname: test\ncommands:\n  install:\n    arguments:\n      names:\n        type: list[string]\n        single: true\n";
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
            "contract: 1\nname: x\ncommands:\n  a:\n    primary: b\n",
            "primary argument \"b\"",
        ),
        (
            "contract: 1\nname: x\ncommands:\n  a:\n    arguments:\n      b:\n        type: int\n        minimum: low\n",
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
