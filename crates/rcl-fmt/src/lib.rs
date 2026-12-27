//! The formatter of Runcil source. It works on the tokens and the tree, and
//! prints the canonical text of format.md, keeping the source layout.
//!
//! Comments are never lost or moved. A comment line keeps its place, with
//! the indentation of its block. A comment at the end of a line stays at the
//! end of that line. Brackets and pipelines print their own comments. A line
//! with a comment elsewhere inside an expression retains its source text.
//!
//! A block prints each of its entries on its own. The rest is a string, in
//! which `\0` marks the braces: the lexer accepts no `\0`. The marks say
//! which braces a line holds that is too wide, and nothing prints them.

mod decl;
mod prefix;
mod selection;

use rcl_diag::{Diagnostic, Span};
use rcl_syntax::ast::{
    ArgValue, Body, Call, Collect, Construct, Elements, Expr, Field, Fields, File, Forward, Invoke,
    Item, Key, Output, Param, Predicate, Property, Values,
};
use rcl_syntax::{Comment, Kind};

/// The widest line that a short form may make, in characters.
pub const MAX_WIDTH: usize = 100;

/// The indentation of one level of blocks.
const INDENT: usize = 4;

/// Where a value stands, which decides the forms that it can take.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// After a key.
    Key,
    /// After `output` or `outputs`, whose fields never share the line.
    Output,
    /// After a list dash, where braces stay braces.
    Dash,
}

/// Formats the file `name` with the content `bytes`. A file with a syntax
/// error is not formatted: the result is its diagnostics.
pub fn format(name: &str, bytes: &[u8]) -> Result<String, Vec<Diagnostic>> {
    let parsed = rcl_syntax::parse(name, bytes);
    if !parsed.diagnostics.is_empty() {
        return Err(parsed.diagnostics);
    }
    let mut literal_ends = Vec::new();
    let mut kept_ends = Vec::new();
    for token in &parsed.tokens {
        if let Kind::Block(literal) = &token.kind {
            let marker = literal.block.marker;
            if parsed.source.text()[marker.start as usize..marker.end as usize].ends_with('+') {
                kept_ends.push(token.span.end);
            }
            literal_ends.extend(
                literal
                    .block
                    .lines
                    .iter()
                    .filter(|s| s.start < s.end)
                    .map(|s| s.end),
            );
        }
    }
    let mut printer = Printer {
        text: parsed.source.text(),
        source: &parsed.source,
        comments: &parsed.comments,
        blocks: &comment_blocks(&parsed),
        indents: std::collections::BTreeMap::new(),
        tokens: &parsed.tokens,
        literal_ends: &literal_ends,
        kept_ends: &kept_ends,
        next: 0,
        embedded: std::collections::BTreeSet::new(),
        open: std::collections::BTreeSet::new(),
        dash: false,
        prefix_end: None,
        between_braces: false,
        prev_end: None,
        out: String::new(),
    };
    printer.file(&parsed.file);
    Ok(separate_documentation(name, printer.out))
}

/// The column in the source of the block of each comment on a line of its
/// own (format.md, section 5): the innermost block that is open before the
/// next line of code and does not start to the right of the comment. The
/// comment does not leave the block of that line. `None` for a comment
/// inside a logical line.
fn comment_blocks(parsed: &rcl_syntax::Parsed) -> Vec<Option<u32>> {
    let column = |span: Span| parsed.source.position(span.start).column;
    let mut open = vec![1];
    let mut between = true;
    let mut tokens = parsed.tokens.iter().peekable();
    let blocks = parsed.comments.iter().map(|c| {
        while let Some(token) = tokens.next_if(|t| t.span.start < c.span.start) {
            match token.kind {
                Kind::Indent => open.push(column(token.span)),
                Kind::Dedent => {
                    open.pop();
                }
                _ => {}
            }
            between = matches!(token.kind, Kind::Newline | Kind::Indent | Kind::Dedent);
        }
        if !c.own_line || !between {
            return None;
        }
        if let Some(first) = tokens.peek().filter(|t| t.kind == Kind::Indent) {
            return Some(column(first.span));
        }
        let closed = tokens.clone().take_while(|t| t.kind == Kind::Dedent);
        let (kept, closed) = open.split_at(open.len() - closed.count());
        let at = column(c.span);
        closed
            .iter()
            .rfind(|block| **block <= at)
            .or(kept.last())
            .copied()
    });
    blocks.collect()
}

/// Puts an empty line between a whole `##` line and the code or the `##`
/// line below it at another indentation. A comment, a closing bracket and
/// code move on their own, so only the canonical text shows this
/// (format.md, section 5).
fn separate_documentation(name: &str, text: String) -> String {
    if !text.contains("##") {
        return text;
    }
    let parsed = rcl_syntax::parse(name, text.as_bytes());
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for c in &parsed.comments {
        if c.doc && c.own_line && c.token > 0 && moved_documentation(&parsed.source, c) {
            let end = c.span.end as usize + 1;
            out.push_str(&text[done..end]);
            out.push('\n');
            done = end;
        }
    }
    out.push_str(&text[done..]);
    out
}

/// Whether code or another `##` line follows the whole line `c` directly, at
/// another indentation.
fn moved_documentation(source: &rcl_diag::Source, c: &Comment) -> bool {
    let at = source.position(c.span.start);
    let next = source.line(at.line + 1);
    let body = next.trim_start_matches(' ');
    let code_or_doc = !body.is_empty() && (!body.starts_with('#') || body.starts_with("##"));
    code_or_doc && next.len() - body.len() + 1 != at.column as usize
}

struct Printer<'a> {
    text: &'a str,
    source: &'a rcl_diag::Source,
    comments: &'a [Comment],
    /// The column in the source of the block of each comment.
    blocks: &'a [Option<u32>],
    /// The indentation in the canonical text of the open blocks, by their
    /// columns in the source.
    indents: std::collections::BTreeMap<u32, usize>,
    tokens: &'a [rcl_syntax::Token],
    /// In source order, the ends of lines whose trailing spaces are data.
    literal_ends: &'a [u32],
    /// Inserting a blank here would extend the text of a block ending in '+'.
    kept_ends: &'a [u32],
    /// The first comment that is not printed yet.
    next: usize,
    /// Offsets of comments printed as part of brackets and pipelines.
    embedded: std::collections::BTreeSet<u32>,
    /// The braces that go over several lines because their line would be
    /// too wide.
    open: std::collections::BTreeSet<u32>,
    /// Whether the next line starts with a list dash, two columns before
    /// its indentation.
    dash: bool,
    /// The end of the last token of the prefix property at hand.
    prefix_end: Option<u32>,
    /// Whether braces are the innermost brackets around the expression at
    /// hand, so that it can go on after a comment.
    between_braces: bool,
    /// The end of the source that was printed last.
    prev_end: Option<u32>,
    out: String,
}

/// The parser groups adjacent paths for the checker. Recover each written
/// path for printing, stopping at an explicit (non-dotted) block.
fn paths<'a>(prefix: &str, fields: &'a Fields) -> Vec<(String, Span, &'a Expr)> {
    fn visit<'a>(prefix: &str, fields: &'a Fields, out: &mut Vec<(String, Span, &'a Expr)>) {
        for field in &fields.fields {
            let Key::Name(id) = &field.key else {
                unreachable!("only identifiers form a dotted key");
            };
            let name = format!("{prefix}.{}", id.name);
            if let Expr::Fields(child) = &field.value
                && child.dotted
            {
                visit(&name, child, out);
            } else {
                out.push((name, id.span, &field.value));
            }
        }
    }
    let mut entries = Vec::new();
    visit(prefix, fields, &mut entries);
    entries
}

