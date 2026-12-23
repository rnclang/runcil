//! The Runcil source that the converter writes: a small tree of files,
//! steps, groups and properties, and its text. The text goes through the
//! formatter afterwards, so this module only has to write valid source.

use std::fmt::Write as _;

/// The value of a property.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// An expression on the line of its key.
    Expr(String),
    /// A text of several lines, written as a block literal.
    Text(String),
    /// A block of fields below the key, such as `policy` or `env`.
    Block(Vec<Prop>),
}

/// A property of a step or a group: a key and its value.
#[derive(Debug, Clone, PartialEq)]
pub struct Prop {
    /// The key, such as `title` or `"PATH"` in `env`.
    pub key: String,
    /// The value.
    pub value: Value,
}

impl Prop {
    /// A property with an expression as its value.
    pub fn expr(key: &str, value: impl Into<String>) -> Prop {
        Prop {
            key: key.to_owned(),
            value: Value::Expr(value.into()),
        }
    }
}

/// An invocation of an operation or of a module.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Step {
    /// Comment lines above the step, without `#`.
    pub comments: Vec<String>,
    /// The session before the head, such as `sudo`.
    pub session: Option<String>,
    /// The head, such as `package` or `apt.repository`.
    pub head: String,
    /// The primary argument.
    pub primary: Option<String>,
    /// The name after `as`.
    pub alias: Option<String>,
    /// The properties of the block.
    pub props: Vec<Prop>,
}

impl Step {
    /// A step with a head and a primary argument.
    pub fn new(head: &str, primary: Option<String>) -> Step {
        Step {
            head: head.to_owned(),
            primary,
            ..Step::default()
        }
    }

    /// Adds a property.
    pub fn prop(&mut self, key: &str, value: impl Into<String>) {
        self.props.push(Prop::expr(key, value));
    }

    /// The value of the property `key`, if it is an expression.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.props.iter().find_map(|p| match &p.value {
            Value::Expr(e) if p.key == key => Some(e.as_str()),
            _ => None,
        })
    }
}

/// A group with hooks.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Group {
    /// Comment lines above the group.
    pub comments: Vec<String>,
    /// The title, an expression.
    pub title: String,
    /// The properties before `steps`.
    pub props: Vec<Prop>,
    /// The steps.
    pub steps: Vec<Item>,
    /// The hook `on failure`.
    pub on_failure: Vec<Item>,
    /// The hook `always`.
    pub always: Vec<Item>,
}

/// One entry of a sequence of steps.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// An invocation.
    Step(Step),
    /// A group.
    Group(Group),
    /// A `values` block, with comment lines above it.
    Values(Vec<String>, Vec<(String, Value)>),
    /// Comment lines on their own.
    Comment(Vec<String>),
}

/// A parameter of the scenario.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    /// The documentation comment.
    pub doc: Vec<String>,
    /// The name.
    pub name: String,
    /// The type.
    pub ty: String,
    /// The default, an expression.
    pub default: Option<String>,
    /// Declared with `secret` instead of `param`.
    pub secret: bool,
}

/// A handler.
#[derive(Debug, Clone, PartialEq)]
pub struct Handler {
    /// Comment lines above the handler.
    pub comments: Vec<String>,
    /// The name.
    pub name: String,
    /// The steps.
    pub steps: Vec<Item>,
}

/// A scenario file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct File {
    /// The documentation of the file.
    pub doc: Vec<String>,
    /// Imports: the path and the alias.
    pub imports: Vec<(String, String)>,
    /// Parameters and secrets.
    pub params: Vec<Param>,
    /// Resources: the name, `text` or `bytes`, and the path.
    pub resources: Vec<(String, String, String)>,
    /// Sessions of `sudo` as another user: the name and the user.
    pub sessions: Vec<(String, String)>,
    /// Handlers.
    pub handlers: Vec<Handler>,
    /// The steps.
    pub steps: Vec<Item>,
}

