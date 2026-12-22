//! Patterns, case ordering and the two forms of a match step body.

use super::{Parser, R};
use crate::ast::{Arm, Case, CaseHead, Expr, Item, MatchStep, MatchValue, Pattern};
use crate::token::Kind;
use rcl_diag::Span;

impl Parser<'_> {
    pub(super) fn match_value(&mut self) -> R<Expr> {
        let start = self.bump().span.start;
        let subject = self.expr()?;
        self.expect(Kind::Newline, "a line break before the first match arm")?;
        self.enter()?;
        let arms = self.cases(subject.span().end, |p, head| {
            let value = p.value_expr(true)?;
            if !value.ends_line() {
                p.expect(Kind::Newline, "the end of the match arm")?;
            }
            Ok(Arm { head, value })
        });
        self.depth -= 1;
        Ok(Expr::Match(Box::new(MatchValue {
            subject,
            arms,
            span: Span::new(start, self.last_end),
        })))
    }

    pub(super) fn match_step(&mut self) -> R<MatchStep> {
        let start = self.bump().span;
        let subject = self.expr()?;
        let alias = self.step_alias()?;
        let header = start.to(self
            .expect(Kind::Colon, "a colon after the match subject")?
            .span);
        self.expect(Kind::Newline, "a line break before the first case")?;
        self.enter()?;
        let cases = self.cases(header.end, Self::case_body);
        self.depth -= 1;
        Ok(MatchStep {
            directives: Vec::new(),
            subject,
            alias,
            header,
            cases,
            span: Span::new(start.start, self.last_end),
        })
    }

    fn cases<T>(&mut self, at: u32, mut body: impl FnMut(&mut Self, CaseHead) -> R<T>) -> Vec<T> {
        let mut first = true;
        let mut saw_else = false;
        self.block(at, |p| {
            let start = p.peek();
            if saw_else {
                return Err(p.unexpected(start, "the end of the match after else"));
            }
            let mut patterns = Vec::new();
            if !first && p.is_word(start, "else") {
                p.bump();
                saw_else = true;
            } else {
                loop {
                    patterns.push(p.pattern()?);
                    if p.peek().kind != Kind::Comma {
                        break;
                    }
                    p.bump();
                }
            }
            first = false;
            let span = start
                .span
                .to(p.expect(Kind::Colon, "a colon after the patterns")?.span);
            body(p, CaseHead { patterns, span })
        })
        .unwrap_or_default()
    }

    fn pattern(&mut self) -> R<Pattern> {
        let minus = matches!(self.peek().kind, Kind::Minus | Kind::Dash).then(|| self.bump().span);
        let token = self.peek();
        let literal = match token.kind {
            Kind::Int | Kind::Float => self.atom()?,
            _ if minus.is_some() => return Err(self.unexpected(token, "a number after the sign")),
            Kind::Str(_) | Kind::Raw(_) => Expr::Str(Box::new(self.static_string("a pattern")?)),
            _ if self.is_word(token, "true") || self.is_word(token, "false") => self.atom()?,
            _ => return Err(self.unexpected(token, "a number, string or Boolean pattern")),
        };
        Ok(Pattern { minus, literal })
    }

    fn case_body(&mut self, head: CaseHead) -> R<Case> {
        let line = self.peek().kind != Kind::Newline;
        let (items, output) = if line {
            if head.patterns.is_empty() || !self.starts_invocation(self.peek()) {
                return Err(self.unexpected(self.peek(), "a case body on the following lines"));
            }
            (
                vec![Item::Invoke(Box::new(self.invoke(
                    None,
                    true,
                    Vec::new(),
                )?))],
                None,
            )
        } else {
            self.bump();
            if self.open_block(head.span.end).is_some() {
                let (_, items, output) = self.statements(false);
                (items, output)
            } else {
                (Vec::new(), None)
            }
        };
        Ok(Case {
            span: Span::new(head.span.start, self.last_end),
            head,
            items,
            output,
            line,
        })
    }
}
