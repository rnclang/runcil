//! Tests of the plan and its JSON form.
//!
//! `tests/plans/` holds example plans. Each of them reads and writes back to
//! the same bytes. The plans that this file builds must equal their files;
//! `RCL_UPDATE=1 cargo test -p rcl-plan` writes the files again.

use std::path::{Path, PathBuf};

use rcl_plan::{
    Arg, BinaryOp, BlockFragment, Bound, CliOption, Entry, Expr, ExprKind, Field, Form, Group,
    Handler, Hooks, Invoked, Level, Limit, Manages, MapEntry, Module, Notify, On, Operation, Param,
    Plan, Policy, Pos, Presence, RecordType, Resource, Scenario, Sequence, Session, SessionKind,
    Settings, Step, Type, Values, VarId, VarKind, Variable, Word,
};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/plans")
}

fn at(line: u32, column: u32) -> Pos {
    Pos::new("main.rcl", line, column)
}

fn node(ty: Type, pos: Pos, kind: ExprKind) -> Expr {
    Expr {
        ty,
        at: pos,
        level: Level::Public,
        kind,
    }
}

fn string(pos: Pos, value: &str) -> Expr {
    node(
        Type::String,
        pos,
        ExprKind::String {
            value: value.to_owned(),
        },
    )
}

fn int(pos: Pos, value: i64) -> Expr {
    node(Type::Int, pos, ExprKind::Int { value })
}

fn boolean(pos: Pos, value: bool) -> Expr {
    node(Type::Bool, pos, ExprKind::Bool { value })
}

fn var(ty: Type, pos: Pos, id: VarId) -> Expr {
    node(ty, pos, ExprKind::Var { var: id })
}

fn field(ty: Type, pos: Pos, base: Expr, name: &str, index: u32) -> Expr {
    let kind = ExprKind::Field {
        base: Box::new(base),
        name: name.to_owned(),
        index,
    };
    node(ty, pos, kind)
}

fn binary(ty: Type, pos: Pos, op: BinaryOp, left: Expr, right: Expr) -> Expr {
    let kind = ExprKind::Binary {
        op,
        left: Box::new(left),
        right: Box::new(right),
    };
    node(ty, pos, kind)
}

fn variable(id: VarId, name: &str, kind: VarKind, ty: Type, pos: Pos) -> Variable {
    Variable {
        id,
        name: name.to_owned(),
        kind,
        ty,
        presence: Presence::Present,
        level: Level::Public,
        at: pos,
    }
}

fn op(contract: &str, pos: Pos, result_type: &str) -> Operation {
    Operation {
        contract: contract.to_owned(),
        form: None,
        at: pos,
        tags: Vec::new(),
        target: None,
        result_type: Type::Record(result_type.to_owned()),
        name: None,
        result: None,
        each: None,
        concurrency: None,
        max_failures: None,
        shared_limit: None,
        guard: None,
        title: None,
        policies: Vec::new(),
        args: Vec::new(),
        using: Vec::new(),
        sessions: Vec::new(),
        sensitive: Vec::new(),
        private: false,
        output: None,
        notify: Vec::new(),
        defer_handlers: false,
        hooks: None,
        module: None,
    }
}

fn arg(name: &str, value: Expr) -> Arg {
    Arg {
        name: name.to_owned(),
        at: value.at.clone(),
        value,
    }
}

fn plan(types: Vec<RecordType>, variables: Vec<Variable>, scenario: Scenario) -> Plan {
    Plan {
        tags: Vec::new(),
        origins: Default::default(),
        version: rcl_plan::VERSION,
        files: vec!["main.rcl".into()],
        sources: Vec::new(),
        resources: Vec::new(),
        templates: Vec::new(),
        types,
        variables,
        scenario,
        modules: Vec::new(),
        command_line: Vec::new(),
        hosts: None,
    }
}

fn scenario(steps: Vec<Step>) -> Scenario {
    Scenario {
        sessions: Vec::new(),
        file: "main.rcl".into(),
        tags: Vec::new(),
        params: Vec::new(),
        secrets: Vec::new(),
        steps,
        handlers: Vec::new(),
        output: None,
    }
}

fn f(name: &str, ty: Type, optional: bool) -> Field {
    Field {
        optional,
        ..Field::new(name, ty)
    }
}

/// The record types of the results of `message` and `exec`, and of the
/// type `Error` of the contract `core`. `output` is the type of the output
/// of an `exec`, if it has one.
fn result_types(output: Option<Type>) -> Vec<RecordType> {
    let common = |output: Option<&Type>| {
        let mut fields = vec![
            f("status", Type::String, false),
            f("outcome", Type::String, false),
            f("succeeded", Type::Bool, false),
            f("failed", Type::Bool, false),
            f("skipped", Type::Bool, false),
            f("changed", Type::nullable(Type::Bool), false),
            f("attempts", Type::Int, false),
            f("duration", Type::Duration, false),
            f(
                "error",
                Type::nullable(Type::Record("core/Error".into())),
                false,
            ),
        ];
        if let Some(ty) = output {
            fields.push(f("output", ty.clone(), true));
        }
        fields
    };
    let exec = |output: Option<&Type>| {
        let mut fields = common(output);
        fields.extend([
            f("stdout", Type::String, true),
            f("stderr", Type::String, true),
            f("exitCode", Type::nullable(Type::Int), true),
            f("text", Type::String, true),
        ]);
        fields
    };
    let mut types = vec![
        RecordType {
            name: "core/Error".into(),
            fields: vec![
                f("code", Type::String, false),
                f("name", Type::String, false),
                f("message", Type::String, false),
            ],
        },
        RecordType {
            name: "core/exec.result".into(),
            fields: exec(None),
        },
    ];
    if let Some(ty) = &output {
        types.push(RecordType {
            name: format!("core/exec.result({ty})"),
            fields: exec(Some(ty)),
        });
    }
    types.push(RecordType {
        name: "core/message.result".into(),
        fields: common(None),
    });
    types
}

