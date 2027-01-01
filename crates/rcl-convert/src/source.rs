//! The Runcil source that the converter writes: a small tree of files,
//! steps, groups and properties, and its text. The text goes through the
//! formatter afterwards, so this module only has to write valid source.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write as _;

use crate::Origin;

/// The value of a property.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// An expression on the line of its key.
    Expr(String),
    /// A text of several lines, written as a block literal.
    Text(String),
    /// A text of several lines with insertions, written as a block literal
    /// with `f`. Its dollar signs are written for that literal.
    Insert(String),
    /// A text of one line that is written on several, as a folded block, and
    /// whether it has insertions.
    Folded(String, bool),
    /// A block of fields below the key, such as `policy` or `env`.
    Block(Vec<Prop>),
    /// A `match` over the subject: the patterns of each case and its value.
    Match(String, Vec<(String, Value)>),
    /// No value: the key is the whole line, such as `forward args`.
    Bare,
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
    /// The symbols of `@tags` before the step.
    pub tags: Vec<String>,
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
    /// Parameters with a default in the invoked module that this file did not
    /// have at the step: the name, the property and the default.
    pub left: Vec<(String, String, String)>,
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
        let value = value.into();
        // A property that is null is one that the step does not have.
        if value != "null" {
            self.props.push(Prop::expr(key, value));
        }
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
    /// The symbols of `@tags` before the group.
    pub tags: Vec<String>,
    /// The title, an expression.
    pub title: String,
    /// The name of the result bound by the whole group.
    pub alias: Option<String>,
    /// The properties before `steps`.
    pub props: Vec<Prop>,
    /// The handlers of the group.
    pub handlers: Vec<Handler>,
    /// It runs the handlers of the roles inside. Another group gives them to
    /// the scope around it.
    pub runs: bool,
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

/// A template with a file for its text.
#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    /// The name.
    pub name: String,
    /// The parameters: the name and the type.
    pub params: Vec<(String, String)>,
    /// The sections.
    pub sections: Vec<Section>,
    /// The path of the file.
    pub source: String,
}

/// A section of a template.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    /// The name.
    pub name: String,
    /// The names and the list of `each`.
    pub each: Option<String>,
    /// The condition.
    pub when: Option<String>,
    /// The text.
    pub text: Value,
    /// The line of the input with the tag of the section.
    pub at: usize,
    /// The lines of the input for the key of the text and for the lines of
    /// its literal.
    pub lines: Vec<usize>,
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

/// A field of a record type: the name, the type and whether it is optional.
pub type TypeField = (String, String, bool);

/// A closed operation that runs an entire loop as one task.
#[derive(Debug, Clone, PartialEq)]
pub struct Operation {
    /// The name at its call site.
    pub name: String,
    /// The names and types of the values read from the caller.
    pub params: Vec<Param>,
    /// The repeated step or group.
    pub body: Vec<Item>,
}

/// A scenario file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct File {
    /// The documentation of the file.
    pub doc: Vec<String>,
    /// The symbols of `@unit.tags`.
    pub tags: Vec<String>,
    /// Imports: the path and the alias.
    pub imports: Vec<(String, String)>,
    /// Parameters and secrets.
    pub params: Vec<Param>,
    /// Record types: the name and the fields.
    pub types: Vec<(String, Vec<TypeField>)>,
    /// The record types whose fields are parameters of the file too.
    pub embeds: Vec<String>,
    /// Templates.
    pub templates: Vec<Template>,
    /// Sessions of `sudo` as another user: the name and the expression for the user.
    pub sessions: Vec<(String, String)>,
    /// Local operations that collect a whole task result.
    pub operations: Vec<Operation>,
    /// Handlers.
    pub handlers: Vec<Handler>,
    /// The steps.
    pub steps: Vec<Item>,
    /// What a module gives to its caller: the names and the expressions.
    pub outputs: Vec<(String, String)>,
    /// The places of the input where the names of the file come from.
    pub names: Names,
    /// The file of the input that stands for everything without a place.
    pub from: String,
}

/// Names with a file of the input and a line.
pub type Names = HashMap<String, (String, usize)>;

/// Stands in front of a mark: a comment line `LINE,... FILE` with the places of
/// the input that the next lines come from. The last number holds for the rest.
/// White space in the name of the file is encoded. The lines of the input have the
/// character only escaped, and so does every string.
pub const MARK: char = '\u{1}';

/// The line that says that the next ones come from `line` of `file`.
pub fn mark(file: &str, line: usize) -> String {
    let mut name = String::new();
    for c in file.chars() {
        if c == '%' || c.is_whitespace() || c.is_control() {
            let _ = write!(name, "%{:x};", u32::from(c));
        } else {
            name.push(c);
        }
    }
    format!("{MARK}{line} {name}")
}

