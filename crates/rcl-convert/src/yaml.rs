//! A reader of YAML into a tree that keeps the line of every node. It reads
//! the events of `saphyr-parser`, as the other readers of the workspace do,
//! and keeps every scalar as its text, its style and its tag, so that the
//! converter can read a value the way Ansible reads it.

use std::collections::HashMap;

use saphyr_parser::{Event, Parser, ScalarStyle, Span, Tag};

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
    /// A list or a mapping around the scalar has the tag `!unsafe`, so its
    /// text is no template.
    pub quiet: bool,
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

/// A key that occurs twice in one mapping, with the line of the later one.
#[derive(Debug, Clone, PartialEq)]
pub struct Repeated {
    /// The line, counted from 1.
    pub line: usize,
    /// The key.
    pub key: String,
}

/// Reads one document, as [`noting`] does.
pub fn parse(text: &str) -> Result<Node, Error> {
    noting(text).map(|(doc, _)| doc)
}

/// Reads one document in which no key occurs twice.
pub fn strict(text: &str) -> Result<Node, Error> {
    strict_with_merges(text).map(|(doc, _)| doc)
}

/// A merged mapping preserves the winning values but can lose the
/// positions at which Ansible first inserted its keys. An inventory used
/// for a rollout needs to know whether the reader expanded any such key.
pub(crate) fn strict_with_merges(text: &str) -> Result<(Node, bool), Error> {
    let (doc, notes) = document(text)?;
    match notes.repeated.into_iter().next() {
        Some(Repeated { line, key }) => Err(Error {
            line,
            message: format!("the key {key:?} occurs twice"),
        }),
        None => Ok((doc, notes.merged)),
    }
}

/// Reads one document. A file without a document is the null scalar. A
/// second document and a key that is not a scalar are errors. If a key
/// occurs twice, its last value counts, as in Ansible, which gives a warning.
/// The result has these keys too.
///
/// PyYAML accepts a line of a quoted scalar that is not indented more than
/// its key, such as a `}}"` at the start of a line, and YAML does not. The
/// indentation of such a line is no part of the value, so it gets more.
pub fn noting(text: &str) -> Result<(Node, Vec<Repeated>), Error> {
    document(text).map(|(doc, notes)| (doc, notes.repeated))
}

#[derive(Default)]
struct Notes {
    repeated: Vec<Repeated>,
    merged: bool,
}

fn document(text: &str) -> Result<(Node, Notes), Error> {
    let mut text = std::borrow::Cow::Borrowed(text);
    for _ in 0..1000 {
        match read(&text) {
            // The scanner gives this diagnostic only in a quoted scalar.
            // It points at the continuation line, unlike the error below.
            Err(e) if e.message == "tab cannot be used as indentation" => {
                let start: usize = text
                    .split_inclusive('\n')
                    .take(e.line - 1)
                    .map(str::len)
                    .sum();
                let line = &text[start..];
                let leading = line.len() - line.trim_start_matches([' ', '\t']).len();
                if !line[..leading].contains('\t') {
                    return Err(e);
                }
                text.to_mut()
                    .replace_range(start..start + leading, &" ".repeat(leading));
            }
            Err(e) if e.message.contains("invalid indentation in quoted scalar") => {
                match indented(&text, e.line) {
                    Some(better) => text = better.into(),
                    None => return Err(e),
                }
            }
            result => return result,
        }
    }
    read(&text)
}

/// `text` with more indentation on the first line that has too little for the
/// quoted scalar that starts at `line`.
fn indented(text: &str, line: usize) -> Option<String> {
    let spaces = |l: &str| l.len() - l.trim_start_matches([' ', '-']).len();
    let mut lines: Vec<&str> = text.lines().collect();
    let key = spaces(lines.get(line.checked_sub(1)?)?);
    let more = (line..lines.len()).find(|i| {
        let l = lines[*i];
        !l.trim().is_empty() && l.len() - l.trim_start().len() <= key
    })?;
    let better = format!("{}{}", " ".repeat(key + 1), lines[more].trim_start());
    lines[more] = &better;
    Some(lines.join("\n") + "\n")
}

