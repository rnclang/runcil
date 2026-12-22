//! Named groups and their local declarations.

use super::{Kind, Parser, R, merge_keys};
use crate::ast::{Group, GroupPart, Prefix};
use rcl_diag::{Code, Span};

impl Parser<'_> {
    /// A group with the prefix properties before it. They and the
    /// properties in its block form one sequence (language.md, section
    /// 39.12).
    pub(super) fn group(&mut self, prefixes: Vec<Prefix>) -> R<Group> {
        let start = self.bump().span;
        let token = self.peek();
        if !matches!(token.kind, Kind::Str(_) | Kind::Raw(_)) {
            return Err(self.unexpected(token, "the string name of the group"));
        }
        self.bump();
        let name = self.string(token)?;
        let alias = self.step_alias()?;
        let header = start.to(self
            .expect(Kind::Colon, "a colon after the group name")?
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
        for part in &parts {
            if let GroupPart::Steps(body) = part {
                if has_steps {
                    self.issue(Code::Repeated, body.header, "steps is given twice");
                }
                has_steps = true;
            }
        }
        if !has_steps && self.diagnostics.len() == before {
            self.issue(Code::MissingPart, name.span, "a group needs a steps block");
        }
        // Groups can run steps in parallel without an iteration.
        let checked = if prefixes.is_empty() { &parts } else { &all };
        self.check_properties(
            checked.iter().filter_map(|part| match part {
                GroupPart::Property(p) => Some(p.as_ref()),
                _ => None,
            }),
            false,
            true,
        );
        Ok(Group {
            directives: Vec::new(),
            prefixes,
            name,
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
            "on" if !self
                .tokens
                .get(self.pos + 1)
                .is_some_and(|t| self.is_word(t, "failure")) =>
            {
                Err(self.unexpected(token, "on failure"))
            }
            "each" | "concurrency" | "maxFailures" | "when" | "policy" | "on" | "always"
            | "output" | "outputs" => self.part().map(|p| GroupPart::Property(Box::new(p))),
            _ => Err(self.unexpected(token, "a part of the group")),
        }
    }
}
