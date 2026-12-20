//! A small reader of YAML documents into a tree. It reads the events of
//! `saphyr-parser`, as the runtime does, and keeps every scalar as text.

use saphyr_parser::{Event, Parser, Span};

/// A node of a YAML document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// A scalar, as text.
    Scalar(String),
    /// A sequence.
    Seq(Vec<Node>),
    /// A mapping with scalar keys, in the order of the document.
    Map(Vec<(String, Node)>),
}

impl Node {
    /// The value of `key` in a mapping.
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.entries()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    /// The text of a scalar.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Node::Scalar(s) => Some(s),
            _ => None,
        }
    }

    /// The elements of a sequence.
    pub fn as_seq(&self) -> Option<&[Node]> {
        match self {
            Node::Seq(items) => Some(items),
            _ => None,
        }
    }

    /// The entries of a mapping.
    pub fn entries(&self) -> Option<&[(String, Node)]> {
        match self {
            Node::Map(entries) => Some(entries),
            _ => None,
        }
    }
}

/// Parses one YAML document. Aliases, keys that are not scalars, and a key
/// that occurs twice in one mapping are errors.
///
/// # Errors
///
/// A message with the line and the column of the problem.
pub fn parse(text: &str) -> Result<Node, String> {
    let mut parser = Parser::new_from_str(text);
    let mut next = move || match parser.next_event() {
        Some(Ok(e)) => Ok(e),
        Some(Err(e)) => Err(e.to_string()),
        None => Err("the document ends early".to_owned()),
    };
    loop {
        match next()? {
            (Event::StreamStart | Event::DocumentStart(_), _) => {}
            (event, span) => return node(event, span, &mut next),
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

fn node<'a>(
    event: Event<'a>,
    span: Span,
    next: &mut impl FnMut() -> Result<(Event<'a>, Span), String>,
) -> Result<Node, String> {
    match event {
        Event::Scalar(value, ..) => Ok(Node::Scalar(value.into_owned())),
        Event::SequenceStart(..) => {
            let mut items = Vec::new();
            loop {
                match next()? {
                    (Event::SequenceEnd, _) => return Ok(Node::Seq(items)),
                    (event, span) => items.push(node(event, span, next)?),
                }
            }
        }
        Event::MappingStart(..) => {
            let mut entries: Vec<(String, Node)> = Vec::new();
            loop {
                let (key, span) = match next()? {
                    (Event::MappingEnd, _) => return Ok(Node::Map(entries)),
                    (Event::Scalar(key, ..), span) => (key.into_owned(), span),
                    (_, span) => return Err(at(&span, "a key is not a scalar")),
                };
                if entries.iter().any(|(k, _)| *k == key) {
                    return Err(at(&span, &format!("the key {key:?} occurs twice")));
                }
                let (event, span) = next()?;
                entries.push((key, node(event, span, next)?));
            }
        }
        _ => Err(at(&span, "an alias or an unexpected event")),
    }
}
