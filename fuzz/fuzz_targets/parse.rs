//! Feeds arbitrary bytes to the parser. It must not panic and must end,
//! every span of the tree must lie in the text, and the diagnostics must be
//! in the order of their positions.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rcl_syntax::ast::Item;
use rcl_syntax::parse;

fuzz_target!(|data: &[u8]| {
    let parsed = parse("fuzz.rcl", data);
    let len = parsed.source.text().len() as u32;
    let inside = |span: rcl_diag::Span| span.start <= span.end && span.end <= len;
    for param in &parsed.file.params {
        assert!(inside(param.span));
    }
    for item in &parsed.file.items {
        match item {
            Item::Values(values) => assert!(inside(values.span)),
            Item::Invoke(invoke) => {
                assert!(inside(invoke.span));
                for prop in &invoke.props {
                    assert!(inside(prop.span()));
                }
            }
        }
    }
    let offsets: Vec<u32> = parsed.diagnostics.iter().map(|d| d.position.offset).collect();
    assert!(offsets.is_sorted());
    for diagnostic in &parsed.diagnostics {
        let _ = diagnostic.render(std::slice::from_ref(&parsed.source), true);
    }
});
