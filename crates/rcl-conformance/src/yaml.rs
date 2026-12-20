//! A small reader of YAML documents into a tree, for the case files. It reads
//! the events of `saphyr-parser`, as the runtime does, and keeps every scalar
//! as text.

use std::collections::{BTreeMap, BTreeSet};

use saphyr_parser::{Event, Parser, ScalarStyle, Span};

/// A node of a YAML document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    /// A plain scalar. In expected values, `true` is a Boolean.
    Scalar(String),
    /// A quoted or block scalar. In expected values, `"true"` is text.
    Text(String),
    /// A sequence.
    Seq(Vec<Node>),
    /// A mapping with scalar keys, in the order of the document.
    Map(Vec<(String, Node)>),
}

impl Node {
    /// The value of `key` in a mapping.
    pub fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The text of a scalar.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Node::Scalar(s) | Node::Text(s) => Some(s),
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
}

impl From<&Node> for rcl_contract::yaml::Node {
    fn from(value: &Node) -> Self {
        match value {
            Node::Scalar(s) | Node::Text(s) => Self::Scalar(s.clone()),
            Node::Seq(items) => Self::Seq(items.iter().map(Into::into).collect()),
            Node::Map(entries) => Self::Map(
                entries
                    .iter()
                    .map(|(key, value)| (key.clone(), value.into()))
                    .collect(),
            ),
        }
    }
}

/// Reads one document. Cases can reuse an earlier contract by alias.
/// A duplicate key, a cycle or a second document is an error.
pub fn parse(text: &str) -> Result<Node, String> {
    let mut reader = Reader {
        parser: Parser::new_from_str(text),
        anchors: BTreeMap::new(),
        budget: 16 * 1024 * 1024,
    };
    reader.expect(Event::StreamStart)?;
    if !matches!(reader.next()?.0, Event::DocumentStart(_)) {
        return Err("expected one YAML document".to_owned());
    }
    let (event, span) = reader.next()?;
    let (doc, _) = reader.node(event, span, 0)?;
    reader.expect(Event::DocumentEnd)?;
    reader.expect(Event::StreamEnd)?;
    Ok(doc)
}

fn at(span: &Span, msg: &str) -> String {
    format!(
        "line {}, column {}: {msg}",
        span.start.line(),
        span.start.col() + 1
    )
}

const MAX_DEPTH: usize = 128;

struct Anchor {
    node: Node,
    size: usize,
    // Edges from this node to its deepest descendant, including aliases.
    height: usize,
}

struct Reader<'a> {
    parser: Parser<'a, saphyr_parser::StrInput<'a>>,
    anchors: BTreeMap<usize, Anchor>,
    // Charge aliases before cloning so a small file cannot expand without bound.
    budget: usize,
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<(Event<'a>, Span), String> {
        self.parser
            .next_event()
            .ok_or("the document ends early")?
            .map_err(|e| e.to_string())
    }

    fn expect(&mut self, want: Event<'_>) -> Result<(), String> {
        let (got, span) = self.next()?;
        if got == want {
            Ok(())
        } else {
            Err(at(&span, &format!("expected {want:?}, got {got:?}")))
        }
    }

    fn charge(&mut self, size: usize) -> Result<(), String> {
        self.budget = self
            .budget
            .checked_sub(size)
            .ok_or("case file too large after expanding aliases")?;
        Ok(())
    }

    fn node(
        &mut self,
        event: Event<'a>,
        span: Span,
        depth: usize,
    ) -> Result<(Node, usize), String> {
        if depth > MAX_DEPTH {
            return Err(at(&span, "the case data is nested too deeply"));
        }
        let mut height = 0;
        let before = self.budget;
        self.charge(size_of::<Node>())?;
        let (anchor, node) = match event {
            Event::Scalar(value, style, anchor, None) => {
                self.charge(value.len())?;
                let node = if style == ScalarStyle::Plain {
                    Node::Scalar(value.into_owned())
                } else {
                    Node::Text(value.into_owned())
                };
                (anchor, node)
            }
            Event::SequenceStart(anchor, None) => {
                let mut items = Vec::new();
                loop {
                    let (event, span) = self.next()?;
                    if event == Event::SequenceEnd {
                        break;
                    }
                    let (item, child) = self.node(event, span, depth + 1)?;
                    height = height.max(1 + child);
                    items.push(item);
                }
                (anchor, Node::Seq(items))
            }
            Event::MappingStart(anchor, None) => {
                let mut entries = Vec::new();
                let mut keys = BTreeSet::new();
                loop {
                    let (event, span) = self.next()?;
                    let key = match event {
                        Event::MappingEnd => break,
                        Event::Scalar(key, _, 0, None) => key.into_owned(),
                        _ => return Err(at(&span, "expected a scalar key")),
                    };
                    if !keys.insert(key.clone()) {
                        return Err(at(&span, &format!("duplicate key {key:?}")));
                    }
                    self.charge(key.len())?;
                    let (event, span) = self.next()?;
                    let (value, child) = self.node(event, span, depth + 1)?;
                    height = height.max(1 + child);
                    entries.push((key, value));
                }
                (anchor, Node::Map(entries))
            }
            Event::Alias(id) => {
                let anchor = self
                    .anchors
                    .get(&id)
                    .ok_or_else(|| at(&span, "unknown or recursive alias"))?;
                if depth + anchor.height > MAX_DEPTH {
                    return Err(at(&span, "the case data is nested too deeply"));
                }
                let height = anchor.height;
                self.charge(anchor.size)?;
                return Ok((self.anchors[&id].node.clone(), height));
            }
            _ => return Err(at(&span, "expected an untagged value")),
        };
        if anchor != 0 {
            let size = before - self.budget;
            self.charge(size)?;
            self.anchors.insert(
                anchor,
                Anchor {
                    node: node.clone(),
                    size,
                    height,
                },
            );
        }
        Ok((node, height))
    }
}
