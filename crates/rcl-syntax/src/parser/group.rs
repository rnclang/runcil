//! Groups and their local declarations.

use super::{Kind, Parser, R, merge_keys};
use crate::ast::{Group, GroupPart, On, Prefix, Property};
use rcl_diag::{Code, Span};

impl Parser<'_> {
    /// A group with the prefix properties before it. They and the
    /// properties in its block form one sequence (language.md, section
    /// 39.12). The group has exactly one title: in its head, before it or
    /// in its block (section 15.1).
    pub(super) fn group(&mut self, prefixes: Vec<Prefix>) -> R<Group> {
        let start = self.bump().span;
        // `as` is a word of `VarWord`, so it never starts the title
        // (appendix A.6).
        let title = if self.starts_expr(self.peek()) {
            Some(self.expr()?)
        } else {
            None
        };
        let alias = self.step_alias()?;
        let header = start.to(self
            .expect(Kind::Colon, "a colon after the head of the group")?
            .span);
        self.expect(
            Kind::Newline,
            "a line break before the first part of the group",
        )?;
        self.enter()?;
        let before = self.diagnostics.len();
        let mut parts = self.block(header.end, Self::group_part).unwrap_or_default();
        self.depth -= 1;
        let mut all: Vec<GroupPart> = Vec::new();
        if prefixes.is_empty() {
            self.group_keys(&mut parts);
        } else {
            all = prefixes
                .iter()
                .map(|prefix| GroupPart::Property(Box::new(prefix.property.clone())))
                .chain(parts.iter().cloned())
                .collect();
            self.group_keys(&mut all);
            merge_keys(&mut parts, &mut Vec::new());
        }

        let mut has_steps = false;
        let mut has_on = false;
        for part in &parts {
            let (seen, at, name) = match part {
                GroupPart::Steps(body) => (&mut has_steps, body.header, "steps"),
                GroupPart::On(on) => (&mut has_on, on.key, "on"),
                _ => continue,
            };
            if *seen {
                self.issue(Code::Repeated, at, format!("{name} is given twice"));
            }
            *seen = true;
        }
        let checked = if prefixes.is_empty() { &parts } else { &all };
        let properties = || {
            checked.iter().filter_map(|part| match part {
                GroupPart::Property(p) => Some(p.as_ref()),
                _ => None,
            })
        };
        if self.diagnostics.len() == before {
            let head = title.as_ref().map_or(start, |t| t.span());
            if !has_steps {
                self.issue(Code::MissingPart, head, "a group needs a steps block");
            }
            if title.is_none() && !properties().any(|p| matches!(p, Property::Title { .. })) {
                self.issue(
                    Code::MissingPart,
                    start,
                    "a group needs a title: in its head, before it or in its block",
                );
            }
        }
        // Groups can run steps in parallel without an iteration.
        self.check_properties(properties(), title.is_some(), true);
        Ok(Group {
            annotations: Vec::new(),
            prefixes,
            title,
            alias,
            header,
            parts,
            span: Span::new(start.start, self.last_end),
        })
    }

    fn group_part(&mut self) -> R<GroupPart> {
        let token = self.peek();
        if token.kind != Kind::Ident {
            return Err(self.unexpected(token, "a part of the group"));
        }
        match self.text(token.span) {
            "steps" => {
                self.bump();
                self.suite(token.span).map(GroupPart::Steps)
            }
            "defaults" => self.defaults().map(GroupPart::Defaults),
            "values" => self.values().map(GroupPart::Values),
            "handler" => self.handler().map(GroupPart::Handler),
            "sessions" => self
                .sessions()
                .map(|(header, entries)| GroupPart::Sessions(header, entries)),
            "on" if !self
                .tokens
                .get(self.pos + 1)
                .is_some_and(|t| self.is_word(t, "failure")) =>
            {
                self.bump();
                self.expect(Kind::Colon, "a colon after on")?;
                let value = self.expr()?;
                self.expect(Kind::Newline, "the end of the line")?;
                Ok(GroupPart::On(On {
                    key: token.span,
                    value,
                }))
            }
            "title" | "each" | "concurrency" | "maxFailures" | "sharedLimit" | "when"
            | "policy" | "on" | "always" | "output" | "outputs" | "deferHandlers" => {
                self.part().map(|p| GroupPart::Property(Box::new(p)))
            }
            _ => Err(self.unexpected(token, "a part of the group")),
        }
    }
}
