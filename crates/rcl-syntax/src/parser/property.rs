use super::{Invoke, Kind, Parser, Property, R};
use crate::ast::{Expr, Handler, Hook, Suite};
use rcl_diag::Code;

impl Parser<'_> {
    /// Structural properties are unique. Dotted keys are grouped before
    /// checking, so two adjacent entries of one policy count only once.
    pub(super) fn check_properties<'p>(
        &mut self,
        props: impl Iterator<Item = &'p Property>,
        invoke: Option<&Invoke>,
    ) {
        let limits_allowed = invoke.is_none_or(|inv| {
            inv.props
                .iter()
                .any(|prop| matches!(prop, Property::Each(_)))
        });
        let mut seen: Vec<&str> = Vec::new();
        for prop in props {
            let (word, key) = match prop {
                Property::Hook { kind, body } => (kind.text(), body.header),
                Property::When { key, .. } => ("when", *key),
                Property::Description { key, .. } => ("description", *key),
                Property::Each(each) => ("each", each.key),
                Property::Notify { key, .. } => ("notify", *key),
                Property::Sensitive { key, .. } => ("sensitive", *key),
                Property::Fields { name, .. } => (name.name.as_str(), name.span),
                Property::Limit { name, value } => {
                    if !limits_allowed {
                        self.issue(
                            Code::MissingPart,
                            value.span(),
                            format!("{} requires each", name.name),
                        );
                    }
                    (name.name.as_str(), name.span)
                }
                Property::Output(o) => ("output", o.key),
                Property::Arg { .. } => continue,
            };
            if word == "description" && invoke.is_some_and(|inv| inv.caption.is_some()) {
                self.issue(
                    Code::ConflictingParts,
                    key,
                    "the invocation has a caption and a description",
                );
            }
            if (word == "output" && seen.contains(&"outputs"))
                || (word == "outputs" && seen.contains(&"output"))
            {
                self.issue(
                    Code::ConflictingParts,
                    key,
                    "output and outputs cannot occur together",
                );
            }
            if seen.contains(&word) {
                self.issue(Code::Repeated, key, format!("{word} is given twice"));
            } else {
                seen.push(word);
            }
        }
    }

    pub(super) fn handler(&mut self) -> R<Handler> {
        let start = self.bump().span;
        let name = self.expect_ident("a handler name")?;
        self.declared(&name);
        let body = self.suite(start)?;
        Ok(Handler { name, body })
    }

    pub(super) fn hook(&mut self, kind: Hook) -> R<Property> {
        let start = self.bump().span;
        if kind == Hook::OnFailure {
            self.bump(); // failure
        }
        let body = self.suite(start)?;
        Ok(Property::Hook { kind, body })
    }

    pub(super) fn suite(&mut self, start: rcl_diag::Span) -> R<Suite> {
        let header = start.to(self.expect(Kind::Colon, "\":\" before the steps")?.span);
        self.expect(Kind::Newline, "a line break before the first step")?;
        self.enter()?;
        let items = if self.open_block(header.end).is_some() {
            let (_, items, output) = self.statements(false);
            if let Some(output) = output {
                self.issue(
                    Code::UnexpectedToken,
                    output.key,
                    "a suite cannot declare an output",
                );
            }
            items
        } else {
            Vec::new()
        };
        self.depth -= 1;
        Ok(Suite {
            header,
            items,
            span: rcl_diag::Span::new(start.start, self.last_end),
        })
    }

    /// The properties that share the same grammar on a head and in a block.
    pub(super) fn control(&mut self) -> R<Property> {
        let token = self.bump();
        let key = token.span;
        self.expect(Kind::Colon, "\":\" after the property name")?;
        Ok(match self.text(key) {
            "each" => Property::Each(self.each(key)?),
            "notify" => {
                let bracketed = self.peek().kind == Kind::LBracket;
                if bracketed {
                    self.bump();
                }
                let mut names = vec![self.expect_ident("a handler name")?];
                if bracketed {
                    while self.peek().kind == Kind::Comma {
                        self.bump();
                        if self.peek().kind == Kind::RBracket {
                            break;
                        }
                        names.push(self.expect_ident("a handler name")?);
                    }
                    self.expect(Kind::RBracket, "\"]\" after the handler names")?;
                }
                Property::Notify {
                    key,
                    names,
                    bracketed,
                    span: key.to(rcl_diag::Span::new(self.last_end, self.last_end)),
                }
            }
            "sensitive" => Property::Sensitive {
                key,
                value: self.expr()?,
            },
            _ => Property::Limit {
                name: self.ident(token),
                value: self.expr()?,
            },
        })
    }

    /// The contents of args are ordinary fields. Property names are legal
    /// there. Only policy and outputs admit a dotted key on the head.
    pub(super) fn field_property(&mut self, line: bool) -> R<Property> {
        let token = self.peek();
        let dotted = self
            .tokens
            .get(self.pos + 1)
            .is_some_and(|t| t.kind == Kind::Dot);
        if (line && !dotted) || (dotted && self.is_word(token, "args")) {
            return Err(self.unexpected(token, "a block of fields"));
        }
        let name = self.ident(token);
        self.bump();
        let value = self.key_value(true, !line, "\":\" after the name of a property")?;
        if !line && !value.ends_line() {
            self.expect(Kind::Newline, "the end of the line")?;
        }
        match value {
            Expr::Fields(fields) => Ok(Property::Fields {
                name,
                fields: *fields,
            }),
            expr => {
                self.issue(
                    Code::UnexpectedToken,
                    expr.span(),
                    "expected a block of fields",
                );
                Err(super::Stop)
            }
        }
    }
}
