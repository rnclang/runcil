//! Annotations and prefix properties: the lines that start with `@` before
//! their owner (language.md, sections 3.6 and 39.12, and chapter 40).

use super::dotted::nest;
use super::{Kind, PROPERTY_WORDS, Parser, Place, R, Stop, Token};
use crate::annotation::{Owner, Payload, Place as AnnotationPlace, Takes, definition, of};
use crate::ast::{
    Annotation, AnnotationKind, EmbeddedFile, Expr, Hook, Ident, Prefix, Property, Selector, Str,
    Symbol, Symbols,
};
use rcl_diag::{Code, Span};

/// An argument of an annotation. It is static in every place.
enum Argument {
    Symbol(Symbol),
    Text(Str, Span),
}

impl Argument {
    fn span(&self) -> Span {
        match self {
            Argument::Symbol(symbol) => symbol.span,
            Argument::Text(_, span) => *span,
        }
    }

    fn symbol(self) -> Option<Symbol> {
        match self {
            Argument::Symbol(symbol) => Some(symbol),
            Argument::Text(..) => None,
        }
    }
}

/// The annotations and prefix properties before an owner.
#[derive(Debug, Default)]
pub(super) struct Chain {
    pub(super) annotations: Vec<crate::ast::Annotation>,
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
        | Property::DeferHandlers { .. }
        | Property::Hook { .. } => true,
        Property::Fields { name, fields, .. } => {
            name.name == "policy" || (name.name == "outputs" && !fields.dotted)
        }
        Property::Notify { .. }
        | Property::Sensitive { .. }
        | Property::Forward(_)
        | Property::Arg { .. } => false,
    }
}

