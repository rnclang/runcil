//! The formatter of Runcil source. It works on the tokens and the tree, and
//! prints the canonical text of format.md, keeping the source layout.
//!
//! Comments are never lost or moved. A comment line keeps its place, with
//! the indentation of its block. A comment at the end of a line stays at the
//! end of that line. Lists and calls print their own comments. A line
//! with a comment elsewhere inside an expression retains its source text.

mod decl;
mod prefix;
mod selection;

use rcl_diag::{Diagnostic, Span};
use rcl_syntax::Comment;
use rcl_syntax::ast::{
    ArgValue, Binding, Call, Expr, Field, Fields, File, Forward, Invoke, Item, Key, Output, Param,
    Predicate, Property, Values,
};

/// The widest line that a short form may make, in characters.
pub const MAX_WIDTH: usize = 100;

/// The indentation of one level of blocks.
const INDENT: usize = 4;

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
        if let rcl_syntax::Kind::Block(literal) = &token.kind {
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
        tokens: &parsed.tokens,
        literal_ends: &literal_ends,
        kept_ends: &kept_ends,
        next: 0,
        embedded: std::collections::BTreeSet::new(),
        expanded: std::collections::BTreeMap::new(),
        prev_end: None,
        out: String::new(),
    };
    printer.file(&parsed.file);
    Ok(printer.out)
}

struct Printer<'a> {
    text: &'a str,
    source: &'a rcl_diag::Source,
    comments: &'a [Comment],
    tokens: &'a [rcl_syntax::Token],
    /// In source order, the ends of lines whose trailing spaces are data.
    literal_ends: &'a [u32],
    /// Inserting a blank here would extend the text of a block ending in '+'.
    kept_ends: &'a [u32],
    /// The first comment that is not printed yet.
    next: usize,
    /// Offsets of comments printed as part of lists and calls.
    embedded: std::collections::BTreeSet<u32>,
    /// Singleton field names to expand even inside a block whose
    /// interior comments require preserving the original lines.
    expanded: std::collections::BTreeMap<u32, u32>,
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

fn is_block(expr: &Expr) -> bool {
    matches!(expr, Expr::Str(s) if s.block.is_some())
        || matches!(expr, Expr::Collect(c) if !c.comprehension)
        || matches!(
            expr,
            Expr::Match(_) | Expr::Fields(_) | Expr::Construct { .. } | Expr::Elements { .. }
        )
}

