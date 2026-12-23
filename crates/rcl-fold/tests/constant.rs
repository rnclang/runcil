//! The plan's field defaults must decode through the runtime ABI.

use rcl_value::value::{Type, notation};

#[test]
fn field_default_notation_round_trips_through_the_runtime_reader() {
    use Type::{Bool, Bytes, Datetime, Duration, Float, Int, List, Map, Nullable, String};
    for (ty, encoded) in [
        (Nullable(Box::new(String)), "null"),
        (String, r#""a\n\\b\u0000""#),
        (Bool, "false"),
        (Int, "9007199254740991"),
        (Int, r#"{"$int":"9007199254740992"}"#),
        (Int, r#"{"$int":"-9223372036854775808"}"#),
        (Float, r#"{"$float":"5e-324"}"#),
        (Float, r#"{"$float":"1.7976931348623157e308"}"#),
        (Datetime, r#"{"$datetime":"2024-02-29T04:05:06.010Z"}"#),
        (Duration, r#"{"$duration":"-3s"}"#),
        (Bytes, r#"{"$bytes":""}"#),
        (Bytes, r#"{"$bytes":"/w=="}"#),
        (Bytes, r#"{"$bytes":"AP8="}"#),
        (Bytes, r#"{"$bytes":"+/8A"}"#),
        (List(Box::new(Nullable(Box::new(Int)))), "[1,null,3]"),
        (Map(Box::new(String)), r#"{"$map":{"$int":"x","z":"1"}}"#),
    ] {
        let value = notation::read(encoded, &ty).unwrap();
        let plan = rcl_fold::literal(&value).unwrap();
        let actual = notation::read(&plan.notation(), &ty).unwrap();
        assert_eq!(value, actual, "{ty:?}");
    }
}

#[test]
fn a_fragment_row_with_a_separator_joins_with_the_next_part() {
    use rcl_plan::{BlockFragment, Expr, ExprKind, Pos, Type};
    let node = |ty, kind| Expr {
        ty,
        at: Pos::new("main.rcl", 1, 1),
        level: rcl_plan::Level::Public,
        kind,
    };
    let string = |value: &str| {
        node(
            Type::String,
            ExprKind::String {
                value: value.into(),
            },
        )
    };
    let texts = node(
        Type::list(Type::String),
        ExprKind::List {
            items: vec![string("a\n"), string("b")],
        },
    );
    for (separator, parts, expected) in [
        (false, vec![texts.clone(), string("!")], "  a\n  b!"),
        (
            true,
            vec![texts.clone(), string("\n\n"), string("!")],
            "  a\n\n  b!",
        ),
        (true, vec![texts, string("-"), string("!")], "  a-b!"),
    ] {
        let block = node(
            Type::String,
            ExprKind::Block {
                parts,
                fragments: vec![BlockFragment {
                    index: 0,
                    indent: "  ".into(),
                    line_feed: false,
                    separator,
                }],
            },
        );
        let value = rcl_fold::eval(
            &block,
            &rcl_fold::Records::new(),
            &rcl_fold::Budget::default(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(value.as_str(), Some(expected), "{separator}");
    }
}
