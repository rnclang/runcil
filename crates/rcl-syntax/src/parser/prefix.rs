//! Directives and prefix properties: the lines that start with `@` before
//! their owner (language.md, sections 3.6 and 39.12, and chapter 40).

use super::dotted::nest;
use super::{Kind, PROPERTY_WORDS, Parser, Place, R, Stop, Token};
use crate::ast::{
    Directive, DirectiveKind, Expr, Hook, Prefix, Property, Selector, Symbol, Symbols,
};
use rcl_diag::{Code, Span};

/// What a construct takes before it (language.md, sections 39.12 and 40.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Owner {
    /// An import, a parameter and a binding of `values`: `@build` and
    /// `@nolint`, no prefix property.
    Directives,
    /// A declaration other than a parameter: `@build`.
    Build,
    /// A `match` step: `@build` and `@tags`.
    Match,
    /// A group: every directive and the prefix properties of a group.
    Group,
    /// An invocation: every directive and every prefix property.
    Invoke,
    /// The output of a file or of a case: `@nolint`.
    Output,
    /// Any other construct takes nothing.
    Nothing,
}

/// The directives and prefix properties before an owner.
#[derive(Debug, Default)]
pub(super) struct Chain {
    pub(super) directives: Vec<crate::ast::Directive>,
    pub(super) prefixes: Vec<Prefix>,
}

/// Whether a group takes `property` before it: the properties of a group
/// that are not sections (language.md, section 39.12).
fn group_prefix(property: &Property) -> bool {
    match property {
        Property::When { .. }
        | Property::Title { .. }
        | Property::Each(_)
        | Property::Limit { .. }
        | Property::Output(_)
        | Property::Hook { .. } => true,
        Property::Fields { name, fields } => {
            name.name == "policy" || (name.name == "outputs" && !fields.dotted)
        }
        Property::Notify { .. }
        | Property::Sensitive { .. }
        | Property::Forward(_)
        | Property::Arg { .. } => false,
    }
}