/// `message "Hello"`
fn message() -> Plan {
    let mut message = op("core/message", at(1, 1), "core/message.result");
    message.args.push(arg("text", string(at(1, 9), "Hello")));
    let mut types = result_types(None);
    types.retain(|t| t.name != "core/exec.result");
    plan(
        types,
        Vec::new(),
        scenario(vec![Step::Operation(Box::new(message))]),
    )
}

/// ```text
/// ## The name of the host.
/// param name: string
/// param restart: bool = false
///
/// values: unit: "app-$name"
///
/// @[title]: "Restarting $unit"
/// exec "systemctl restart $unit" as restarted, when: restart
///
/// exec ["hostname"] as host:
///     env:
///         "LANG": "C"
///     output: result.text
///
/// message "$(host.output): $(restarted.skipped)"
///
/// output: host.output + "." + unit
/// ```
fn hello() -> Plan {
    let output = Type::String;
    let exec = Type::Record("core/exec.result".into());
    let exec_out = Type::Record("core/exec.result(string)".into());
    let variables = vec![
        variable(0, "name", VarKind::Param, Type::String, at(2, 7)),
        variable(1, "restart", VarKind::Param, Type::Bool, at(3, 7)),
        variable(2, "unit", VarKind::Value, Type::String, at(5, 9)),
        variable(3, "restarted", VarKind::Result, exec.clone(), at(8, 35)),
        variable(4, "host", VarKind::Result, exec_out.clone(), at(10, 22)),
        variable(
            5,
            "result",
            VarKind::ResultBinding,
            exec.clone(),
            at(13, 13),
        ),
    ];
    let unit = Step::Values(Values {
        at: at(5, 1),
        entries: vec![Entry {
            var: 2,
            value: node(
                Type::String,
                at(5, 15),
                ExprKind::Text {
                    parts: vec![string(at(5, 16), "app-"), var(Type::String, at(5, 21), 0)],
                },
            ),
        }],
    });
    let mut restart = op("core/exec", at(8, 1), "core/exec.result");
    restart.name = Some(3);
    restart.guard = Some(var(Type::Bool, at(8, 54), 1));
    restart.title = Some(node(
        Type::String,
        at(7, 11),
        ExprKind::Text {
            parts: vec![
                string(at(7, 12), "Restarting "),
                var(Type::String, at(7, 24), 2),
            ],
        },
    ));
    let words = vec![
        Word {
            spread: false,
            value: string(at(8, 7), "systemctl"),
        },
        Word {
            spread: false,
            value: string(at(8, 17), "restart"),
        },
        Word {
            spread: false,
            value: node(
                Type::String,
                at(8, 25),
                ExprKind::Text {
                    parts: vec![var(Type::String, at(8, 26), 2)],
                },
            ),
        },
    ];
    let cmd = node(
        Type::list(Type::String),
        at(8, 6),
        ExprKind::Command { words },
    );
    restart.args.push(arg("cmd", cmd));
    let mut host = op("core/exec", at(10, 1), "core/exec.result(string)");
    host.name = Some(4);
    host.result = Some(5);
    let list = node(
        Type::list(Type::String),
        at(10, 6),
        ExprKind::List {
            items: vec![string(at(10, 7), "hostname")],
        },
    );
    host.args.push(arg("cmd", list));
    let env = node(
        Type::map(Type::String),
        at(12, 9),
        ExprKind::Map {
            entries: vec![MapEntry {
                key: string(at(12, 9), "LANG"),
                value: string(at(12, 17), "C"),
            }],
        },
    );
    host.args.push(arg("env", env));
    host.output = Some(field(
        Type::String,
        at(13, 20),
        var(exec.clone(), at(13, 13), 5),
        "text",
        12,
    ));
    let mut message = op("core/message", at(15, 1), "core/message.result");
    let text = node(
        Type::String,
        at(15, 9),
        ExprKind::Text {
            parts: vec![
                field(
                    Type::String,
                    at(15, 17),
                    var(exec_out.clone(), at(15, 12), 4),
                    "output",
                    9,
                ),
                string(at(15, 25), ": "),
                field(
                    Type::Bool,
                    at(15, 39),
                    var(exec, at(15, 29), 3),
                    "skipped",
                    4,
                ),
            ],
        },
    );
    message.args.push(arg("text", text));
    let host_output = field(
        Type::String,
        at(17, 14),
        var(exec_out, at(17, 9), 4),
        "output",
        9,
    );
    let dot = binary(
        Type::String,
        at(17, 21),
        BinaryOp::Concat,
        host_output,
        string(at(17, 23), "."),
    );
    let mut scenario = scenario(vec![
        unit,
        Step::Operation(Box::new(restart)),
        Step::Operation(Box::new(host)),
        Step::Operation(Box::new(message)),
    ]);
    scenario.params = vec![
        Param {
            var: 0,
            default: None,
            reads: Vec::new(),
        },
        Param {
            var: 1,
            default: Some(boolean(at(3, 23), false)),
            reads: Vec::new(),
        },
    ];
    scenario.output = Some(binary(
        Type::String,
        at(17, 27),
        BinaryOp::Concat,
        dot,
        var(Type::String, at(17, 29), 2),
    ));
    let mut plan = plan(result_types(Some(output)), variables, scenario);
    plan.command_line = vec![
        CliOption {
            param: 0,
            option: "name".into(),
            primary: false,
            doc: Some("The name of the host.".into()),
            default_text: None,
        },
        CliOption {
            param: 1,
            option: "restart".into(),
            primary: false,
            doc: None,
            default_text: Some("false".into()),
        },
    ];
    plan
}