impl File {
    /// The text of the file, before the formatter.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for line in &self.doc {
            doc_line(&mut out, 0, line);
        }
        let mut sections: Vec<String> = Vec::new();
        if !self.imports.is_empty() {
            let mut s = String::new();
            for (path, alias) in &self.imports {
                let _ = writeln!(s, "import {} as {alias}", string(path));
            }
            sections.push(s);
        }
        if !self.params.is_empty() {
            let mut s = String::new();
            for p in &self.params {
                for line in &p.doc {
                    doc_line(&mut s, 0, line);
                }
                let word = if p.secret { "secret" } else { "param" };
                let _ = write!(s, "{word} {}: {}", p.name, p.ty);
                if let Some(d) = &p.default {
                    let _ = write!(s, " = {d}");
                }
                s.push('\n');
            }
            sections.push(s);
        }
        if !self.resources.is_empty() {
            let mut s = String::from("resources:\n");
            for (name, kind, path) in &self.resources {
                let _ = writeln!(s, "    {name}: {kind} {}", string(path));
            }
            sections.push(s);
        }
        if !self.sessions.is_empty() {
            let mut s = String::from("sessions:\n");
            for (name, user) in &self.sessions {
                let _ = writeln!(s, "    {name}: sudo:\n        user: {}", string(user));
            }
            sections.push(s);
        }
        for h in &self.handlers {
            let mut s = String::new();
            comments(&mut s, 0, &h.comments);
            let _ = writeln!(s, "handler {}:", h.name);
            items(&mut s, 1, &h.steps);
            sections.push(s);
        }
        for item in &self.steps {
            let mut s = String::new();
            items(&mut s, 0, std::slice::from_ref(item));
            sections.push(s);
        }
        if !self.doc.is_empty() && !sections.is_empty() {
            out.push('\n');
        }
        out.push_str(&sections.join("\n"));
        out
    }
}

