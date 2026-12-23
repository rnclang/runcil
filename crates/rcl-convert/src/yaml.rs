//! A reader of YAML into a tree that keeps the line of every node. It reads
//! the events of `saphyr-parser`, as the other readers of the workspace do,
//! and keeps every scalar as its text, its style and its tag, so that the
//! converter can read a value the way Ansible reads it.

use std::collections::HashMap;

use saphyr_parser::{Event, Parser, ScalarStyle, Span};

/// A node of a YAML document.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// The line where the node starts, counted from 1.
    pub line: usize,
    /// The column where the node starts, counted from 1.
    pub column: usize,
    /// What the node holds.
    pub kind: Kind,
}

/// The kinds of nodes.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A scalar.
    Scalar(Scalar),
    /// A sequence.
    Seq(Vec<Node>),
    /// A mapping, in the order of the document.
    Map(Vec<(Node, Node)>),
}

/// A scalar: its text, whether it was written without quotes, and its tag.
#[derive(Debug, Clone, PartialEq)]
pub struct Scalar {
    /// The text after the YAML escapes.
    pub text: String,
    /// The scalar was written without quotes and is not a block scalar.
    pub plain: bool,
    /// The tag, such as `!vault`, if the scalar has one.
    pub tag: Option<String>,
}

impl Node {
    /// The scalar of the node.
    pub fn scalar(&self) -> Option<&Scalar> {
        match &self.kind {
            Kind::Scalar(s) => Some(s),
            _ => None,
        }
    }

    /// The text of a scalar node.
    pub fn text(&self) -> Option<&str> {
        self.scalar().map(|s| s.text.as_str())
    }

    /// The entries of a mapping.
    pub fn entries(&self) -> Option<&[(Node, Node)]> {
        match &self.kind {
            Kind::Map(entries) => Some(entries),
            _ => None,
        }
    }

    /// The elements of a sequence.
    pub fn items(&self) -> Option<&[Node]> {
        match &self.kind {
            Kind::Seq(items) => Some(items),
            _ => None,
        }
    }

    /// The value of `key` in a mapping.
    pub fn get(&self, key: &str) -> Option<&Node> {
        self.entries()?
            .iter()
            .find(|(k, _)| k.text() == Some(key))
            .map(|(_, v)| v)
    }

    /// Whether the node is the null of YAML: `~`, `null` or nothing.
    pub fn is_null(&self) -> bool {
        match &self.kind {
            Kind::Scalar(s) => {
                s.plain
                    && s.tag.is_none()
                    && matches!(s.text.as_str(), "" | "~" | "null" | "Null" | "NULL")
            }
            _ => false,
        }
    }
}

/// An error of the YAML text, with its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    /// The line, counted from 1.
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

const MAX_DEPTH: usize = 128;
const BUDGET: usize = 64 * 1024 * 1024;

/// Reads one document. A file without a document is the null scalar. A
/// second document, a duplicate key and a key that is not a scalar are
/// errors.
pub fn parse(text: &str) -> Result<Node, Error> {
    let mut reader = Reader {
        parser: Parser::new_from_str(text),
        anchors: HashMap::new(),
        budget: BUDGET,
    };
    let (event, span) = reader.next()?;
    if event != Event::StreamStart {
        return Err(error(&span, "the text is not YAML"));
    }
    let (event, span) = reader.next()?;
    let doc = match event {
        Event::StreamEnd => {
            return Ok(Node {
                line: 1,
                column: 1,
                kind: Kind::Scalar(Scalar {
                    text: String::new(),
                    plain: true,
                    tag: None,
                }),
            });
        }
        Event::DocumentStart(_) => {
            let (event, span) = reader.next()?;
            reader.node(event, span, 0)?
        }
        _ => return Err(error(&span, "a document is expected")),
    };
    let (event, span) = reader.next()?;
    if event != Event::DocumentEnd {
        return Err(error(&span, "the end of the document is expected"));
    }
    let (event, span) = reader.next()?;
    if event != Event::StreamEnd {
        return Err(error(&span, "a file holds one YAML document"));
    }
    Ok(doc)
}

fn error(span: &Span, message: &str) -> Error {
    Error {
        line: span.start.line().max(1),
        message: message.to_owned(),
    }
}

