//! A YAML document as a tree that keeps the place of every node, for the
//! files that a project holds (values.md, section 13.2). The tree is built
//! from the events of `saphyr-parser`, as in `rcl-contract`; the errors of
//! these files need a line and a column.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rcl_diag::Code;
use saphyr_parser::{Event, Parser, ScalarStyle, ScanError, Span, Tag};

use crate::ManifestError;

/// The deepest nesting and the largest number of nodes, with the nodes
/// that an alias copies (values.md, section 18).
const MAX_DEPTH: usize = 100;
const MAX_NODES: usize = 1_000_000;

/// A line and a column, both counted from 1.
pub(crate) type At = (usize, usize);

/// A value with its place. An alias has its own place and the value of its
/// anchor.
#[derive(Clone)]
pub(crate) struct Node {
    pub at: At,
    pub value: Rc<Value>,
}

/// A key of a mapping with its place.
pub(crate) struct Key {
    pub at: At,
    pub text: String,
}

pub(crate) enum Value {
    /// A plain scalar, which the core schema resolves.
    Plain(String),
    /// A quoted scalar, a block scalar, or one with the tag `!!str`.
    Text(String),
    List(Vec<Node>),
    Map(Vec<(Key, Node)>),
    /// A node whose error is reported already.
    Invalid,
}

/// What a plain scalar is in the core schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Plain {
    Null,
    Bool,
    /// An integer, or `None` if 64 bits do not hold it.
    Int(Option<i64>),
    Float,
    Text,
}

/// Resolves a plain scalar (values.md, section 13.2).
pub(crate) fn resolve(text: &str) -> Plain {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Plain::Null,
        "true" | "True" | "TRUE" | "false" | "False" | "FALSE" => return Plain::Bool,
        _ => {}
    }
    let digits = |s: &str, radix| !s.is_empty() && s.chars().all(|c| c.is_digit(radix));
    for (prefix, radix) in [("0o", 8), ("0x", 16)] {
        if let Some(rest) = text.strip_prefix(prefix)
            && digits(rest, radix)
        {
            return Plain::Int(i64::from_str_radix(rest, radix).ok());
        }
    }
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits(unsigned, 10) {
        return Plain::Int(text.parse().ok());
    }
    let infinite = matches!(unsigned, ".inf" | ".Inf" | ".INF");
    if infinite || matches!(text, ".nan" | ".NaN" | ".NAN") {
        return Plain::Float;
    }
    let (number, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, Some(exponent)),
        None => (unsigned, None),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let none_or_digits = |s: &str| s.is_empty() || digits(s, 10);
    let number = none_or_digits(whole)
        && none_or_digits(fraction)
        && !(whole.is_empty() && fraction.is_empty());
    let exponent = exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e), 10));
    if number && exponent {
        Plain::Float
    } else {
        Plain::Text
    }
}

/// Reads the bytes of a file with one YAML document. A document without
/// content is an empty plain scalar at the start of the file. The errors
/// that do not end the reading go to `errors`.
pub(crate) fn parse(bytes: &[u8], errors: &mut Vec<ManifestError>) -> Result<Node, ManifestError> {
    let text = std::str::from_utf8(bytes).map_err(|e| {
        let valid = String::from_utf8_lossy(&bytes[..e.valid_up_to()]);
        let line = valid.matches('\n').count() + 1;
        let column = valid.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        ManifestError::new(
            (line, column),
            Some(Code::MalformedDocument),
            "the file is not valid UTF-8",
        )
    })?;
    let mut builder = Builder {
        parser: Parser::new_from_str(text),
        anchors: HashMap::new(),
        nodes: 0,
        errors,
    };
    let mut document = None;
    loop {
        let (event, at) = builder.next()?;
        match event {
            Event::StreamStart | Event::DocumentEnd | Event::Nothing => {}
            Event::StreamEnd => break,
            Event::DocumentStart(_) if document.is_some() => {
                return Err(unsupported(at, "the file holds more than one document"));
            }
            Event::DocumentStart(_) => {
                let (event, at) = builder.next()?;
                document = Some(builder.node(event, at, 1)?.node);
            }
            _ => return Err(malformed(at, "a document is expected")),
        }
    }
    Ok(document.unwrap_or_else(|| Node {
        at: (1, 1),
        value: Rc::new(Value::Plain(String::new())),
    }))
}

