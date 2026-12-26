//! Annotations and prefix properties before their owner (format.md,
//! sections 9.12 and 10).

use rcl_diag::Span;
use rcl_syntax::ast::{Annotation, ArgValue, EmbeddedFile, Prefix, Property};

use super::{INDENT, Printer, Slot, paths};

/// `@[key]: value` for the text `key: value`.
fn bracket(line: &str) -> String {
    let (key, rest) = line.split_once(':').unwrap_or((line, ""));
    format!("@[{key}]:{rest}")
}

impl Printer<'_> {
    /// Prints the annotations and the prefix properties of an owner, each at
    /// the indentation of the owner. Whether a prefix property has a block
    /// below its line, which makes its step a block.
    pub(super) fn attached(
        &mut self,
        annotations: &[Annotation],
        prefixes: &[Prefix],
        indent: usize,
    ) -> bool {
        for annotation in annotations {
            self.annotation(annotation, indent);
        }
        let mut block = false;
        for prefix in prefixes {
            let end = prefix.span().end;
            let last = self.tokens.partition_point(|t| t.span.start < end);
            let last = self.tokens[..last]
                .iter()
                .rev()
                .find(|t| !self.src(t.span).trim().is_empty())
                .map(|t| t.span.end);
            let outer = std::mem::replace(&mut self.prefix_end, last);
            block |= self.prefix(prefix, indent);
            self.prefix_end = outer;
        }
        block
    }

    /// `@name(args): payload`, or `@name(args)`. The arguments keep the one-line or the
    /// multi-line form of the source (format.md, section 10).
    fn annotation(&mut self, annotation: &Annotation, indent: usize) {
        let span = annotation.span;
        let line = self.settle(indent, span.end, &|p| p.annotation_text(annotation));
        self.unit(indent, span.start, span.end, &line);
    }

    fn annotation_text(&mut self, annotation: &Annotation) -> String {
        let mut line = String::from("@");
        let name: Vec<&str> = annotation.name.iter().map(|id| id.name.as_str()).collect();
        line.push_str(&name.join("."));
        if let Some(args) = &annotation.args {
            let parts = args
                .symbols
                .iter()
                .map(|symbol| (symbol.span, symbol.name.clone()))
                .collect();
            line.push_str(&self.bracketed(args.span, '(', ')', parts));
        }
        if let Some(selector) = &annotation.selector {
            line.push('[');
            line.push_str(&selector.path());
            line.push(']');
        }
        if let Some(payload) = &annotation.payload {
            line.push_str(": ");
            line.push_str(&self.expr(payload));
        }
        line
    }

    /// `@embed("./x")`, with its argument in the one-line or the multi-line
    /// form of the source, as that of an owner annotation.
    pub(super) fn value_annotation(&mut self, file: &EmbeddedFile) -> String {
        let name = if file.bytes { "@embed.bytes" } else { "@embed" };
        let path = (file.path.span, self.src(file.path.span).to_owned());
        format!("{name}{}", self.bracketed(file.args, '(', ')', vec![path]))
    }

    /// `@[key]: value`, with the value in the form that the property takes
    /// in a block (format.md, section 9.12).
    fn prefix(&mut self, prefix: &Prefix, indent: usize) -> bool {
        let start = prefix.at.start;
        let head = Span::new(start, prefix.key.end);
        match &prefix.property {
            Property::Hook { kind, body } => {
                let line = format!("@[{}]:", kind.text());
                self.unit(indent, start, body.header.end, &line);
                self.statements(&body.items, None, indent + INDENT);
                self.block_end(self.column(start), indent + INDENT);
                true
            }
            Property::Fields {
                name,
                braces: true,
                fields,
            } => self.braces_entry(indent, &format!("@[{}]:", name.name), head, fields),
            Property::Fields { name, fields, .. }
            | Property::Arg {
                name,
                value: ArgValue::Fields(fields),
            } => {
                if !fields.dotted {
                    return self.fields(indent, &format!("@[{}]", name.name), head, fields);
                }
                let [(path, _, value)] = &paths(&name.name, fields)[..] else {
                    unreachable!("a prefix property has one key");
                };
                self.entry(indent, &format!("@[{path}]:"), head, value, Slot::Key)
            }
            Property::Arg {
                name,
                value: ArgValue::Expr(value),
            } => self.entry(
                indent,
                &format!("@[{}]:", name.name),
                head,
                value,
                Slot::Key,
            ),
            Property::Output(output) => {
                let (text, end) = Self::output_head(output);
                let head = Span::new(start, end.max(head.end));
                self.entry(indent, &bracket(&text), head, &output.value, Slot::Output)
            }
            property => {
                let end = property.span().end;
                let line = self.settle(indent, end, &|p| {
                    bracket(&p.line_part(property).unwrap_or_default())
                });
                self.unit(indent, start, end, &line);
                false
            }
        }
    }
}