/// A line of a comment with its control characters other than a tab
/// escaped: the lexer accepts no other in a comment.
fn visible(line: &str) -> String {
    line.chars()
        .map(|c| {
            if c.is_control() && c != '\t' {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

fn indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("    ");
    }
}

fn doc_line(out: &mut String, level: usize, text: &str) {
    // A text from the input can have line breaks: every line is a comment.
    for line in text.split('\n') {
        let line = visible(line.trim_end());
        indent(out, level);
        if line.is_empty() {
            out.push_str("##\n");
        } else {
            let _ = writeln!(out, "## {line}");
        }
    }
}

fn comments(out: &mut String, level: usize, lines: &[String]) {
    for line in lines.iter().flat_map(|l| l.split('\n')) {
        indent(out, level);
        if line.trim().is_empty() {
            out.push_str("#\n");
        } else {
            let _ = writeln!(out, "# {}", visible(line.trim_end()));
        }
    }
}

fn items(out: &mut String, level: usize, list: &[Item]) {
    for (i, item) in list.iter().enumerate() {
        if i > 0 && level == 0 {
            out.push('\n');
        }
        match item {
            Item::Step(step) => write_step(out, level, step),
            Item::Group(group) => write_group(out, level, group),
            Item::Values(notes, entries) => {
                comments(out, level, notes);
                indent(out, level);
                out.push_str("values:\n");
                props(
                    out,
                    level + 1,
                    &entries
                        .iter()
                        .map(|(k, v)| Prop {
                            key: k.clone(),
                            value: v.clone(),
                        })
                        .collect::<Vec<_>>(),
                );
            }
            Item::Comment(lines) => comments(out, level, lines),
        }
    }
}

fn write_step(out: &mut String, level: usize, step: &Step) {
    comments(out, level, &step.comments);
    indent(out, level);
    if let Some(session) = &step.session {
        let _ = write!(out, "{session}.");
    }
    out.push_str(&step.head);
    if let Some(primary) = &step.primary {
        let _ = write!(out, " {primary}");
    }
    if let Some(alias) = &step.alias {
        let _ = write!(out, " as {alias}");
    }
    if step.props.is_empty() {
        out.push('\n');
        return;
    }
    out.push_str(":\n");
    props(out, level + 1, &step.props);
}

fn write_group(out: &mut String, level: usize, group: &Group) {
    comments(out, level, &group.comments);
    indent(out, level);
    let _ = writeln!(out, "group {}:", group.title);
    props(out, level + 1, &group.props);
    for (key, list) in [
        ("steps", &group.steps),
        ("on failure", &group.on_failure),
        ("always", &group.always),
    ] {
        if list.is_empty() && key != "steps" {
            continue;
        }
        indent(out, level + 1);
        let _ = writeln!(out, "{key}:");
        items(out, level + 2, list);
    }
}

fn props(out: &mut String, level: usize, list: &[Prop]) {
    for p in list {
        indent(out, level);
        match &p.value {
            Value::Expr(e) => {
                let _ = writeln!(out, "{}: {e}", p.key);
            }
            Value::Text(t) => {
                let (marker, body) = block_literal(t);
                let _ = writeln!(out, "{}: {marker}", p.key);
                for line in body.split('\n') {
                    if line.is_empty() {
                        out.push('\n');
                    } else {
                        indent(out, level + 1);
                        let _ = writeln!(out, "{line}");
                    }
                }
            }
            Value::Block(inner) => {
                let _ = writeln!(out, "{}:", p.key);
                props(out, level + 1, inner);
            }
        }
    }
}

/// The marker and the lines of a block literal for `text`.
fn block_literal(text: &str) -> (&'static str, &str) {
    let body = text.trim_end_matches('\n');
    let trailing = text.len() - body.len();
    let marker = match trailing {
        0 => "|-",
        1 => "|",
        _ => "|+",
    };
    if trailing > 1 {
        // With `+` the empty lines at the end belong to the text.
        return (marker, &text[..text.len() - 1]);
    }
    (marker, body)
}

/// Whether `text` can be written as a block literal: it has a line break,
/// its lines have no spaces or tabs at their ends and no carriage return,
/// and its first line does not start with a space.
pub fn fits_block(text: &str) -> bool {
    text.contains('\n')
        && !text.contains('\r')
        && !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
        && !text.starts_with([' ', '\t'])
        && text.lines().all(|l| !l.ends_with([' ', '\t']))
        && text.lines().any(|l| !l.trim().is_empty())
}

/// A string literal that holds `s` and inserts nothing.
pub fn string(s: &str) -> String {
    let needs_double = s
        .chars()
        .any(|c| c == '\n' || c == '\r' || (c.is_control() && c != '\t'));
    if !needs_double && (s.contains('$') || s.contains('\\')) {
        return format!("'{}'", s.replace('\'', "''"));
    }
    format!("\"{}\"", escape(s))
}

/// The text of `s` inside a string in double quotes.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '$' => out.push_str("$$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04X}");
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// A value for text: a block literal if it has several lines and fits one,
/// else a string literal.
pub fn text_value(s: &str) -> Value {
    if fits_block(s) {
        Value::Text(s.to_owned())
    } else {
        Value::Expr(string(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_quoted_without_insertions() {
        let rows = [
            ("plain", "\"plain\""),
            ("a \"b\"", "\"a \\\"b\\\"\""),
            ("cost $5", "'cost $5'"),
            ("it's $x", "'it''s $x'"),
            ("a\nb$", "\"a\\nb$$\""),
            ("C:\\x", "'C:\\x'"),
        ];
        for (input, want) in rows {
            assert_eq!(string(input), want, "{input}");
        }
    }

    #[test]
    fn block_literals_keep_the_end_of_the_text() {
        assert_eq!(block_literal("a\nb\n"), ("|", "a\nb"));
        assert_eq!(block_literal("a\nb"), ("|-", "a\nb"));
        assert_eq!(block_literal("a\n\n"), ("|+", "a\n"));
        assert!(!fits_block("one line"));
        assert!(!fits_block("a \nb\n"));
        assert!(fits_block("a\n  b\n"));
    }
}
