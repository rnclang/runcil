//! Generates the table of codes from `rnclang/spec/diagnostics.yaml` of the
//! pinned specification. `rcl_spec::for_build` fetches the files if they are
//! missing, so that a new clone builds with `cargo build` alone.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use saphyr_parser::{Event, Parser, Span};

/// One entry of `diagnostics.yaml`.
struct Entry {
    name: String,
    title: String,
    at: String,
    /// The lint rule of an advice code, which `@nolint` names.
    rule: Option<String>,
    /// Whether the lint rule is off until a project asks for it.
    off: bool,
}

fn main() {
    let spec = rcl_spec::for_build();
    let path = spec.join("spec/diagnostics.yaml");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let entries = read(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    write(&out.join("codes.rs"), &generate(&entries));
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
}

/// The events of the document, without their spans.
struct Events<'a> {
    parser: Parser<'a, saphyr_parser::StrInput<'a>>,
}

impl<'a> Events<'a> {
    fn next(&mut self) -> Result<(Event<'a>, Span), String> {
        match self.parser.next_event() {
            Some(Ok(e)) => Ok(e),
            Some(Err(e)) => Err(e.to_string()),
            None => Err("the document ends early".to_owned()),
        }
    }

    /// The next event, which must be a plain or quoted scalar.
    fn scalar(&mut self) -> Result<String, String> {
        match self.next()? {
            (Event::Scalar(value, ..), _) => Ok(value.into_owned()),
            (event, span) => Err(at(&span, &format!("a text is expected, not {event:?}"))),
        }
    }
}

fn at(span: &Span, msg: &str) -> String {
    format!(
        "line {}, column {}: {msg}",
        span.start.line(),
        span.start.col() + 1
    )
}

/// Reads the mapping of codes to their name, title and position rule.
fn read(text: &str) -> Result<BTreeMap<u16, Entry>, String> {
    let mut events = Events {
        parser: Parser::new_from_str(text),
    };
    for want in ["StreamStart", "DocumentStart", "MappingStart"] {
        let (event, span) = events.next()?;
        let ok = matches!(
            (&event, want),
            (Event::StreamStart, "StreamStart")
                | (Event::DocumentStart(_), "DocumentStart")
                | (Event::MappingStart(..), "MappingStart")
        );
        if !ok {
            return Err(at(&span, &format!("{want} is expected, not {event:?}")));
        }
    }
    let mut entries = BTreeMap::new();
    let mut names = BTreeSet::new();
    loop {
        let (event, span) = events.next()?;
        let key = match event {
            Event::MappingEnd => break,
            Event::Scalar(key, ..) => key.into_owned(),
            event => return Err(at(&span, &format!("a code is expected, not {event:?}"))),
        };
        let number = key
            .strip_prefix("RCL")
            .filter(|n| n.len() == 4 && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u16>().ok())
            .filter(|n| *n >= 1000)
            .ok_or_else(|| at(&span, &format!("{key:?} is not a code RCLnnnn")))?;
        let (event, span) = events.next()?;
        if !matches!(event, Event::MappingStart(..)) {
            return Err(at(&span, &format!("{key}: a mapping is expected")));
        }
        let mut fields = BTreeMap::new();
        loop {
            let (event, span) = events.next()?;
            let field = match event {
                Event::MappingEnd => break,
                Event::Scalar(field, ..) => field.into_owned(),
                event => {
                    return Err(at(
                        &span,
                        &format!("{key}: a field is expected, not {event:?}"),
                    ));
                }
            };
            if !matches!(field.as_str(), "name" | "title" | "at" | "rule" | "level") {
                return Err(at(&span, &format!("{key}: unknown field {field:?}")));
            }
            let value = events.scalar()?;
            if fields.insert(field.clone(), value).is_some() {
                return Err(at(&span, &format!("{key}: a second field {field:?}")));
            }
        }
        let level = fields.remove("level");
        if level.as_deref().is_some_and(|level| level != "off") {
            return Err(at(&span, &format!("{key}: a level is \"off\" or absent")));
        }
        let mut take = |field: &str| {
            fields
                .remove(field)
                .ok_or_else(|| at(&span, &format!("{key}: no field {field:?}")))
        };
        let entry = Entry {
            name: take("name")?,
            title: take("title")?,
            at: take("at")?,
            rule: fields.remove("rule"),
            off: level.is_some(),
        };
        let is_name = entry.name.starts_with(|c: char| c.is_ascii_uppercase())
            && entry.name.chars().all(|c| c.is_ascii_alphanumeric());
        if !is_name {
            return Err(at(
                &span,
                &format!(
                    "{key}: the name {:?} is not a name in UpperCamelCase",
                    entry.name
                ),
            ));
        }
        if !names.insert(entry.name.clone()) {
            return Err(at(
                &span,
                &format!("{key}: a second code is named {}", entry.name),
            ));
        }
        if entries.insert(number, entry).is_some() {
            return Err(at(&span, &format!("{key} occurs twice")));
        }
    }
    Ok(entries)
}

