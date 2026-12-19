//! Feeds arbitrary bytes to the lexer. It must not panic, every token must
//! lie in the text, the tokens must end with `Eof`, and every diagnostic must
//! render.

#![no_main]

use libfuzzer_sys::fuzz_target;
use rcl_syntax::{Kind, lex};

fuzz_target!(|data: &[u8]| {
    let lexed = lex("fuzz.rcl", data);
    let len = lexed.source.text().len() as u32;
    assert_eq!(lexed.tokens.last().map(|t| &t.kind), Some(&Kind::Eof));
    for token in &lexed.tokens {
        assert!(token.span.start <= token.span.end && token.span.end <= len);
    }
    for diagnostic in &lexed.diagnostics {
        let _ = diagnostic.render(std::slice::from_ref(&lexed.source), true);
    }
});
