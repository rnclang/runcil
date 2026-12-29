//! Random changes of the sources of the check cases. No source may break the
//! check, whatever it is, and the generator takes every plan that the check
//! gives.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use rcl_conformance::CheckCase;

use super::program::{Programs, Source};
use super::random::Generator;

/// Words that a source of the cases seldom has at the place.
const WORDS: [&str; 24] = [
    "null", "[]", "{}", "true", "-", "not", "in", "is", "present", "result", "args", "params",
    "run", "??", "|>", "each", "when", "output", "as", "@", "$", "1s", "[[]]", "json",
];

/// A check of a source of some lines takes milliseconds.
const LIMIT: Duration = Duration::from_secs(20);

/// Checks `count` changed sources of `cases`.
pub fn check(programs: &Programs, cases: &[CheckCase], seed: u64, count: usize) {
    let host = programs.host();
    // A change can leave the source intact. Both seeds 52508702612 and
    // 52288339963 kept this nested membership test from check/limits.yaml.
    // Exercise it even on nights when the sample misses it.
    let nested = format!(
        "output: {}1 in [1]{}\n",
        "1 in [1 if ".repeat(20),
        " else 2]".repeat(20)
    );
    let original = Source {
        entry: &nested,
        ..Source::default()
    };
    programs
        .check(&original, &host)
        .unwrap_or_else(|e| panic!("{e}"));

    let mut random = Generator::new(seed);
    let mut accepted = 0;
    for number in 0..count {
        let case = &cases[random.below(cases.len())];
        let mut source = case.source.clone();
        for _ in 0..=random.below(3) {
            source = change(&mut random, &source);
        }
        let start = Instant::now();
        let project = Source {
            entry: &source,
            files: &case.files,
            ..Source::default()
        };
        let result = catch_unwind(AssertUnwindSafe(|| programs.check(&project, &host)));
        let what = match result {
            _ if start.elapsed() > LIMIT => format!("the check took {:?}", start.elapsed()),
            Err(_) => "the check panicked".to_owned(),
            // Every other error comes from the generator.
            Ok(Err(e)) if !e.starts_with("the check failed: ") => e,
            Ok(result) => {
                accepted += usize::from(result.is_ok());
                continue;
            }
        };
        panic!("source {number}, from {:?}: {what}\n{source}", case.name);
    }
    println!("random: {count} changed sources, {accepted} accepted");
    assert!(accepted > count / 50, "the changes leave almost no source");
}

/// `source` with one token or one line changed.
fn change(random: &mut Generator, source: &str) -> String {
    if !source.is_empty() && random.below(6) == 0 {
        let mut lines: Vec<&str> = source.split_inclusive('\n').collect();
        let line = lines[random.below(lines.len())];
        let place = random.below(lines.len());
        if random.below(2) == 0 {
            lines.remove(place);
        } else {
            lines.insert(place, line);
        }
        return lines.concat();
    }
    let parsed = rcl_syntax::parse("main.rcl", source.as_bytes());
    let spans: Vec<_> = parsed
        .tokens
        .iter()
        .map(|token| token.span.start as usize..token.span.end as usize)
        .filter(|span| !source[span.clone()].trim().is_empty())
        .collect();
    if spans.is_empty() {
        return source.to_owned();
    }
    let place = spans[random.below(spans.len())].clone();
    let new = if random.below(4) == 0 {
        WORDS[random.below(WORDS.len())]
    } else {
        &source[spans[random.below(spans.len())].clone()]
    };
    let mut changed = source.to_owned();
    changed.replace_range(place, new);
    changed
}