/// The file that [`mark`] encoded.
fn marked_file(name: &str) -> String {
    let mut parts = name.split('%');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (code, rest) = part.split_once(';').unwrap_or_default();
        out.extend(u32::from_str_radix(code, 16).ok().and_then(char::from_u32));
        out.push_str(rest);
    }
    out
}

impl Item {
    /// Notes the place of the input, if none is noted yet.
    pub fn come_from(&mut self, file: &str, line: usize) {
        let comments = match self {
            Item::Step(step) => &mut step.comments,
            Item::Group(group) => &mut group.comments,
            Item::Values(comments, _) => comments,
            Item::Comment(_) => return,
        };
        if !comments.first().is_some_and(|c| c.starts_with(MARK)) {
            comments.insert(0, mark(file, line));
        }
    }
}

/// Takes the lines out of `text` that start with `mark`, and gives the origins
/// of the others. The first lines come from the file `from`.
pub fn without_marks(text: &str, mark: &str, from: &str) -> (String, Vec<Origin>) {
    let mut out = String::with_capacity(text.len());
    let mut origins: Vec<Origin> = Vec::new();
    let mut line = 1;
    for whole in text.split_inclusive('\n') {
        let Some(place) = whole.trim().strip_prefix(mark) else {
            out.push_str(whole);
            line += 1;
            continue;
        };
        let (lines, file) = place.split_once(' ').unwrap_or(("0", ""));
        origins.retain(|o| o.line != line);
        let file: std::sync::Arc<str> = marked_file(file).into();
        origins.extend((line..).zip(lines.split(',')).map(|(line, at)| Origin {
            line,
            file: file.clone(),
            at: at.parse().unwrap_or(1),
        }));
    }
    if origins.first().is_none_or(|o| o.line != 1) {
        let first = Origin {
            line: 1,
            file: from.into(),
            at: 1,
        };
        origins.insert(0, first);
    }
    (out, origins)
}

impl File {
    /// Whether the file has a step, so that another one can invoke it.
    pub fn has_steps(&self) -> bool {
        let mut steps = self.steps.iter();
        steps.any(|item| matches!(item, Item::Step(_) | Item::Group(_)))
    }

