//! Check the subject and alternatives before a match reaches the plan.

use std::collections::BTreeSet;

use rcl_diag::Code;
use rcl_plan::{Expr, ExprKind, Level, MatchArm, MatchPattern, Type};
use rcl_syntax::ast;

use super::Peers;
use crate::stream::Streams;
use crate::{Checker, Place};

impl Checker<'_> {
    pub(super) fn match_value(
        &mut self,
        selection: &ast::MatchValue,
        place: Place,
        expected: Option<&Type>,
        streams: Streams,
        peers: &Peers,
    ) -> Option<Expr> {
        let span = selection.subject.span();
        if matches!(
            selection.subject,
            ast::Expr::Float(_) | ast::Expr::Duration(_)
        ) {
            self.error(
                Code::TypeMismatch,
                span,
                "match expects a string, int or bool",
            );
            return None;
        }
        let subject = self.value(&selection.subject, place, None)?;
        if !matches!(subject.ty, Type::String | Type::Int | Type::Bool) {
            self.error(
                Code::TypeMismatch,
                span,
                "match expects a string, int or bool",
            );
            return None;
        }
        let mut seen = BTreeSet::new();
        let mut cases = Vec::with_capacity(selection.arms.len());
        for arm in &selection.arms {
            let mut patterns = Vec::with_capacity(arm.head.patterns.len());
            for pattern in &arm.head.patterns {
                let at = pattern.minus.unwrap_or_else(|| pattern.literal.span());
                let value = self.pattern(pattern, &subject.ty)?;
                if !seen.insert(value.clone()) {
                    self.error(
                        Code::DuplicateCase,
                        at,
                        "the pattern occurs twice in this match",
                    );
                    return None;
                }
                patterns.push(value);
            }
            cases.push(patterns);
        }
        let values = self.common_values(
            selection.arms.iter().map(|a| &a.value),
            place,
            expected,
            None,
            streams,
            peers,
        )?;
        let ty = values.first()?.ty.clone();
        let arms = cases
            .into_iter()
            .zip(values)
            .map(|(patterns, value)| MatchArm { patterns, value })
            .collect();
        Some(Expr {
            ty,
            at: self.pos(span),
            level: Level::Public,
            kind: ExprKind::Match {
                subject: Box::new(subject),
                label: label(&selection.subject).unwrap_or_else(|| "subject".to_owned()),
                arms,
            },
        })
    }

    pub(crate) fn pattern(&mut self, pattern: &ast::Pattern, ty: &Type) -> Option<MatchPattern> {
        let at = pattern.minus.unwrap_or_else(|| pattern.literal.span());
        match (&pattern.literal, ty) {
            (ast::Expr::Bool(value, _), Type::Bool) => Some(MatchPattern::Bool(*value)),
            (ast::Expr::Str(s), Type::String) => s.literal().map(MatchPattern::String),
            (ast::Expr::Int(span), Type::Int) => {
                let text = &self.source.text()[span.start as usize..span.end as usize];
                let (digits, radix) = text.strip_prefix("0o").map_or((text, 10), |s| (s, 8));
                // Parse the sign with the magnitude so that i64::MIN fits.
                let signed;
                let digits = if pattern.minus.is_some() {
                    signed = format!("-{digits}");
                    &signed
                } else {
                    digits
                };
                match i64::from_str_radix(digits, radix) {
                    Ok(value) => Some(MatchPattern::Int(value)),
                    Err(_) => {
                        self.error(
                            Code::ConstantOutOfRange,
                            at,
                            "the integer is outside the range of int",
                        );
                        None
                    }
                }
            }
            _ => {
                self.error(
                    Code::TypeMismatch,
                    at,
                    "the pattern must have the type of the subject",
                );
                None
            }
        }
    }
}

// Use only names in diagnostics. An arbitrary source slice may include
// literal arguments, comments or insertions unrelated to the chosen value.
fn label(subject: &ast::Expr) -> Option<String> {
    match subject {
        ast::Expr::Name(id) => Some(id.name.clone()),
        ast::Expr::Call(call) => Some(call.name()),
        ast::Expr::Field { base, name, .. } => Some(format!("{}.{}", label(base)?, name.name)),
        ast::Expr::Paren { inner, .. } => label(inner),
        _ => None,
    }
}