impl Parser<'_> {
    /// Reads the directives and prefix properties at hand, each on lines of
    /// its own. `steps` says if a step can stand here: only a step takes
    /// `@tags` and prefix properties.
    pub(super) fn prefixes(&mut self, steps: bool) -> R<Chain> {
        let mut chain = Chain::default();
        while self.peek().kind == Kind::At {
            let at = self.peek().span;
            if self.nth(1).kind == Kind::LBracket {
                if !steps {
                    return Err(self.unexpected(self.nth(1), "the name of a directive"));
                }
                chain.prefixes.push(self.prefix()?);
            } else if !chain.prefixes.is_empty() {
                // Directives come before the prefix properties (section 3.6).
                return Err(self.unexpected(self.nth(1), "a prefix property or its owner"));
            } else if !steps && self.is_word(self.nth(1), "tags") {
                // No step stands here (section 40.2).
                return Err(self.unexpected(self.nth(1), "\"build\" or \"nolint\""));
            } else {
                chain.directives.push(self.directive(false)?);
            }
            self.attached(at);
        }
        self.unique_entries(&chain.directives);
        self.unique_tags(&chain.directives);
        Ok(chain)
    }

    /// Reads the directives before the dash of a list element. An element
    /// takes `@nolint` and nothing else (language.md, section 40.2).
    pub(super) fn element_directives(&mut self) -> R<Vec<Directive>> {
        let mut directives = Vec::new();
        while self.peek().kind == Kind::At {
            let at = self.peek().span;
            if !self.is_word(self.nth(1), "nolint") {
                return Err(self.unexpected(self.nth(1), "\"nolint\" before a list element"));
            }
            directives.push(self.directive(false)?);
            self.attached(at);
        }
        self.unique_entries(&directives);
        Ok(directives)
    }

    /// Reports an empty line or a comment line after the prefix at `at`:
    /// the next prefix or the owner starts on the line after its last line
    /// (`RCL1202`, language.md, section 3.6).
    fn attached(&mut self, at: Span) {
        let next = self.peek();
        if matches!(next.kind, Kind::Eof | Kind::Dedent | Kind::Error) {
            return;
        }
        let last = self.source.position(self.last_end.saturating_sub(1)).line;
        if self.position_of(next).line > last + 1 {
            let position = self.source.position(at.start);
            self.report(
                Code::MissingPart,
                position,
                "the owner of the prefix does not follow on the next line: \
                 remove the empty line or the comment line",
            );
        }
    }

    /// Checks that the construct at `token` takes `chain` before it.
    /// `RCL1101` at the construct if it does not (section 3.6).
    pub(super) fn owner(&mut self, chain: Option<Chain>, token: &Token, owner: Owner) -> R<Chain> {
        let Some(chain) = chain else {
            return Ok(Chain::default());
        };
        let directives = chain.directives.iter().all(|d| match owner {
            Owner::Group | Owner::Invoke => true,
            Owner::Directives => d.kind != DirectiveKind::Tags,
            Owner::Match => d.kind != DirectiveKind::NoLint,
            Owner::Build => d.kind == DirectiveKind::Build,
            Owner::Output => d.kind == DirectiveKind::NoLint,
            Owner::Nothing => false,
        });
        let prefixes = chain.prefixes.iter().all(|p| match owner {
            Owner::Invoke => true,
            Owner::Group => group_prefix(&p.property),
            _ => false,
        });
        if directives && prefixes {
            Ok(chain)
        } else {
            Err(self.unexpected(token, "a construct that takes the prefixes before it"))
        }
    }

    /// `"@" name Args? (":" payload)? NL`. `unit` admits `@unit.build` and
    /// `@unit.tags`, which stand only at the start of a file (section 40.1).
    pub(super) fn directive(&mut self, unit: bool) -> R<Directive> {
        let at = self.bump().span;
        let token = self.peek();
        let mut name = vec![self.ident(token)];
        let kind = match self.text(token.span) {
            "build" => DirectiveKind::Build,
            "nolint" => DirectiveKind::NoLint,
            "tags" => DirectiveKind::Tags,
            "unit" if unit => {
                self.bump();
                self.expect(Kind::Dot, "\".\" after unit")?;
                let next = self.peek();
                name.push(self.ident(next));
                match self.text(next.span) {
                    "build" => DirectiveKind::UnitBuild,
                    "tags" => DirectiveKind::UnitTags,
                    _ => {
                        return Err(self.unexpected(next, "the name of a directive of the file"));
                    }
                }
            }
            _ => return Err(self.unexpected(token, "the name of a directive")),
        };
        self.bump();
        let tags = matches!(kind, DirectiveKind::Tags | DirectiveKind::UnitTags);
        let args = if kind == DirectiveKind::NoLint || tags {
            Some(self.symbols(true)?)
        } else if self.peek().kind == Kind::LParen {
            Some(self.symbols(false)?)
        } else {
            None
        };
        let selector = if kind == DirectiveKind::NoLint && self.peek().kind == Kind::LBracket {
            Some(self.selector()?)
        } else {
            None
        };
        if let Some(args) = args.as_ref().filter(|_| tags) {
            self.unique_symbols(args);
            let span = at.to(args.span);
            self.expect(Kind::Newline, "the end of the line after the tags")?;
            return Ok(Directive {
                at,
                kind,
                name,
                args: Some(args.clone()),
                selector,
                payload: None,
                span,
            });
        }
        self.expect(Kind::Colon, "\":\" before the payload of the directive")?;
        let payload = if kind == DirectiveKind::NoLint {
            self.reason()?
        } else if args.is_some() {
            self.build_values()?
        } else {
            self.build_condition()?
        };
        let span = at.to(payload.span());
        self.expect(Kind::Newline, "the end of the line after the directive")?;
        Ok(Directive {
            at,
            kind,
            name,
            args,
            selector,
            payload: Some(payload),
            span,
        })
    }

    /// A tag twice in one list: `RCL1201` at the second symbol (section
    /// 40.8).
    fn unique_symbols(&mut self, symbols: &Symbols) {
        for (index, symbol) in symbols.symbols.iter().enumerate() {
            if symbols.symbols[..index]
                .iter()
                .any(|s| s.name == symbol.name)
            {
                self.issue(
                    Code::Repeated,
                    symbol.span,
                    format!("the tag {} is already in the list", symbol.name),
                );
            }
        }
    }

    /// A second list of tags of one owner or of the file: `RCL1201` at its
    /// `@` (section 40.8).
    pub(super) fn unique_tags(&mut self, directives: &[Directive]) {
        let mut lists = directives
            .iter()
            .filter(|d| matches!(d.kind, DirectiveKind::Tags | DirectiveKind::UnitTags));
        lists.next();
        for directive in lists {
            self.issue(
                Code::Repeated,
                directive.at,
                "the tags are already given: write them in one list",
            );
        }
    }

    /// `"[" ID ("." ID)* "]"`: the path of a property, written as it is.
    fn selector(&mut self) -> R<Selector> {
        let open = self.bump().span;
        let mut parts = vec![self.expect_ident("the name of a property")?];
        while self.peek().kind == Kind::Dot {
            self.bump();
            parts.push(self.expect_ident("the name of a property")?);
        }
        let close = self.expect(Kind::RBracket, "\".\" or \"]\"")?.span;
        Ok(Selector {
            parts,
            span: open.to(close),
        })
    }

    /// The reason of `@nolint`: a string literal without an insertion
    /// (`RCL1204`) that holds more than white space (`RCL1202`, language.md,
    /// section 40.6).
    fn reason(&mut self) -> R<Expr> {
        let token = self.peek();
        let reason = self.static_string("the reason of the directive")?;
        if !reason.has_insertion()
            && reason
                .literal()
                .unwrap_or_default()
                .chars()
                .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
        {
            self.issue(
                Code::MissingPart,
                token.span,
                "the reason of the directive is empty: say why the rules do not apply",
            );
        }
        Ok(Expr::Str(Box::new(reason)))
    }

    /// Two entries of one owner with the same rule and the same selector,
    /// also in two directives: `RCL1201` at the second symbol.
    fn unique_entries(&mut self, directives: &[Directive]) {
        let mut seen: Vec<(String, Option<String>)> = Vec::new();
        for directive in directives {
            if directive.kind != DirectiveKind::NoLint {
                continue;
            }
            let selector = directive.selector.as_ref().map(Selector::path);
            for symbol in directive.args.iter().flat_map(|a| &a.symbols) {
                let entry = (symbol.name.clone(), selector.clone());
                if seen.contains(&entry) {
                    self.issue(
                        Code::Repeated,
                        symbol.span,
                        format!("{} is already an entry of this owner", symbol.name),
                    );
                } else {
                    seen.push(entry);
                }
            }
        }
    }

    /// `"(" Symbols ")"` for the rules of `@nolint` and for tags, or
    /// `"(" ID ","? ")"` for the selector of `@build` when not `many`.
    fn symbols(&mut self, many: bool) -> R<Symbols> {
        let open = self.expect(Kind::LParen, "\"(\" before the arguments")?;
        let mut symbols = Vec::new();
        loop {
            if many {
                symbols.push(self.symbol()?);
            } else {
                let id = self.expect_ident("the name of a selector")?;
                symbols.push(Symbol {
                    name: id.name,
                    span: id.span,
                });
            }
            if self.peek().kind != Kind::Comma {
                break;
            }
            self.bump();
            if self.peek().kind == Kind::RParen || !many {
                break;
            }
        }
        let wanted = if many { "\",\" or \")\"" } else { "\")\"" };
        let close = self.expect(Kind::RParen, wanted)?;
        Ok(Symbols {
            symbols,
            span: open.span.to(close.span),
        })
    }

    /// `Symbol = ID ("-" ID)*`. No space and no line break stands before or
    /// after a hyphen (section 33.14, rule 15).
    fn symbol(&mut self) -> R<Symbol> {
        let first = self.expect_ident("a symbol")?;
        let mut name = first.name;
        let mut span = first.span;
        while matches!(self.peek().kind, Kind::Minus | Kind::Dash) {
            let hyphen = self.bump();
            if hyphen.span.start != span.end {
                return Err(self.apart(hyphen));
            }
            let part = self.peek();
            if part.kind != Kind::Ident {
                return Err(self.unexpected(part, "a name after the hyphen"));
            }
            if part.span.start != hyphen.span.end {
                return Err(self.apart(part));
            }
            self.bump();
            name.push('-');
            name.push_str(self.text(part.span));
            span = span.to(part.span);
        }
        Ok(Symbol { name, span })
    }

    /// Reports a space inside a symbol, before `token`.
    fn apart(&mut self, token: &Token) -> Stop {
        let position = self.position_of(token);
        self.report(
            Code::UnexpectedToken,
            position,
            "the parts of a symbol touch: remove the space around the hyphen",
        );
        Stop
    }

    /// `"@" "[" key "]" ":" value`. The key decides the form of the value,
    /// as the key of a property in a block does (section 39.12).
    fn prefix(&mut self) -> R<Prefix> {
        let at = self.bump().span;
        let open = self.bump().span;
        let token = self.peek();
        if token.kind != Kind::Ident {
            return Err(self.unexpected(token, "the key of a property"));
        }
        let word = self.text(token.span);
        let depth = self.depth;
        let result = match word {
            "on" if self.is_word(self.nth(1), "failure") => {
                self.bump();
                self.bump();
                self.prefix_hook(open, token, Hook::OnFailure)
            }
            "always" => {
                self.bump();
                self.prefix_hook(open, token, Hook::Always)
            }
            "when" | "title" | "each" | "concurrency" | "maxFailures" | "notify" | "sensitive" => {
                self.bump();
                self.prefix_line(open, token)
            }
            "output" => {
                self.bump();
                self.close_key(open).and_then(|key| {
                    self.expect(Kind::Colon, "\":\" after the key")?;
                    let output = self.output_after(token.span, true)?;
                    if !output.value.ends_line() {
                        self.expect(Kind::Newline, "the end of the line")?;
                    }
                    Ok((key, Property::Output(output)))
                })
            }
            word if PROPERTY_WORDS.contains(&word)
                && !matches!(word, "policy" | "outputs" | "args" | "using") =>
            {
                Err(self.unexpected(token, "the key of a property"))
            }
            // An ArgKey, also `as`: the check refuses that argument as it
            // does in a block (rnclang/rnclang#245).
            _ => {
                self.bump();
                self.prefix_value(open, token)
            }
        };
        self.depth = depth;
        let (key, property) = result?;
        Ok(Prefix { at, key, property })
    }

    /// `"]"` after the key that opened at `open`. The span of the brackets.
    fn close_key(&mut self, open: Span) -> R<Span> {
        let close = self.expect(Kind::RBracket, "\"]\" after the key")?;
        Ok(open.to(close.span))
    }

    /// `on failure` or `always`, with its steps below the line.
    fn prefix_hook(&mut self, open: Span, key: &Token, kind: Hook) -> R<(Span, Property)> {
        let brackets = self.close_key(open)?;
        let body = self.suite(key.span)?;
        Ok((brackets, Property::Hook { kind, body }))
    }

    /// A structural property whose value is an expression on the line, the
    /// names of `each`, or the handlers of `notify`.
    fn prefix_line(&mut self, open: Span, key: &Token) -> R<(Span, Property)> {
        let brackets = self.close_key(open)?;
        self.expect(Kind::Colon, "\":\" after the key")?;
        let property = match self.text(key.span) {
            "when" => Property::When {
                key: key.span,
                value: self.expr()?,
            },
            "title" => Property::Title {
                key: key.span,
                value: self.expr()?,
            },
            _ => self.control_value(key)?,
        };
        self.expect(Kind::Newline, "the end of the line")?;
        Ok((brackets, property))
    }

    /// `policy`, `outputs`, `args`, `using` or an argument, each with an optional
    /// dotted key, and the value that the key takes in a block.
    fn prefix_value(&mut self, open: Span, key: &Token) -> R<(Span, Property)> {
        let path = self.dotted_path()?;
        let brackets = self.close_key(open)?;
        self.expect(Kind::Colon, "\":\" after the key")?;
        let name = self.ident(key);
        let fields = matches!(name.name.as_str(), "policy" | "outputs" | "args" | "using");
        if fields
            && path.is_empty()
            && let Some((at, wanted)) = self.not_fields(0)
        {
            return Err(self.unexpected(at, wanted));
        }
        let place = if fields && path.is_empty() {
            Place::Fields
        } else {
            Place::Block
        };
        let value = nest(path, self.value_expr(place)?);
        if fields {
            if !value.ends_line() {
                self.expect(Kind::Newline, "the end of the line")?;
            }
            let Expr::Fields(fields) = value else {
                unreachable!("a block of fields or a dotted key gives fields");
            };
            let fields = *fields;
            return Ok((brackets, Property::Fields { name, fields }));
        }
        let value = self.finish_argument(value)?;
        Ok((brackets, Property::Arg { name, value }))
    }
}