fn malformed(at: At, message: &str) -> ManifestError {
    ManifestError::new(at, Some(Code::MalformedDocument), message)
}

fn unsupported(at: At, message: impl Into<String>) -> ManifestError {
    ManifestError::new(at, Some(Code::UnsupportedDocument), message)
}

fn too_large(at: At) -> ManifestError {
    ManifestError::new(
        at,
        Some(Code::LimitExceeded),
        format!("the document has more than {MAX_DEPTH} levels or {MAX_NODES} nodes"),
    )
}

/// A node with the levels and the nodes in it, so that an alias counts as
/// the copy that it stands for.
#[derive(Clone)]
struct Built {
    node: Node,
    height: usize,
    size: usize,
}

/// An error that is in the list already.
struct Reported;

/// The kind of value that a tag asks for.
#[derive(PartialEq, Eq)]
enum Tagged {
    /// `!` or `!!str`.
    Text,
    /// Another scalar of the core schema.
    Scalar,
    List,
    Map,
}

struct Builder<'a, 'e> {
    parser: Parser<'a, saphyr_parser::StrInput<'a>>,
    anchors: HashMap<usize, Built>,
    nodes: usize,
    errors: &'e mut Vec<ManifestError>,
}

impl<'a> Builder<'a, '_> {
    fn next(&mut self) -> Result<(Event<'a>, At), ManifestError> {
        match self.parser.next_event() {
            Some(Ok((event, span))) => Ok((event, at(&span))),
            Some(Err(e)) => Err(scan_error(&e)),
            None => Err(malformed((1, 1), "the file ends early")),
        }
    }

    /// The kind that the tag of a node asks for, which must be one of
    /// `kinds`. The error is reported here.
    fn tag(
        &mut self,
        tag: Option<&Tag>,
        at: At,
        kinds: &[Tagged],
    ) -> Result<Option<Tagged>, Reported> {
        let Some(tag) = tag else { return Ok(None) };
        let core = if tag.is_yaml_core_schema() {
            Some(tag.suffix.as_str())
        } else if tag.handle.is_empty() {
            tag.suffix.strip_prefix("tag:yaml.org,2002:")
        } else {
            None
        };
        let nonspecific = (tag.handle.is_empty() && tag.suffix == "!")
            || (tag.handle == "!" && tag.suffix.is_empty());
        let kind = match core {
            _ if nonspecific => Some(Tagged::Text),
            Some("str") => Some(Tagged::Text),
            Some("null" | "bool" | "int" | "float") => Some(Tagged::Scalar),
            Some("seq") => Some(Tagged::List),
            Some("map") => Some(Tagged::Map),
            _ => None,
        };
        let message = match kind {
            Some(kind) if nonspecific || kinds.contains(&kind) => return Ok(Some(kind)),
            Some(_) => format!("the tag {tag} belongs to another kind of value"),
            None => format!("the tag {tag} is not supported"),
        };
        self.errors.push(unsupported(at, message));
        Err(Reported)
    }

    fn node(&mut self, event: Event<'a>, at: At, depth: usize) -> Result<Built, ManifestError> {
        let mut height = 1;
        let mut size = 1;
        let (value, anchor) = match event {
            Event::Alias(id) => {
                let Some(copied) = self.anchors.get(&id).cloned() else {
                    return Err(malformed(at, "the alias has no anchor before it"));
                };
                self.nodes += copied.size;
                if depth + copied.height - 1 > MAX_DEPTH || self.nodes > MAX_NODES {
                    return Err(too_large(at));
                }
                let value = copied.node.value;
                return Ok(Built {
                    node: Node { at, value },
                    ..copied
                });
            }
            Event::Scalar(text, style, anchor, tag) => {
                let kinds = [Tagged::Text, Tagged::Scalar];
                let kind = self.tag(tag.as_deref(), at, &kinds);
                let text = text.into_owned();
                let value = match kind {
                    Err(Reported) => Value::Invalid,
                    Ok(kind) if style == ScalarStyle::Plain && kind != Some(Tagged::Text) => {
                        Value::Plain(text)
                    }
                    Ok(_) => Value::Text(text),
                };
                (value, anchor)
            }
            Event::SequenceStart(anchor, tag) => {
                let kind = self.tag(tag.as_deref(), at, &[Tagged::List]);
                let mut items = Vec::new();
                loop {
                    let (event, at) = self.next()?;
                    if event == Event::SequenceEnd {
                        break;
                    }
                    let item = self.child(event, at, depth, &mut height, &mut size)?;
                    items.push(item);
                }
                (kind.map_or(Value::Invalid, |_| Value::List(items)), anchor)
            }
            Event::MappingStart(anchor, tag) => {
                let kind = self.tag(tag.as_deref(), at, &[Tagged::Map]);
                let mut entries = Vec::new();
                let mut keys = HashSet::new();
                loop {
                    let (event, at) = self.next()?;
                    if event == Event::MappingEnd {
                        break;
                    }
                    let key = self.child(event, at, depth, &mut height, &mut size)?;
                    let text = match &*key.value {
                        Value::Plain(text) | Value::Text(text) => Some(text.clone()),
                        Value::Invalid => None,
                        Value::List(_) | Value::Map(_) => {
                            self.errors.push(unsupported(at, "a key is not a scalar"));
                            None
                        }
                    };
                    let (event, value_at) = self.next()?;
                    let value = self.child(event, value_at, depth, &mut height, &mut size)?;
                    let Some(text) = text else { continue };
                    if !keys.insert(text.clone()) {
                        self.errors.push(ManifestError::new(
                            at,
                            Some(Code::DuplicateDocumentKey),
                            format!("the key {text} is given twice"),
                        ));
                        continue;
                    }
                    entries.push((Key { at, text }, value));
                }
                (kind.map_or(Value::Invalid, |_| Value::Map(entries)), anchor)
            }
            _ => return Err(malformed(at, "a value is expected")),
        };
        self.nodes += 1;
        if depth > MAX_DEPTH || self.nodes > MAX_NODES {
            return Err(too_large(at));
        }
        let built = Built {
            node: Node {
                at,
                value: Rc::new(value),
            },
            height,
            size,
        };
        if anchor != 0 {
            self.anchors.insert(anchor, built.clone());
        }
        Ok(built)
    }

    /// A node inside of another, whose height and size grow with it.
    fn child(
        &mut self,
        event: Event<'a>,
        at: At,
        depth: usize,
        height: &mut usize,
        size: &mut usize,
    ) -> Result<Node, ManifestError> {
        if depth >= MAX_DEPTH {
            return Err(too_large(at));
        }
        let built = self.node(event, at, depth + 1)?;
        *height = (*height).max(built.height + 1);
        *size += built.size;
        Ok(built.node)
    }
}

