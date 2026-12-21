//! An absent value and an explicit null are independent properties.
//! Keep absence on a binding until a context requires a present value.

use rcl_diag::{Code, Span};
use rcl_plan::{BinaryOp, Expr, ExprKind, Presence, PresenceTest, Type};
use rcl_syntax::ast;

use crate::{Checker, Place};

impl Checker<'_> {
    /// Presence is determined by the expression, its bindings and the
    /// context in which a result field is read (language.md, section 5.7).
    pub(crate) fn presence(&self, expr: &Expr, place: Place) -> Presence {
        if self.known_present(expr) {
            return Presence::Present;
        }
        match &expr.kind {
            ExprKind::Var { var } => self.vars[*var as usize].presence,
            ExprKind::Call { function, .. }
                if matches!(function.as_str(), "regex.find" | "at" | "first" | "last") =>
            {
                Presence::Optional
            }
            ExprKind::Field { base, index, .. } => {
                if base
                    .ty
                    .record()
                    .and_then(|name| self.records.get(name))
                    .and_then(|r| r.fields.get(*index as usize))
                    .is_some_and(|f| f.optional)
                    && !self.present(base, place)
                {
                    Presence::Optional
                } else {
                    Presence::Present
                }
            }
            ExprKind::Binary {
                op: BinaryOp::MapIndex | BinaryOp::AnyField | BinaryOp::AnyIndex,
                ..
            } => Presence::Optional,
            ExprKind::Binary {
                op: BinaryOp::Coalesce | BinaryOp::Default,
                right,
                ..
            } => self.presence(right, place),
            ExprKind::Conditional {
                value, fallback, ..
            } => {
                if self.presence(value, place) == Presence::Optional {
                    Presence::Optional
                } else {
                    self.presence(fallback, place)
                }
            }
            ExprKind::Narrow { present: true, .. } => Presence::Present,
            ExprKind::Narrow { value, .. } | ExprKind::Widen { value } => {
                self.presence(value, place)
            }
            _ => Presence::Present,
        }
    }

    pub(super) fn require_present(
        &mut self,
        value: Expr,
        span: Span,
        place: Place,
    ) -> Option<Expr> {
        if self.presence(&value, place) == Presence::Optional {
            self.error(
                Code::MissingValueRead,
                span,
                "the value can be missing here",
            );
            return None;
        }
        Some(value)
    }

    pub(super) fn presence_test(
        &mut self,
        op: Span,
        test: &ast::Predicate,
        operand: &ast::Expr,
        place: Place,
    ) -> Option<Expr> {
        let test = match test {
            ast::Predicate::Missing => PresenceTest::Missing,
            ast::Predicate::Present => PresenceTest::Present,
            ast::Predicate::Null => PresenceTest::Null,
            ast::Predicate::HasValue => PresenceTest::HasValue,
            ast::Predicate::Is(_) => {
                self.error(Code::NotSupported, op, "type tests are not supported yet");
                return None;
            }
        };
        let value = self.optional(operand, place, None)?;
        Some(Expr {
            at: self.pos(op),
            ty: Type::Bool,
            kind: ExprKind::Test {
                test,
                operand: Box::new(value),
            },
        })
    }
}
