//! Parse module inputs, templates and tests before the first step.

use super::{Parser, R, RESERVED, VAR_WORDS};
use crate::ast::{
    ArgValue, Asset, Collect, Defaults, Each, Embed, Expr, Ident, Import, Member, NamedValue,
    Property, Record, RecordField, Resources, Section, SectionPart, Str, Template, TemplatePart,
    Test,
};
use crate::ast::{Secret, Session};
use crate::token::Kind;
use rcl_diag::{Code, Span};

fn alias_for(path: &str) -> Option<&str> {
    let last = path.rsplit('/').next()?;
    // A file of tasks of Ansible (language.md, section 13.2) has another end.
    let ends = [".rcl", ".yml", ".yaml"];
    let name = ends.iter().find_map(|end| last.strip_suffix(end));
    let name = name.unwrap_or(last);
    let mut bytes = name.bytes();
    let first = bytes.next()?;
    (matches!(first, b'a'..=b'z' | b'A'..=b'Z' | b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !VAR_WORDS.contains(&name)
        && !RESERVED.contains(&name))
    .then_some(name)
}

impl Parser<'_> {
    pub(super) fn issue(&mut self, code: Code, span: Span, message: impl Into<String>) {
        self.report(code, self.source.position(span.start), message);
    }

    /// `"secret" ID ":" Type NL` (language.md, section 24.1).
    pub(super) fn secret(&mut self) -> R<Secret> {
        let start = self.bump().span;
        let name = self.expect_ident("the name of a secret")?;
        self.declared(&name);
        self.expect(Kind::Colon, "\":\" before the type of the secret")?;
        let ty = self.type_name()?;
        self.expect(Kind::Newline, "the end of the secret")?;
        Ok(Secret {
            directives: Vec::new(),
            span: start.to(ty.span),
            name,
            ty,
        })
    }

    pub(super) fn required_session(&mut self) -> R<Session> {
        let start = self.bump().span;
        self.session_entry(Some(start))
    }

    pub(super) fn sessions(&mut self) -> R<(Span, Vec<Session>)> {
        let start = self.bump().span;
        let header = start.to(self.expect(Kind::Colon, "a colon after sessions")?.span);
        self.expect(Kind::Newline, "a line break before the first session")?;
        let entries = self
            .block(header.end, |p| {
                let directives = p.lint_directives("a session")?;
                let session = p.session_entry(None)?;
                Ok(Session {
                    directives,
                    ..session
                })
            })
            .unwrap_or_default();
        Ok((header, entries))
    }

    fn session_entry(&mut self, keyword: Option<Span>) -> R<Session> {
        let name = self.expect_ident("a session name")?;
        self.declared(&name);
        self.expect(Kind::Colon, "a colon before the session type")?;
        let ty = self.type_name()?;
        let header = keyword.unwrap_or(name.span).to(ty.span);
        // The settings stand on the line of the type, or in a block after a
        // colon. A required session has none.
        let settings = match self.peek().kind {
            Kind::Colon if keyword.is_none() => {
                self.bump();
                if self.peek().kind != Kind::Newline {
                    return Err(self.unexpected(
                        self.peek(),
                        "the end of the line after the colon (settings on the line of the type stand without a colon)",
                    ));
                }
                Some(self.field_block(false)?)
            }
            Kind::Ident | Kind::Str(_) | Kind::Raw(_) if keyword.is_none() => {
                let fields = self.field_block(false)?;
                self.expect(Kind::Newline, "the end of the session settings")?;
                Some(fields)
            }
            _ => {
                self.expect(Kind::Newline, "the end of the session declaration")?;
                None
            }
        };
        Ok(Session {
            directives: Vec::new(),
            name,
            ty,
            header,
            settings,
        })
    }

    pub(super) fn record(&mut self) -> R<Record> {
        let start = self.bump().span;
        let name = self.expect_ident("the name of a record type")?;
        self.declared(&name);
        let mut formals = Vec::new();
        if self.peek().kind == Kind::LBracket {
            self.bump();
            loop {
                let formal = self.expect_ident("the name of a type parameter")?;
                self.declared(&formal);
                formals.push(formal);
                if self.peek().kind != Kind::Comma {
                    break;
                }
                self.bump();
                if self.peek().kind == Kind::RBracket {
                    break;
                }
            }
            self.expect(
                Kind::RBracket,
                "a closing bracket after the type parameters",
            )?;
        }
        let header = start.to(self
            .expect(Kind::Colon, "a colon after the record name")?
            .span);
        self.expect(Kind::Newline, "a line break before the first member")?;
        let members = self.block(header.end, Self::member).unwrap_or_default();
        Ok(Record {
            directives: Vec::new(),
            name,
            formals,
            header,
            members,
        })
    }

    fn member(&mut self) -> R<Member> {
        if self.is_word(self.peek(), "embed")
            && !matches!(self.nth(1).kind, Kind::Colon | Kind::Question)
        {
            return self.embed().map(Member::Embed);
        }
        let name = self.expect_ident("a field name")?;
        let optional = (self.peek().kind == Kind::Question).then(|| self.bump().span);
        self.expect(Kind::Colon, "a colon after the field name")?;
        let ty = self.type_name()?;
        let default = self.init()?;
        if optional.is_some() && default.is_some() {
            self.issue(
                Code::ConflictingParts,
                name.span,
                "an optional field cannot have a default",
            );
        }
        let span = name.span.to(default.as_ref().map_or(ty.span, Expr::span));
        self.expect(Kind::Newline, "the end of the field")?;
        Ok(Member::Field(Box::new(RecordField {
            name,
            optional,
            ty,
            default,
            span,
        })))
    }

    pub(super) fn embed(&mut self) -> R<Embed> {
        let start = self.bump().span;
        let ty = self.type_name()?;
        self.expect(Kind::Newline, "the end of the embedded type")?;
        Ok(Embed {
            span: start.to(ty.span),
            ty,
        })
    }

    pub(super) fn static_string(&mut self, what: &str) -> R<Str> {
        let token = self.peek();
        if !matches!(token.kind, Kind::Str(_) | Kind::Raw(_)) {
            return Err(self.unexpected(token, what));
        }
        self.bump();
        let value = self.string(token)?;
        if value.has_insertion() {
            self.issue(
                Code::NotStatic,
                token.span,
                format!("{what} cannot contain an insertion"),
            );
        }
        Ok(value)
    }

    pub(super) fn import(&mut self) -> R<Import> {
        let start = self.bump().span;
        let path = self.static_string("a module path")?;
        let text = path.literal();
        let default = text.as_deref().and_then(alias_for);
        let alias = if self.is_word(self.peek(), "as") {
            self.bump();
            let id = self.expect_ident("a module alias")?;
            self.declared(&id);
            id
        } else {
            if default.is_none() && text.is_some() {
                self.issue(
                    Code::MissingPart,
                    path.span,
                    "this path needs an explicit module alias",
                );
            }
            Ident {
                name: default.unwrap_or_default().into(),
                span: path.span,
            }
        };
        self.expect(Kind::Newline, "the end of the import")?;
        Ok(Import {
            directives: Vec::new(),
            span: start.to(alias.span),
            default_alias: default == Some(&alias.name),
            alias,
            path,
        })
    }

    pub(super) fn defaults(&mut self) -> R<Defaults> {
        let start = self.bump().span;
        let mut operations = Vec::new();
        if self.is_word(self.peek(), "for") {
            self.bump();
            loop {
                let mut name = vec![self.expect_ident("an operation name")?];
                while self.peek().kind == Kind::Dot {
                    self.bump();
                    name.push(self.expect_ident("a name after the dot")?);
                }
                operations.push(name);
                if self.peek().kind != Kind::Comma {
                    break;
                }
                self.bump();
            }
        }
        let header = start.to(self.expect(Kind::Colon, "\":\" after defaults")?.span);
        let line = self.peek().kind != Kind::Newline;
        let mut entries = if line {
            let mut entries = vec![self.default_entry(true)?];
            while self.peek().kind == Kind::Comma {
                self.bump();
                entries.push(self.default_entry(true)?);
            }
            self.expect(Kind::Newline, "the end of defaults")?;
            entries
        } else {
            self.bump();
            self.block(header.end, |p| p.default_entry(false))
                .unwrap_or_default()
        };
        self.group_keys(&mut entries);
        Ok(Defaults {
            directives: Vec::new(),
            header,
            operations,
            entries,
            line,
        })
    }

    /// An entry of `defaults` (`EntryKey`): an argument, `policy` or `args`.
    /// The grammar takes any value after `policy` and `args`; a value that is
    /// neither a block of fields nor braces without a type breaks a
    /// constraint (language.md, section 33.15).
    fn default_entry(&mut self, line: bool) -> R<Property> {
        let token = self.peek();
        let word = self.text(token.span);
        let fields = matches!(word, "policy" | "args");
        if token.kind != Kind::Ident || (!fields && super::PROPERTY_WORDS.contains(&word)) {
            return Err(self.unexpected(token, "an argument name, policy or args"));
        }
        let entry = self.argument(line)?;
        if fields
            && let Property::Arg { value, .. } = &entry
            && value.fields().is_none()
        {
            self.issue(
                Code::MissingPart,
                value.span(),
                format!("{word} in defaults takes a block of fields or braces"),
            );
        }
        Ok(entry)
    }

    fn header(&mut self, start: Span) -> R<Span> {
        let colon = self.expect(Kind::Colon, "\":\" at the end of the header")?;
        self.expect(Kind::Newline, "the end of the opening line")?;
        Ok(start.to(colon.span))
    }

    pub(super) fn resources(&mut self) -> R<Resources> {
        let key = self.bump().span;
        let header = self.header(key)?;
        let assets = self
            .block(header.end, |p| {
                let name = p.expect_ident("the name of a resource")?;
                p.declared(&name);
                p.expect(Kind::Colon, "\":\" after the resource name")?;
                if !p.is_word(p.peek(), "text") && !p.is_word(p.peek(), "bytes") {
                    return Err(p.unexpected(p.peek(), "\"text\" or \"bytes\""));
                }
                let kind = p.expect_ident("a resource kind")?;
                let path = p.static_string("a resource path")?;
                p.expect(Kind::Newline, "the end of the resource")?;
                Ok(Asset { name, kind, path })
            })
            .unwrap_or_default();
        Ok(Resources {
            directives: Vec::new(),
            header,
            assets,
        })
    }

    fn named_value(&mut self) -> R<NamedValue> {
        let key = self.expect_ident("a property name")?;
        self.expect(Kind::Colon, "\":\" after the property name")?;
        let value = if key.name == "source" {
            let path = self.static_string("a template path")?;
            self.expect(Kind::Newline, "the end of the source path")?;
            ArgValue::Expr(Expr::Str(Box::new(path)))
        } else {
            self.arg_value()?
        };
        Ok(NamedValue { key, value })
    }

    pub(super) fn template(&mut self) -> R<Option<Template>> {
        let key = self.bump().span;
        let name = self.expect_ident("the name of a template")?;
        self.declared(&name);
        let result = if self.is_word(self.peek(), "returns") {
            self.bump();
            Some(self.type_name()?)
        } else {
            None
        };
        let header = self.header(key)?;
        let mut parts = Vec::new();
        let mut body = None;
        // The lexer reports an invalid body itself, so a body key with an
        // error token still counts as a body.
        let mut keyed = false;
        let errors = self.diagnostics.len();
        self.block(header.end, |p| {
            let token = p.peek();
            match p.text(token.span) {
                "text" | "source" | "data" => {
                    keyed = true;
                    let value = p.named_value()?;
                    if body.replace(value).is_some() {
                        p.issue(
                            Code::ConflictingParts,
                            name.span,
                            "a template has only one body",
                        );
                    }
                }
                "param" if body.is_none() => {
                    parts.push(TemplatePart::Param(Box::new(
                        p.param(None, &mut false, false)?,
                    )));
                }
                "values" if body.is_none() => parts.push(TemplatePart::Values(p.values()?)),
                "section" if body.is_none() => {
                    if let Some(section) = p.section()? {
                        parts.push(TemplatePart::Section(section));
                    }
                }
                _ => return Err(p.unexpected(token, "a template declaration or body")),
            }
            Ok(())
        });
        if !keyed && self.diagnostics.len() == errors {
            self.issue(
                Code::MissingPart,
                name.span,
                "a template needs text, data or source",
            );
        }
        Ok(body.map(|body| Template {
            directives: Vec::new(),
            header,
            name,
            result,
            parts,
            body,
        }))
    }

    pub(super) fn each(&mut self, key: Span) -> R<Each> {
        self.iteration(key, true)
    }

    fn iteration(&mut self, key: Span, pair: bool) -> R<Each> {
        let mut names = vec![self.expect_ident("the name of an element")?];
        if pair && self.peek().kind == Kind::Comma {
            self.bump();
            names.push(self.expect_ident("the name after the comma")?);
        }
        for name in &names {
            self.declared(name);
        }
        if !self.is_word(self.peek(), "in") {
            return Err(self.unexpected(self.peek(), "\"in\" after the names"));
        }
        self.bump();
        let items = self.expr()?;
        Ok(Each { key, names, items })
    }

    /// Only a complete first expression followed by the word for can
    /// start a comprehension. The ordinary list still owns any comma.
    pub(super) fn comprehension(&mut self, open: Span, item: Expr) -> R<Expr> {
        let key = self.bump().span;
        let each = self.iteration(key, false)?;
        let when = if self.is_word(self.peek(), "when") {
            Some((self.bump().span, self.expr()?))
        } else {
            None
        };
        let close = self
            .expect(Kind::RBracket, "\"]\" after the comprehension")?
            .span;
        Ok(Expr::Collect(Box::new(Collect {
            comprehension: true,
            marker: open,
            each: Some(each),
            when,
            key: None,
            item: Some(Box::new(ArgValue::Expr(item))),
            span: open.to(close),
        })))
    }

    pub(super) fn collect_value(&mut self) -> R<Expr> {
        self.enter()?;
        let result = self.collect_body();
        self.depth -= 1;
        result
    }

    fn collect_body(&mut self) -> R<Expr> {
        let marker = self.bump().span;
        self.expect(Kind::Newline, "the end of collect")?;
        let mut each = None;
        let mut when = None;
        let mut key = None;
        let mut item = None;
        let lines = self.block(marker.end, |p| {
            let token = p.peek();
            let word = p.text(token.span);
            if !matches!(word, "each" | "when" | "key" | "item") {
                return Err(p.unexpected(token, "a part of collect"));
            }
            let at = p.bump().span;
            if word == "item" {
                p.expect(Kind::Colon, "\":\" after item")?;
                let value = p.arg_value()?;
                if matches!(&value, ArgValue::Fields(fields) if fields.fields.is_empty()) {
                    p.issue(Code::MissingPart, marker, "collect item needs a value");
                }
                if item.replace(value).is_some() {
                    p.issue(Code::Repeated, at, "item appears twice in collect");
                }
            } else {
                p.expect(Kind::Colon, "\":\" after the part")?;
                match word {
                    "each" => {
                        let value = p.each(at)?;
                        if each.replace(value).is_some() {
                            p.issue(Code::Repeated, at, "each appears twice in collect");
                        }
                    }
                    "when" => {
                        let value = p.expr()?;
                        if when.replace((at, value)).is_some() {
                            p.issue(Code::Repeated, at, "when appears twice in collect");
                        }
                    }
                    _ => {
                        let value = p.expr()?;
                        if key.replace((at, value)).is_some() {
                            p.issue(Code::Repeated, at, "key appears twice in collect");
                        }
                    }
                }
            }
            if word != "item" {
                p.expect(Kind::Newline, "the end of the part")?;
            }
            Ok(())
        });
        // The tree keeps a block that misses a part, so that it holds every
        // token of the source. A block without lines has its own error.
        if lines.is_some() && (each.is_none() || item.is_none()) {
            self.issue(Code::MissingPart, marker, "collect needs each and item");
        }
        Ok(Expr::Collect(Box::new(Collect {
            comprehension: false,
            marker,
            each,
            when,
            key,
            item: item.map(Box::new),
            span: Span::new(marker.start, self.last_end),
        })))
    }

    fn section(&mut self) -> R<Option<Section>> {
        let key = self.bump().span;
        let name = self.expect_ident("the name of a section")?;
        self.declared(&name);
        let header = self.header(key)?;
        let mut parts = Vec::new();
        let mut text = None;
        let mut seen = Vec::new();
        let errors = self.diagnostics.len();
        self.block(header.end, |p| {
            let token = p.peek();
            let word = p.text(token.span);
            if !matches!(word, "each" | "when" | "separator" | "text") {
                return Err(p.unexpected(token, "a property of a section"));
            }
            if seen.contains(&word) {
                p.issue(
                    Code::Repeated,
                    token.span,
                    format!("{word} appears twice in this section"),
                );
            } else {
                seen.push(word);
            }
            if word == "text" {
                text = Some(p.named_value()?);
                return Ok(());
            }
            if text.is_some() {
                return Err(p.unexpected(token, "a property of a section"));
            }
            let key = p.bump().span;
            p.expect(Kind::Colon, "\":\" after the property name")?;
            parts.push(match word {
                "each" => SectionPart::Each(p.each(key)?),
                "when" => SectionPart::When(key, p.expr()?),
                _ => SectionPart::Separator(key, p.expr()?),
            });
            p.expect(Kind::Newline, "the end of the property")?;
            Ok(())
        });
        if !seen.contains(&"text") && self.diagnostics.len() == errors {
            self.issue(Code::MissingPart, name.span, "a section needs text");
        }
        Ok(text.map(|text| Section {
            header,
            name,
            parts,
            text,
        }))
    }

    pub(super) fn test_decl(&mut self) -> R<Option<Test>> {
        let start = self.bump().span;
        let name = self.static_string("a test name")?;
        let header = self.header(start)?;
        let mut target = None;
        let mut input = None;
        let mut expect = None;
        let errors = self.diagnostics.len();
        self.block(header.end, |p| {
            let token = p.peek();
            let word = p.text(token.span);
            let duplicate = match word {
                "template" if input.is_none() && expect.is_none() => {
                    let key = p.bump().span;
                    p.expect(Kind::Colon, "\":\" after template")?;
                    let mut path = vec![p.expect_ident("the template name")?];
                    while p.peek().kind == Kind::Dot {
                        p.bump();
                        path.push(p.expect_ident("the name after the dot")?);
                    }
                    p.expect(Kind::Newline, "the end of the template name")?;
                    target.replace((key, path)).is_some()
                }
                "input" if expect.is_none() => input.replace(p.named_value()?).is_some(),
                "expect" => expect.replace(p.named_value()?).is_some(),
                _ => return Err(p.unexpected(token, "template, input or expect, in that order")),
            };
            if duplicate {
                p.issue(
                    Code::Repeated,
                    token.span,
                    format!("{word} appears twice in this test"),
                );
            }
            Ok(())
        });
        let (Some((key, target)), Some(expect)) = (target, expect) else {
            if self.diagnostics.len() == errors {
                self.issue(
                    Code::MissingPart,
                    name.span,
                    "a test needs template and expect",
                );
            }
            return Ok(None);
        };
        Ok(Some(Test {
            directives: Vec::new(),
            header,
            name,
            key,
            target,
            input,
            expect,
        }))
    }
}
