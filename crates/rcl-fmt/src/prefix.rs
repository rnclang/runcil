//! Directives and prefix properties before their owner (format.md,
//! sections 9.12 and 10).

use rcl_diag::Span;
use rcl_syntax::ast::{ArgValue, Directive, Expr, Prefix, Property};

use super::{INDENT, Printer, is_block, paths};

impl Printer<'_> {
    /// Prints the directives and the prefix properties of an owner, each at
    /// the indentation of the owner. Whether a prefix property has a block
    /// below its line, which makes its step a block.
    pub(super) fn attached(
        &mut self,
        directives: &[Directive],
        prefixes: &[Prefix],
        indent: usize,
    ) -> bool {
        for directive in directives {
            self.directive(directive, indent);
        }
        let mut block = false;
        for prefix in prefixes {
            block |= self.prefix(prefix, indent);
        }
        block
    }

    /// `@name(args): payload`. The arguments keep the one-line or the
    /// multi-line form of the source (format.md, section 10).
    fn directive(&mut self, directive: &Directive, indent: usize) {
        let mut line = String::from("@");
        let name: Vec<&str> = directive.name.iter().map(|id| id.name.as_str()).collect();
        line.push_str(&name.join("."));
        if let Some(args) = &directive.args {
            let parts = args
                .symbols
                .iter()
                .map(|symbol| (symbol.span, symbol.name.clone()))
                .collect();
            line.push_str(&self.bracketed(args.span, '(', ')', parts));
        }
        if let Some(selector) = &directive.selector {
            line.push('[');
            line.push_str(&selector.path());
            line.push(']');
        }
        line.push_str(": ");
        line.push_str(&self.expr_at(&directive.payload, indent));
        self.unit(indent, directive.span.start, directive.span.end, &line);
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
            Property::Fields { name, fields }
            | Property::Arg {
                name,
                value: ArgValue::Fields(fields),
            } => {
                // The comments and the empty line before the prefix are no
                // part of its block.
                self.comments_before(start, indent);
                let printed = self.out.len();
                if fields.dotted {
                    let [(path, _, value)] = &paths(&name.name, fields)[..] else {
                        unreachable!("a prefix property has one key");
                    };
                    let key = format!("@[{path}]");
                    if let Expr::Fields(fields) = value {
                        self.fields(&key, head, fields, indent);
                    } else {
                        let line = self.named(&key, head, value, indent);
                        self.unit(indent, start, value.span().end, &line);
                    }
                } else {
                    self.fields(&format!("@[{}]", name.name), head, fields, indent);
                }
                self.out[printed..].trim().contains('\n')
            }
            Property::Arg {
                name,
                value: ArgValue::Expr(value),
            } => {
                let line = self.after(&format!("@[{}]:", name.name), value, indent);
                self.unit(indent, start, value.span().end, &line);
                is_block(value)
            }
            property => {
                let line = match property {
                    Property::Output(output) => self.output(output, indent),
                    _ => self.line_part(property, indent).unwrap_or_default(),
                };
                let (key, rest) = line.split_once(':').unwrap_or((&line, ""));
                let line = format!("@[{key}]:{rest}");
                self.unit(indent, start, property.span().end, &line);
                matches!(property, Property::Output(output) if is_block(&output.value))
            }
        }
    }
}
