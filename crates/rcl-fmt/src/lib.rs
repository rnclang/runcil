//! The formatter of Runcil source. It works on the tokens and the tree, and
//! prints the canonical text of language.md, section 39.4.
//!
//! Comments are never lost or moved. A comment line keeps its place, with
//! the indentation of its block. A comment at the end of a line stays at the
//! end of that line. A line whose expression spans lines and holds a comment
//! is printed as it stands, without the spaces at the ends of its lines, and
//! its block is not printed on one line.

use rcl_diag::{Diagnostic, Span};
use rcl_syntax::Comment;
use rcl_syntax::ast::{
    ArgValue, Binding, Expr, Field, Fields, File, Invoke, Item, Key, Output, Param, Property,
    Values,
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
    let mut printer = Printer {
        text: parsed.source.text(),
        source: &parsed.source,
        comments: &parsed.comments,
        next: 0,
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
    /// The first comment that is not printed yet.
    next: usize,
    /// The end of the source that was printed last.
    prev_end: Option<u32>,
    out: String,
}

impl Printer<'_> {
    fn src(&self, span: Span) -> &str {
        &self.text[span.start as usize..span.end as usize]
    }

    fn column(&self, offset: u32) -> u32 {
        self.source.position(offset).column
    }

    // ---- Lines and comments ---------------------------------------------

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
        let text = self.src(c.span).trim_end().to_owned();
        self.put(indent, &text);
        self.out.push('\n');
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
        if self
            .comments
            .get(self.next)
            .is_some_and(|c| c.span.start < end)
        {
            let text = self.src(Span::new(start, end)).replace("\r\n", "\n");
            let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
            self.put(indent, &lines.join("\n"));
            while self
                .comments
                .get(self.next)
                .is_some_and(|c| c.span.start < end)
            {
                self.next += 1;
            }
        } else {
            self.put(indent, line);
        }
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
            self.out.push(' ');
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

    /// Whether `line`, at `indent`, fits in [`MAX_WIDTH`].
    fn fits(indent: usize, line: &str) -> bool {
        indent + line.chars().count() <= MAX_WIDTH
    }

    // ---- Statements -----------------------------------------------------

    fn file(&mut self, file: &File) {
        for params in file.params.chunk_by(|a, b| a.group == b.group) {
            let group = params[0].group;
            if let Some(header) = group {
                self.unit(0, header.start, header.end, "params:");
            }
            for param in params {
                self.param(param);
            }
            if let Some(header) = group {
                self.block_end(self.column(header.start), INDENT);
            }
        }
        for item in &file.items {
            match item {
                Item::Values(values) => self.values(values, 0),
                Item::Invoke(invoke) => self.invoke(invoke, 0),
            }
        }
        if let Some(output) = &file.output {
            let line = self.output(output);
            self.unit(0, output.span.start, output.span.end, &line);
        }
        self.comments_before(self.text.len() as u32 + 1, 0);
    }

    fn param(&mut self, param: &Param) {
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
        let mut line = format!("{primary}{prefix}{}: {}", param.name.name, param.ty);
        if let Some(default) = &param.default {
            line.push_str(" = ");
            line.push_str(&self.expr(default));
        }
        self.unit(indent, param.span.start, param.span.end, &line);
    }

    fn values(&mut self, values: &Values, indent: usize) {
        let start = values.span.start;
        let head_end = start + "values".len() as u32;
        let head_col = self.column(start);
        let bindings: Vec<String> = values.bindings.iter().map(|b| self.binding(b)).collect();
        let line = format!("values: {}", bindings.join(", "));
        if (1..=3).contains(&bindings.len())
            && !self.has_comment(start, values.span.end, values.line, head_col)
            && Self::fits(indent, &line)
        {
            self.unit(indent, start, values.span.end, &line);
            return;
        }
        self.unit(indent, start, head_end, "values:");
        for (binding, line) in values.bindings.iter().zip(&bindings) {
            self.unit(indent + INDENT, binding.span.start, binding.span.end, line);
        }
        self.block_end(head_col, indent + INDENT);
    }

    fn binding(&self, binding: &Binding) -> String {
        format!("{}: {}", binding.name.name, self.expr(&binding.value))
    }

    fn output(&self, output: &Output) -> String {
        match &output.ty {
            Some(ty) => format!("output: {ty} = {}", self.expr(&output.value)),
            None => format!("output: {}", self.expr(&output.value)),
        }
    }

    fn invoke(&mut self, invoke: &Invoke, indent: usize) {
        let head_start = invoke.head[0].span.start;
        let head_end = match (&invoke.alias, &invoke.primary) {
            (Some(alias), _) => alias.span.end,
            (None, Some(primary)) => primary.span().end,
            (None, None) => invoke.head[invoke.head.len() - 1].span.end,
        };
        let head_col = self.column(head_start);
        // An invocation without properties has no block in the source.
        let line = invoke.line || invoke.props.is_empty();
        let in_block = self.has_comment(head_start, invoke.span.end, line, head_col);

        // A description that is a string literal becomes a caption, unless
        // the block would keep nothing but comments.
        let mut described = None;
        if invoke.caption.is_none() {
            described = invoke.props.iter().position(|p| {
                matches!(
                    p,
                    Property::Description {
                        value: Expr::Str(_),
                        ..
                    }
                )
            });
            if in_block && invoke.props.len() == 1 {
                described = None;
            }
        }
        let props: Vec<&Property> = (invoke.props.iter().enumerate())
            .filter(|(i, _)| Some(*i) != described)
            .map(|(_, p)| p)
            .collect();

        let names: Vec<&str> = invoke.head.iter().map(|id| id.name.as_str()).collect();
        let mut head = names.join(".");
        if let Some(primary) = &invoke.primary {
            head.push(' ');
            head.push_str(&self.expr(primary));
        }
        if let Some(alias) = &invoke.alias {
            head.push_str(" as ");
            head.push_str(&alias.name);
        }

        if let Some(caption) = &invoke.caption {
            let text = self.src(caption.span).to_owned();
            self.unit(indent, caption.span.start, caption.span.end, &text);
        }
        if let Some(i) = described {
            let Property::Description { value, .. } = &invoke.props[i] else {
                unreachable!("the description was found above")
            };
            self.comments_before(head_start, indent);
            self.blank_before(head_start);
            let text = self.src(value.span()).to_owned();
            self.put(indent, &text);
            self.out.push('\n');
            // The step follows its caption without an empty line.
            self.prev_end = Some(head_start);
        }

        if props.is_empty() {
            self.unit(indent, head_start, invoke.span.end, &head);
            return;
        }
        let on_line: Option<Vec<String>> = props.iter().map(|p| self.line_part(p)).collect();
        if let Some(parts) = on_line
            && props.len() <= 3
            && !in_block
        {
            let line = format!("{head}: {}", parts.join(", "));
            if Self::fits(indent, &line) {
                self.unit(indent, head_start, invoke.span.end, &line);
                return;
            }
        }
        self.unit_with(indent, head_start, head_end, &head, ":");
        for (i, prop) in invoke.props.iter().enumerate() {
            if Some(i) == described {
                // The caption took its place: its comments stay, the line
                // goes without an empty line.
                let span = prop.span();
                self.comments_before(span.start, indent + INDENT);
                self.prev_end = Some(span.end);
            } else {
                self.part(prop, indent + INDENT);
            }
        }
        self.block_end(head_col, indent + INDENT);
    }

    /// A property on the line of a head, if it can stand there.
    fn line_part(&self, prop: &Property) -> Option<String> {
        match prop {
            Property::When { value, .. } => Some(format!("when: {}", self.expr(value))),
            Property::Description { value, .. } => {
                Some(format!("description: {}", self.expr(value)))
            }
            Property::Output(output) if output.ty.is_none() => Some(self.output(output)),
            Property::Output(_) => None,
            Property::Arg {
                name,
                value: ArgValue::Expr(value),
            } => Some(format!("{}: {}", name.name, self.expr(value))),
            Property::Arg {
                value: ArgValue::Fields(_),
                ..
            } => None,
        }
    }

    /// A property in the block of an invocation.
    fn part(&mut self, prop: &Property, indent: usize) {
        let span = prop.span();
        match prop {
            Property::Output(output) => {
                let line = self.output(output);
                self.unit(indent, span.start, span.end, &line);
            }
            Property::Arg {
                name,
                value: ArgValue::Fields(fields),
            } => self.fields(&name.name, name.span, fields, indent),
            _ => {
                let line = self.line_part(prop).unwrap_or_default();
                self.unit(indent, span.start, span.end, &line);
            }
        }
    }

    /// An argument whose value is a block of fields. Two or three entries
    /// stand on the line of the name if they fit (format.md, section 9.3),
    /// and so does one entry whose key is in quotes or in parentheses,
    /// because such a key has no dotted form.
    fn fields(&mut self, name: &str, name_span: Span, fields: &Fields, indent: usize) {
        let head_col = self.column(name_span.start);
        let lines: Vec<String> = fields.fields.iter().map(|f| self.field(f)).collect();
        let line = format!("{name}: {}", lines.join(", "));
        let end = fields.span.end.max(name_span.end);
        let fit = match fields.fields.as_slice() {
            [one] => !matches!(one.key, Key::Name(_)),
            all => (2..=3).contains(&all.len()),
        };
        if fit
            && !self.has_comment(name_span.start, end, fields.line, head_col)
            && Self::fits(indent, &line)
        {
            self.unit(indent, name_span.start, end, &line);
            return;
        }
        self.unit(indent, name_span.start, name_span.end, &format!("{name}:"));
        for (field, line) in fields.fields.iter().zip(&lines) {
            self.unit(indent + INDENT, field.span.start, field.span.end, line);
        }
        self.block_end(head_col, indent + INDENT);
    }

    /// A field. The formatter never changes a key: it prints it as the
    /// source has it.
    fn field(&self, field: &Field) -> String {
        let key = match &field.key {
            Key::Name(id) => id.name.clone(),
            Key::Str(s) => self.src(s.span).to_owned(),
            Key::Expr(e) => self.src(e.span()).to_owned(),
        };
        format!("{key}: {}", self.expr(&field.value))
    }

    // ---- Expressions ----------------------------------------------------

    fn expr(&self, expr: &Expr) -> String {
        match expr {
            Expr::Int(span)
            | Expr::Float(span)
            | Expr::Duration(span)
            | Expr::Null(span)
            | Expr::Bool(_, span) => self.src(*span).to_owned(),
            Expr::Str(s) => self.src(s.span).to_owned(),
            Expr::Name(id) => id.name.clone(),
            Expr::Field { base, name } => format!("{}.{}", self.expr(base), name.name),
            Expr::List { items, .. } => {
                let items: Vec<String> = items.iter().map(|e| self.expr(e)).collect();
                format!("[{}]", items.join(", "))
            }
            Expr::Paren { inner, .. } => format!("({})", self.expr(inner)),
            Expr::Not { operand, .. } => format!("not {}", self.expr(operand)),
            Expr::Binary {
                op, left, right, ..
            } => format!("{} {} {}", self.expr(left), op.text(), self.expr(right)),
        }
    }
}
