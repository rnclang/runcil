//! The section `lint` of `runcil.yaml`, the manifest at the root of a
//! project (design/architecture.md, section 9): the level of a lint rule,
//! by the name of the rule. The other sections of the manifest are read
//! elsewhere.

use std::collections::{HashMap, HashSet};

use rcl_lint::Level;
use saphyr_parser::{Event, Parser, ScalarStyle, Span};

/// The name of the manifest in the root of a project.
pub const MANIFEST: &str = "runcil.yaml";

/// An error of the manifest, at a line and a column of the file, both
/// counted from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    /// The line.
    pub line: usize,
    /// The column, in characters.
    pub column: usize,
    /// What is wrong.
    pub message: String,
}

impl ManifestError {
    fn at(span: &Span, message: impl Into<String>) -> Self {
        Self {
            line: span.start.line(),
            column: span.start.col() + 1,
            message: message.into(),
        }
    }
}

/// The levels of the lint rules that the manifest `text` gives, by the
/// names of the rules. A rule that it does not name has the level
/// `advice`.
///
/// # Errors
///
/// Every error of the section `lint`: a name that no rule of
/// diagnostics.yaml has, a level other than `off`, `advice` or `error`, and
/// a key twice. A text that is not one YAML document with a mapping is an
/// error too.
pub fn lint_levels(text: &str) -> Result<HashMap<String, Level>, Vec<ManifestError>> {
    let mut reader = Reader {
        parser: Parser::new_from_str(text),
        errors: Vec::new(),
    };
    let levels = reader.document().map_err(|e| vec![e])?;
    if reader.errors.is_empty() {
        Ok(levels)
    } else {
        Err(reader.errors)
    }
}

struct Reader<'a> {
    parser: Parser<'a, saphyr_parser::StrInput<'a>>,
    errors: Vec<ManifestError>,
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<(Event<'a>, Span), ManifestError> {
        match self.parser.next_event() {
            Some(Ok(event)) => Ok(event),
            Some(Err(e)) => Err(ManifestError {
                line: e.marker().line(),
                column: e.marker().col() + 1,
                message: e.info().to_owned(),
            }),
            None => Err(ManifestError {
                line: 1,
                column: 1,
                message: "the file ends early".into(),
            }),
        }
    }

    fn document(&mut self) -> Result<HashMap<String, Level>, ManifestError> {
        let mut levels = HashMap::new();
        self.next()?;
        let (event, span) = self.next()?;
        match event {
            Event::StreamEnd => return Ok(levels),
            Event::DocumentStart(_) => {}
            _ => return Err(ManifestError::at(&span, "a YAML document is expected")),
        }
        let (event, span) = self.next()?;
        match event {
            Event::MappingStart(..) => self.top(&mut levels)?,
            Event::Scalar(value, ScalarStyle::Plain, 0, None) if value.is_empty() => {}
            _ => return Err(ManifestError::at(&span, "the manifest is a mapping")),
        }
        self.next()?;
        let (event, span) = self.next()?;
        if event != Event::StreamEnd {
            return Err(ManifestError::at(
                &span,
                "the manifest is one YAML document",
            ));
        }
        Ok(levels)
    }

    /// The entries of the mapping of the document, after its start.
    fn top(&mut self, levels: &mut HashMap<String, Level>) -> Result<(), ManifestError> {
        let mut keys = HashSet::new();
        loop {
            let (event, span) = self.next()?;
            let key = match event {
                Event::MappingEnd => return Ok(()),
                Event::Scalar(key, _, 0, None) => key.into_owned(),
                _ => return Err(ManifestError::at(&span, "a key is a text")),
            };
            if !keys.insert(key.clone()) {
                self.errors
                    .push(ManifestError::at(&span, format!("{key} is given twice")));
            }
            let (event, span) = self.next()?;
            if key == "lint" {
                match event {
                    Event::MappingStart(_, None) => self.lint(levels)?,
                    _ => {
                        self.errors.push(ManifestError::at(
                            &span,
                            "lint is a mapping from the names of rules to their levels",
                        ));
                        self.skip(event)?;
                    }
                }
            } else {
                self.skip(event)?;
            }
        }
    }

    /// The entries of the section `lint`, after its start.
    fn lint(&mut self, levels: &mut HashMap<String, Level>) -> Result<(), ManifestError> {
        loop {
            let (event, span) = self.next()?;
            let name = match event {
                Event::MappingEnd => return Ok(()),
                Event::Scalar(name, _, 0, None) => name.into_owned(),
                _ => return Err(ManifestError::at(&span, "the name of a rule is a text")),
            };
            if rcl_lint::code(&name).is_none() {
                self.errors.push(ManifestError::at(
                    &span,
                    format!("{name} is not the name of a lint rule"),
                ));
            }
            let (event, value) = self.next()?;
            let level = match &event {
                Event::Scalar(text, _, 0, None) => text.parse::<Level>().ok(),
                _ => None,
            };
            match level {
                Some(level) => {
                    if levels.insert(name.clone(), level).is_some() {
                        self.errors
                            .push(ManifestError::at(&span, format!("{name} is given twice")));
                    }
                }
                None => {
                    self.errors.push(ManifestError::at(
                        &value,
                        format!("the level of {name} is off, advice or error"),
                    ));
                    self.skip(event)?;
                }
            }
        }
    }

    /// Passes over the rest of a value that starts with `event`.
    fn skip(&mut self, event: Event<'a>) -> Result<(), ManifestError> {
        let mut depth = 0usize;
        let mut event = event;
        loop {
            match event {
                Event::MappingStart(..) | Event::SequenceStart(..) => depth += 1,
                Event::MappingEnd | Event::SequenceEnd => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return Ok(());
            }
            event = self.next()?.0;
        }
    }
}
