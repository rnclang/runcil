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

    /// Offer a null fallback for a direct dynamic lookup only when
    /// the scenario leaves the output type open.
    pub(crate) fn inferred_output(&mut self, source: &ast::Expr) -> Option<Expr> {
        let value = self.optional(source, Place::End, None)?;
        let span = super::ungroup(source).span();
        if matches!(
            value.kind,
            ExprKind::Binary {
                op: BinaryOp::AnyField | BinaryOp::AnyIndex,
                ..
            }
        ) && self.presence(&value, Place::End) == Presence::Optional
        {
            self.error(
                Code::MissingValueRead,
                span,
                "this lookup can be missing. The output needs a value. Use `?? null` to return JSON null",
            );
            return None;
        }
        self.require_present(value, span, Place::End)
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
        let value = self.optional(operand, place, None)?;
        let test = match test {
            ast::Predicate::Missing => PresenceTest::Missing,
            ast::Predicate::Present => PresenceTest::Present,
            ast::Predicate::Null => PresenceTest::Null,
            ast::Predicate::HasValue => PresenceTest::HasValue,
            ast::Predicate::Is(name) => {
                let target = self.type_name(name)?;
                if !value.ty.can_test(&target, |name| self.records.get(name)) {
                    self.error(
                        Code::InvalidOperands,
                        op,
                        format!("a value of type {} cannot be tested for {target}", value.ty),
                    );
                    return None;
                }
                PresenceTest::Is(target)
            }
        };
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