// An empty block string may fit on a line but still needs block syntax.
fn block_property(prop: &Property) -> bool {
    match prop {
        Property::Arg {
            value: ArgValue::Expr(value),
            ..
        } => is_block(value),
        Property::Hook { .. } => true,
        Property::Output(output) => is_block(&output.value),
        _ => false,
    }
}

/// The guard on the header of an invocation, and its other properties.
fn guard(invoke: &Invoke) -> (Option<&Expr>, &[Property]) {
    match invoke.props.as_slice() {
        [Property::When { value, .. }, rest @ ..] if invoke.header_guard => (Some(value), rest),
        props => (None, props),
    }
}

fn is_block(expr: &Expr) -> bool {
    match expr {
        Expr::Str(s) => s.block.is_some(),
        Expr::Collect(c) => !c.comprehension,
        Expr::Construct(c) => !matches!(c.body, Body::Braces(_)),
        Expr::Match(_) | Expr::Fields(_) | Expr::Elements(_) => true,
        _ => false,
    }
}

/// Where the first token of a value stands. The annotations of the first
/// element of a list stand before its dash.
fn first_token(value: &Expr) -> u32 {
    match value {
        Expr::Elements(block) => block
            .items
            .first()
            .and_then(|element| element.annotations.first())
            .map_or(block.span.start, |annotation| annotation.span.start),
        _ => value.span().start,
    }
}

/// The fields of a value that is written with braces, and the text that
/// stands before the braces on the line of `head`: the head, and the type of
/// the value if it has one.
fn in_braces<'e>(head: &str, value: &'e Expr) -> Option<(String, &'e Fields)> {
    match value {
        Expr::Record(fields) => Some((head.to_owned(), fields)),
        Expr::Construct(construct) => match &construct.body {
            Body::Braces(fields) => Some((format!("{head} {}", construct.ty), fields)),
            _ => None,
        },
        _ => None,
    }
}

/// Where the first entry between braces starts, a field or `forward`.
fn first_entry(fields: &Fields) -> Option<u32> {
    let field = fields.fields.first().map(|field| field.span.start);
    let forward = fields.forward.as_ref().map(|fwd| fwd.span.start);
    field.into_iter().chain(forward).min()
}

/// The start of a line on which an expression goes on after a comment. The
/// field around the expression gives the line its indentation.
const CONTINUED: &str = "\0>\0";

/// `text` with four more spaces before every line after the first one. An
/// empty line gets none.
fn indented(text: &str) -> String {
    let mut lines = text.split('\n');
    let mut out = lines.next().unwrap_or_default().to_owned();
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str("    ");
            out.push_str(line);
        }
    }
    out
}

/// The text of a line without the marks of its braces.
fn unmarked(line: &str) -> String {
    line.split('\0').step_by(2).collect()
}

