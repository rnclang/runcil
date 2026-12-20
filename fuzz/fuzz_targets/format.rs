//! Formats arbitrary bytes that parse. The result must parse, keep every
//! comment, and stay the same when it is formatted again.

#![no_main]

use libfuzzer_sys::fuzz_target;

fn comments(text: &[u8]) -> Vec<String> {
    let parsed = rcl_syntax::parse("fuzz.rcl", text);
    let mut comments: Vec<String> = parsed
        .comments
        .iter()
        .map(|c| {
            let text = &parsed.source.text()[c.span.start as usize..c.span.end as usize];
            text.trim_end().to_owned()
        })
        .collect();
    comments.sort();
    comments
}

fuzz_target!(|data: &[u8]| {
    let Ok(once) = rcl_fmt::format("fuzz.rcl", data) else {
        return;
    };
    let twice = rcl_fmt::format("fuzz.rcl", once.as_bytes())
        .unwrap_or_else(|d| panic!("the formatted text does not parse: {once:?}: {d:?}"));
    assert_eq!(once, twice, "formatting twice changes the text");
    assert_eq!(
        comments(data),
        comments(once.as_bytes()),
        "a comment is lost"
    );
});