    /// The step with the defaults that `forward args` would replace with null:
    /// a later task can give this file a parameter without a value.
    fn with_defaults<'s>(&self, step: &'s Step) -> Cow<'s, Step> {
        let has = |key: &str| step.props.iter().any(|p| p.key == key);
        let null = |name: &str| {
            let mut params = self.params.iter();
            params.any(|p| p.name == name && !p.secret && p.ty.ends_with('?'))
        };
        let lost = |(name, key, _): &&(String, String, String)| null(name) && !has(key);
        let lost: Vec<_> = step.left.iter().filter(lost).collect();
        if lost.is_empty() || !has("forward args") {
            return Cow::Borrowed(step);
        }
        let mut step = step.clone();
        for (name, key, default) in lost {
            step.prop(key, format!("{name} ?? {default}"));
        }
        Cow::Owned(step)
    }

    /// The mark for the declaration of `name`.
    fn mark(&self, out: &mut String, level: usize, name: &str) {
        let (file, line) = match self.names.get(name) {
            Some((file, line)) => (file, *line),
            None => (&self.from, 1),
        };
        indent(out, level);
        let _ = writeln!(out, "{}", mark(file, line));
    }

    /// Emits steps at the indentation of the caller.
    pub(crate) fn items(&self, out: &mut String, level: usize, list: &[Item]) {
        for (i, item) in list.iter().enumerate() {
            // The formatter puts an empty line around a step with a block. One
            // with tags gets it too.
            let tagged = |item: &Item| matches!(item, Item::Step(s) if !s.tags.is_empty());
            if i > 0
                && (level == 0
                    || tagged(item) && !matches!(list[i - 1], Item::Comment(_))
                    || tagged(&list[i - 1]))
            {
                out.push('\n');
            }
            match item {
                Item::Step(step) => write_step(out, level, &self.with_defaults(step)),
                Item::Group(group) => self.write_group(out, level, group),
                Item::Values(notes, entries) => {
                    comments(out, level, notes);
                    indent(out, level);
                    out.push_str("values:\n");
                    for (key, value) in entries {
                        self.mark(out, level + 1, key);
                        let entry = Prop {
                            key: key.clone(),
                            value: value.clone(),
                        };
                        props(out, level + 1, std::slice::from_ref(&entry));
                    }
                }
                Item::Comment(lines) => comments(out, level, lines),
            }
        }
    }

    fn write_group(&self, out: &mut String, level: usize, group: &Group) {
        comments(out, level, &group.comments);
        tags(out, level, &group.tags);
        indent(out, level);
        let _ = write!(out, "group {}", group.title);
        if let Some(alias) = &group.alias {
            let _ = write!(out, " as {alias}");
        }
        out.push_str(":\n");
        props(out, level + 1, &group.props);
        for h in &group.handlers {
            comments(out, level + 1, &h.comments);
            indent(out, level + 1);
            let _ = writeln!(out, "handler {}:", h.name);
            self.items(out, level + 2, &h.steps);
            out.push('\n');
        }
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
            self.items(out, level + 2, list);
        }
    }

    /// The text of the file, before the formatter. With `mark`, comments that
    /// start with it name the places of the input.
    pub fn text(&self, mark: Option<&str>) -> String {
        let text = self.marked();
        let mut out = String::with_capacity(text.len());
        for line in text.split_inclusive('\n') {
            match (line.trim_start().strip_prefix(MARK), mark) {
                (None, _) => out.push_str(line),
                (Some(place), Some(mark)) => {
                    let level = line.len() - line.trim_start().len();
                    out.push_str(&line[..level]);
                    out.push_str(mark);
                    out.push_str(place);
                }
                (Some(_), None) => {}
            }
        }
        out
    }

    fn marked(&self) -> String {
        let mut out = String::new();
        for line in &self.doc {
            doc_line(&mut out, 0, line);
        }
        let mut sections: Vec<String> = Vec::new();
        if !self.tags.is_empty() {
            sections.push(format!("@unit.tags({})\n", self.tags.join(", ")));
        }
        if !self.imports.is_empty() {
            let mut s = String::new();
            for (path, alias) in &self.imports {
                let _ = writeln!(s, "import {} as {alias}", string(path));
            }
            sections.push(s);
        }
        for (name, fields) in &self.types {
            let mut s = format!("type {name}:\n");
            for (field, ty, optional) in fields {
                let mark = if *optional { "?" } else { "" };
                let _ = writeln!(s, "    {field}{mark}: {ty}");
            }
            sections.push(s);
        }
        if !self.embeds.is_empty() {
            let mut s = String::from("params:\n");
            for name in &self.embeds {
                let _ = writeln!(s, "    embed {name}");
            }
            sections.push(s);
        }
        if !self.params.is_empty() {
            let mut s = String::new();
            for p in &self.params {
                self.mark(&mut s, 0, &p.name);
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
        for t in &self.templates {
            let mut s = String::new();
            self.mark(&mut s, 0, &t.name);
            let _ = writeln!(s, "template {}:", t.name);
            for (name, ty) in &t.params {
                let _ = writeln!(s, "    param {name}: {ty}");
            }
            let from = self.names.get(&t.name).map_or(&self.from, |(file, _)| file);
            for section in &t.sections {
                s.push('\n');
                let _ = writeln!(s, "    {}", mark(from, section.at));
                let _ = writeln!(s, "    section {}:", section.name);
                let mut entries = Vec::new();
                if let Some(each) = &section.each {
                    entries.push(Prop::expr("each", each.clone()));
                }
                if let Some(when) = &section.when {
                    entries.push(Prop::expr("when", when.clone()));
                }
                props(&mut s, 2, &entries);
                let lines: Vec<String> = section.lines.iter().map(usize::to_string).collect();
                let _ = writeln!(s, "        {MARK}{} {from}", lines.join(","));
                let text = Prop {
                    key: "text".into(),
                    value: section.text.clone(),
                };
                props(&mut s, 2, &[text]);
            }
            if !t.params.is_empty() || !t.sections.is_empty() {
                s.push('\n');
            }
            self.mark(&mut s, 1, &t.name);
            let _ = writeln!(s, "    source: {}", string(&t.source));
            sections.push(s);
        }
        if !self.sessions.is_empty() {
            let mut s = String::new();
            self.mark(&mut s, 0, "");
            s.push_str("sessions:\n");
            for (name, user) in &self.sessions {
                let _ = writeln!(s, "    {name}: sudo:\n        user: {user}");
            }
            sections.push(s);
        }
        for op in &self.operations {
            let mut s = String::new();
            self.mark(&mut s, 0, &op.name);
            let _ = writeln!(s, "operation {}:", op.name);
            for p in &op.params {
                let word = if p.secret { "secret" } else { "param" };
                let default = p.default.as_ref().map(|d| format!(" = {d}"));
                let default = default.unwrap_or_default();
                let _ = writeln!(s, "    {word} {}: {}{default}", p.name, p.ty);
            }
            if !op.params.is_empty() {
                s.push('\n');
            }
            self.items(&mut s, 1, &op.body);
            sections.push(s);
        }
        for h in &self.handlers {
            let mut s = String::new();
            comments(&mut s, 0, &h.comments);
            let _ = writeln!(s, "handler {}:", h.name);
            self.items(&mut s, 1, &h.steps);
            sections.push(s);
        }
        for item in &self.steps {
            let mut s = String::new();
            self.items(&mut s, 0, std::slice::from_ref(item));
            sections.push(s);
        }
        if !self.outputs.is_empty() {
            let mut s = String::new();
            for (name, value) in &self.outputs {
                self.mark(&mut s, 0, name);
                if s.lines().count() == 1 {
                    s.push_str("outputs:\n");
                }
                let _ = writeln!(s, "    {name}: {value}");
            }
            sections.push(s);
        }
        if !self.doc.is_empty() && !sections.is_empty() {
            out.push('\n');
        }
        out.push_str(&sections.join("\n"));
        counted(&out)
    }
}

/// Stands with a number and a line break after a literal that ends with this
/// number of empty lines. No text of a literal has this character.
const EMPTY_LINES: char = '\0';

/// The text of the file with the empty lines of its literals. Each empty line
/// after a literal with `+` belongs to its text, so the one that separates
/// the next entry goes.
fn counted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(EMPTY_LINES) {
        out.push_str(before);
        let (count, after) = after.split_once('\n').unwrap_or((after, ""));
        out.push_str(&"\n".repeat(count.parse().unwrap_or_default()));
        rest = after.trim_start_matches('\n');
    }
    out.push_str(rest);
    out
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
        if line.starts_with(MARK) {
            let _ = writeln!(out, "{line}");
        } else if line.trim().is_empty() {
            out.push_str("#\n");
        } else {
            let _ = writeln!(out, "# {}", visible(line.trim_end()));
        }
    }
}