/// ```text
/// param count: int = 2
///
/// values:
///     packages: ["nginx", "curl"]
///     more: count + 1
///
/// exec "apt-get install --yes $packages" as install:
///     when: not (more == 3) and count != 0 or false
///     okCodes: [0, 100]
/// ```
///
/// With a resource, which slice 1 cannot declare, to show its form.
fn operators() -> Plan {
    let exec = Type::Record("core/exec.result".into());
    let strings = Type::list(Type::String);
    let variables = vec![
        variable(0, "count", VarKind::Param, Type::Int, at(1, 7)),
        variable(1, "packages", VarKind::Value, strings.clone(), at(4, 5)),
        variable(2, "more", VarKind::Value, Type::Int, at(5, 5)),
        variable(3, "install", VarKind::Result, exec, at(7, 42)),
    ];
    let values = Step::Values(Values {
        at: at(3, 1),
        entries: vec![
            Entry {
                var: 1,
                value: node(
                    strings.clone(),
                    at(4, 15),
                    ExprKind::List {
                        items: vec![string(at(4, 16), "nginx"), string(at(4, 25), "curl")],
                    },
                ),
            },
            Entry {
                var: 2,
                value: binary(
                    Type::Int,
                    at(5, 17),
                    BinaryOp::Add,
                    var(Type::Int, at(5, 11), 0),
                    int(at(5, 19), 1),
                ),
            },
        ],
    });
    let mut install = op("core/exec", at(7, 1), "core/exec.result");
    install.name = Some(3);
    let eq = binary(
        Type::Bool,
        at(8, 21),
        BinaryOp::Eq,
        var(Type::Int, at(8, 16), 2),
        int(at(8, 24), 3),
    );
    let not = node(
        Type::Bool,
        at(8, 11),
        ExprKind::Not {
            operand: Box::new(eq),
        },
    );
    let ne = binary(
        Type::Bool,
        at(8, 37),
        BinaryOp::Ne,
        var(Type::Int, at(8, 31), 0),
        int(at(8, 40), 0),
    );
    let and = binary(Type::Bool, at(8, 27), BinaryOp::And, not, ne);
    install.guard = Some(binary(
        Type::Bool,
        at(8, 42),
        BinaryOp::Or,
        and,
        boolean(at(8, 45), false),
    ));
    let words = ["apt-get", "install", "--yes"]
        .into_iter()
        .zip([7, 15, 23])
        .map(|(text, column)| Word {
            spread: false,
            value: string(at(7, column), text),
        })
        .chain([Word {
            spread: true,
            value: var(strings.clone(), at(7, 30), 1),
        }])
        .collect();
    install.args.push(arg(
        "cmd",
        node(strings, at(7, 6), ExprKind::Command { words }),
    ));
    let codes = node(
        Type::list(Type::Int),
        at(9, 14),
        ExprKind::List {
            items: vec![int(at(9, 15), 0), int(at(9, 18), 100)],
        },
    );
    install.args.push(arg("okCodes", codes));
    let mut scenario = scenario(vec![values, Step::Operation(Box::new(install))]);
    scenario.params = vec![Param {
        var: 0,
        default: Some(int(at(1, 20), 2)),
        reads: Vec::new(),
    }];
    let mut types = result_types(None);
    types.retain(|t| t.name != "core/message.result");
    let mut plan = plan(types, variables, scenario);
    plan.resources = vec![Resource {
        path: "files/app.conf".into(),
        size: 42,
        sha256: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
    }];
    plan.command_line = vec![CliOption {
        param: 0,
        option: "count".into(),
        primary: false,
        doc: None,
        default_text: Some("2".into()),
    }];
    plan
}

#[test]
fn built_plans_equal_their_files() {
    let rows: [(&str, Plan); 3] = [
        ("message", message()),
        ("hello", hello()),
        ("operators", operators()),
    ];
    let update = std::env::var_os("RCL_UPDATE").is_some();
    for (name, plan) in rows {
        assert_eq!(plan.validate(), Ok(()), "{name}");
        let path = dir().join(format!("{name}.json"));
        let json = plan.to_json();
        if update {
            std::fs::write(&path, &json).expect("the plan is written");
        }
        let file = std::fs::read_to_string(&path).expect("the plan file exists");
        assert_eq!(json, file, "{name}");
        assert_eq!(Plan::from_json(&file), Ok(plan), "{name}");
    }
}

