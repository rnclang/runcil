use super::{Invoke, Kind, Parser, Property, R, Token, merge_keys};
use crate::ast::{Expr, Handler, Hook, Suite};
use rcl_diag::Code;

impl Parser<'_> {
    /// Groups the dotted keys of an invocation and checks its structural
    /// properties. The prefix properties, the header guard and the
    /// properties of the line or the block form one sequence (language.md,
    /// section 39.12).
    pub(super) fn invoke_properties(&mut self, invoke: &mut Invoke) {
        let mut errors = Vec::new();
        let all = invoke.sequence(&mut errors);
        for (span, message) in errors {
            self.report(Code::Repeated, self.position(span.start, false), message);
        }
        let limits = all.iter().any(|prop| matches!(prop, Property::Each(_)));
        self.check_properties(all.iter(), false, limits);
        merge_keys(&mut invoke.props, &mut Vec::new());
    }

    /// Structural properties are unique. Dotted keys are grouped before
    /// checking, so two adjacent entries of one policy count only once.
    /// `titled` says if the owner has a title in its head, which counts
    /// as the first title, and `limits_allowed` if it may have
    /// `concurrency` and `maxFailures`.
    pub(super) fn check_properties<'p>(
        &mut self,
        props: impl Iterator<Item = &'p Property>,
        titled: bool,
        limits_allowed: bool,
    ) {
        let mut seen: Vec<&str> = if titled { vec!["title"] } else { Vec::new() };
        for prop in props {
            let (word, key) = match prop {
                Property::Hook { kind, body } => (kind.text(), body.header),
                Property::When { key, .. } => ("when", *key),
                Property::Title { key, .. } => ("title", *key),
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
                Property::Forward(forward) => ("forward", forward.span),
                Property::Arg { .. } => continue,
            };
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
        Ok(Handler {
            directives: Vec::new(),
            name,
            body,
        })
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
        self.expect(Kind::Colon, "\":\" after the property name")?;
        self.control_value(token)
    }

    /// The value of the property `token` after its colon: `each`,
    /// `notify`, `sensitive`, `concurrency` or `maxFailures`.
    pub(super) fn control_value(&mut self, token: &Token) -> R<Property> {
        let key = token.span;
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

    /// `policy`, `outputs` or `args`, whose value is a block of fields.
    /// The keys of `args` are the names of arguments, also the names of
    /// structural properties (language.md, section 12.9). On the line of
    /// the head these properties take only a dotted key (section 39.4).
    pub(super) fn field_property(&mut self, line: bool) -> R<Property> {
        let token = self.peek();
        let dotted = self
            .tokens
            .get(self.pos + 1)
            .is_some_and(|t| t.kind == Kind::Dot);
        if line && !dotted {
            return Err(self.unexpected(token, "a block of fields"));
        }
        let name = self.ident(token);
        self.bump();
        if !dotted
            && self.peek().kind == Kind::Colon
            && let Some((at, wanted)) = self.not_fields(1)
        {
            return Err(self.unexpected(at, wanted));
        }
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
