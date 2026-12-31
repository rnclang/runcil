//! An absent value and an explicit null are independent properties.
//! Keep absence on a binding until a context requires a present value.

use rcl_diag::{Code, Span};
use rcl_plan::{BinaryOp, Expr, ExprKind, Level, Presence, PresenceTest, Type};
use rcl_syntax::ast;

use crate::{Checker, Place};

impl Checker<'_> {
    /// Presence is determined by the expression, its bindings and the
    /// context in which a result field is read (language.md, section 5.7).
    pub(crate) fn presence(&self, expr: &Expr) -> Presence {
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
                    && !self.present(base)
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
            } => self.presence(right),
            ExprKind::Conditional {
                value, fallback, ..
            } => {
                if self.presence(value) == Presence::Optional {
                    Presence::Optional
                } else {
                    self.presence(fallback)
                }
            }
            ExprKind::Missing => Presence::Optional,
            ExprKind::Narrow { present: true, .. } => Presence::Present,
            ExprKind::Narrow { value, .. }
            | ExprKind::Widen { value }
            | ExprKind::Line { text: value } => self.presence(value),
            _ => Presence::Present,
        }
    }

    /// Offer a null fallback for a direct dynamic lookup only when
    /// the scenario leaves the output type open.
    pub(crate) fn inferred_output(&mut self, source: &ast::Expr, place: Place) -> Option<Expr> {
        let value = self.optional(source, place, None)?;
        let span = super::ungroup(source).span();
        if matches!(
            value.kind,
            ExprKind::Binary {
                op: BinaryOp::AnyField | BinaryOp::AnyIndex,
                ..
            }
        ) && self.presence(&value) == Presence::Optional
        {
            self.error(
                Code::MissingValueRead,
                span,
                "this lookup can be missing. The output needs a value. Use `?? null` to return JSON null",
            );
            return None;
        }
        self.require_present(value, span)
    }

    pub(crate) fn require_present(&mut self, value: Expr, span: Span) -> Option<Expr> {
        if self.presence(&value) == Presence::Optional {
            self.error(
                Code::MissingValueRead,
                span,
                "the value can be missing here",
            );
            return None;
        }
        Some(value)
    }

    /// The argument that `wrap` makes of `value`. If the value can be missing
    /// and the argument is not `required`, a missing value leaves the
    /// argument unbound (language.md, section 5.7).
    pub(crate) fn wrap_argument(
        &mut self,
        value: Expr,
        span: Span,
        required: bool,
        wrap: impl FnOnce(&mut Self, Expr) -> Option<Expr>,
    ) -> Option<Expr> {
        if required || self.presence(&value) == Presence::Present {
            let value = self.require_present(value, span)?;
            return wrap(self, value);
        }
        let present = value.clone();
        let wrapped = wrap(self, value)?;
        // The wrapper of a stream can have the test already.
        if let ExprKind::Conditional { condition, .. } = &wrapped.kind
            && matches!(&condition.kind, ExprKind::Test { operand, test: PresenceTest::Present }
                if **operand == present)
        {
            return Some(wrapped);
        }
        Some(if_present(present, wrapped))
    }

    /// The value as `ty`, a stream, takes it. Only a text that is there has
    /// bytes. A missing one stays missing, for a fallback or for the argument.
    pub(super) fn encoded(&self, value: Expr, ty: &Type) -> Expr {
        let text = *super::required(&value.ty) == Type::String;
        if !text || self.presence(&value) == Presence::Present {
            return crate::stream::encode(value);
        }
        let present = value.clone();
        let mut bytes = crate::stream::encode(value);
        super::widen(&mut bytes, ty);
        if_present(present, bytes)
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
            level: Level::Public,
            kind: ExprKind::Test {
                test,
                operand: Box::new(value),
            },
        })
    }
}

/// `wrapped` where `value` is there, and nothing otherwise.
fn if_present(value: Expr, wrapped: Expr) -> Expr {
    let node = |ty: &Type, kind| Expr {
        ty: ty.clone(),
        at: wrapped.at.clone(),
        level: Level::Public,
        kind,
    };
    let condition = ExprKind::Test {
        operand: Box::new(value),
        test: PresenceTest::Present,
    };
    let kind = ExprKind::Conditional {
        condition: Box::new(node(&Type::Bool, condition)),
        fallback: Box::new(node(&wrapped.ty, ExprKind::Missing)),
        value: Box::new(wrapped.clone()),
    };
    node(&wrapped.ty, kind)
}