fn read(text: &str) -> Result<(Node, Notes), Error> {
    let mut reader = Reader {
        parser: Parser::new_from_str(text),
        anchors: HashMap::new(),
        budget: BUDGET,
        notes: Notes::default(),
    };
    let (event, span) = reader.next()?;
    if event != Event::StreamStart {
        return Err(error(&span, "the text is not YAML"));
    }
    let (event, span) = reader.next()?;
    let doc = match event {
        Event::StreamEnd => {
            let empty = Node {
                line: 1,
                column: 1,
                kind: Kind::Scalar(Scalar {
                    text: String::new(),
                    plain: true,
                    tag: None,
                    quiet: false,
                }),
            };
            return Ok((empty, Notes::default()));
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
    Ok((doc, reader.notes))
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
    notes: Notes,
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
                    tag: tag_name(tag.as_deref()),
                    quiet: false,
                };
                (anchor, Kind::Scalar(scalar))
            }
            Event::SequenceStart(anchor, tag) => {
                let mut items = Vec::new();
                loop {
                    let (event, span) = self.next()?;
                    if event == Event::SequenceEnd {
                        break;
                    }
                    items.push(self.node(event, span, depth + 1)?);
                }
                (anchor, tagged(tag_name(tag.as_deref()), Kind::Seq(items)))
            }
            Event::MappingStart(anchor, tag) => {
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
                    let before = entries.iter().position(|(k, _)| k.text() == Some(text));
                    if let Some(i) = before {
                        // 1 and "1" can be two keys. Ansible reads only the
                        // last of two merges and says nothing about it.
                        let kind = |k: &Node| k.scalar().map(|s| (s.plain, s.tag.clone()));
                        if text == "<<" || kind(&key) != kind(&entries[i].0) {
                            return Err(Error {
                                line: key.line,
                                message: format!("the key {text:?} occurs twice"),
                            });
                        }
                        self.notes.repeated.push(Repeated {
                            line: key.line,
                            key: text.to_owned(),
                        });
                    }
                    let (event, span) = self.next()?;
                    let value = self.node(event, span, depth + 1)?;
                    match before {
                        Some(i) => entries[i] = (key, value),
                        None => entries.push((key, value)),
                    }
                }
                let kind = Kind::Map(merged(entries, &mut self.notes)?);
                (anchor, tagged(tag_name(tag.as_deref()), kind))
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

/// The name of a tag: `!vault`, or `!!int` for a tag of YAML itself.
fn tag_name(tag: Option<&Tag>) -> Option<String> {
    let name = tag.map(|t| format!("{}{}", t.handle, t.suffix))?;
    Some(match name.strip_prefix("tag:yaml.org,2002:") {
        Some(own) => format!("!!{own}"),
        None => name,
    })
}

/// A list or a mapping under a tag. `!unsafe` turns the templates in it into
/// text. Another tag than the one that the node has anyway makes it a value
/// that the converter does not read: a scalar with that tag.
fn tagged(tag: Option<String>, mut kind: Kind) -> Kind {
    match tag.as_deref() {
        None | Some("!" | "!!seq" | "!!map") => kind,
        Some("!unsafe") => {
            quiet(&mut kind);
            kind
        }
        Some(_) => Kind::Scalar(Scalar {
            text: String::new(),
            plain: false,
            tag,
            quiet: false,
        }),
    }
}

fn quiet(kind: &mut Kind) {
    match kind {
        Kind::Scalar(s) => s.quiet = true,
        Kind::Seq(items) => items.iter_mut().for_each(|n| quiet(&mut n.kind)),
        Kind::Map(entries) => entries.iter_mut().for_each(|(_, v)| quiet(&mut v.kind)),
    }
}

/// The entries with the merge key `<<` of YAML 1.1 replaced by the entries
/// of its mapping, or of its list of mappings. A key of the mapping itself
/// wins over a merged one, and an earlier mapping of the list over a later.
fn merged(entries: Vec<(Node, Node)>, notes: &mut Notes) -> Result<Vec<(Node, Node)>, Error> {
    let is_merge = |k: &Node| {
        k.scalar()
            .is_some_and(|s| s.plain && s.tag.is_none() && s.text == "<<")
    };
    if !entries.iter().any(|(k, _)| is_merge(k)) {
        return Ok(entries);
    }
    notes.merged = true;
    let (merges, own): (Vec<_>, Vec<_>) = entries.into_iter().partition(|(k, _)| is_merge(k));
    let mut out: Vec<(Node, Node)> = Vec::new();
    for (key, value) in merges {
        let sources = match value.kind {
            Kind::Seq(items) => items,
            _ => vec![value],
        };
        for source in sources {
            let Kind::Map(list) = source.kind else {
                return Err(Error {
                    line: key.line,
                    message: "<< merges something that is not a mapping".to_owned(),
                });
            };
            for (k, v) in list {
                let known = |(o, _): &(Node, Node)| o.text() == k.text();
                if !out.iter().any(known) && !own.iter().any(known) {
                    out.push((k, v));
                }
            }
        }
    }
    out.extend(own);
    Ok(out)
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
    fn the_last_value_of_a_repeated_key_counts() {
        let (doc, repeated) = noting("a: 1\nb: 2\na: 3\nc: {d: 4, d: 5}\n").expect("yaml");
        assert_eq!(doc.get("a").and_then(Node::text), Some("3"));
        let entries = doc.entries().expect("a mapping");
        let keys: Vec<_> = entries.iter().filter_map(|(k, _)| k.text()).collect();
        assert_eq!(keys, ["a", "b", "c"]);
        let lines: Vec<_> = repeated.iter().map(|r| (r.line, r.key.as_str())).collect();
        assert_eq!(lines, [(3, "a"), (4, "d")]);
        assert_eq!(strict("a: 1\na: 2\n").expect_err("repeated").line, 2);
        for text in ["<<: {a: 1}\n<<: {a: 2}\n", "1: a\n\"1\": b\n"] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_quoted_scalar_ends_at_any_column() {
        let node = parse("a: \"{{\n  b\n}}\"\nlist:\n  - c: 'x\n  y'\nd: 1\n").expect("yaml");
        assert_eq!(node.get("a").and_then(Node::text), Some("{{ b }}"));
        let item = &node.get("list").and_then(Node::items).expect("a list")[0];
        assert_eq!(item.get("c").and_then(Node::text), Some("x y"));
        assert_eq!(node.get("d").map(|n| n.line), Some(7));
    }

    #[test]
    fn leading_tabs_in_a_quoted_continuation_are_folded() {
        let text = "a: 'one\n\ttwo\tthree'\r\nb: \"x\r\n\t\ty\r\n\tz\"\r\nc: 1\r\n";
        let node = parse(text).expect("quoted lines");
        assert_eq!(node.get("a").and_then(Node::text), Some("one two\tthree"));
        assert_eq!(node.get("b").and_then(Node::text), Some("x y z"));
        assert_eq!(node.get("c").map(|n| n.line), Some(6));
        assert!(parse("a:\n\tb: 1\n").is_err());
    }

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
    fn merge_keys_give_way_to_own_keys() {
        let doc = parse(
            "a: &a {x: 1, y: 1}\nb: &b {y: 2, z: 2}\nc:\n  <<: [*a, *b]\n  z: 3\nd: {'<<': 4}\n",
        )
        .unwrap();
        let c = doc.get("c").unwrap();
        let text = |k: &str| c.get(k).unwrap().text().unwrap().to_owned();
        assert_eq!(
            (text("x"), text("y"), text("z")),
            ("1".into(), "1".into(), "3".into())
        );
        assert_eq!(c.entries().unwrap().len(), 3);
        assert_eq!(doc.get("d").unwrap().get("<<").unwrap().text(), Some("4"));
        assert_eq!(parse("a:\n  <<: 5\n").unwrap_err().line, 2);
    }

    #[test]
    fn tags_of_collections() {
        let doc = parse("a: !unsafe ['{{ x }}', 1]\nb: !!set {x, y}\nc: !!seq [1]\n").unwrap();
        let a = doc.get("a").unwrap().items().unwrap();
        assert!(a.iter().all(|n| n.scalar().unwrap().quiet));
        let b = doc.get("b").unwrap().scalar().unwrap();
        assert_eq!(b.tag.as_deref(), Some("!!set"));
        assert_eq!(doc.get("c").unwrap().items().unwrap().len(), 1);
    }

    #[test]
    fn errors_have_lines() {
        assert_eq!(strict("a: 1\na: 2\n").unwrap_err().line, 2);
        assert!(parse("- [a\n").is_err());
        assert!(parse("a: 1\n---\nb: 2\n").is_err());
        assert!(parse("").unwrap().is_null());
    }
}