impl Printer<'_> {
    fn src(&self, span: Span) -> &str {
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
        self.out.extend(std::iter::repeat_n(' ', indent));
        self.out.push_str(line);
    }

    /// Prints the comment `c` on its own line.
    fn comment_line(&mut self, indent: usize, c: &Comment) {
        self.blank_before(c.span.start);
        let mut separate = false;
        let mut indent = indent;
        if c.doc && c.own_line {
            let at = self.source.position(c.span.start);
            if c.token == 0 {
                // A blank line in the preamble would make a detached
                // description into the file description.
                indent = usize::from(at.column > 1);
            } else {
                let next = self.source.line(at.line + 1);
                let body = next.trim_start_matches(' ');
                let code_or_doc =
                    !body.is_empty() && (!body.starts_with('#') || body.starts_with("##"));
                separate = code_or_doc && next.len() - body.len() + 1 != at.column as usize;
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

    /// Prints `line` for the source `start..end`. The comments before it
    /// come first. A comment at the end of its last line follows it.
    fn unit(&mut self, indent: usize, start: u32, end: u32, line: &str) {
        self.unit_with(indent, start, end, line, "");
    }

    /// Prints `line` and `suffix` for the source `start..end`. If a comment
    /// stands inside that source, the source is printed as it stands,
    /// followed by `suffix`.
    fn unit_with(&mut self, indent: usize, start: u32, end: u32, line: &str, suffix: &str) {
        self.comments_before(start, indent);
        self.blank_before(start);
        let mut after =
            self.next + self.comments[self.next..].partition_point(|c| c.span.start < end);
        // A multiline expression can contain a list item or a record whose
        // last comment lies beyond the final token. Keep that comment with
        // its block, just like a comment between two expressions.
        let mut end = end;
        if line.contains('\n') {
            let column = self.column(start);
            let mut through = end;
            for (i, c) in self.comments.iter().enumerate().skip(after) {
                if !self.after_block(c, through, column) {
                    break;
                }
                through = c.span.end;
                if c.own_line {
                    end = through;
                    after = i + 1;
                }
            }
        }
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
            // line, even when their column precedes the final key.
            let prefix = self.text[..start as usize]
                .rsplit('\n')
                .next()
                .unwrap_or("");
            let source_indent = prefix.bytes().take_while(|b| *b == b' ').count();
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
                let expanded;
                let part =
                    if let Some((&from, &to)) = self.expanded.range(line_start..line_end).next() {
                        let end = (to - line_start) as usize;
                        let name = &part[(from - line_start) as usize..end];
                        expanded = format!("{}: {name}{}", &part[..end], &part[end..]);
                        &expanded
                    } else {
                        part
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
            for (i, part) in line.split('\n').enumerate() {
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
        if let Some(c) = self.comments.get(self.next)
            && !c.own_line
            // A block head ends before its colon. If another token follows
            // on the same line, the comment belongs to that later unit.
            && !self.text[end as usize..c.span.start as usize].contains('\n')
            && matches!(self.text[end as usize..c.span.start as usize].trim(), "" | ":")
        {
            let text = self.src(c.span).trim_end().to_owned();
            self.out.push_str("    ");
            self.out.push_str(&text);
            self.prev_end = Some(c.span.end);
            self.next += 1;
        }
        self.out.push('\n');
    }

    /// Whether the next comment after `end` belongs to the block that ends
    /// there: a comment line indented further than `head_col`, or a comment
    /// at the end of the last line, with nothing but space before it.
    fn after_block(&self, c: &Comment, end: u32, head_col: u32) -> bool {
        let gap = &self.text[end as usize..c.span.start as usize];
        if !gap.trim().is_empty() {
            return false;
        }
        if c.own_line {
            self.column(c.span.start) > head_col
        } else {
            !gap.contains('\n')
        }
    }

    /// Whether a statement with a block holds a comment: between `start`
    /// and `end`, or after it, indented for its block. `line` says if the
    /// block is on the line of its head in the source; then a comment after
    /// it is not in it.
    fn has_comment(&self, start: u32, end: u32, line: bool, head_col: u32) -> bool {
        for c in &self.comments[self.next..] {
            if c.span.start < start {
                continue;
            }
            if c.span.start < end {
                return true;
            }
            return !line && self.after_block(c, end, head_col);
        }
        false
    }

    /// Prints the comment lines that close a block whose head is at
    /// `head_col`.
    fn block_end(&mut self, head_col: u32, indent: usize) {
        while let Some(c) = self.comments.get(self.next) {
            let prev = self.prev_end.unwrap_or(0);
            if !c.own_line || !self.after_block(c, prev, head_col) {
                break;
            }
            self.comment_line(indent, c);
        }
    }

    /// Measure the printed line, including the canonical gap before a
    /// trailing comment. The source can use a different number of spaces.
    fn fits(&self, indent: usize, line: &str, end: u32) -> bool {
        if line.contains('\n') {
            return false;
        }
        let next = self.comments.partition_point(|c| c.span.start < end);
        let suffix = self
            .comments
            .get(next)
            .filter(|c| !c.own_line && self.after_block(c, end, 0))
            .map_or(0, |c| 4 + self.src(c.span).trim_end().chars().count());
        indent + line.chars().count() + suffix <= MAX_WIDTH
    }

    // ---- Statements -----------------------------------------------------

    fn file(&mut self, file: &File) {
        self.attached(&file.directives, &[], 0);
        self.declarations(&file.declarations);
        self.statements(&file.items, file.output.as_ref(), 0);
        self.comments_before(self.text.len() as u32 + 1, 0);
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
            let line = self.output(output, indent);
            self.unit(indent, output.span.start, output.span.end, &line);
        }
    }

    fn group(&mut self, group: &rcl_syntax::ast::Group, indent: usize) {
        use rcl_syntax::ast::GroupPart;
        self.attached(&group.directives, &group.prefixes, indent);
        // The title stays where the author wrote it (format.md, section
        // 9.1). One space separates the words of the head.
        let mut head = "group".to_owned();
        if let Some(title) = &group.title {
            head.push(' ');
            head.push_str(&self.expr(title));
        }
        if let Some(alias) = &group.alias {
            head.push_str(" as ");
            head.push_str(&alias.name);
        }
        head.push(':');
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
                GroupPart::Steps(body) => self.suite("steps", body, inner),
            }
        }
        self.block_end(self.column(group.header.start), inner);
    }

    fn param(&mut self, param: &Param, base: usize) {
        let inner = if param.group.is_some() { INDENT } else { 0 };
        self.attached(&param.directives, &[], base + inner);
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
            line.push_str(" = ");
            line.push_str(&self.expr(default));
        }
        self.unit(base + indent, param.span.start, param.span.end, &line);
    }

    fn values(&mut self, values: &Values, indent: usize) {
        let start = values.span.start;
        let head_end = start + "values".len() as u32;
        let head_col = self.column(start);
        let bindings: Vec<String> = values
            .bindings
            .iter()
            .map(|b| self.binding(b, indent + INDENT))
            .collect();
        let line = format!("values: {}", bindings.join(", "));
        if values.line
            && (1..=3).contains(&bindings.len())
            && !values.bindings.iter().any(|b| is_block(&b.value))
            && !self.has_comment(start, values.span.end, values.line, head_col)
            && self.fits(indent, &line, values.span.end)
        {
            self.unit(indent, start, values.span.end, &line);
            return;
        }
        self.unit(indent, start, head_end, "values:");
        for (binding, line) in values.bindings.iter().zip(&bindings) {
            self.attached(&binding.directives, &[], indent + INDENT);
            if let Expr::Fields(fields) = &binding.value {
                let name = &binding.name;
                self.fields(&name.name, name.span, fields, indent + INDENT);
            } else {
                self.unit(indent + INDENT, binding.span.start, binding.span.end, line);
            }
        }
        self.block_end(head_col, indent + INDENT);
    }

    fn binding(&mut self, binding: &Binding, indent: usize) -> String {
        self.named(
            &binding.name.name,
            binding.name.span,
            &binding.value,
            indent,
        )
    }

    fn output(&mut self, output: &Output, indent: usize) -> String {
        if output.fields {
            return self.after("outputs:", &output.value, indent);
        }
        match &output.ty {
            Some(ty) => self.after(&format!("output: {ty} ="), &output.value, indent),
            None => self.after("output:", &output.value, indent),
        }
    }

    fn invoke(&mut self, invoke: &Invoke, indent: usize) -> bool {
        let head_start = invoke.head[0].span.start;
        let (guard, properties) = match invoke.props.as_slice() {
            [Property::When { value, .. }, rest @ ..] if invoke.header_guard => (Some(value), rest),
            props => (None, props),
        };
        let head_end = match (&invoke.alias, &invoke.primary) {
            (Some(alias), _) => alias.span.end,
            (None, Some(primary)) => primary.span().end,
            (None, None) => invoke.head[invoke.head.len() - 1].span.end,
        };
        let head_end = guard.map_or(head_end, |value| value.span().end);
        let head_col = self.column(head_start);
        let mut head = decl::names(&invoke.head, ".");
        if let Some(primary) = &invoke.primary {
            head.push(' ');
            head.push_str(&self.expr(primary));
        }
        if let Some(alias) = &invoke.alias {
            head.push_str(" as ");
            head.push_str(&alias.name);
        }
        if let Some(value) = guard {
            head.push_str(" when ");
            head.push_str(&self.expr(value));
        }

        // A prefix property with a block below its line makes the step a
        // block (format.md, section 2).
        let prefix_block = self.attached(&invoke.directives, &invoke.prefixes, indent);
        if properties.is_empty() {
            self.unit(indent, head_start, invoke.span.end, &head);
            return prefix_block;
        }
        if invoke.line
            && !self.has_comment(head_start, invoke.span.end, true, head_col)
            && let Some(parts) = self.line_parts(properties, indent + INDENT)
        {
            // A space after a bare operation name, a comma after an
            // argument, alias or guard (format.md, section 9.2).
            let bare = invoke.primary.is_none() && invoke.alias.is_none() && guard.is_none();
            let separator = if bare { " " } else { ", " };
            let line = format!("{head}{separator}{parts}");
            if self.fits(indent, &line, invoke.span.end) {
                self.unit(indent, head_start, invoke.span.end, &line);
                return prefix_block;
            }
        }
        self.unit_with(indent, head_start, head_end, &head, ":");
        for prop in properties {
            self.part(prop, indent + INDENT);
        }
        self.block_end(head_col, indent + INDENT);
        true
    }

    /// Count the written properties before grouping shared dotted prefixes.
    fn line_parts(&mut self, props: &[Property], indent: usize) -> Option<String> {
        if props.len() > 3 || props.iter().any(block_property) {
            return None;
        }
        let mut parts = Vec::new();
        for prop in props {
            match prop {
                Property::Fields { name, fields }
                | Property::Arg {
                    name,
                    value: ArgValue::Fields(fields),
                } => {
                    if !fields.dotted {
                        return None;
                    }
                    for (path, span, value) in paths(&name.name, fields) {
                        if is_block(value) {
                            return None;
                        }
                        parts.push(self.named(&path, span, value, indent));
                    }
                }
                _ => parts.push(self.line_part(prop, indent)?),
            }
        }
        (parts.len() <= 3).then(|| parts.join(", "))
    }

    fn line_part(&mut self, prop: &Property, indent: usize) -> Option<String> {
        match prop {
            Property::Each(each) => Some(self.after(
                &format!("each: {} in", decl::names(&each.names, ", ")),
                &each.items,
                indent,
            )),
            Property::Limit { name, value } => {
                Some(self.after(&format!("{}:", name.name), value, indent))
            }
            Property::Hook { .. } | Property::Sensitive { .. } | Property::Forward(_) => None,
            Property::Notify {
                names, bracketed, ..
            } => {
                let list = decl::names(names, ", ");
                Some(if *bracketed {
                    format!("notify: [{list}]")
                } else {
                    format!("notify: {list}")
                })
            }
            Property::When { value, .. } => Some(format!("when: {}", self.expr(value))),
            Property::Title { value, .. } => Some(format!("title: {}", self.expr(value))),
            Property::Output(output) if output.ty.is_none() => Some(self.output(output, indent)),
            Property::Output(_) => None,
            Property::Arg {
                name,
                value: ArgValue::Expr(value),
            } => Some(self.after(&format!("{}:", name.name), value, indent)),
            Property::Fields { .. }
            | Property::Arg {
                value: ArgValue::Fields(_),
                ..
            } => None,
        }
    }

    /// A property in the block of an invocation.
    fn part(&mut self, prop: &Property, indent: usize) {
        let span = prop.span();
        match prop {
            Property::Hook { kind, body } => self.suite(kind.text(), body, indent),
            Property::Sensitive { value, .. } => {
                let line = self.after("sensitive:", value, indent);
                self.unit(indent, span.start, span.end, &line);
            }
            Property::Output(output) => {
                let line = self.output(output, indent);
                self.unit(indent, span.start, span.end, &line);
            }
            Property::Forward(fwd) => {
                let line = self.forward(fwd);
                self.unit(indent, span.start, span.end, &line);
            }
            Property::Fields { name, fields }
            | Property::Arg {
                name,
                value: ArgValue::Fields(fields),
            } => {
                self.fields(&name.name, name.span, fields, indent);
            }
            _ => {
                let line = self.line_part(prop, indent).unwrap_or_default();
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

    /// Print paths in source order without collapsing a nested block.
    fn fields(&mut self, name: &str, name_span: Span, fields: &Fields, indent: usize) {
        if fields.dotted {
            for (path, span, value) in paths(name, fields) {
                let span = self.path_span(&path, span);
                if let Expr::Fields(nested) = value {
                    self.fields(&path, span, nested, indent);
                } else {
                    let line = self.named(&path, span, value, indent);
                    self.unit(indent, span.start, value.span().end, &line);
                }
            }
            return;
        }
        let head_col = self.column(name_span.start);
        if self.compact_fields(name_span, fields) {
            let lines = self.field_lines(fields, indent + INDENT);
            let line = format!("{name}: {}", lines.join(", "));
            if self.fits(indent, &line, fields.span.end) {
                let end = fields.span.end.max(name_span.end);
                self.unit(indent, name_span.start, end, &line);
                return;
            }
        }
        self.unit(indent, name_span.start, name_span.end, &format!("{name}:"));
        self.field_body(head_col, fields, indent);
    }

    fn field_body(&mut self, head_col: u32, fields: &Fields, indent: usize) {
        for field in &fields.fields {
            if let Key::Name(id) = &field.key
                && let Expr::Fields(inner) = &field.value
            {
                self.fields(&id.name, id.span, inner, indent + INDENT);
            } else {
                let line = self.field(
                    field,
                    indent + INDENT,
                    fields.fields.len() != 1 || fields.forward.is_some(),
                );
                self.unit(indent + INDENT, field.span.start, field.span.end, &line);
            }
        }
        self.block_end(head_col, indent + INDENT);
    }

    fn field_lines(&mut self, fields: &Fields, indent: usize) -> Vec<String> {
        let mut lines: Vec<_> = fields
            .fields
            .iter()
            .map(|field| {
                self.field(
                    field,
                    indent,
                    fields.fields.len() != 1 || fields.forward.is_some(),
                )
            })
            .collect();
        if let Some(fwd) = &fields.forward {
            let at = fields
                .fields
                .partition_point(|field| field.span.start < fwd.span.start);
            let line = self.forward(fwd);
            lines.insert(at, line);
        }
        lines
    }

    /// `forward source` with its filter, in a construction or in the block
    /// of an invocation.
    fn forward(&mut self, fwd: &Forward) -> String {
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
    fn field(&mut self, field: &Field, indent: usize, shorthand: bool) -> String {
        let key = match &field.key {
            Key::Name(id) => id.name.clone(),
            Key::Str(s) => self.src(s.span).to_owned(),
        };
        if field.shorthand() {
            if shorthand {
                return key;
            }
            self.expanded.insert(field.span.start, field.span.end);
        }
        let span = field.key.span();
        if let Expr::Fields(fields) = &field.value
            && fields.dotted
        {
            return paths(&key, fields)
                .into_iter()
                .map(|(path, span, value)| self.named(&path, span, value, indent))
                .collect::<Vec<_>>()
                .join("\n");
        }
        self.named(&key, span, &field.value, indent)
    }

    fn compact_fields(&self, head: Span, fields: &Fields) -> bool {
        fields.line
            && !fields.dotted
            && (1..=3).contains(&fields.fields.len())
            && !fields.fields.iter().any(|field| is_block(&field.value))
            && !self.has_comment(
                head.start,
                fields.span.end,
                fields.line,
                self.column(head.start),
            )
    }

    /// Nested fields may share the line of their key, never the line of
    /// the enclosing values block.
    fn named(&mut self, key: &str, span: Span, value: &Expr, indent: usize) -> String {
        if let Expr::Fields(fields) = value
            && self.compact_fields(span, fields)
        {
            let entries = self.field_lines(fields, indent + INDENT);
            let line = format!("{key}: {}", entries.join(", "));
            if self.fits(indent, &line, fields.span.end) {
                return line;
            }
        }
        self.after(&format!("{key}:"), value, indent)
    }

    fn after(&mut self, head: &str, value: &Expr, indent: usize) -> String {
        let separator = if matches!(value, Expr::Fields(_) | Expr::Elements { .. }) {
            ""
        } else {
            " "
        };
        format!("{head}{separator}{}", self.expr_at(value, indent))
    }

    // ---- Expressions ----------------------------------------------------

    /// A list and a call put one element on each line when the opening
    /// bracket is followed by a line break or the contents have comments.
    fn bracketed(
        &mut self,
        span: Span,
        open: char,
        close: char,
        parts: Vec<(Span, String)>,
    ) -> String {
        self.bracketed_parts(span, open, close, parts, true)
    }

    fn bracketed_parts(
        &mut self,
        span: Span,
        open: char,
        close: char,
        parts: Vec<(Span, String)>,
        commas: bool,
    ) -> String {
        let start = span.start + 1;
        let end = span.end - 1;
        let first = parts.first().map_or(end, |p| p.0.start);
        let mut next = self.comments.partition_point(|c| c.span.start < start);
        let has_comments = self.comments.get(next).is_some_and(|c| c.span.start < end);
        if !has_comments && !self.src(Span::new(start, first)).contains('\n') {
            let items: Vec<_> = parts.into_iter().map(|(_, text)| text).collect();
            return format!(
                "{open}{}{close}",
                items.join(if commas { ", " } else { " " })
            );
        }
        let mut out = open.to_string();
        let mut prev = start;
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
                if c.own_line {
                    if prev != start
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
                self.embedded.insert(c.span.start);
                prev = c.span.end;
            }
            out.push('\n');
            if item.start == end {
                break;
            }
            if prev != start && self.src(Span::new(prev, item.start)).matches('\n').count() >= 2 {
                out.push('\n');
            }
            out.push_str("    ");
            out.push_str(&text.replace('\n', "\n    "));
            if commas {
                out.push(',');
            }
            prev = item.end;
        }
        out.push(close);
        out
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
                let value = self.expr(&arg.value);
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

    fn expr(&mut self, expr: &Expr) -> String {
        self.expr_at(expr, 0)
    }

    /// The width of a block depends on its printed indentation. Using the
    /// source column would let a second format choose a different layout.
    fn expr_at(&mut self, expr: &Expr, indent: usize) -> String {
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
            Expr::Index { base, index, .. } => format!("{}[{}]", self.expr(base), self.expr(index)),
            Expr::Call(call) => self.call(call),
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
                    out.push_str("|> ");
                    let call = self.call(&stage.call);
                    if continued {
                        out.push_str(&call.replace('\n', "\n    "));
                    } else {
                        out.push_str(&call);
                    }
                    end = stage.call.span.end;
                }
                out
            }
            Expr::Field { base, name, .. } => format!("{}.{}", self.expr(base), name.name),
            Expr::Record(fields) => {
                let parts = fields
                    .fields
                    .iter()
                    .map(|field| (field.span, self.field(field, indent, true)))
                    .collect();
                self.bracketed(fields.span, '{', '}', parts)
            }
            Expr::Fields(fields) | Expr::Construct { fields, .. } => {
                let mut out = match expr {
                    Expr::Construct { ty, .. } => ty.to_string(),
                    _ => String::new(),
                };
                for line in self.field_lines(fields, indent + INDENT) {
                    out.push_str("\n    ");
                    out.push_str(&line.replace('\n', "\n    "));
                }
                out
            }
            Expr::Match(value) => self.match_value(value, indent),
            Expr::Collect(c) if c.comprehension => {
                let (Some(each), Some(ArgValue::Expr(item))) = (&c.each, c.item.as_deref()) else {
                    unreachable!("a comprehension has each and an expression")
                };
                let mut parts = vec![
                    (item.span(), self.expr(item)),
                    (
                        Span::new(each.key.start, each.items.span().end),
                        format!("for {} in {}", each.names[0].name, self.expr(&each.items)),
                    ),
                ];
                if let Some((keyword, test)) = &c.when {
                    parts.push((
                        Span::new(keyword.start, test.span().end),
                        format!("when {}", self.expr(test)),
                    ));
                }
                self.bracketed_parts(c.span, '[', ']', parts, false)
            }
            Expr::Collect(collect) => {
                // The formatter reads no tree with a syntax error, so each
                // and item are there.
                let (Some(each), Some(item)) = (&collect.each, collect.item.as_deref()) else {
                    unreachable!("a collect block without each or item is a syntax error")
                };
                let names = each
                    .names
                    .iter()
                    .map(|n| n.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut out = format!(
                    "collect\n    each: {names} in {}",
                    self.expr(&each.items).replace('\n', "\n    ")
                );
                if let Some((_, when)) = &collect.when {
                    out.push_str(&format!(
                        "\n    when: {}",
                        self.expr(when).replace('\n', "\n    ")
                    ));
                }
                if let Some((_, key)) = &collect.key {
                    out.push_str(&format!(
                        "\n    key: {}",
                        self.expr(key).replace('\n', "\n    ")
                    ));
                }
                match item {
                    ArgValue::Expr(item) => out.push_str(&format!(
                        "\n    {}",
                        self.after("item:", item, indent + INDENT)
                            .replace('\n', "\n    ")
                    )),
                    ArgValue::Fields(fields) => {
                        let lines = self.field_lines(fields, indent + 2 * INDENT);
                        let line = format!("item: {}", lines.join(", "));
                        let fits = self.compact_fields(collect.marker, fields)
                            && self.fits(indent + INDENT, &line, fields.span.end);
                        if fits {
                            out.push_str("\n    ");
                            out.push_str(&line);
                        } else {
                            out.push_str("\n    item:");
                            for line in lines {
                                out.push_str("\n        ");
                                out.push_str(&line.replace('\n', "\n        "));
                            }
                        }
                    }
                }
                out
            }
            Expr::Elements { items, .. } => {
                let mut out = String::new();
                for item in items {
                    out.push_str("\n    -");
                    if let Expr::Fields(fields) = item {
                        // A bare name after the dash is a scalar. Keep
                        // an initial shorthand entry on the next line.
                        if fields.fields.len() > 1 && fields.fields[0].shorthand() {
                            for line in self.field_lines(fields, indent + 2 * INDENT) {
                                out.push_str("\n        ");
                                out.push_str(&line.replace('\n', "\n        "));
                            }
                            continue;
                        }
                        let lines = self.field_lines(fields, indent + INDENT + 2);
                        for (i, line) in lines.into_iter().enumerate() {
                            out.push_str(if i == 0 { " " } else { "\n      " });
                            out.push_str(&line.replace('\n', "\n      "));
                        }
                    } else {
                        if !matches!(item, Expr::Elements { .. }) {
                            out.push(' ');
                        }
                        let line = self.expr_at(item, indent + INDENT);
                        out.push_str(&line.replace('\n', "\n    "));
                    }
                }
                out
            }
            Expr::List { items, span } => {
                let items = items.iter().map(|e| (e.span(), self.expr(e))).collect();
                self.bracketed(*span, '[', ']', items)
            }
            Expr::Paren { inner, .. } => format!("({})", self.expr(inner)),
            Expr::Not { operand, .. } => format!("not {}", self.expr(operand)),
            Expr::Negative { operand, .. } => format!("-{}", self.expr(operand)),
            Expr::Conditional {
                value,
                condition,
                fallback,
                ..
            } => format!(
                "{} if {} else {}",
                self.expr(value),
                self.expr(condition),
                self.expr(fallback)
            ),
            Expr::Test { operand, test, .. } => {
                let mut out = self.expr(operand);
                match test.as_ref() {
                    Predicate::Missing => out.push_str(" is missing"),
                    Predicate::Present => out.push_str(" is present"),
                    Predicate::Null => out.push_str(" is null"),
                    Predicate::HasValue => out.push_str(" has value"),
                    Predicate::Is(ty) => out.push_str(&format!(" is {ty}")),
                }
                out
            }
            Expr::Binary {
                op, left, right, ..
            } => format!("{} {} {}", self.expr(left), op.text(), self.expr(right)),
        }
    }
}
