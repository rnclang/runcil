//! Print declarations in source order. Keep the boundaries between groups
//! of declarations and the comments on each part.

use rcl_diag::Span;
use rcl_syntax::ast::{
    ArgValue, Decl, Defaults, Embed, Ident, Member, NamedValue, ParamEntry, Record, Section,
    SectionPart, Session, Template, TemplatePart,
};

use super::{INDENT, Printer, Slot, is_block};

pub(super) fn names(ids: &[Ident], separator: &str) -> String {
    ids.iter()
        .map(|id| id.name.as_str())
        .collect::<Vec<_>>()
        .join(separator)
}

impl Printer<'_> {
    fn embed(&mut self, embed: &Embed, indent: usize) {
        let line = format!("embed {}", embed.ty);
        self.unit(indent, embed.span.start, embed.span.end, &line);
    }

    fn record(&mut self, record: &Record) {
        self.attached(&record.directives, &[], 0);
        let mut line = format!("type {}", record.name.name);
        if !record.formals.is_empty() {
            line.push('[');
            line.push_str(&names(&record.formals, ", "));
            line.push(']');
        }
        line.push(':');
        let header = record.header;
        self.unit(0, header.start, header.end, &line);
        for member in &record.members {
            match member {
                Member::Embed(embed) => self.embed(embed, INDENT),
                Member::Field(field) => {
                    let mark = if field.optional.is_some() { "?" } else { "" };
                    let mut line = format!("{}{mark}: {}", field.name.name, field.ty);
                    if let Some(value) = &field.default {
                        line = self.settle(INDENT, field.span.end, &|p| {
                            format!("{line} = {}", p.expr(value))
                        });
                    }
                    self.unit(INDENT, field.span.start, field.span.end, &line);
                }
            }
        }
        self.block_end(self.column(header.start), INDENT);
    }

    /// A sessions block at the top of a file or in a group.
    pub(super) fn sessions(&mut self, head: Span, entries: &[Session], indent: usize) {
        self.unit(indent, head.start, head.end, "sessions:");
        let inner = indent + INDENT;
        for s in entries {
            self.attached(&s.directives, &[], inner);
            let head = format!("{}: {}", s.name.name, s.ty);
            let span = s.header;
            let Some(fields) = &s.settings else {
                self.unit(inner, span.start, span.end, &head);
                continue;
            };
            // A colon stands before a block, and none before settings on
            // the line (format.md, section 9.5).
            if fields.line
                && fields.fields.len() <= 3
                && !fields.fields.iter().any(|field| is_block(&field.value))
            {
                let line = format!("{head} {}", self.line_fields(fields));
                let end = fields.span.end;
                if let Some(line) = self.one_line(inner, span.start, end, line) {
                    self.unit(inner, span.start, end, &line);
                    continue;
                }
            }
            self.unit(inner, span.start, span.end, &format!("{head}:"));
            self.entries(fields, inner + INDENT);
            self.block_end(self.column(span.start), inner + INDENT);
        }
        self.block_end(self.column(head.start), inner);
    }

    /// The declarations of a file, or of the block of an operation at
    /// `indent`.
    pub(super) fn declarations(&mut self, declarations: &[Decl], indent: usize) {
        let mut previous = None;
        for decl in declarations {
            // A required session and a sessions block are one kind of
            // declaration, so no blank line separates them. A secret is of
            // no kind of format.md, section 2: the empty lines around it
            // stay as they are.
            let kind = match decl {
                Decl::Secret(_) => None,
                Decl::Session(_) | Decl::Sessions(..) => Some(None),
                _ => Some(Some(std::mem::discriminant(decl))),
            };
            if let (Some(p), Some(k)) = (previous, kind)
                && p != k
                && self.can_separate()
                && !self.out.ends_with("\n\n")
            {
                self.out.push('\n');
            }
            previous = kind;
            match decl {
                Decl::Secret(secret) => {
                    self.attached(&secret.directives, &[], indent);
                    let line = format!("secret {}: {}", secret.name.name, secret.ty);
                    self.unit(indent, secret.span.start, secret.span.end, &line);
                }
                Decl::Import(import) => {
                    self.attached(&import.directives, &[], 0);
                    let mut line = format!("import {}", self.src(import.path.span));
                    if import.alias.span != import.path.span {
                        line.push_str(" as ");
                        line.push_str(&import.alias.name);
                    }
                    self.unit(0, import.span.start, import.span.end, &line);
                }
                Decl::Params(params) => {
                    self.attached(&params.directives, &[], indent);
                    let params = &params.entries;
                    let header = params.first().and_then(|entry| match entry {
                        ParamEntry::Named(p) => p.group,
                        ParamEntry::Embed(header, _) => Some(*header),
                    });
                    if let Some(span) = header {
                        self.unit(indent, span.start, span.end, "params:");
                    }
                    for entry in params {
                        match entry {
                            ParamEntry::Named(param) => self.param(param, indent),
                            ParamEntry::Embed(_, embed) => self.embed(embed, indent + INDENT),
                        }
                    }
                    if let Some(span) = header {
                        self.block_end(self.column(span.start), indent + INDENT);
                    }
                }
                Decl::Handler(handler) => {
                    self.attached(&handler.directives, &[], indent);
                    let head = format!("handler {}", handler.name.name);
                    self.suite(&head, &handler.body, indent);
                }
                Decl::Operation(operation) => {
                    self.attached(&operation.directives, &[], indent);
                    let header = operation.header;
                    let line = format!("operation {}:", operation.name.name);
                    self.unit(indent, header.start, header.end, &line);
                    let (body, inner) = (&operation.body, indent + INDENT);
                    self.declarations(&body.declarations, inner);
                    self.statements(&body.items, body.output.as_ref(), inner);
                    self.block_end(self.column(header.start), inner);
                }
                Decl::Session(s) => {
                    self.attached(&s.directives, &[], indent);
                    let head = format!("session {}: {}", s.name.name, s.ty);
                    self.unit(indent, s.header.start, s.header.end, &head);
                }
                Decl::Sessions(head, entries) => self.sessions(*head, entries, indent),
                Decl::Record(record) => self.record(record),
                Decl::Resources(resources) => {
                    self.attached(&resources.directives, &[], 0);
                    let head = resources.header;
                    self.unit(0, head.start, head.end, "resources:");
                    for asset in &resources.assets {
                        let line = format!(
                            "{}: {} {}",
                            asset.name.name,
                            asset.kind.name,
                            self.src(asset.path.span)
                        );
                        self.unit(INDENT, asset.name.span.start, asset.path.span.end, &line);
                    }
                    self.block_end(self.column(head.start), INDENT);
                }
                Decl::Defaults(defaults) => self.defaults(defaults, indent),
                Decl::Template(template) => self.template(template),
                Decl::Test(test) => {
                    self.attached(&test.directives, &[], 0);
                    let line = format!("test {}:", self.src(test.name.span));
                    self.unit(0, test.header.start, test.header.end, &line);
                    let end = test.target.last().expect("a template name").span.end;
                    let line = format!("template: {}", names(&test.target, "."));
                    self.unit(INDENT, test.key.start, end, &line);
                    if let Some(input) = &test.input {
                        self.named_value(input, INDENT);
                    }
                    self.named_value(&test.expect, INDENT);
                    self.block_end(self.column(test.header.start), INDENT);
                }
            }
        }
    }

    pub(super) fn defaults(&mut self, defaults: &Defaults, indent: usize) {
        self.attached(&defaults.directives, &[], indent);
        let mut head = String::from("defaults");
        if !defaults.operations.is_empty() {
            head.push_str(" for ");
            let operations = defaults
                .operations
                .iter()
                .map(|name| names(name, "."))
                .collect::<Vec<_>>();
            head.push_str(&operations.join(", "));
        }
        head.push(':');
        let header = defaults.header;
        let entries = &defaults.entries;
        let end = entries.last().map_or(header.end, |e| e.span().end);
        if defaults.line
            && let Some(parts) = self.line_parts(entries)
            && let Some(line) = self.one_line(indent, header.start, end, format!("{head} {parts}"))
        {
            self.unit(indent, header.start, end, &line);
            return;
        }
        self.unit(indent, header.start, header.end, &head);
        for entry in entries {
            self.part(entry, indent + INDENT);
        }
        self.block_end(self.column(header.start), indent + INDENT);
    }

    fn named_value(&mut self, part: &NamedValue, indent: usize) {
        let key = &part.key;
        match &part.value {
            ArgValue::Fields(fields) => self.fields(indent, &key.name, key.span, fields),
            ArgValue::Expr(value) => {
                let head = format!("{}:", key.name);
                self.entry(indent, &head, key.span, value, Slot::Key)
            }
        };
    }

    fn template(&mut self, template: &Template) {
        self.attached(&template.directives, &[], 0);
        let result = template
            .result
            .as_ref()
            .map(|ty| format!(" returns {ty}"))
            .unwrap_or_default();
        let line = format!("template {}{result}:", template.name.name);
        self.unit(0, template.header.start, template.header.end, &line);
        for part in &template.parts {
            match part {
                TemplatePart::Param(param) => self.param(param, INDENT),
                TemplatePart::Values(values) => self.values(values, INDENT),
                TemplatePart::Section(section) => self.section(section),
            }
        }
        self.named_value(&template.body, INDENT);
        self.block_end(self.column(template.header.start), INDENT);
    }

    fn section(&mut self, section: &Section) {
        let Span { start, end } = section.header;
        let line = format!("section {}:", section.name.name);
        self.unit(INDENT, start, end, &line);
        for part in &section.parts {
            let (key, value, prefix) = match part {
                SectionPart::Each(each) => (
                    each.key,
                    &each.items,
                    format!("each: {} in", names(&each.names, ", ")),
                ),
                SectionPart::When(key, value) => (*key, value, "when:".into()),
                SectionPart::Separator(key, value) => (*key, value, "separator:".into()),
            };
            let end = value.span().end;
            let line = self.settle(2 * INDENT, end, &|p| format!("{prefix} {}", p.expr(value)));
            self.unit(2 * INDENT, key.start, end, &line);
        }
        self.named_value(&section.text, 2 * INDENT);
        self.block_end(self.column(start), 2 * INDENT);
    }
}
