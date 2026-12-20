//! Moving a key also moves its margin. Content beyond it stays intact.

use rcl_fmt::format;

#[test]
fn move_margins_and_keep_empty_values_on_their_own_lines() {
    for (src, want) in [
        ("values:\n  x: |\n  y: 1\n", "values:\n    x: |\n    y: 1\n"),
        ("a:\n  x: f>-\n", "a:\n    x: f>-\n"),
        (
            "a:\n x:\n  a: 1\n  b: |\n",
            "a:\n    x:\n        a: 1\n        b: |\n",
        ),
        (
            "a:\n  b: |+ # marker  \r\n      \t $x  \t\r\n\r\n\r\nc",
            "a:\n    b: |+    # marker\n        \t $x  \t\n\n\nc\n",
        ),
        ("output: |# note", "output: |    # note\n"),
        (
            "template t:\n text: f>-\n     a\n     b\n      $[x]   \n",
            "template t:\n    text: f>-\n        a\n        b\n         $[x]   \n",
        ),
    ] {
        let once = format("a.rcl", src.as_bytes()).unwrap();
        assert_eq!(once, want, "{src:?}");
        assert_eq!(format("a.rcl", once.as_bytes()).unwrap(), once);
    }
}