#[test]
fn every_plan_writes_back_to_the_same_bytes() {
    let mut count = 0;
    for entry in std::fs::read_dir(dir()).expect("tests/plans exists") {
        let path = entry.expect("an entry").path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("the plan is read");
        let plan = Plan::from_json(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(plan.to_json(), text, "{}", path.display());
        count += 1;
    }
    assert!(count >= 3, "found {count} plans");
}

#[test]
fn block_fragment_rows_are_validated() {
    let list = node(
        Type::list(Type::String),
        at(1, 1),
        ExprKind::List {
            items: vec![string(at(1, 1), "x")],
        },
    );
    let block =
        |parts, fragments| node(Type::String, at(1, 1), ExprKind::Block { parts, fragments });
    let row = || BlockFragment {
        index: 1,
        indent: "  ".into(),
        line_feed: true,
        separator: false,
    };
    let separated = || BlockFragment {
        separator: true,
        ..row()
    };
    let mut plan = message();
    for (parts, fragments) in [
        (vec![string(at(1, 1), "a"), list.clone()], vec![row()]),
        (
            vec![string(at(1, 1), "a"), list.clone(), string(at(1, 1), ",")],
            vec![separated()],
        ),
        (
            vec![
                string(at(1, 1), "a"),
                list.clone(),
                string(at(1, 1), ","),
                list.clone(),
            ],
            vec![separated(), BlockFragment { index: 3, ..row() }],
        ),
    ] {
        plan.scenario.output = Some(block(parts, fragments));
        plan.validate().unwrap();
        let json = plan.to_json();
        assert_eq!(Plan::from_json(&json).unwrap(), plan);
    }
    for (parts, fragments) in [
        (vec![string(at(1, 1), "a"), list.clone()], vec![separated()]),
        (
            vec![string(at(1, 1), "a"), list.clone(), list.clone()],
            vec![separated()],
        ),
        (
            vec![
                string(at(1, 1), "a"),
                list.clone(),
                string(at(1, 1), ","),
                list.clone(),
            ],
            vec![separated(), BlockFragment { index: 2, ..row() }],
        ),
        (vec![string(at(1, 1), "a"), list.clone()], vec![]),
        (
            vec![string(at(1, 1), "a"), list.clone()],
            vec![BlockFragment { index: 2, ..row() }],
        ),
        (
            vec![string(at(1, 1), "a"), list.clone()],
            vec![row(), row()],
        ),
        (
            vec![string(at(1, 1), "a"), list.clone()],
            vec![BlockFragment {
                indent: "\t".into(),
                ..row()
            }],
        ),
        (vec![list.clone(), list.clone()], vec![row()]),
        (
            vec![string(at(1, 1), "a"), string(at(1, 1), "b")],
            vec![row()],
        ),
    ] {
        plan.scenario.output = Some(block(parts, fragments));
        assert!(plan.validate().is_err());
    }
}

#[test]
fn collect_shape_and_local_types_are_validated() {
    let mut plan = message();
    plan.variables
        .push(variable(0, "x", VarKind::Collect, Type::Int, at(2, 11)));
    let source = node(
        Type::list(Type::Int),
        at(2, 16),
        ExprKind::List {
            items: vec![int(at(2, 17), 1)],
        },
    );
    let collect = |source: Expr, when: Option<Expr>, item: Expr, ty: Type| {
        node(
            ty,
            at(2, 1),
            ExprKind::Collect {
                source: Box::new(source),
                first: None,
                element: 0,
                when: when.map(Box::new),
                key: None,
                item: Box::new(item),
            },
        )
    };
    let item = var(Type::Int, at(3, 11), 0);
    plan.scenario.output = Some(collect(
        source.clone(),
        None,
        item.clone(),
        Type::list(Type::Int),
    ));
    plan.validate().unwrap();
    assert_eq!(Plan::from_json(&plan.to_json()).unwrap(), plan);

    for bad in [
        collect(int(at(2, 16), 1), None, item.clone(), Type::list(Type::Int)),
        collect(
            source.clone(),
            Some(int(at(3, 11), 1)),
            item.clone(),
            Type::list(Type::Int),
        ),
        collect(source.clone(), None, item.clone(), Type::map(Type::Int)),
    ] {
        plan.scenario.output = Some(bad);
        assert!(plan.validate().is_err());
    }
    plan.scenario.output = Some(collect(source, None, item, Type::list(Type::Int)));
    plan.variables[0].ty = Type::String;
    assert!(plan.validate().is_err());

    plan.variables[0].ty = Type::Int;
    plan.scenario.output = Some(var(Type::Int, at(4, 1), 0));
    assert!(
        plan.validate()
            .unwrap_err()
            .to_string()
            .contains("outside its scope")
    );

    let unbound_source = node(
        Type::list(Type::Int),
        at(2, 16),
        ExprKind::List {
            items: vec![var(Type::Int, at(2, 17), 0)],
        },
    );
    plan.scenario.output = Some(collect(
        unbound_source,
        None,
        var(Type::Int, at(3, 11), 0),
        Type::list(Type::Int),
    ));
    assert!(
        plan.validate()
            .unwrap_err()
            .to_string()
            .contains("outside its scope")
    );
}

#[test]
fn invalid_plans_are_refused() {
    type Change = fn(&mut Plan);
    let rows: [(&str, Change, &str); 28] = [
        ("another version", |p| p.version = 1, "version 1 is not 0"),
        (
            "a default that reads itself",
            |p| p.scenario.params[1].reads = vec![1],
            "reads invalid parameters",
        ),
        (
            "a required parameter that reads another",
            |p| p.scenario.params[0].reads = vec![1],
            "reads invalid parameters",
        ),
        (
            "reads out of their order",
            |p| {
                let param = p.scenario.params[0].clone();
                p.scenario.params.push(param);
                p.scenario.params[1].reads = vec![2, 0];
            },
            "reads invalid parameters",
        ),
        (
            "a default deadline of a module that is no operation",
            |p| {
                p.modules.push(Module {
                    id: 0,
                    variables: Vec::new(),
                    scenario: scenario(Vec::new()),
                });
                let Some(Step::Operation(op)) = p.scenario.steps.get_mut(1) else {
                    unreachable!("the second step is an operation");
                };
                op.contract = String::new();
                op.module = Some(Invoked {
                    module: 0,
                    name: "lib".into(),
                    operation: false,
                    timeout: Some(node(
                        Type::Duration,
                        at(1, 1),
                        ExprKind::Duration { nanos: 1 },
                    )),
                    once: false,
                    manages: None,
                });
            },
            "has an invalid default deadline",
        ),
        (
            "once for a module that is no operation",
            |p| {
                p.modules.push(Module {
                    id: 0,
                    variables: Vec::new(),
                    scenario: scenario(Vec::new()),
                });
                let Some(Step::Operation(op)) = p.scenario.steps.get_mut(1) else {
                    unreachable!("the second step is an operation");
                };
                op.contract = String::new();
                op.module = Some(Invoked {
                    module: 0,
                    name: "lib".into(),
                    operation: false,
                    timeout: None,
                    once: true,
                    manages: None,
                });
            },
            "is performed once but is no operation",
        ),
        (
            "a thing that no parameter names",
            |p| {
                p.modules.push(Module {
                    id: 0,
                    variables: Vec::new(),
                    scenario: scenario(Vec::new()),
                });
                let Some(Step::Operation(op)) = p.scenario.steps.get_mut(1) else {
                    unreachable!("the second step is an operation");
                };
                op.contract = String::new();
                op.module = Some(Invoked {
                    module: 0,
                    name: "lib".into(),
                    operation: true,
                    timeout: None,
                    once: false,
                    manages: Some(Manages {
                        kind: "file".into(),
                        key: vec!["path".into()],
                        part: false,
                    }),
                });
            },
            "manages a thing that no parameter names",
        ),
        (
            "a file twice",
            |p| p.files.push("main.rcl".into()),
            "listed twice",
        ),
        (
            "a position in another file",
            |p| p.variables[0].at = Pos::new("other.rcl", 1, 1),
            "other.rcl:1:1 names a file",
        ),
        (
            "a session in another file",
            |p| {
                let mut session = session(0, SessionKind::Undeclared, "sudo", None);
                session.at = Pos::new("other.rcl", 2, 5);
                p.scenario.sessions.push(session);
            },
            "other.rcl:2:5 names a file",
        ),
        (
            "an identifier that is not the index",
            |p| p.variables[1].id = 7,
            "index 1 has the identifier 7",
        ),
        (
            "a reference to no variable",
            |p| p.scenario.params[0].var = 99,
            "no variable has the identifier 99",
        ),
        (
            "a parameter that is a value",
            |p| p.scenario.params[0].var = 2,
            "is a Value, not a Param",
        ),
        (
            "a record type twice",
            |p| p.types.push(p.types[0].clone()),
            "declared twice",
        ),
        (
            "a type that is not declared",
            |p| p.types.retain(|t| t.name != "core/Error"),
            "\"core/Error\" is not declared",
        ),
        (
            "a field at another index",
            |p| {
                let Some(Step::Operation(op)) = p.scenario.steps.get_mut(2) else {
                    unreachable!("the third step is an operation");
                };
                let Some(Expr {
                    level: Level::Public,
                    kind: ExprKind::Field { index, .. },
                    ..
                }) = &mut op.output
                else {
                    unreachable!("the output reads a field");
                };
                *index = 15;
            },
            "reads the field \"text\" at 15",
        ),
        (
            "an option twice",
            |p| p.command_line[1].option = "name".into(),
            "option \"name\" occurs twice",
        ),
        (
            "an operation without a contract",
            |p| {
                let Some(Step::Operation(op)) = p.scenario.steps.get_mut(1) else {
                    unreachable!("the second step is an operation");
                };
                op.contract = "exec".into();
            },
            "\"exec\" is no name of an operation",
        ),
        (
            "sh, which is an exec in the plan",
            |p| operation(p).contract = "core/sh".into(),
            "names core/sh, a form of core/exec",
        ),
        (
            "probe without exec",
            |p| operation(p).contract = "core/probe".into(),
            "names core/probe, a form of core/exec",
        ),
        (
            "a probe that is no exec",
            |p| {
                let op = operation(p);
                op.contract = "core/message".into();
                op.form = Some(Form::Probe);
            },
            "is no valid probe",
        ),
        (
            "a probe with codes",
            |p| {
                let op = operation(p);
                op.form = Some(Form::Probe);
                op.args.push(Arg {
                    name: "okCodes".into(),
                    at: at(1, 1),
                    value: int(at(1, 1), 0),
                });
            },
            "is no valid probe",
        ),
        (
            "an invocation of an unknown module",
            |p| {
                let Some(Step::Operation(op)) = p.scenario.steps.get_mut(1) else {
                    unreachable!("the second step is an operation");
                };
                op.contract = String::new();
                op.module = Some(Invoked {
                    module: 3,
                    name: "lib".into(),
                    operation: false,
                    timeout: None,
                    once: false,
                    manages: None,
                });
            },
            "invokes an unknown module",
        ),
        (
            "an invocation of a module and an operation",
            |p| {
                let Some(Step::Operation(op)) = p.scenario.steps.get_mut(1) else {
                    unreachable!("the second step is an operation");
                };
                op.module = Some(Invoked {
                    module: 0,
                    name: "lib".into(),
                    operation: false,
                    timeout: None,
                    once: false,
                    manages: None,
                });
            },
            "names both a module and an operation",
        ),
        (
            "a module at another index",
            |p| {
                p.modules.push(Module {
                    id: 4,
                    variables: Vec::new(),
                    scenario: scenario(Vec::new()),
                })
            },
            "the module at index 0 has the identifier 4",
        ),
        (
            "a resource without a digest",
            |p| {
                p.resources.push(Resource {
                    path: "a".into(),
                    size: 1,
                    sha256: "ABC".into(),
                })
            },
            "no digest",
        ),
        (
            "a key of a map that is no string",
            |p| map_entries(p)[0].key = int(at(12, 9), 1),
            "main.rcl:12:9: a key of a map has the type int, not string",
        ),
        (
            "a key of a map twice",
            |p| {
                let entries = map_entries(p);
                entries.push(entries[0].clone());
            },
            "has the key \"LANG\" twice",
        ),
    ];
    for (case, change, want) in rows {
        let mut plan = hello();
        change(&mut plan);
        let err = plan.validate().expect_err(case);
        assert!(err.0.contains(want), "{case}: {err}");
        let err = Plan::from_json(&plan.to_json()).expect_err(case);
        assert!(err.0.contains(want), "{case}: {err}");
    }
}

/// The operation of [`message`].
fn message_op(plan: &mut Plan) -> &mut Operation {
    let Some(Step::Operation(op)) = plan.scenario.steps.get_mut(0) else {
        unreachable!("the first step is an operation");
    };
    op
}

/// A handler that writes a message.
fn handler(id: u32, line: u32) -> Handler {
    let mut text = op("core/message", at(line, 5), "core/message.result");
    text.args.push(arg("text", string(at(line, 13), "restart")));
    Handler {
        id,
        name: format!("h{id}"),
        at: at(line, 9),
        steps: Sequence {
            at: at(line, 9),
            sessions: Vec::new(),
            steps: vec![Step::Operation(Box::new(text))],
            handlers: Vec::new(),
            output: None,
        },
    }
}

fn session(id: u32, kind: SessionKind, name: &str, via: Option<u32>) -> Session {
    Session {
        id,
        kind,
        name: name.into(),
        ty: "core/sudo".into(),
        via,
        profile: None,
        kernel: None,
        at: at(1, 1),
    }
}

/// The settings of a managed session, which gives none.
fn settings(session: u32) -> Step {
    Step::Session(Settings {
        session,
        args: Vec::new(),
    })
}

/// A group on a session of its own. Session 0 belongs to the scenario, and
/// the message of the plan works on it.
fn group_on_a_session() -> Plan {
    let mut plan = message();
    let ty = Type::Record("core/message.result".into());
    plan.scenario.sessions = vec![
        session(0, SessionKind::Managed, "root", None),
        session(1, SessionKind::Undeclared, "sudo", None),
    ];
    message_op(&mut plan).target = Some(0);
    plan.scenario.steps.insert(0, settings(0));
    let hook = |target| {
        let mut op = op("core/message", at(8, 9), "core/message.result");
        op.args.push(arg("text", string(at(8, 17), "done")));
        op.target = Some(target);
        Sequence {
            at: at(8, 5),
            sessions: vec![session(target, SessionKind::Undeclared, "sudo", None)],
            steps: vec![Step::Operation(Box::new(op))],
            handlers: Vec::new(),
            output: None,
        }
    };
    plan.scenario.steps.push(Step::Group(Box::new(Group {
        tags: Vec::new(),
        at: at(3, 1),
        result_type: ty,
        name: None,
        each: None,
        concurrency: None,
        max_failures: None,
        shared_limit: None,
        guard: None,
        title: string(at(3, 7), "as app"),
        policies: Vec::new(),
        on: Some(On {
            session: 2,
            at: at(4, 9),
        }),
        steps: Sequence {
            at: at(5, 5),
            sessions: vec![session(2, SessionKind::Managed, "app", Some(1))],
            steps: vec![settings(2)],
            handlers: Vec::new(),
            output: None,
        },
        defer_handlers: false,
        hooks: Some(Hooks {
            result: None,
            on_failure: None,
            always: Some(hook(3)),
        }),
    })));
    plan
}

#[test]
fn the_sessions_of_each_sequence_are_validated() {
    fn group(plan: &mut Plan) -> &mut Group {
        let Some(Step::Group(group)) = plan.scenario.steps.last_mut() else {
            unreachable!("the last step is a group");
        };
        group
    }
    let valid = group_on_a_session();
    valid.validate().unwrap();
    assert_eq!(Plan::from_json(&valid.to_json()).as_ref(), Ok(&valid));

    type Change = fn(&mut Plan);
    let rows: [(&str, Change, &str); 11] = [
        (
            "two sessions with one identifier",
            |p| group(p).steps.sessions[0].id = 0,
            "the identifier of another session",
        ),
        (
            "a session that works through a later one",
            |p| p.scenario.sessions[0].via = Some(1),
            "names the session 1, which is not visible",
        ),
        (
            "a session of a group outside it",
            |p| {
                p.scenario.steps.push(p.scenario.steps[1].clone());
                let Some(Step::Operation(op)) = p.scenario.steps.last_mut() else {
                    unreachable!("the last step is an operation");
                };
                op.target = Some(2);
            },
            "names the session 2, which is not visible",
        ),
        (
            "a session of a group in its hook",
            |p| {
                let hooks = group(p).hooks.as_mut().expect("the group has a hook");
                let always = hooks.always.as_mut().expect("the hook has steps");
                let Some(Step::Operation(op)) = always.steps.first_mut() else {
                    unreachable!("the hook has an operation");
                };
                op.target = Some(2);
            },
            "names the session 2, which is not visible",
        ),
        (
            "on without a session of the group or around it",
            |p| group(p).on.as_mut().expect("the group has on").session = 3,
            "names the session 3, which is not visible",
        ),
        (
            "a managed session without its settings",
            |p| {
                p.scenario.steps.remove(0);
            },
            "do not fit its sessions",
        ),
        (
            "the settings of a session without a declaration",
            |p| p.scenario.steps.insert(1, settings(1)),
            "do not fit its sessions",
        ),
        (
            "a required session of a group",
            |p| group(p).steps.sessions[0].kind = SessionKind::Required,
            "declares a session of another sequence",
        ),
        (
            "a session type without its contract",
            |p| p.scenario.sessions[0].ty = "sudo".into(),
            "is no name of a session type",
        ),
        (
            "a kernel without a profile",
            |p| p.scenario.sessions[0].kernel = Some("Linux".into()),
            "has a kernel without a profile",
        ),
        (
            "a session for an operation",
            |p| {
                let Some(Step::Operation(op)) = p.scenario.steps.get_mut(1) else {
                    unreachable!("the second step is an operation");
                };
                op.sessions.push(Bound {
                    name: "store".into(),
                    session: None,
                    at: at(1, 9),
                });
            },
            "does not bind the sessions of the module",
        ),
    ];
    for (case, change, want) in rows {
        let mut plan = valid.clone();
        change(&mut plan);
        let err = plan.validate().expect_err(case);
        assert!(err.0.contains(want), "{case}: {err}");
    }
}

#[test]
fn sequences_with_handlers_and_policies_are_validated() {
    let mut valid = message();
    valid.scenario.handlers.push(handler(0, 3));
    let op = message_op(&mut valid);
    op.notify.push(Notify {
        handler: 0,
        at: at(1, 30),
    });
    op.policies.push(Policy {
        name: "attempts".into(),
        at: at(1, 40),
        value: int(at(1, 40), 3),
    });
    valid.validate().unwrap();
    assert_eq!(Plan::from_json(&valid.to_json()).as_ref(), Ok(&valid));

    type Change = fn(&mut Plan);
    let rows: [(&str, Change, &str); 6] = [
        (
            "a notify of no handler",
            |p| message_op(p).notify[0].handler = 4,
            "notifies an unknown handler",
        ),
        (
            "two handlers with one identifier",
            |p| p.scenario.handlers.push(handler(0, 5)),
            "the identifier of another handler",
        ),
        (
            "a handler with an output",
            |p| p.scenario.handlers[0].steps.output = Some(int(at(4, 13), 1)),
            "has handlers or an output",
        ),
        (
            "a policy that does not exist",
            |p| message_op(p).policies[0].name = "retryOn".into(),
            "has the policy \"retryOn\"",
        ),
        (
            "a policy of another type",
            |p| message_op(p).policies[0].value = boolean(at(1, 40), true),
            "has a policy of the type bool",
        ),
        (
            "a limit of a step without each",
            |p| {
                message_op(p).concurrency = Some(Limit {
                    at: at(1, 50),
                    value: int(at(1, 50), 2),
                })
            },
            "has an invalid limit",
        ),
    ];
    for (case, change, want) in rows {
        let mut plan = valid.clone();
        change(&mut plan);
        let err = plan.validate().expect_err(case);
        assert!(err.0.contains(want), "{case}: {err}");
    }
}

/// The first operation of [`hello`], an `exec`.
fn operation(plan: &mut Plan) -> &mut Operation {
    let Some(Step::Operation(op)) = plan.scenario.steps.get_mut(1) else {
        unreachable!("the second step is an operation");
    };
    op
}

/// The entries of the map of `env` in [`hello`].
fn map_entries(plan: &mut Plan) -> &mut Vec<MapEntry> {
    let Some(Step::Operation(op)) = plan.scenario.steps.get_mut(2) else {
        unreachable!("the third step is an operation");
    };
    let ExprKind::Map { entries } = &mut op.args[1].value.kind else {
        unreachable!("the second argument is a map");
    };
    entries
}

#[test]
fn texts_that_are_no_plans_are_refused() {
    let rows = [
        ("not JSON", "{", "EOF"),
        (
            "an unknown key",
            r#"{"version": 0, "extra": 1}"#,
            "unknown field `extra`",
        ),
        (
            "a missing key",
            r#"{"version": 0}"#,
            "missing field `files`",
        ),
    ];
    for (case, text, want) in rows {
        let err = Plan::from_json(text).expect_err(case);
        assert!(err.0.contains(want), "{case}: {err}");
    }
    let text = message()
        .to_json()
        .replace("\"kind\": \"string\"", "\"kind\": \"unknown_kind\"");
    let err = Plan::from_json(&text).expect_err("an unknown kind");
    assert!(err.0.contains("unknown variant `unknown_kind`"), "{err}");
}

#[test]
fn types_read_back() {
    let rows = [
        ("string", Type::String),
        ("int?", Type::nullable(Type::Int)),
        ("list[map[bool]]", Type::list(Type::map(Type::Bool))),
        ("list[string]?", Type::nullable(Type::list(Type::String))),
        (
            "list[partial[Server]]",
            Type::list(Type::Record("partial[Server]".into())),
        ),
        (
            "Pair(Page(int),list[Pair(bool,string?)])",
            Type::Record("Pair(Page(int),list[Pair(bool,string?)])".into()),
        ),
        ("duration", Type::Duration),
        (
            "list[core/exec.result(list[string])]",
            Type::list(Type::Record("core/exec.result(list[string])".into())),
        ),
        (
            "core/exec.result(int?)?",
            Type::nullable(Type::Record("core/exec.result(int?)".into())),
        ),
    ];
    for (text, ty) in rows {
        assert_eq!(text.parse::<Type>(), Ok(ty.clone()), "{text}");
        assert_eq!(ty.to_string(), text);
    }
    for text in [
        "",
        "int??",
        "list[int",
        "set[int]",
        "partial[]",
        "partial[int]",
        "partial[Server?]",
        "partial[list[Server]]",
        "partial[Server,Other]",
        "list[]",
        "map[int]x]",
        "a b",
        "list",
        "r(int",
        "r(x[)",
        "r()",
        "r(,int)",
        "r(int,)",
        "r(int,,string)",
        "r(inner(int,string)",
        "r(list[int,string])",
    ] {
        assert!(text.parse::<Type>().is_err(), "{text:?} is no type");
    }
}

#[test]
fn positions_read_back() {
    let rows = [
        ("main.rcl:1:1", Pos::new("main.rcl", 1, 1)),
        ("lib/a:b.rcl:12:40", Pos::new("lib/a:b.rcl", 12, 40)),
    ];
    for (text, pos) in rows {
        assert_eq!(text.parse::<Pos>(), Ok(pos.clone()), "{text}");
        assert_eq!(pos.to_string(), text);
    }
    for text in [
        "main.rcl:1",
        ":1:1",
        "main.rcl:0:1",
        "main.rcl:01:1",
        "main.rcl:1:x",
    ] {
        assert!(text.parse::<Pos>().is_err(), "{text:?} is no position");
    }
}

#[test]
fn a_position_of_a_diagnostic_loses_its_offset() {
    let source = rcl_diag::Source::new("main.rcl", "message \"a\"\nexec \"b\"\n");
    let pos = Pos::from(&source.position(17));
    assert_eq!(pos, Pos::new("main.rcl", 2, 6));
}

#[test]
fn the_presence_of_a_default_matches_the_help() {
    let mut missing = hello();
    missing.command_line[1].default_text = None;
    assert!(missing.validate().is_err());
    let mut extra = hello();
    extra.command_line[0].default_text = Some("false".into());
    assert!(extra.validate().is_err());
}

#[test]
fn the_resource_store_shares_contents_and_checks_both_size_and_digest() {
    let mut store = rcl_plan::ResourceStore::default();
    let a = store.insert("a".to_owned(), b"test"[..].into());
    let mut b = store.insert("b".to_owned(), b"test"[..].into());
    assert_eq!(
        a.sha256,
        "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
    );
    assert_eq!(a.size, 4);
    assert_eq!(a.sha256, b.sha256);
    assert!(std::ptr::eq(store.get(&a).unwrap(), store.get(&b).unwrap()));
    b.size += 1;
    assert!(store.get(&b).is_none());
    b.size = a.size;
    b.sha256 = "0".repeat(64);
    assert!(store.get(&b).is_none());
}

/// Reads name each step or value once, with its first position, and say
/// whether the output of the result is needed.
#[test]
fn reads_name_what_binds_a_name_and_whether_they_need_its_output() {
    let result = Type::Record("core/exec.result".into());
    let variables = [
        variable(0, "built", VarKind::Result, result.clone(), at(1, 1)),
        variable(1, "name", VarKind::Value, Type::String, at(1, 1)),
        variable(2, "port", VarKind::Param, Type::Int, at(1, 1)),
    ];
    let built = |line| var(result.clone(), at(line, 9), 0);
    let read = |exprs: &[Expr]| -> Vec<(u32, u32, bool)> {
        let reads = rcl_plan::reads(&variables, exprs);
        reads.iter().map(|r| (r.var, r.at.line, r.output)).collect()
    };
    let changed = field(Type::Bool, at(4, 9), built(4), "changed", 0);
    let text = field(Type::String, at(3, 9), built(3), "text", 1);
    assert_eq!(read(std::slice::from_ref(&changed)), [(0, 4, false)]);
    assert_eq!(read(&[changed.clone(), text]), [(0, 3, true)]);
    assert_eq!(read(&[built(2)]), [(0, 2, true)]);
    // A value has no output, and a parameter is no read.
    let others = [
        var(Type::Int, at(1, 9), 2),
        var(Type::String, at(2, 9), 1),
        changed,
    ];
    assert_eq!(read(&others), [(1, 2, false), (0, 4, false)]);
}
