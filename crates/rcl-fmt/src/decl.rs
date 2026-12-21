//! Print declarations in source order. Keep the boundaries between groups
//! of declarations and the comments on each part.

use rcl_diag::Span;
use rcl_syntax::ast::{
    ArgValue, Decl, Defaults, Ident, NamedValue, Section, SectionPart, Template, TemplatePart,
};

use super::{INDENT, Printer};

fn names(ids: &[Ident], separator: &str) -> String {
    ids.iter()
        .map(|id| id.name.as_str())
        .collect::<Vec<_>>()
        .join(separator)
}

impl Printer<'_> {
    pub(super) fn declarations(&mut self, declarations: &[Decl]) {
        let mut previous = None;
        for decl in declarations {
            let kind = std::mem::discriminant(decl);
            if previous.is_some_and(|p| p != kind) && !self.out.ends_with("\n\n") {
                self.out.push('\n');
            }
            previous = Some(kind);
            match decl {
                Decl::Import(import) => {
                    let mut line = format!("import {}", self.src(import.path.span));
                    if !import.default_alias {
                        line.push_str(" as ");
                        line.push_str(&import.alias.name);
                    }
                    self.unit(0, import.span.start, import.span.end, &line);
                }
                Decl::Params(params) => {
                    let header = params.first().and_then(|p| p.group);
                    if let Some(span) = header {
                        self.unit(0, span.start, span.end, "params:");
                    }
                    for param in params {
                        self.param(param, 0);
                    }
                    if let Some(span) = header {
                        self.block_end(self.column(span.start), INDENT);
                    }
                }
                Decl::Resources(resources) => {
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
                Decl::Defaults(defaults) => self.defaults(defaults, 0),
                Decl::Template(template) => self.template(template),
                Decl::Test(test) => {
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

    fn defaults(&mut self, defaults: &Defaults, indent: usize) {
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
        let repeated = super::repeated_arguments(entries);
        let end = entries.last().map_or(header.end, |e| e.span().end);
        let column = self.column(header.start);
        if entries.len() <= 3
            && !entries.iter().any(super::block_property)
            && !self.has_comment(header.start, end, defaults.line, column)
            && let Some(parts) = entries
                .iter()
                .map(|e| self.line_part(e, indent + INDENT, &repeated))
                .collect::<Option<Vec<_>>>()
        {
            let line = format!("{head} {}", parts.join(", "));
            if Self::fits(indent, &line) {
                self.unit(indent, header.start, end, &line);
                return;
            }
        }
        self.unit(indent, header.start, header.end, &head);
        for entry in entries {
            self.part(entry, indent + INDENT, &repeated);
        }
        self.block_end(column, indent + INDENT);
    }

    fn named_value(&mut self, part: &NamedValue, indent: usize) {
        let key = &part.key;
        match &part.value {
            ArgValue::Fields(fields) => self.fields(&key.name, key.span, fields, indent),
            ArgValue::Expr(expr) => {
                let line = self.after(&format!("{}:", key.name), expr, indent);
                self.unit(indent, key.span.start, expr.span().end, &line);
            }
        }
    }

    fn template(&mut self, template: &Template) {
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
            let line = format!("{prefix} {}", self.expr(value));
            self.unit(2 * INDENT, key.start, value.span().end, &line);
        }
        self.named_value(&section.text, 2 * INDENT);
        self.block_end(self.column(start), 2 * INDENT);
    }
}
