//! Formats arbitrary bytes that parse. The result must parse, keep every
//! comment and the same tree, and stay the same when formatted again.

#![no_main]

#[path = "../../crates/rcl-fmt/tests/support/structure.rs"]
mod support;

use libfuzzer_sys::fuzz_target;
use rcl_syntax::{Parsed, parse};

fn contents(parsed: &Parsed) -> (Vec<String>, Vec<Vec<String>>) {
    let mut comments: Vec<String> = parsed
        .comments
        .iter()
        .map(|c| {
            let text = &parsed.source.text()[c.span.start as usize..c.span.end as usize];
            text.trim_end().to_owned()
        })
        .collect();
    comments.sort();
    let mut blocks = Vec::new();
    for token in &parsed.tokens {
        if let rcl_syntax::Kind::Block(b) = &token.kind {
            let spans = std::iter::once(&b.block.marker).chain(&b.block.lines);
            let block = spans
                .map(|s| parsed.source.text()[s.start as usize..s.end as usize].to_owned())
                .collect();
            blocks.push(block);
        }
    }
    (comments, blocks)
}

fuzz_target!(|data: &[u8]| {
    let Ok(once) = rcl_fmt::format("fuzz.rcl", data) else {
        return;
    };
    let twice = rcl_fmt::format("fuzz.rcl", once.as_bytes())
        .unwrap_or_else(|d| panic!("the formatted text does not parse: {once:?}: {d:?}"));
    assert_eq!(once, twice, "formatting twice changes the text");
    let original = parse("fuzz.rcl", data);
    let formatted = parse("fuzz.rcl", once.as_bytes());
    assert_eq!(
        contents(&original),
        contents(&formatted),
        "a comment or block changed"
    );
    assert_eq!(
        support::structure(original),
        support::structure(formatted),
        "formatting changed the syntax tree: {once:?}"
    );
});
