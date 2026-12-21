//! Named groups and their local declarations.

use super::{Kind, Parser, R};
use crate::ast::{Group, GroupPart};
use rcl_diag::{Code, Span};

impl Parser<'_> {
    pub(super) fn group(&mut self) -> R<Group> {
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
        self.group_keys(&mut parts);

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
        self.check_properties(
            parts.iter().filter_map(|part| match part {
                GroupPart::Property(p) => Some(p.as_ref()),
                _ => None,
            }),
            None,
        );
        Ok(Group {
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