/// The annotation `@tags`, which touches the step or the group below it.
fn tags(out: &mut String, level: usize, tags: &[String]) {
    if !tags.is_empty() {
        indent(out, level);
        let _ = writeln!(out, "@tags({})", tags.join(", "));
    }
}

fn write_step(out: &mut String, level: usize, step: &Step) {
    comments(out, level, &step.comments);
    tags(out, level, &step.tags);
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

fn props(out: &mut String, level: usize, list: &[Prop]) {
    for p in list {
        indent(out, level);
        match &p.value {
            Value::Expr(e) => {
                let _ = writeln!(out, "{}: {e}", p.key);
            }
            Value::Folded(text, inserts) => {
                let marker = if *inserts { "f>-" } else { ">-" };
                let _ = writeln!(out, "{}: {marker}", p.key);
                for line in text.split('\n') {
                    indent(out, level + 1);
                    let _ = writeln!(out, "{line}");
                }
            }
            Value::Text(t) | Value::Insert(t) => {
                let (marker, body, empty) = block_literal(t);
                let mark = if matches!(p.value, Value::Insert(_)) {
                    "f"
                } else {
                    ""
                };
                let _ = writeln!(out, "{}: {mark}{marker}", p.key);
                for line in body.split('\n') {
                    if line.is_empty() {
                        out.push('\n');
                    } else {
                        indent(out, level + 1);
                        let _ = writeln!(out, "{line}");
                    }
                }
                if empty > 0 {
                    let _ = writeln!(out, "{EMPTY_LINES}{empty}");
                }
            }
            Value::Block(inner) => {
                let _ = writeln!(out, "{}:", p.key);
                props(out, level + 1, inner);
            }
            Value::Match(subject, cases) => {
                let _ = writeln!(out, "{}: match {subject}", p.key);
                let cases: Vec<Prop> = cases
                    .iter()
                    .map(|(key, value)| Prop {
                        key: key.clone(),
                        value: value.clone(),
                    })
                    .collect();
                props(out, level + 1, &cases);
            }
            Value::Bare => {
                let _ = writeln!(out, "{}", p.key);
            }
        }
    }
}

/// The marker and the lines of a block literal for `text`, and the number of
/// the empty lines after them that belong to the text.
fn block_literal(text: &str) -> (&'static str, &str, usize) {
    let body = text.trim_end_matches('\n');
    let trailing = text.len() - body.len();
    let marker = match trailing {
        0 => "|-",
        1 => "|",
        _ => "|+",
    };
    (marker, body, trailing.saturating_sub(1))
}

/// Whether `text` can be written as a block literal: it has a line break, and
/// its lines have no spaces or tabs at their ends and no carriage return.
pub fn fits_block(text: &str) -> bool {
    text.contains('\n')
        && !text.contains('\r')
        && !text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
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
        assert_eq!(block_literal("a\nb\n"), ("|", "a\nb", 0));
        assert_eq!(block_literal("a\nb"), ("|-", "a\nb", 0));
        assert_eq!(block_literal("a\n\n"), ("|+", "a", 1));
        assert_eq!(counted("a\n\u{0}2\n\nb\n"), "a\n\n\nb\n");
        assert_eq!(counted("a\n\u{0}1\n"), "a\n\n");
        assert!(!fits_block("one line"));
        assert!(!fits_block("a \nb\n"));
        assert!(fits_block("a\n  b\n"));
    }
}