fn at(span: &Span) -> At {
    (span.start.line(), span.start.col() + 1)
}

fn scan_error(e: &ScanError) -> ManifestError {
    let at = (e.marker().line(), e.marker().col() + 1);
    // The parser has a limit of nesting of its own.
    if e.info().contains("recursion limit") {
        return too_large(at);
    }
    malformed(at, e.info())
}

#[cfg(test)]
mod tests {
    use super::{Plain, resolve};

    #[test]
    fn the_core_schema() {
        let rows: &[(&str, Plain)] = &[
            ("", Plain::Null),
            ("~", Plain::Null),
            ("null", Plain::Null),
            ("nULL", Plain::Text),
            ("True", Plain::Bool),
            ("yes", Plain::Text),
            ("off", Plain::Text),
            ("1", Plain::Int(Some(1))),
            ("-17", Plain::Int(Some(-17))),
            ("010", Plain::Int(Some(10))),
            ("0o17", Plain::Int(Some(15))),
            ("0x1F", Plain::Int(Some(31))),
            ("0x", Plain::Text),
            ("9223372036854775808", Plain::Int(None)),
            ("1.4", Plain::Float),
            ("1.", Plain::Float),
            (".5", Plain::Float),
            ("+1e3", Plain::Float),
            ("1e", Plain::Text),
            (".", Plain::Text),
            ("-", Plain::Text),
            ("-.inf", Plain::Float),
            (".nan", Plain::Float),
            ("1.2.3", Plain::Text),
            ("64MiB", Plain::Text),
        ];
        for (text, want) in rows {
            assert_eq!(resolve(text), *want, "{text:?}");
        }
    }
}
