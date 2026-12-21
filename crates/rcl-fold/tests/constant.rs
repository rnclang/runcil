//! The plan's field defaults must decode through the runtime ABI.

use rcl_value::value::{Type, notation};

#[test]
fn field_default_notation_round_trips_through_the_runtime_reader() {
    use Type::{Bool, Duration, Int, List, Map, Nullable, String};
    for (ty, encoded) in [
        (Nullable(Box::new(String)), "null"),
        (String, r#""a\n\\b\u0000""#),
        (Bool, "false"),
        (Int, "9007199254740991"),
        (Int, r#"{"$int":"9007199254740992"}"#),
        (Int, r#"{"$int":"-9223372036854775808"}"#),
        (Duration, r#"{"$duration":"-3s"}"#),
        (List(Box::new(Nullable(Box::new(Int)))), "[1,null,3]"),
        (Map(Box::new(String)), r#"{"$map":{"$int":"x","z":"1"}}"#),
    ] {
        let value = notation::read(encoded, &ty).unwrap();
        let plan = rcl_fold::literal(&value).unwrap();
        let actual = notation::read(&plan.notation(), &ty).unwrap();
        assert_eq!(value, actual, "{ty:?}");
    }
}