impl Parser<'_> {
    /// Reads the owner annotations and prefix properties at hand, each on
    /// lines of its own. `steps` says if a step can stand here: only a step
    /// takes prefix properties.
    pub(super) fn prefixes(&mut self, steps: bool) -> R<Chain> {
        let mut chain = Chain::default();
        while self.peek().kind == Kind::At {
            let at = self.peek().span;
            if self.nth(1).kind == Kind::LBracket {
                if !steps {
                    return Err(self.unexpected(self.nth(1), "the name of an annotation"));
                }
                chain.prefixes.push(self.prefix()?);
            } else if !chain.prefixes.is_empty() {
                // Annotations come before the prefix properties (section 3.6).
                return Err(self.unexpected(self.nth(1), "a prefix property or its owner"));
            } else {
                chain.annotations.extend(self.annotation(false)?);
            }
            self.attached(at);
        }
        self.unique_entries(&chain.annotations);
        self.unique_tags(&chain.annotations);
        Ok(chain)
    }

    /// Reads the annotations before `owner`, which takes no prefix property.
    pub(super) fn annotations(&mut self, owner: Owner) -> R<Vec<Annotation>> {
        let chain = self.prefixes(false)?;
        Ok(self.fitting(chain.annotations, owner))
    }

    /// The annotations that can stand before `owner`. Another one is
    /// `RCL1206` at its name (section 40.2).
    fn fitting(&mut self, annotations: Vec<Annotation>, owner: Owner) -> Vec<Annotation> {
        let mut kept = Vec::new();
        for annotation in annotations {
            let definition = of(annotation.kind);
            if matches!(definition.place, AnnotationPlace::Owner(owners) if owners.contains(&owner))
            {
                kept.push(annotation);
            } else {
                self.issue(
                    Code::WrongAnnotation,
                    annotation.name[0].span,
                    format!("@{} cannot stand before {}", definition.name, owner.name()),
                );
            }
        }
        kept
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

    /// Checks that `owner`, the construct at `token`, takes `chain` before
    /// it. A prefix property before another owner is `RCL1101` at the
    /// construct (section 3.6).
    pub(super) fn owner(&mut self, chain: Option<Chain>, token: &Token, owner: Owner) -> R<Chain> {
        let Some(chain) = chain else {
            return Ok(Chain::default());
        };
        let prefixes = chain.prefixes.iter().all(|p| match owner {
            Owner::Invocation => true,
            Owner::Group => group_prefix(&p.property),
            _ => false,
        });
        if !prefixes || owner == Owner::Nothing {
            return Err(self.unexpected(token, "a construct that takes the prefixes before it"));
        }
        Ok(Chain {
            annotations: self.fitting(chain.annotations, owner),
            prefixes: chain.prefixes,
        })
    }

    /// Reports `RCL1206` at `span`.
    fn wrong(&mut self, span: Span, message: impl Into<String>) {
        self.issue(Code::WrongAnnotation, span, message);
    }

    /// `"@" AnnotationName`: the words of the name, and the name in a text.
    /// The first word of an owner annotation and of a value annotation is
    /// not `unit`.
    fn annotation_name(&mut self, unit: bool) -> R<(Vec<Ident>, String)> {
        let first = self.peek();
        if first.kind != Kind::Ident || !unit && self.is_word(first, "unit") {
            return Err(self.unexpected(first, "the name of an annotation"));
        }
        self.bump();
        let mut name = vec![self.ident(first)];
        while self.peek().kind == Kind::Dot {
            self.bump();
            name.push(self.expect_ident("a name after the dot")?);
        }
        if unit && name.len() == 1 {
            return Err(self.unexpected(self.peek(), "\".\" after unit"));
        }
        let words: Vec<&str> = name.iter().map(|id| id.name.as_str()).collect();
        let text = words.join(".");
        Ok((name, text))
    }

    /// `"(" AnnotationArgList ")"`, also without arguments if `empty`.
    fn annotation_args(&mut self, empty: bool) -> R<(Vec<Argument>, Span)> {
        let open = self.expect(Kind::LParen, "\"(\" before the arguments")?;
        let mut list = Vec::new();
        while !(self.peek().kind == Kind::RParen && (empty || !list.is_empty())) {
            list.push(match self.peek().kind {
                Kind::Str(_) | Kind::Raw(_) => {
                    let span = self.peek().span;
                    Argument::Text(self.static_string("the argument of an annotation")?, span)
                }
                Kind::Ident => Argument::Symbol(self.symbol()?),
                _ => {
                    let wanted = "a symbol or a string literal";
                    return Err(self.unexpected(self.peek(), wanted));
                }
            });
            if self.peek().kind != Kind::Comma {
                break;
            }
            self.bump();
        }
        let close = self.expect(Kind::RParen, "\",\" or \")\"")?;
        Ok((list, open.span.to(close.span)))
    }

    /// The first argument that `takes` does not name, with the reason.
    fn misfit(takes: Takes, list: &[Argument]) -> Option<(Span, &'static str)> {
        let fits = |argument: &Argument| match (takes, argument) {
            (Takes::Selector, Argument::Symbol(symbol)) => !symbol.name.contains('-'),
            (Takes::Symbols, Argument::Symbol(_)) | (Takes::Text, Argument::Text(..)) => true,
            _ => false,
        };
        if let Some(argument) = list.iter().find(|a| !fits(a)) {
            let wanted = match takes {
                Takes::Selector => "takes the name of a field of the build target",
                Takes::Symbols => "takes symbols",
                Takes::Text => "takes a string literal",
            };
            return Some((argument.span(), wanted));
        }
        match takes {
            Takes::Symbols => None,
            Takes::Selector | Takes::Text => list.get(1).map(|a| (a.span(), "takes one argument")),
        }
    }

    /// An owner annotation or, with `unit`, a file annotation, with the end
    /// of its line. `None` if its definition does not fit (`RCL1206`), which
    /// is reported.
    pub(super) fn annotation(&mut self, unit: bool) -> R<Option<Annotation>> {
        let at = self.bump().span;
        let (name, text) = self.annotation_name(unit)?;
        let args = match self.peek().kind {
            Kind::LParen => Some(self.annotation_args(false)?),
            _ => None,
        };
        let selector = match self.peek().kind {
            Kind::LBracket if !unit => Some(self.selector()?),
            _ => None,
        };
        let payload = match self.peek().kind {
            Kind::Colon => {
                self.bump();
                Some(match self.peek().kind {
                    Kind::LBracket => self.build_values()?,
                    _ => self.build_condition()?,
                })
            }
            _ => None,
        };
        let span = at.to(Span::new(self.last_end, self.last_end));
        self.expect(Kind::Newline, "the end of the line after the annotation")?;

        let word = name[0].span;
        let Some(definition) = definition(&text) else {
            self.wrong(word, format!("no annotation has the name {text}"));
            return Ok(None);
        };
        if definition.place == AnnotationPlace::Value {
            self.wrong(word, format!("@{text} stands in the place of a value"));
            return Ok(None);
        }
        let list = args.as_ref().map_or(&[][..], |(list, _)| list);
        if let Some((span, wanted)) = Self::misfit(definition.takes, list) {
            self.wrong(span, format!("@{text} {wanted}"));
            return Ok(None);
        }
        if let Some(selector) = selector.as_ref().filter(|_| !definition.selector) {
            self.wrong(selector.span, format!("@{text} names no property"));
            return Ok(None);
        }
        if let Some(payload) = &payload {
            let string = matches!(payload, Expr::Str(_));
            let listed = matches!(payload, Expr::List { .. });
            let wanted = match definition.payload {
                Payload::Nothing => Some("ends after its arguments"),
                Payload::Reason if !string => Some("needs a string literal that gives the reason"),
                Payload::Condition if !list.is_empty() && !string && !listed => {
                    Some("with a selector needs a string literal or a list of them")
                }
                Payload::Condition if list.is_empty() && listed => {
                    Some("without a selector needs a condition")
                }
                Payload::Condition | Payload::Reason => None,
            };
            if let Some(wanted) = wanted {
                self.wrong(payload.span(), format!("@{text} {wanted}"));
                return Ok(None);
            }
        }
        if definition.takes == Takes::Symbols && list.is_empty() {
            self.wrong(word, format!("@{text} needs its arguments in parentheses"));
            return Ok(None);
        }
        if definition.payload != Payload::Nothing && payload.is_none() {
            let what = match definition.payload {
                Payload::Reason => "a reason",
                _ => "a condition",
            };
            self.wrong(word, format!("@{text} needs a colon and {what}"));
            return Ok(None);
        }
        if definition.payload == Payload::Reason
            && let Some(Expr::Str(reason)) = &payload
        {
            self.reason(reason, payload.as_ref().map_or(word, Expr::span));
        }
        let args = args.map(|(list, span)| Symbols {
            symbols: list.into_iter().filter_map(Argument::symbol).collect(),
            span,
        });
        if matches!(
            definition.kind,
            AnnotationKind::Tags | AnnotationKind::UnitTags
        ) && let Some(args) = &args
        {
            self.unique_symbols(args);
        }
        Ok(Some(Annotation {
            at,
            kind: definition.kind,
            name,
            args,
            selector,
            payload,
            span,
        }))
    }

    /// `ValueAnnotation`: an annotation in the place of a value. One that
    /// does not fit its definition is reported, and `null` takes its place.
    pub(super) fn value_annotation(&mut self) -> R<Expr> {
        let at = self.bump().span;
        let (name, text) = self.annotation_name(false)?;
        let (list, args) = self.annotation_args(true)?;
        let word = name[0].span;
        let span = at.to(args);
        let wrong = match definition(&text) {
            None => Some((word, format!("no annotation has the name {text}"))),
            Some(definition) if definition.place != AnnotationPlace::Value => Some((
                word,
                format!("@{text} stands on a line of its own, and gives no value"),
            )),
            Some(definition) => match Self::misfit(definition.takes, &list) {
                Some((place, wanted)) => Some((place, format!("@{text} {wanted}"))),
                None if list.is_empty() => {
                    Some((word, format!("@{text} needs the path of a file")))
                }
                None => None,
            },
        };
        if let Some((place, message)) = wrong {
            self.wrong(place, message);
            return Ok(Expr::Null(span));
        }
        let Some(Argument::Text(path, _)) = list.into_iter().next() else {
            unreachable!("the definition takes one string literal");
        };
        let file = EmbeddedFile {
            bytes: definition(&text).is_some_and(|d| d.kind == AnnotationKind::EmbedBytes),
            path,
            args,
            span,
        };
        self.embeds.push(file.clone());
        Ok(Expr::Embed(Box::new(file)))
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
    pub(super) fn unique_tags(&mut self, annotations: &[Annotation]) {
        let mut lists = annotations
            .iter()
            .filter(|d| matches!(d.kind, AnnotationKind::Tags | AnnotationKind::UnitTags));
        lists.next();
        for annotation in lists {
            self.issue(
                Code::Repeated,
                annotation.at,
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

    /// The reason of `@nolint` holds more than white space (`RCL1202`,
    /// language.md, section 40.6).
    fn reason(&mut self, reason: &Str, span: Span) {
        let blank = |c| matches!(c, ' ' | '\t' | '\n' | '\r');
        let text = reason.literal().unwrap_or_default();
        if !reason.has_insertion() && text.chars().all(blank) {
            self.issue(
                Code::MissingPart,
                span,
                "the reason of the annotation is empty: say why the rules do not apply",
            );
        }
    }

    /// Two entries of one owner with the same rule and the same selector,
    /// also in two annotations: `RCL1201` at the second symbol.
    fn unique_entries(&mut self, annotations: &[Annotation]) {
        let mut seen: Vec<(String, Option<String>)> = Vec::new();
        for annotation in annotations {
            if annotation.kind != AnnotationKind::NoLint {
                continue;
            }
            let selector = annotation.selector.as_ref().map(Selector::path);
            for symbol in annotation.args.iter().flat_map(|a| &a.symbols) {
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
            "when" | "title" | "each" | "concurrency" | "maxFailures" | "sharedLimit"
            | "notify" | "deferHandlers" | "sensitive" => {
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
        if matches!(name.name.as_str(), "policy" | "outputs" | "args" | "using") {
            return Ok((brackets, self.field_set(name, path, false)?));
        }
        let value = nest(path, self.value_expr(Place::Block)?);
        let value = self.finish_argument(value)?;
        Ok((brackets, Property::Arg { name, value }))
    }
}