impl<'a> Printer<'a> {
    fn src(&self, span: Span) -> &'a str {
        &self.text[span.start as usize..span.end as usize]
    }

    fn column(&self, offset: u32) -> u32 {
        self.source.position(offset).column
    }

    // ---- Lines and comments ---------------------------------------------

    /// A separator must not change the value of the previous literal.
    fn can_separate(&self) -> bool {
        self.prev_end
            .is_none_or(|end| self.kept_ends.binary_search(&end).is_err())
    }

    /// Prints an empty line if the source has one between the last printed
    /// source and `start`. No empty line starts the file.
    fn blank_before(&mut self, start: u32) {
        let Some(prev) = self.prev_end else {
            return;
        };
        if prev >= start || self.out.is_empty() || self.out.ends_with("\n\n") {
            return;
        }
        let gap = &self.text[prev as usize..start as usize];
        if gap.matches('\n').count() >= 2 {
            self.out.push('\n');
        }
    }

    fn put(&mut self, indent: usize, line: &str) {
        let dash = std::mem::take(&mut self.dash);
        let indent = if dash { indent - 2 } else { indent };
        self.out.extend(std::iter::repeat_n(' ', indent));
        if dash {
            self.out.push_str("- ");
        }
        self.out.push_str(line);
    }

    /// Prints the next comment `c` on its own line, at the indentation of
    /// its block. A comment inside a logical line gets `indent`.
    fn comment_line(&mut self, indent: usize, c: &Comment) {
        self.blank_before(c.span.start);
        let mut separate = false;
        let block = self.blocks[self.next];
        let mut indent = block
            .and_then(|column| self.indents.get(&column).copied())
            .unwrap_or(indent);
        if c.doc && c.own_line {
            if c.token == 0 {
                // A blank line in the preamble would make a detached
                // description into the file description.
                indent = usize::from(self.column(c.span.start) > 1);
            } else {
                separate = moved_documentation(self.source, c);
            }
        }
        let text = self.src(c.span).trim_end().to_owned();
        self.put(indent, &text);
        self.out.push('\n');
        if separate {
            self.out.push('\n');
        }
        self.prev_end = Some(c.span.end);
        self.next += 1;
    }

    /// Prints the comments that start before `end` on lines of their own.
    fn comments_before(&mut self, end: u32, indent: usize) {
        while let Some(c) = self.comments.get(self.next) {
            if c.span.start >= end {
                break;
            }
            self.comment_line(indent, c);
        }
    }

    /// Prints the comments before the source at `start`, which the canonical
    /// text has at `indent`. If a line starts there, it closes the blocks to
    /// the right of it.
    fn comments_above(&mut self, start: u32, indent: usize) {
        let at = self.tokens.partition_point(|t| t.span.start < start);
        let starts = at == 0
            || matches!(self.tokens[at].kind, Kind::Indent | Kind::Dedent)
            || self.tokens[at - 1].kind == Kind::Newline;
        if !starts {
            self.comments_before(start, indent);
            return;
        }
        let column = self.column(start);
        self.indents.insert(column, indent);
        self.comments_before(start, indent);
        self.indents.split_off(&(column + 1));
    }

    /// Prints `line` for the source `start..end`. The comments before it
    /// come first. A comment at the end of its last line follows it.
    fn unit(&mut self, indent: usize, start: u32, end: u32, line: &str) {
        self.unit_with(indent, start, end, line, "");
    }

    /// Prints `line` and `suffix` for the source `start..end`. If a comment
    /// stands inside that source, the source is printed as it stands,
    /// followed by `suffix`.
    fn unit_with(&mut self, indent: usize, start: u32, end: u32, line: &str, suffix: &str) {
        self.comments_above(start, indent);
        self.blank_before(start);
        let after = self.next + self.comments[self.next..].partition_point(|c| c.span.start < end);
        if self.comments[self.next..after]
            .iter()
            .any(|c| !self.embedded.contains(&c.span.start))
        {
            let text = &self.text[start as usize..end as usize];
            // Use lexer spans even on the source-preserving path. A hash
            // inside a string or the content of a block is never a comment.
            let mut trailing = self.comments[self.next..after]
                .iter()
                .filter(|c| !c.own_line)
                .peekable();
            let mut offset = start;
            // A key expanded from a dotted path can start after other
            // tokens. Its children are indented relative to the physical
            // line, even when their column precedes the final key. The
            // first field of an element stands after the dash.
            let prefix = self.text[..start as usize]
                .rsplit('\n')
                .next()
                .unwrap_or("");
            let mut rest = prefix.trim_start_matches(' ');
            while let Some(after) = rest.strip_prefix("- ") {
                rest = after.trim_start_matches(' ');
            }
            let source_indent = prefix.len() - rest.len();
            for (i, raw) in text.split_inclusive('\n').enumerate() {
                let part = raw.trim_end_matches(['\r', '\n']);
                let line_start = offset;
                let line_end = offset + part.len() as u32;
                offset += raw.len() as u32;
                let spaced;
                let part = if let Some(c) = trailing.next_if(|c| c.span.start < line_end) {
                    let (code, comment) = part.split_at((c.span.start - line_start) as usize);
                    spaced = format!("{}    {}", code.trim_end(), comment.trim_end());
                    &spaced
                } else if self.literal_ends.binary_search(&line_end).is_ok() {
                    part
                } else {
                    part.trim_end()
                };
                if i > 0 {
                    self.out.push('\n');
                }
                if part.is_empty() {
                    continue;
                }
                let leading = part.bytes().take_while(|b| *b == b' ').count();
                if i == 0 {
                    self.put(indent, part);
                } else if leading >= source_indent {
                    self.put(indent + leading - source_indent, &part[leading..]);
                } else {
                    self.out.push_str(part);
                }
            }
        } else {
            for (i, part) in unmarked(line).split('\n').enumerate() {
                if i > 0 {
                    self.out.push('\n');
                }
                if !part.is_empty() {
                    self.put(indent, part);
                }
            }
        }
        self.next = after;
        self.out.push_str(suffix);
        self.prev_end = Some(end);
        if let Some(c) = self.trailing(end) {
            self.out.push_str("    ");
            self.out.push_str(self.src(c.span).trim_end());
            self.prev_end = Some(c.span.end);
            self.next += 1;
        }
        self.out.push('\n');
    }

    /// Prints the `head` of a block, whose colon or equals sign stands after
    /// `span`. A comment inside brackets of the head keeps its source text,
    /// which ends before that mark.
    fn block_head(&mut self, indent: usize, span: Span, head: &str) {
        let line = [" =", ":"]
            .iter()
            .find_map(|mark| head.strip_suffix(mark))
            .unwrap_or(head);
        self.unit_with(indent, span.start, span.end, line, &head[line.len()..]);
    }

    /// The comment at the end of the line of a unit that ends at `end`. A
    /// unit can end before the colon, the opening brace or the comma after
    /// it. If another token follows on the same line, the comment belongs to
    /// that later unit.
    fn trailing(&self, end: u32) -> Option<&'a Comment> {
        let next = self.comments.partition_point(|c| c.span.start < end);
        self.comments.get(next).filter(|c| {
            let gap = &self.text[end as usize..c.span.start as usize];
            !c.own_line && gap.chars().all(|c| " ]:=,{".contains(c))
        })
    }

    /// Prints the comment lines at the end of a block whose head is at
    /// `head_col`, up to the last one that belongs to it. Those before that
    /// one can belong to a block around it.
    fn block_end(&mut self, head_col: u32, indent: usize) {
        let mut prev = self.prev_end.unwrap_or(0);
        let mut last = self.next;
        for (i, c) in self.comments.iter().enumerate().skip(self.next) {
            let gap = &self.text[prev as usize..c.span.start as usize];
            if !c.own_line || !gap.trim().is_empty() {
                break;
            }
            if self.blocks[i].is_some_and(|column| column > head_col) {
                last = i + 1;
            }
            prev = c.span.end;
        }
        for c in &self.comments[self.next..last] {
            self.comment_line(indent, c);
        }
    }

    /// Whether `text`, for the source that ends at `end`, can stand on the
    /// line of its head: only braces over several lines break it, and no
    /// line is too wide. The width counts the canonical gap before a
    /// comment, whatever the source has.
    fn fits(&self, indent: usize, text: &str, end: u32) -> bool {
        let mut braces = Vec::new();
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 && !braces.contains(&"") {
                return false;
            }
            for mark in line.split('\0').skip(1).step_by(2) {
                if mark == "}" {
                    braces.pop();
                } else {
                    braces.push(mark);
                }
            }
        }
        self.wide(indent, text, end).is_none()
    }

    /// The braces that must open because a line of `text` is too wide: those
    /// that are written on one line, and that no others of the line hold.
    /// `None` if every line fits.
    fn wide(&self, indent: usize, text: &str, end: u32) -> Option<Vec<u32>> {
        let mut found = None;
        let mut lines = text.split('\n').peekable();
        while let Some(line) = lines.next() {
            let mut width = indent + unmarked(line).chars().count();
            if lines.peek().is_none()
                && let Some(c) = self.trailing(end)
            {
                width += INDENT + self.src(c.span).trim_end().chars().count();
            }
            if width <= MAX_WIDTH {
                continue;
            }
            let found = found.get_or_insert_with(Vec::new);
            let mut depth = 0;
            for mark in line.split('\0').skip(1).step_by(2) {
                if mark == "}" {
                    depth = usize::saturating_sub(depth, 1);
                    continue;
                }
                // Braces that are open or empty have no number.
                if depth == 0
                    && let Ok(start) = mark.parse()
                {
                    found.push(start);
                }
                depth += 1;
            }
        }
        found
    }

    /// The text of `compose` for the source that ends at `end`, with the
    /// braces of its lines opened from the outside in until every line fits
    /// or holds no more of them (format.md, section 6).
    fn settle(&mut self, indent: usize, end: u32, compose: &dyn Fn(&mut Self) -> String) -> String {
        loop {
            let text = compose(self);
            match self.wide(indent, &text, end) {
                Some(braces) if !braces.is_empty() => self.open.extend(braces),
                _ => return text,
            }
        }
    }

    /// `text` if it can stand on one line with its head. A comment between
    /// brackets is a part of the text. One elsewhere needs a block.
    fn one_line(&self, indent: usize, start: u32, end: u32, text: String) -> Option<String> {
        let from = self.comments.partition_point(|c| c.span.start < start);
        let to = self.comments.partition_point(|c| c.span.start < end);
        (self.comments[from..to]
            .iter()
            .all(|c| self.embedded.contains(&c.span.start))
            && self.fits(indent, &text, end))
        .then_some(text)
    }

    // ---- Statements -----------------------------------------------------

    fn file(&mut self, file: &File) {
        self.attached(&file.annotations, &[], 0);
        self.declarations(&file.declarations, 0);
        self.statements(&file.items, file.output.as_ref(), 0);
        self.comments_before(self.text.len() as u32 + 1, 0);
        // The empty line that separates a documentation comment from the
        // code after it does not end the file. An empty line at the end of
        // a literal is data.
        if self.can_separate() && self.out.ends_with("\n\n") {
            self.out.pop();
        }
    }

    fn suite(&mut self, head: &str, body: &rcl_syntax::ast::Suite, indent: usize) {
        let span = body.header;
        self.unit(indent, span.start, span.end, &format!("{head}:"));
        self.statements(&body.items, None, indent + INDENT);
        self.block_end(self.column(span.start), indent + INDENT);
    }

    fn statements(&mut self, items: &[Item], output: Option<&Output>, indent: usize) {
        let mut previous_block = false;
        for item in items {
            // Whether a step is a block depends on its final spelling. Add
            // the separator before any leading comments and prefixes.
            let start = self.out.len();
            let separate = previous_block && self.can_separate();
            let block = match item {
                Item::Values(values) => {
                    self.values(values, indent);
                    false
                }
                Item::Invoke(invoke) => self.invoke(invoke, indent),
                Item::Match(step) => {
                    self.match_step(step, indent);
                    true
                }
                Item::Group(group) => {
                    self.group(group, indent);
                    true
                }
            };
            if separate
                && block
                && !self.out[..start].ends_with("\n\n")
                && !self.out[start..].starts_with('\n')
            {
                self.out.insert(start, '\n');
            }
            previous_block = block;
        }
        if let Some(output) = output {
            self.attached(&output.annotations, &[], indent);
            self.output(output, indent);
        }
    }

    fn group(&mut self, group: &rcl_syntax::ast::Group, indent: usize) {
        use rcl_syntax::ast::GroupPart;
        self.attached(&group.annotations, &group.prefixes, indent);
        // The title stays where the author wrote it (format.md, section
        // 9.1). One space separates the words of the head.
        let head = self.settle(indent, group.header.end, &|p| {
            let mut head = "group".to_owned();
            if let Some(title) = &group.title {
                head.push(' ');
                head.push_str(&p.expr(title));
            }
            if let Some(alias) = &group.alias {
                head.push_str(" as ");
                head.push_str(&alias.name);
            }
            head.push(':');
            head
        });
        self.unit(indent, group.header.start, group.header.end, &head);
        let inner = indent + INDENT;
        for part in &group.parts {
            match part {
                GroupPart::Property(p) => self.part(p, inner),
                GroupPart::Values(v) => self.values(v, inner),
                GroupPart::Defaults(d) => self.defaults(d, inner),
                GroupPart::Handler(h) => {
                    self.suite(&format!("handler {}", h.name.name), &h.body, inner)
                }
                GroupPart::Sessions(head, entries) => self.sessions(*head, entries, inner),
                GroupPart::On(on) => {
                    let end = on.value.span().end;
                    let line = self.settle(inner, end, &|p| format!("on: {}", p.expr(&on.value)));
                    self.unit(inner, on.key.start, end, &line);
                }
                GroupPart::Steps(body) => self.suite("steps", body, inner),
            }
        }
        self.block_end(self.column(group.header.start), inner);
    }

    fn param(&mut self, param: &Param, base: usize) {
        let inner = if param.group.is_some() { INDENT } else { 0 };
        self.attached(&param.annotations, &[], base + inner);
        let primary = if param.primary.is_some() {
            "primary "
        } else {
            ""
        };
        let (prefix, indent) = if param.group.is_some() {
            ("", INDENT)
        } else {
            ("param ", 0)
        };
        let marker = param
            .marker
            .map(|m| format!("{} ", m.kind.word()))
            .unwrap_or_default();
        let mut line = format!("{primary}{prefix}{marker}{}", param.name.name);
        if let Some(ty) = &param.ty {
            line.push_str(": ");
            line.push_str(&ty.to_string());
        }
        if let Some(default) = &param.default {
            line = self.settle(base + indent, param.span.end, &|p| {
                format!("{line} = {}", p.expr(default))
            });
        }
        self.unit(base + indent, param.span.start, param.span.end, &line);
    }

    fn values(&mut self, values: &Values, indent: usize) {
        let Span { start, end } = values.span;
        if values.line
            && (1..=3).contains(&values.bindings.len())
            && !values.bindings.iter().any(|b| is_block(&b.value))
        {
            let bindings: Vec<_> = values
                .bindings
                .iter()
                .map(|b| format!("{}: {}", b.name.name, self.expr(&b.value)))
                .collect();
            let line = format!("values: {}", bindings.join(", "));
            if let Some(line) = self.one_line(indent, start, end, line) {
                self.unit(indent, start, end, &line);
                return;
            }
        }
        self.unit(indent, start, start + "values".len() as u32, "values:");
        for binding in &values.bindings {
            self.attached(&binding.annotations, &[], indent + INDENT);
            let name = &binding.name;
            let head = format!("{}:", name.name);
            self.entry(indent + INDENT, &head, name.span, &binding.value, Slot::Key);
        }
        self.block_end(self.column(start), indent + INDENT);
    }

    /// An output as an entry of a block. Whether a block stands below it.
    fn output(&mut self, output: &Output, indent: usize) -> bool {
        let (head, end) = Self::output_head(output);
        let span = Span::new(output.span.start, end);
        self.entry(indent, &head, span, &output.value, Slot::Output)
    }

    /// The text before the value of an output, and its end in the source.
    fn output_head(output: &Output) -> (String, u32) {
        match &output.ty {
            Some(ty) => (format!("output: {ty} ="), ty.span.end),
            None if output.fields => ("outputs:".into(), output.key.end),
            None => ("output:".into(), output.key.end),
        }
    }

    /// The head of an invocation, through its guard.
    fn head(&mut self, invoke: &Invoke) -> String {
        let mut head = decl::names(&invoke.head, ".");
        if let Some(primary) = &invoke.primary {
            head.push(' ');
            head.push_str(&self.expr(primary));
        }
        if let Some(alias) = &invoke.alias {
            head.push_str(" as ");
            head.push_str(&alias.name);
        }
        if let (Some(value), _) = guard(invoke) {
            head.push_str(" when ");
            head.push_str(&self.expr(value));
        }
        head
    }

    /// An invocation as one line, unless its properties need a block.
    fn compact(&mut self, invoke: &Invoke) -> Option<String> {
        let head = self.head(invoke);
        let (guard, properties) = guard(invoke);
        if properties.is_empty() {
            return Some(head);
        }
        let parts = invoke.line.then(|| self.line_parts(properties)).flatten()?;
        // A space after a bare operation name, a comma after an argument,
        // alias or guard (format.md, section 9.2).
        let bare = invoke.primary.is_none() && invoke.alias.is_none() && guard.is_none();
        let separator = if bare { " " } else { ", " };
        Some(format!("{head}{separator}{parts}"))
    }

    fn invoke(&mut self, invoke: &Invoke, indent: usize) -> bool {
        // A prefix property with a block below its line makes the step a
        // block (format.md, section 2).
        let prefix_block = self.attached(&invoke.annotations, &invoke.prefixes, indent);
        let start = invoke.head[0].span.start;
        let end = invoke.span.end;
        let (guard, properties) = guard(invoke);
        if properties.is_empty() {
            let line = self.settle(indent, end, &|p| p.head(invoke));
            self.unit(indent, start, end, &line);
            return prefix_block;
        }
        if let Some(line) = self.compact(invoke)
            && let Some(line) = self.one_line(indent, start, end, line)
        {
            self.unit(indent, start, end, &line);
            return prefix_block;
        }
        let end = match (guard, &invoke.alias, &invoke.primary) {
            (Some(value), ..) => value.span().end,
            (_, Some(alias), _) => alias.span.end,
            (_, _, Some(primary)) => primary.span().end,
            _ => invoke.head[invoke.head.len() - 1].span.end,
        };
        let head = self.settle(indent, end, &|p| format!("{}:", p.head(invoke)));
        self.block_head(indent, Span::new(start, end), &head);
        for prop in properties {
            self.part(prop, indent + INDENT);
        }
        self.block_end(self.column(start), indent + INDENT);
        true
    }

    /// Count the written properties before grouping shared dotted prefixes.
    fn line_parts(&mut self, props: &[Property]) -> Option<String> {
        if props.len() > 3 || props.iter().any(block_property) {
            return None;
        }
        let mut parts = Vec::new();
        for prop in props {
            match prop {
                Property::Fields {
                    name,
                    braces: true,
                    fields,
                } => parts.push(format!("{}: {}", name.name, self.braces(fields))),
                Property::Fields { name, fields, .. }
                | Property::Arg {
                    name,
                    value: ArgValue::Fields(fields),
                } => {
                    if !fields.dotted {
                        return None;
                    }
                    for (path, _, value) in paths(&name.name, fields) {
                        if is_block(value) {
                            return None;
                        }
                        parts.push(format!("{path}: {}", self.expr(value)));
                    }
                }
                _ => parts.push(self.line_part(prop)?),
            }
        }
        (parts.len() <= 3).then(|| parts.join(", "))
    }

    fn line_part(&mut self, prop: &Property) -> Option<String> {
        let (head, value) = match prop {
            Property::Each(each) => (
                format!("each: {} in", decl::names(&each.names, ", ")),
                &each.items,
            ),
            Property::Limit { name, value }
            | Property::Arg {
                name,
                value: ArgValue::Expr(value),
            } => (format!("{}:", name.name), value),
            Property::Sensitive { value, .. } => ("sensitive:".into(), value),
            Property::When { value, .. } => ("when:".into(), value),
            Property::Title { value, .. } => ("title:".into(), value),
            Property::Output(output) if output.ty.is_none() => {
                (Self::output_head(output).0, &output.value)
            }
            Property::Notify {
                names, bracketed, ..
            } => {
                let list = decl::names(names, ", ");
                return Some(if *bracketed {
                    format!("notify: [{list}]")
                } else {
                    format!("notify: {list}")
                });
            }
            Property::DeferHandlers { value, .. } => {
                return Some(format!("deferHandlers: {value}"));
            }
            Property::Forward(fwd) => return Some(self.forward_text(fwd)),
            Property::Output(_)
            | Property::Hook { .. }
            | Property::Fields { .. }
            | Property::Arg {
                value: ArgValue::Fields(_),
                ..
            } => return None,
        };
        Some(format!("{head} {}", self.expr(value)))
    }

    /// A property in the block of an invocation.
    fn part(&mut self, prop: &Property, indent: usize) {
        let span = prop.span();
        match prop {
            Property::Hook { kind, body } => self.suite(kind.text(), body, indent),
            Property::Output(output) => {
                self.output(output, indent);
            }
            Property::Forward(fwd) => self.forward(fwd, indent),
            Property::Fields {
                name,
                braces: true,
                fields,
            } => {
                self.braces_entry(indent, &format!("{}:", name.name), name.span, fields);
            }
            Property::Fields { name, fields, .. }
            | Property::Arg {
                name,
                value: ArgValue::Fields(fields),
            } => {
                self.fields(indent, &name.name, name.span, fields);
            }
            Property::Arg {
                name,
                value: ArgValue::Expr(value),
            } => {
                let head = format!("{}:", name.name);
                self.entry(indent, &head, name.span, value, Slot::Key);
            }
            _ => {
                let line =
                    self.settle(indent, span.end, &|p| p.line_part(prop).unwrap_or_default());
                self.unit(indent, span.start, span.end, &line);
            }
        }
    }

    /// A grouped path retains the span of its last name. Include the
    /// preceding names and dots when printing source around comments.
    fn path_span(&self, path: &str, leaf: Span) -> Span {
        let i = self
            .tokens
            .partition_point(|token| token.span.start < leaf.start);
        let first = i - 2 * path.matches('.').count();
        self.tokens[first].span.to(leaf)
    }

    /// The word or the dash that opens the value at `start`, with nothing
    /// but a colon and a line break between them.
    fn opener(&self, start: u32) -> Span {
        let i = self.tokens.partition_point(|t| t.span.start < start);
        self.tokens[..i]
            .iter()
            .rev()
            .find(|t| t.span.start < t.span.end && !matches!(self.src(t.span).trim(), "" | ":"))
            .expect("a value has a token before it")
            .span
    }

    // ---- Blocks ---------------------------------------------------------

    /// Prints the entry `head value` of a block, where `span` is the head in
    /// the source without its colon. Whether a block stands below its line.
    fn entry(&mut self, indent: usize, head: &str, span: Span, value: &Expr, slot: Slot) -> bool {
        let column = self.column(span.start);
        match value {
            Expr::Fields(fields) => return self.field_block(indent, head, span, fields, slot),
            Expr::Elements(block) => {
                self.block_head(indent, span, head);
                self.elements(block, indent);
            }
            Expr::Match(value) => {
                let end = value.subject.span().end;
                let line = self.settle(indent, end, &|p| {
                    format!("{head} match {}", p.expr(&value.subject))
                });
                self.unit(indent, span.start, end, &line);
                for arm in &value.arms {
                    let head = self.case_head(&arm.head);
                    let span = arm.head.span;
                    self.entry(indent + INDENT, &head, span, &arm.value, Slot::Key);
                }
            }
            Expr::Collect(collect) if !collect.comprehension => {
                let line = format!("{head} collect");
                self.unit(indent, span.start, collect.marker.end, &line);
                self.collect(collect, indent + INDENT);
            }
            Expr::Construct(construct) if is_block(value) => {
                self.construct(indent, head, span.start, construct);
            }
            Expr::Record(fields) if slot != Slot::Dash => {
                return self.braces_entry(indent, head, span, fields);
            }
            Expr::Construct(construct)
                if slot != Slot::Dash
                    && in_braces(head, value)
                        .is_some_and(|(lead, fields)| self.braces_go(indent, &lead, fields)) =>
            {
                self.construct(indent, head, span.start, construct);
                // A comment line after the braces was not in them.
                return true;
            }
            _ => {
                let end = value.span().end;
                let line = self.settle(indent, end, &|p| format!("{head} {}", p.expr(value)));
                self.unit(indent, span.start, end, &line);
                return is_block(value);
            }
        }
        self.block_end(column, indent + INDENT);
        true
    }

    /// Prints `head` and braces without a type where a block can stand: on
    /// one line, or as a block of fields. Whether a block stands below the
    /// line.
    fn braces_entry(&mut self, indent: usize, head: &str, span: Span, fields: &Fields) -> bool {
        if self.braces_go(indent, head, fields) {
            self.block_head(indent, span, head);
            self.opened(fields, indent + INDENT);
            return true;
        }
        let end = fields.span.end;
        let line = self.settle(indent, end, &|p| format!("{head} {}", p.braces(fields)));
        self.unit(indent, span.start, end, &line);
        false
    }

    /// Whether the canonical text writes the braces after `lead` as a block
    /// (format.md, section 9.13).
    fn braces_go(&mut self, indent: usize, lead: &str, fields: &Fields) -> bool {
        self.could_go(indent, lead, fields)
            // The next prefix or the owner stands on the line after a prefix
            // property, with no comment line between them.
            && (self.prefix_end != Some(fields.span.end)
                || !self.ends_with_comment(fields, indent + INDENT))
    }

    /// The same without a look at the comments after a prefix property:
    /// braces with a field that go over several lines where a block can
    /// stand.
    fn could_go(&mut self, indent: usize, lead: &str, fields: &Fields) -> bool {
        let Some(first) = first_entry(fields) else {
            return false;
        };
        if self.continues(fields.span) {
            return false;
        }
        if !self.opens(fields.span, first) {
            self.settle(indent, fields.span.end, &|p| {
                format!("{lead} {}", p.braces(fields))
            });
        }
        self.opens(fields.span, first)
    }

    /// Whether the block in the place of the braces, with its fields at
    /// `indent`, would end with a comment line.
    fn ends_with_comment(&mut self, fields: &Fields, indent: usize) -> bool {
        let end = fields.span.end;
        let last = fields.fields.last();
        let forward = fields.forward.as_ref().map(|fwd| fwd.span.end);
        let Some(last_end) = last.map(|field| field.span.end).max(forward) else {
            return false;
        };
        if self.trailing(end).is_some() {
            return true;
        }
        let after = self.comments.partition_point(|c| c.span.start < last_end);
        if self.comments[after..]
            .iter()
            .take_while(|c| c.span.start < end)
            .any(|c| c.own_line)
        {
            return true;
        }
        let Some(last) = last.filter(|field| field.span.end == last_end) else {
            return false;
        };
        let head = format!("{}:", self.key(last));
        in_braces(&head, &last.value).is_some_and(|(lead, inner)| {
            self.could_go(indent, &lead, inner) && self.ends_with_comment(inner, indent + INDENT)
        })
    }

    /// Whether a comment stands inside the expression of a field of `braces`
    /// and in no other brackets, as in `port: 1 +  # why` with the operand
    /// below. The comment keeps the line break, and an expression in a block
    /// cannot go on after one.
    fn continues(&self, braces: Span) -> bool {
        let first = self
            .comments
            .partition_point(|c| c.span.start < braces.start);
        let mut comments = self.comments[first..].iter().peekable();
        let first = self.tokens.partition_point(|t| t.span.start < braces.start);
        let (mut depth, mut between) = (0, false);
        for token in &self.tokens[first..] {
            while comments
                .next_if(|c| c.span.start < token.span.start)
                .is_some()
            {
                if depth == 1 && !between {
                    return true;
                }
            }
            if token.span.start >= braces.end {
                break;
            }
            match token.kind {
                Kind::LParen | Kind::LBracket | Kind::LBrace => depth += 1,
                Kind::RParen | Kind::RBracket | Kind::RBrace => depth -= 1,
                _ => {}
            }
            between = matches!(token.kind, Kind::LBrace | Kind::Comma);
        }
        false
    }

    fn construct(&mut self, indent: usize, head: &str, start: u32, construct: &Construct) {
        let span = Span::new(start, construct.ty.span.end);
        self.block_head(indent, span, &format!("{head} {}:", construct.ty));
        let inner = indent + INDENT;
        match &construct.body {
            Body::Fields(fields) => self.entries(fields, inner),
            Body::Elements(block) => self.elements(block, indent),
            Body::Braces(fields) => self.opened(fields, inner),
        }
    }

    /// The fields between braces, each on its line as in a block. The braces
    /// and their commas go.
    fn opened(&mut self, fields: &Fields, indent: usize) {
        // The empty lines after the opening brace and before the closing one
        // go with the braces.
        let first = first_entry(fields).unwrap_or(fields.span.end);
        self.prev_end = Some(match self.comments.get(self.next) {
            Some(c) => first.min(c.span.start),
            None => first,
        });
        self.entries(fields, indent);
        let end = fields.span.end;
        let last = self.comments[self.next..].partition_point(|c| c.span.start < end);
        let documentation = self.comments[self.next..][..last]
            .last()
            .is_some_and(|c| c.doc && c.own_line);
        self.comments_before(end, indent);
        // The closing brace stood between this line and the next one.
        if documentation && !self.out.ends_with("\n\n") {
            self.out.push('\n');
        }
        self.prev_end = Some(end);
        if let Some(c) = self.trailing(end) {
            self.put(indent, self.src(c.span).trim_end());
            self.out.push_str(if c.doc { "\n\n" } else { "\n" });
            self.prev_end = Some(c.span.end);
            self.next += 1;
        }
    }

    /// The parts of `collect` in the order of the source.
    fn collect(&mut self, collect: &Collect, indent: usize) {
        // The formatter reads no tree with a syntax error, so each and item
        // are there.
        let (Some(each), Some(item)) = (&collect.each, collect.item.as_deref()) else {
            unreachable!("a collect block without each or item is a syntax error")
        };
        let names = decl::names(&each.names, ", ");
        let mut parts = vec![(each.key, format!("each: {names} in"), &each.items)];
        if let Some((key, value)) = &collect.when {
            parts.push((*key, "when:".into(), value));
        }
        if let Some((key, value)) = &collect.key {
            parts.push((*key, "key:".into(), value));
        }
        parts.sort_by_key(|(key, ..)| key.start);
        let span = self.opener(match item {
            ArgValue::Expr(value) => first_token(value),
            ArgValue::Fields(fields) => fields.span.start,
        });
        let after = parts.partition_point(|(key, ..)| key.start < span.start);
        for (i, (key, head, value)) in parts.iter().enumerate() {
            if i == after {
                self.item(item, span, indent);
            }
            let end = value.span().end;
            let line = self.settle(indent, end, &|p| format!("{head} {}", p.expr(value)));
            self.unit(indent, key.start, end, &line);
        }
        if after == parts.len() {
            self.item(item, span, indent);
        }
    }

    fn item(&mut self, item: &ArgValue, span: Span, indent: usize) {
        match item {
            ArgValue::Expr(value) => self.entry(indent, "item:", span, value, Slot::Key),
            ArgValue::Fields(fields) => self.field_block(indent, "item:", span, fields, Slot::Key),
        };
    }

    /// Whether a comment stands between `start` and `end` in the source.
    fn commented(&self, start: u32, end: u32) -> bool {
        let next = self.comments.partition_point(|c| c.span.start < start);
        self.comments.get(next).is_some_and(|c| c.span.start < end)
    }

    /// The elements of a list below a line at `indent`.
    fn elements(&mut self, block: &Elements, indent: usize) {
        let indent = indent + INDENT;
        for element in &block.items {
            self.attached(&element.annotations, &[], indent);
            let value = &element.value;
            let start = value.span().start;
            let dash = self.opener(first_token(value));
            match value {
                // A bare name after the dash is a scalar. Keep an initial
                // shorthand entry on the next line. The same goes for the
                // first field below a comment: that comment has no place
                // between an annotation and the dash.
                Expr::Fields(fields)
                    if !self.commented(dash.end, start)
                        && (fields.fields.len() == 1 || !fields.fields[0].shorthand()) =>
                {
                    self.comments_above(dash.start, indent);
                    self.blank_before(dash.start);
                    self.prev_end = Some(start);
                    self.dash = true;
                    self.entries(fields, indent + 2);
                    self.block_end(self.column(start) - 1, indent + 2);
                }
                _ => {
                    self.entry(indent, "-", dash, value, Slot::Dash);
                }
            }
        }
    }

    /// The properties of a name: a block of fields, or its dotted keys in
    /// source order without collapsing a nested block. Whether a block
    /// stands below a line.
    fn fields(&mut self, indent: usize, name: &str, span: Span, fields: &Fields) -> bool {
        if !fields.dotted {
            return self.field_block(indent, &format!("{name}:"), span, fields, Slot::Key);
        }
        let mut block = false;
        for (path, span, value) in paths(name, fields) {
            let span = self.path_span(&path, span);
            block |= self.entry(indent, &format!("{path}:"), span, value, Slot::Key);
        }
        block
    }

    /// A block of fields below `head`, or on its line where the source has
    /// it there and it fits (format.md, section 9.3).
    fn field_block(
        &mut self,
        indent: usize,
        head: &str,
        span: Span,
        fields: &Fields,
        slot: Slot,
    ) -> bool {
        let compact = slot == Slot::Key
            && fields.line
            && !fields.dotted
            && (1..=3).contains(&fields.fields.len())
            && !fields.fields.iter().any(|field| is_block(&field.value));
        if compact {
            let line = format!("{head} {}", self.line_fields(fields));
            let end = fields.span.end.max(span.end);
            if let Some(line) = self.one_line(indent, span.start, end, line) {
                self.unit(indent, span.start, end, &line);
                return false;
            }
        }
        self.block_head(indent, span, head);
        self.entries(fields, indent + INDENT);
        self.block_end(self.column(span.start), indent + INDENT);
        true
    }

    /// The fields of a block, each with its lines, and `forward` in its
    /// place between them.
    fn entries(&mut self, fields: &Fields, indent: usize) {
        let forward = fields.forward.as_ref();
        let at = forward.map(|fwd| {
            fields
                .fields
                .partition_point(|field| field.span.start < fwd.span.start)
        });
        // One name alone is a value and not a field.
        let single = fields.fields.len() == 1 && forward.is_none();
        for (i, field) in fields.fields.iter().enumerate() {
            if let Some(fwd) = forward.filter(|_| at == Some(i)) {
                self.forward(fwd, indent);
            }
            let key = self.key(field);
            let span = field.key.span();
            match &field.value {
                _ if field.shorthand() => {
                    let line = if single { format!("{key}: {key}") } else { key };
                    self.unit(indent, span.start, span.end, &line);
                }
                Expr::Fields(inner) => {
                    self.fields(indent, &key, span, inner);
                }
                value => {
                    self.entry(indent, &format!("{key}:"), span, value, Slot::Key);
                }
            }
        }
        if let Some(fwd) = forward.filter(|_| at == Some(fields.fields.len())) {
            self.forward(fwd, indent);
        }
    }

    /// `forward` on a line of a typed block or of the block of an
    /// invocation.
    fn forward(&mut self, fwd: &Forward, indent: usize) {
        let line = self.forward_text(fwd);
        self.unit(indent, fwd.span.start, fwd.span.end, &line);
    }

    /// `forward source` with its filter.
    fn forward_text(&mut self, fwd: &Forward) -> String {
        let mut line = format!("forward {}", self.expr(&fwd.source));
        if let Some(span) = fwd.brackets {
            line.push_str(if fwd.except { " except " } else { " only " });
            let parts = fwd
                .names
                .iter()
                .map(|name| (name.span, name.name.clone()))
                .collect();
            line.push_str(&self.bracketed(span, '[', ']', parts));
        }
        line
    }

    /// Preserve the bare or quoted spelling of each key.
    fn key(&self, field: &Field) -> String {
        match &field.key {
            Key::Name(id) => id.name.clone(),
            Key::Str(s) => self.src(s.span).to_owned(),
        }
    }

    /// Fields on one line.
    fn line_fields(&mut self, fields: &Fields) -> String {
        let fields: Vec<_> = fields.fields.iter().map(|f| self.line_field(f)).collect();
        fields.join(", ")
    }

    /// A field on a line or between braces, where shorthand stays.
    fn line_field(&mut self, field: &Field) -> String {
        let key = self.key(field);
        if field.shorthand() {
            key
        } else {
            format!("{key}: {}", self.expr(&field.value))
        }
    }

    /// A field between braces, whose value can go on below a comment after
    /// an operator (format.md, section 6).
    fn braces_field(&mut self, field: &Field) -> String {
        let text = self.within(true, |p| p.line_field(field));
        let lines: Vec<_> = text
            .split('\n')
            .map(|line| match line.split_once(CONTINUED) {
                Some((_, rest)) => format!("{:INDENT$}{rest}", ""),
                None => line.to_owned(),
            })
            .collect();
        lines.join("\n")
    }

    /// Prints a part of an expression, inside braces or inside other
    /// brackets.
    fn within<T>(&mut self, braces: bool, print: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.between_braces, braces);
        let printed = print(self);
        self.between_braces = outer;
        printed
    }

    /// Adds the rest of an expression after the operator that ends at the
    /// end of `out`: on the same line after `space`, or below the comments
    /// between `start` and `end`, which only braces allow.
    fn go_on(&mut self, out: &mut String, space: &str, start: u32, end: u32, rest: &str) {
        // An empty line stays where the source has one.
        let empty = |from: u32, to: u32| {
            let gap = &self.text[from as usize..to as usize];
            if gap.matches('\n').count() >= 2 {
                "\n"
            } else {
                ""
            }
        };
        let mut previous = start;
        let mut below = false;
        if self.between_braces {
            let next = self.comments.partition_point(|c| c.span.start < start);
            for c in &self.comments[next..] {
                if c.span.start >= end {
                    break;
                }
                if c.own_line {
                    out.push_str(empty(previous, c.span.start));
                    out.push('\n');
                    out.push_str(CONTINUED);
                } else {
                    out.push_str("    ");
                }
                out.push_str(self.src(c.span).trim_end());
                if c.doc && c.own_line && moved_documentation(self.source, c) {
                    out.push('\n');
                }
                self.embedded.insert(c.span.start);
                previous = c.span.end;
                below = true;
            }
        }
        if below {
            out.push_str(empty(previous, end));
            out.push('\n');
            out.push_str(CONTINUED);
        } else {
            out.push_str(space);
        }
        if below || out.contains(CONTINUED) {
            // The brackets of the rest close in the column of their line.
            out.push_str(&indented(rest));
        } else {
            out.push_str(rest);
        }
    }

    // ---- Expressions ----------------------------------------------------

    /// Whether brackets go over several lines: a line break follows the
    /// opening one, which `first` is the first part after, they hold a
    /// comment, or their line would be too wide.
    fn opens(&self, span: Span, first: u32) -> bool {
        let next = self.comments.partition_point(|c| c.span.start < span.start);
        self.open.contains(&span.start)
            || self
                .comments
                .get(next)
                .is_some_and(|c| c.span.start < span.end)
            || self.src(Span::new(span.start, first)).contains('\n')
    }

    /// A list and a call put one element on each line when the opening
    /// bracket is followed by a line break or the contents have comments.
    fn bracketed(
        &mut self,
        span: Span,
        open: char,
        close: char,
        parts: Vec<(Span, String)>,
    ) -> String {
        self.bracketed_parts(span, open, close, parts, (", ", ","))
    }

    /// Prints `parts` with the first of `separators` between two of them on
    /// one line, or with the second after each on a line of its own.
    fn bracketed_parts(
        &mut self,
        span: Span,
        open: char,
        close: char,
        parts: Vec<(Span, String)>,
        separators: (&str, &str),
    ) -> String {
        let start = span.start + 1;
        let end = span.end - 1;
        if !self.opens(span, parts.first().map_or(end, |p| p.0.start)) {
            let items: Vec<_> = parts.into_iter().map(|(_, text)| text).collect();
            return format!("{open}{}{close}", items.join(separators.0));
        }
        let mut next = self.comments.partition_point(|c| c.span.start < start);
        let mut out = open.to_string();
        let mut prev = start;
        // Whether the last printed line ends with a comment.
        let mut commented = false;
        // The extra empty element visits comments before the closing bracket.
        for (item, text) in parts
            .into_iter()
            .chain([(Span::new(end, end), String::new())])
        {
            while let Some(c) = self.comments.get(next) {
                if c.span.start >= item.start {
                    break;
                }
                next += 1;
                if c.span.start < prev {
                    // A nested expression is responsible for this comment.
                    continue;
                }
                // The comma of an element moves before the comment after the
                // element. A comment after that comma needs its own line.
                if c.own_line || commented {
                    if prev != start
                        && !out.ends_with('\n')
                        && self
                            .src(Span::new(prev, c.span.start))
                            .matches('\n')
                            .count()
                            >= 2
                    {
                        out.push('\n');
                    }
                    out.push_str("\n    ");
                } else {
                    out.push_str("    ");
                }
                out.push_str(self.src(c.span).trim_end());
                if c.doc && c.own_line && moved_documentation(self.source, c) {
                    out.push('\n');
                }
                self.embedded.insert(c.span.start);
                prev = c.span.end;
                commented = true;
            }
            out.push('\n');
            commented = false;
            if item.start == end {
                break;
            }
            if prev != start
                && !out.ends_with("\n\n")
                && self.src(Span::new(prev, item.start)).matches('\n').count() >= 2
            {
                out.push('\n');
            }
            out.push_str("    ");
            out.push_str(&indented(&text));
            out.push_str(separators.1);
            prev = item.end;
        }
        out.push(close);
        out
    }

    /// Braces between marks: `\0start\0` before braces with a field on one
    /// line, `\0\0` before other ones, and `\0}\0` after them. Braces that
    /// hold nothing are `{}` in every layout.
    fn braces(&mut self, fields: &Fields) -> String {
        let span = fields.span;
        let comments = self.comments.partition_point(|c| c.span.start < span.start);
        if first_entry(fields).is_none()
            && self.comments[comments..]
                .first()
                .is_none_or(|c| c.span.start >= span.end)
        {
            return "\0\0{}\0}\0".to_owned();
        }
        let mut parts: Vec<_> = fields
            .fields
            .iter()
            .map(|field| (field.span, self.braces_field(field)))
            .collect();
        if let Some(fwd) = &fields.forward {
            let text = self.within(false, |p| p.forward_text(fwd));
            let at = parts.partition_point(|(span, _)| span.start < fwd.span.start);
            parts.insert(at, (fwd.span, text));
        }
        let first = parts.first().map_or(span.end, |p| p.0.start);
        let mark = if parts.is_empty() || self.opens(span, first) {
            String::new()
        } else {
            span.start.to_string()
        };
        let text = self.bracketed_parts(span, '{', '}', parts, (", ", ""));
        format!("\0{mark}\0{text}\0}}\0")
    }

    fn call(&mut self, call: &Call) -> String {
        let mut head = call.name();
        if !call.types.is_empty() {
            let types: Vec<_> = call.types.iter().map(ToString::to_string).collect();
            head.push_str(&format!("[{}]", types.join(", ")));
        }
        let Some(parens) = call.parens else {
            return head;
        };
        let args = call
            .args
            .iter()
            .map(|arg| {
                let span = arg.value.span();
                let value = self.within(false, |p| p.expr(&arg.value));
                match &arg.name {
                    Some(name) => (name.span.to(span), format!("{}: {value}", name.name)),
                    None => (span, value),
                }
            })
            .collect();
        head.push_str(&self.bracketed(parens, '(', ')', args));
        head
    }

    /// Keep a comment after a stage on its own stage and indent a comment
    /// between stages to the same column as the next operator.
    fn stage_break(&mut self, out: &mut String, start: u32, end: u32) {
        let next = self.comments.partition_point(|c| c.span.start < start);
        let mut previous = start;
        for c in &self.comments[next..] {
            if c.span.start >= end {
                break;
            }
            if c.own_line {
                if self
                    .src(Span::new(previous, c.span.start))
                    .matches('\n')
                    .count()
                    >= 2
                {
                    out.push('\n');
                }
                out.push('\n');
            }
            out.push_str("    ");
            out.push_str(self.src(c.span).trim_end());
            self.embedded.insert(c.span.start);
            previous = c.span.end;
        }
        if self.src(Span::new(previous, end)).matches('\n').count() >= 2 {
            out.push('\n');
        }
        out.push_str("\n    ");
    }

    /// An expression as text. A line break in it is followed by the
    /// indentation relative to the line where the expression starts.
    fn expr(&mut self, expr: &Expr) -> String {
        match expr {
            Expr::Int(span)
            | Expr::Float(span)
            | Expr::Duration(span)
            | Expr::Null(span)
            | Expr::Bool(_, span) => self.src(*span).to_owned(),
            Expr::Str(s) => {
                let Some(block) = &s.block else {
                    return self.src(s.span).to_owned();
                };
                let mut text = self.src(block.marker).to_owned();
                if let Some(comment) = block.comment {
                    self.embedded.insert(comment.start);
                    text.push_str("    ");
                    text.push_str(self.src(comment).trim_end());
                }
                for &line in &block.lines {
                    text.push('\n');
                    if line.start != line.end {
                        text.push_str("    ");
                        text.push_str(self.src(line));
                    }
                }
                text
            }
            Expr::Name(id) => id.name.clone(),
            Expr::Index { base, index, .. } => {
                let base = self.expr(base);
                format!("{base}[{}]", self.within(false, |p| p.expr(index)))
            }
            Expr::Call(call) => self.call(call),
            Expr::Embed(file) => self.value_annotation(file),
            Expr::Pipeline { input, stages, .. } => {
                let mut out = self.expr(input);
                let mut end = input.span().end;
                let mut continued = false;
                for stage in stages {
                    if stage.new_line {
                        continued = true;
                        self.stage_break(&mut out, end, stage.pipe.start);
                    } else {
                        out.push(' ');
                    }
                    out.push_str("|>");
                    let call = self.call(&stage.call);
                    let call = if continued { indented(&call) } else { call };
                    self.go_on(&mut out, " ", stage.pipe.end, stage.call.span.start, &call);
                    end = stage.call.span.end;
                }
                out
            }
            Expr::Field { base, name, .. } => format!("{}.{}", self.expr(base), name.name),
            Expr::Record(fields) => self.braces(fields),
            Expr::Construct(construct) => {
                let Body::Braces(fields) = &construct.body else {
                    unreachable!("a typed block is an entry of a block")
                };
                format!("{} {}", construct.ty, self.braces(fields))
            }
            Expr::Collect(c) if c.comprehension => self.within(false, |p| {
                let (Some(each), Some(ArgValue::Expr(item))) = (&c.each, c.item.as_deref()) else {
                    unreachable!("a comprehension has each and an expression")
                };
                let mut parts = vec![
                    (item.span(), p.expr(item)),
                    (
                        Span::new(each.key.start, each.items.span().end),
                        format!("for {} in {}", each.names[0].name, p.expr(&each.items)),
                    ),
                ];
                if let Some((keyword, test)) = &c.when {
                    parts.push((
                        Span::new(keyword.start, test.span().end),
                        format!("when {}", p.expr(test)),
                    ));
                }
                p.bracketed_parts(c.span, '[', ']', parts, (" ", ""))
            }),
            Expr::Collect(_) | Expr::Match(_) | Expr::Fields(_) | Expr::Elements(_) => {
                unreachable!("a block is an entry of a block")
            }
            Expr::List { items, span } => {
                let items = self.within(false, |p| {
                    items.iter().map(|e| (e.span(), p.expr(e))).collect()
                });
                self.bracketed(*span, '[', ']', items)
            }
            Expr::Paren { inner, .. } => {
                format!("({})", self.within(false, |p| p.expr(inner)))
            }
            Expr::Not { operand, .. } => {
                let mut out = "not".to_owned();
                let rest = self.expr(operand);
                let start = expr.span().start;
                self.go_on(&mut out, " ", start, operand.span().start, &rest);
                out
            }
            Expr::Negative { operand, .. } => {
                let mut out = "-".to_owned();
                let rest = self.expr(operand);
                let start = expr.span().start;
                self.go_on(&mut out, "", start, operand.span().start, &rest);
                out
            }
            Expr::Conditional {
                value,
                condition,
                fallback,
                ..
            } => {
                let mut out = self.expr(value);
                for (word, before, part) in
                    [("if", value, condition), ("else", condition, fallback)]
                {
                    out.push(' ');
                    out.push_str(word);
                    let rest = self.expr(part);
                    let gap = (before.span().end, part.span().start);
                    self.go_on(&mut out, " ", gap.0, gap.1, &rest);
                }
                out
            }
            Expr::Test { operand, test, .. } => {
                let mut out = self.expr(operand);
                let (word, rest) = match test.as_ref() {
                    Predicate::Missing => ("is", "missing".to_owned()),
                    Predicate::Present => ("is", "present".to_owned()),
                    Predicate::Null => ("is", "null".to_owned()),
                    Predicate::HasValue => ("has", "value".to_owned()),
                    Predicate::Is(ty) => ("is", ty.to_string()),
                };
                out.push(' ');
                out.push_str(word);
                let end = match test.as_ref() {
                    Predicate::Is(ty) => ty.span.start,
                    _ => expr.span().end,
                };
                self.go_on(&mut out, " ", operand.span().end, end, &rest);
                out
            }
            Expr::Binary {
                op, left, right, ..
            } => {
                let mut out = self.expr(left);
                out.push(' ');
                out.push_str(op.text());
                let rest = self.expr(right);
                let gap = (left.span().end, right.span().start);
                self.go_on(&mut out, " ", gap.0, gap.1, &rest);
                out
            }
        }
    }
}