/// The Rust source of the enum `Code` and its tables.
fn generate(entries: &BTreeMap<u16, Entry>) -> String {
    let mut s = String::new();
    s.push_str("// Generated by the build script of rcl-diag from diagnostics.yaml.\n\n");
    s.push_str(
        "/// The code of a diagnostic: one entry of `spec/diagnostics.yaml` of the\n\
         /// specification. A code that is not listed there has no value of this type.\n\
         ///\n\
         /// The documentation of each code is its title and the rule for its\n\
         /// position.\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]\n\
         #[repr(u16)]\n\
         #[non_exhaustive]\n\
         pub enum Code {\n",
    );
    for (number, e) in entries {
        let _ = writeln!(
            s,
            "    #[doc = {:?}]",
            format!("`RCL{number}`: {}.", e.title)
        );
        s.push_str("    #[doc = \"\"]\n");
        let _ = writeln!(s, "    #[doc = {:?}]", format!("Position: {}.", e.at));
        let _ = writeln!(s, "    {} = {number},", e.name);
    }
    s.push_str("}\n\nimpl Code {\n");
    let _ = writeln!(
        s,
        "    /// Every code, in the order of the numbers.\n    pub const ALL: [Code; {}] = [",
        entries.len()
    );
    for e in entries.values() {
        let _ = writeln!(s, "        Code::{},", e.name);
    }
    s.push_str("    ];\n\n");
    s.push_str(
        "    /// The code with the number `n`, as in `RCLn`, if `diagnostics.yaml` has it.\n    \
         pub const fn from_number(n: u16) -> Option<Code> {\n        match n {\n",
    );
    for (number, e) in entries {
        let _ = writeln!(s, "            {number} => Some(Code::{}),", e.name);
    }
    s.push_str("            _ => None,\n        }\n    }\n\n");
    for (field, doc) in [
        (
            "name",
            "The name of the code in `diagnostics.yaml`, such as `InvalidText`.",
        ),
        ("title", "The title of the code in `diagnostics.yaml`."),
    ] {
        let _ = writeln!(
            s,
            "    /// {doc}\n    pub const fn {field}(self) -> &'static str {{\n        match self {{"
        );
        for e in entries.values() {
            let value = if field == "name" { &e.name } else { &e.title };
            let _ = writeln!(s, "            Code::{} => {value:?},", e.name);
        }
        s.push_str("        }\n    }\n\n");
    }
    s.push_str(
        "    /// The lint rule of an advice code, as `diagnostics.yaml` names it.\n    \
         pub const fn rule(self) -> Option<&'static str> {\n        match self {\n",
    );
    for e in entries.values() {
        if let Some(rule) = &e.rule {
            let _ = writeln!(s, "            Code::{} => Some({rule:?}),", e.name);
        }
    }
    s.push_str("            _ => None,\n        }\n    }\n\n");
    let off: Vec<String> = entries
        .values()
        .filter(|e| e.off)
        .map(|e| format!("Code::{}", e.name))
        .collect();
    let _ = writeln!(
        s,
        "    /// Whether the lint rule of an advice code is off until a project asks\n    \
         /// for it: the field `level` of `diagnostics.yaml`.\n    \
         pub const fn off_by_default(self) -> bool {{\n        matches!(self, {})\n    }}\n}}",
        off.join(" | ")
    );
    s
}
