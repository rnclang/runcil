//! Generate typed expressions with no variables. Check the runtime kind
//! and the value before and after the checker writes literals to the plan.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rcl_check::{Folding, check_with_folding};
use rcl_contract::{Contract, Profile};
use rcl_plan::Type;
use std::sync::LazyLock;

fn expression(data: &[u8]) -> String {
    let (&result, tail) = data.split_first().unwrap_or((&0, &[]));
    // Each operation takes and returns an int. Limit nesting so the
    // generated source always stays below the parser's depth limit.
    let mut n = "1".to_string();
    for &byte in tail.iter().take(10) {
        let i = (byte as i8) as i64;
        n = match byte % 10 {
            0 => format!("({n} + {i})"),
            1 => format!("({n} * {i})"),
            2 => format!("({n} / {i})"),
            3 => format!("({n} - {i})"),
            4 => format!("min([{i}, {n}])"),
            5 => format!("({n} if true else 1 / 0)"),
            6 => format!("({n} if {i} > 0 else 0)"),
            7 => format!("(-({n}))"),
            8 => format!("max({n}, {i})"),
            _ => format!("(first([{n}]) ?? 0)"),
        };
    }
    let body = match result % 10 {
        0 => n,
        1 => format!("({n} <= 1 or false)"),
        2 => format!("reverse([1, 2, {n}])"),
        3 => format!("json([{n}])"),
        4 => format!("convert[bytes](json({n}))"),
        5 => format!("1ns * {n}"),
        6 => format!("parse[datetime](\"2000-01-01T00:00:00Z\") + 1ns * {n}"),
        7 => format!("({n} in [1, 2, 3])"),
        8 => format!("(1.5 if {n} == 0 else 2.5)"),
        _ => format!("json.decode[map[int]]('{{\"k\":1}}').k ?? {n}"),
    };
    format!("output: {body}\n")
}

fuzz_target!(|data: &[u8]| {
    let source = expression(data);
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    static CONTRACTS: LazyLock<Vec<Contract>> = LazyLock::new(rcl_contract::spec);
    static PROFILE: LazyLock<Profile> = LazyLock::new(|| Profile::all(&CONTRACTS));
    let check = |mode| check_with_folding(&parsed, &CONTRACTS, &PROFILE, mode);
    let (a, b) = match (check(Folding::Off), check(Folding::On)) {
        (Ok(a), Ok(b)) => (a.plan, b.plan),
        (Err(a), Err(b)) => {
            assert_eq!(a, b, "{source}");
            for d in a {
                assert!(
                    matches!(d.code.to_string().as_str(), "RCL4001" | "RCL4002"),
                    "{source}: {d:?}"
                );
            }
            return;
        }
        pair => panic!("{source}: {pair:?}"),
    };
    b.validate().unwrap();
    let before = a.scenario.output.unwrap();
    let after = b.scenario.output.unwrap();
    let records = rcl_fold::Records::new();
    let budget = rcl_fold::Budget::default();
    let value = rcl_fold::eval(&before, &records, &budget).unwrap().unwrap();
    let fits = match &before.ty {
        Type::Bool => value.as_bool().is_some(),
        Type::Int => value.as_int().is_some(),
        Type::String => value.as_str().is_some(),
        Type::Float => value.as_float().is_some(),
        Type::Duration => value.as_duration().is_some(),
        Type::Datetime => value.as_datetime().is_some(),
        Type::Bytes => value.as_bytes().is_some(),
        Type::List(t) if **t == Type::Int => value
            .as_list()
            .is_some_and(|items| items.iter().all(|v| v.as_int().is_some())),
        _ => false,
    };
    assert!(fits, "{source}: {:?}: {value:?}", before.ty);
    assert_eq!(
        after,
        rcl_fold::literal_expr(&value, &before.ty, &before.at, &records).unwrap(),
        "{source}"
    );
    assert_eq!(rcl_fold::eval(&after, &records, &budget).unwrap().unwrap(), value, "{source}");
});