struct Reader<'a> {
    parser: Parser<'a, saphyr_parser::StrInput<'a>>,
    anchors: HashMap<usize, Node>,
    budget: usize,
}

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<(Event<'a>, Span), Error> {
        match self.parser.next_event() {
            None => Err(Error {
                line: 1,
                message: "the document ends early".to_owned(),
            }),
            Some(Ok(event)) => Ok(event),
            Some(Err(e)) => Err(Error {
                line: e.marker().line().max(1),
                message: e.info().to_owned(),
            }),
        }
    }

    fn charge(&mut self, span: &Span, size: usize) -> Result<(), Error> {
        self.budget = self.budget.checked_sub(size).ok_or_else(|| {
            error(
                span,
                "the document is too large after its aliases are expanded",
            )
        })?;
        Ok(())
    }

    fn node(&mut self, event: Event<'a>, span: Span, depth: usize) -> Result<Node, Error> {
        if depth > MAX_DEPTH {
            return Err(error(&span, "the document is nested too deeply"));
        }
        let line = span.start.line().max(1);
        let column = span.start.col() + 1;
        self.charge(&span, size_of::<Node>())?;
        let (anchor, kind) = match event {
            Event::Scalar(value, style, anchor, tag) => {
                self.charge(&span, value.len())?;
                let scalar = Scalar {
                    text: value.into_owned(),
                    plain: style == ScalarStyle::Plain,
                    tag: tag.map(|t| format!("{}{}", t.handle, t.suffix)),
                };
                (anchor, Kind::Scalar(scalar))
            }
            Event::SequenceStart(anchor, _) => {
                let mut items = Vec::new();
                loop {
                    let (event, span) = self.next()?;
                    if event == Event::SequenceEnd {
                        break;
                    }
                    items.push(self.node(event, span, depth + 1)?);
                }
                (anchor, Kind::Seq(items))
            }
            Event::MappingStart(anchor, _) => {
                let mut entries: Vec<(Node, Node)> = Vec::new();
                loop {
                    let (event, span) = self.next()?;
                    if event == Event::MappingEnd {
                        break;
                    }
                    let key = self.node(event, span, depth + 1)?;
                    let Some(text) = key.text() else {
                        return Err(Error {
                            line: key.line,
                            message: "a key of a mapping is not a scalar".to_owned(),
                        });
                    };
                    if entries.iter().any(|(k, _)| k.text() == Some(text)) {
                        return Err(Error {
                            line: key.line,
                            message: format!("the key {text:?} occurs twice"),
                        });
                    }
                    let (event, span) = self.next()?;
                    let value = self.node(event, span, depth + 1)?;
                    entries.push((key, value));
                }
                (anchor, Kind::Map(entries))
            }
            Event::Alias(id) => {
                let node = self
                    .anchors
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| error(&span, "an alias names no anchor"))?;
                self.charge(&span, estimate(&node))?;
                return Ok(Node {
                    line,
                    column,
                    kind: node.kind,
                });
            }
            _ => return Err(error(&span, "a value is expected")),
        };
        let node = Node { line, column, kind };
        if anchor != 0 {
            self.anchors.insert(anchor, node.clone());
        }
        Ok(node)
    }
}

fn estimate(node: &Node) -> usize {
    size_of::<Node>()
        + match &node.kind {
            Kind::Scalar(s) => s.text.len(),
            Kind::Seq(items) => items.iter().map(estimate).sum(),
            Kind::Map(entries) => entries.iter().map(|(k, v)| estimate(k) + estimate(v)).sum(),
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_count_from_one() {
        let doc = parse("- hosts: all\n  tasks:\n    - name: a\n      debug: {msg: hi}\n").unwrap();
        let play = &doc.items().unwrap()[0];
        assert_eq!(play.line, 1);
        let task = &play.get("tasks").unwrap().items().unwrap()[0];
        assert_eq!((task.line, task.column), (3, 7));
        assert_eq!(task.get("debug").unwrap().line, 4);
    }

    #[test]
    fn tags_styles_and_aliases_are_kept() {
        let doc = parse("a: !vault |\n  $ANSIBLE\nb: &x 'q'\nc: *x\nd: yes\n").unwrap();
        let a = doc.get("a").unwrap().scalar().unwrap();
        assert_eq!(a.tag.as_deref(), Some("!vault"));
        assert!(!doc.get("b").unwrap().scalar().unwrap().plain);
        assert_eq!(doc.get("c").unwrap().text(), Some("q"));
        assert!(doc.get("d").unwrap().scalar().unwrap().plain);
    }

    #[test]
    fn errors_have_lines() {
        assert_eq!(parse("a: 1\na: 2\n").unwrap_err().line, 2);
        assert!(parse("- [a\n").is_err());
        assert!(parse("a: 1\n---\nb: 2\n").is_err());
        assert!(parse("").unwrap().is_null());
    }
}
