//! Constant expressions in plans consumed by backends.

use rcl_contract::Profile;
use rcl_plan::{ExprKind, Plan, Step, Type};

fn plan(source: &str) -> Plan {
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let contracts = rcl_contract::spec();
    let plan = rcl_check::check_with_folding(
        &parsed,
        &contracts,
        &Profile::all(&contracts),
        rcl_check::Folding::On,
    )
    .unwrap_or_else(|d| panic!("{source}: {d:?}"))
    .plan;
    let decoded = Plan::from_json(&plan.to_json()).expect("valid folded plan");
    assert_eq!(plan, decoded);
    plan
}

#[test]
fn values_hold_computed_literals_and_keep_the_position_of_the_expression() {
    let p = plan("values:\n    a: 1 + 2\noutput: a\n");
    let Step::Values(values) = &p.scenario.steps[0] else {
        panic!("values")
    };
    let a = &values.entries[0].value;
    assert!(matches!(a.kind, ExprKind::Int { value: 3 }), "{a:?}");
    assert_eq!(a.ty, Type::Int);
    assert_eq!((a.at.line, a.at.column), (2, 10));
    assert!(matches!(
        p.scenario.output.unwrap().kind,
        ExprKind::Var { .. }
    ));
}

#[test]
fn maximal_constants_in_dynamic_expressions_stay_lazy() {
    let p = plan("param n = 2 * 3\noutput: n + (4 if true else 1 / 0)\n");
    let param = p.scenario.params[0].default.as_ref().unwrap();
    assert!(
        matches!(param.kind, ExprKind::Int { value: 6 }),
        "{param:?}"
    );
    let out = p.scenario.output.unwrap();
    let ExprKind::Binary { left, right, .. } = out.kind else {
        panic!("addition")
    };
    assert!(matches!(left.kind, ExprKind::Var { .. }));
    assert!(
        matches!(right.kind, ExprKind::Int { value: 4 }),
        "{right:?}"
    );
}

#[test]
fn folded_leaves_round_trip_without_losing_types_or_absence() {
    let source = r#"values:
    instant: parse[datetime]("1969-12-31T23:59:59.999999999Z")
    raw: hex.decode("00ff80")
    absent: first(drop([42], 1))
    doc: json.decode('{"list":[null,1,"x"],"map":{"v":2}}')
    span: 2s + 1ns
    fraction: 3.0 / 2.0
output: absent ?? 0
"#;
    let p = plan(source);
    let Step::Values(values) = &p.scenario.steps[0] else {
        panic!("values")
    };
    let get = |name| {
        &values
            .entries
            .iter()
            .find(|e| p.var(e.var).name == name)
            .unwrap()
            .value
    };
    assert!(matches!(
        get("instant").kind,
        ExprKind::Datetime {
            seconds: -1,
            nanos: 999_999_999
        }
    ));
    assert!(matches!(&get("raw").kind, ExprKind::Bytes { value } if value == &[0,255,128]));
    assert!(matches!(get("absent").kind, ExprKind::Missing));
    assert_eq!(get("absent").ty, Type::Int);
    assert_eq!(get("doc").ty, Type::Any);
    assert!(matches!(get("doc").kind, ExprKind::Widen { .. }));
    assert!(matches!(
        get("span").kind,
        ExprKind::Duration {
            nanos: 2_000_000_001
        }
    ));
    assert!(matches!(get("fraction").kind, ExprKind::Float { bits } if bits == 1.5_f64.to_bits()));
    assert!(!p.to_json().contains("\"kind\": \"call\""));
}

#[test]
fn a_folded_constant_never_relaxes_presence_rules() {
    for s in [
        "values:\n    n: first([1])\noutput: n\n",
        "output: first([1])\n",
    ] {
        let cs = rcl_contract::spec();
        let parsed = rcl_syntax::parse("main.rcl", s.as_bytes());
        for mode in [rcl_check::Folding::Off, rcl_check::Folding::On] {
            let d =
                rcl_check::check_with_folding(&parsed, &cs, &Profile::all(&cs), mode).unwrap_err();
            assert_eq!(d[0].code.to_string(), "RCL2303");
        }
    }
}

#[test]
fn folded_literals_cannot_forge_a_type_or_an_out_of_range_instant() {
    let template = plan("output: 1 + 2\n");
    for (ty, kind) in [
        (
            Type::Datetime,
            ExprKind::Datetime {
                seconds: -62_135_596_801,
                nanos: 0,
            },
        ),
        (
            Type::Datetime,
            ExprKind::Datetime {
                seconds: 253_402_300_800,
                nanos: 0,
            },
        ),
        (
            Type::Datetime,
            ExprKind::Datetime {
                seconds: 0,
                nanos: 1_000_000_000,
            },
        ),
        (
            Type::Bool,
            ExprKind::Datetime {
                seconds: 0,
                nanos: 0,
            },
        ),
        (Type::Bool, ExprKind::Int { value: 3 }),
        (Type::String, ExprKind::Bytes { value: vec![0xff] }),
    ] {
        let mut p = template.clone();
        let out = p.scenario.output.as_mut().unwrap();
        out.ty = ty;
        out.kind = kind;
        assert!(p.validate().is_err());
        assert!(Plan::from_json(&p.to_json()).is_err());
    }
}

#[test]
fn constant_blocks_keep_fragment_indentation_and_empty_lines() {
    let source = r#"output: f|-
    hosts:
      $[reverse(["b", "a"])]
      $[drop(["x"], 1)]
    count=$(1 + 1)
"#;
    let p = plan(source);
    let out = p.scenario.output.unwrap();
    assert!(
        matches!(&out.kind, ExprKind::String { value } if value == "hosts:\n  a\n  b\ncount=2"),
        "{out:?}"
    );
}

#[test]
fn diagnose_constant_errors_in_step_properties() {
    for s in [
        "message \"ok\" when 1 / 0 == 0\n",
        "message \"ok\":\n    description: \"$(1 / 0)\"\n",
        "message \"$n\":\n    each: n in [1 / 0]\n",
    ] {
        let parsed = rcl_syntax::parse("main.rcl", s.as_bytes());
        let cs = rcl_contract::spec();
        let err = rcl_check::check(&parsed, &cs, &Profile::all(&cs)).unwrap_err();
        assert_eq!(err[0].code.to_string(), "RCL4002", "{s}: {err:?}");
    }
}
