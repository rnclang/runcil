//! Two lazy fallbacks share type inference but disagree on explicit null.

use rcl_contract::Function;
use rcl_diag::{Code, Span};
use rcl_plan::{BinaryOp, Expr, ExprKind, Level, Type};
use rcl_syntax::ast;

use super::super::{is_empty_list, required};
use super::{Argument, ArgumentValue};
use crate::stream::Streams;
use crate::{Checker, Place};

impl Checker<'_> {
    pub(in crate::expr) fn coalesce(
        &mut self,
        left: &ast::Expr,
        right: &ast::Expr,
        span: Span,
        place: Place,
        expected: Option<&Type>,
        streams: Streams,
    ) -> Option<Expr> {
        self.fallback(
            [Argument::source(None, left), Argument::source(None, right)],
            BinaryOp::Coalesce,
            span,
            (place, streams),
            expected,
            false,
        )
    }

    pub(super) fn default_call(
        &mut self,
        call: &ast::Call,
        function: &Function,
        args: Vec<Argument<'_>>,
        place: Place,
        piped: bool,
        expected: Option<&Type>,
    ) -> Option<Expr> {
        let span = call.path[0].span;
        let Some(names) = signature(function) else {
            self.error(Code::NotSupported, span, "unsupported contract for default");
            return None;
        };
        if let Some(extra) = call.types.get(1) {
            self.error(
                Code::InvalidTypeArguments,
                extra.span,
                "default takes one type argument",
            );
            return None;
        }
        let mut bound = [None, None];
        for (index, arg) in args.into_iter().enumerate() {
            let slot = if let Some(label) = arg.name {
                let Some(slot) = names.iter().position(|name| *name == label.name) else {
                    self.error(
                        Code::UnknownArgument,
                        label.span,
                        format!("default has no argument named {}", label.name),
                    );
                    return None;
                };
                if bound[slot].is_some() {
                    self.error(
                        Code::DuplicateBinding,
                        label.span,
                        format!("{} is given twice", label.name),
                    );
                    return None;
                }
                slot
            } else if index >= names.len() {
                self.error(
                    Code::TooManyArguments,
                    arg.span,
                    "default takes two arguments",
                );
                return None;
            } else {
                index
            };
            bound[slot] = Some(arg);
        }
        let [Some(value), Some(fallback)] = bound else {
            self.error(
                Code::MissingArgument,
                span,
                "default needs a value and a fallback",
            );
            return None;
        };
        let explicit = match call.types.first() {
            Some(target) => Some(self.type_name(target)?),
            None => None,
        };
        // No function takes a stream (network.md, section 10.3).
        self.fallback(
            [value, fallback],
            BinaryOp::Default,
            span,
            (place, Streams::None),
            explicit.as_ref().or(expected),
            piped,
        )
    }

    fn fallback(
        &mut self,
        [first, second]: [Argument<'_>; 2],
        op: BinaryOp,
        span: Span,
        (place, streams): (Place, Streams),
        expected: Option<&Type>,
        piped: bool,
    ) -> Option<Expr> {
        let coalesce = op == BinaryOp::Coalesce;
        let left_span = first.span;
        let right_span = second.span;
        let left_hint = expected.map(|ty| if coalesce { nullable(ty) } else { ty.clone() });
        let left_literal = expected.is_none()
            && matches!(first.value, ArgumentValue::Source(x) if self.decimal(x));
        let right_literal = expected.is_none()
            && matches!(second.value, ArgumentValue::Source(x) if self.decimal(x));
        let (left, right) = if left_literal && !right_literal {
            let right = self.fallback_part(second, (place, streams), None)?;
            let hint = (known(&right).map(required) == Some(&Type::Float)).then_some(&Type::Float);
            (self.fallback_part(first, (place, streams), hint)?, right)
        } else {
            let left = self.fallback_part(first, (place, streams), left_hint.as_ref())?;
            let hint = if right_literal && known(&left).map(required) == Some(&Type::Float) {
                Some(&Type::Float)
            } else {
                expected
            };
            (left, self.fallback_part(second, (place, streams), hint)?)
        };
        let a = known(&left);
        let b = known(&right);
        let ty = match (expected, a, b) {
            (Some(want), _, _) => want.clone(),
            (None, Some(Type::Null), Some(b)) if coalesce => b.clone(),
            (None, Some(a), Some(b)) => {
                let a = if coalesce { required(a) } else { a };
                let Some(ty) = self.common_type(a, b, right_span) else {
                    self.error(
                        Code::TypeMismatch,
                        right_span,
                        "the fallback has an incompatible type",
                    );
                    return None;
                };
                ty
            }
            (None, None, None | Some(Type::Null)) | (None, Some(Type::Null), None) => {
                self.error(
                    Code::CannotInferType,
                    if a.is_some() { right_span } else { left_span },
                    "the type of [] cannot be determined",
                );
                return None;
            }
            (None, Some(a), None) if coalesce => required(a).clone(),
            (None, Some(t), None) | (None, None, Some(t)) => t.clone(),
        };
        let left_ty = if coalesce && matches!(a, Some(Type::Null | Type::Nullable(_))) {
            nullable(&ty)
        } else {
            ty.clone()
        };
        let left = self.fit_part(
            left,
            left_span,
            (place, streams),
            &left_ty,
            piped.then_some(span),
        )?;
        let right = self.fit_part(right, right_span, (place, streams), &ty, None)?;
        Some(Expr {
            at: self.pos(span),
            ty,
            level: Level::Public,
            kind: ExprKind::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            },
        })
    }

    /// Keep a bare empty list until the other side has supplied its type.
    fn fallback_part<'a>(
        &mut self,
        arg: Argument<'a>,
        (place, streams): (Place, Streams),
        hint: Option<&Type>,
    ) -> Option<ArgumentValue<'a>> {
        match arg.value {
            ArgumentValue::Invalid => None,
            ArgumentValue::Source(source) if !is_empty_list(source) => {
                self.streams = streams;
                self.optional(source, place, hint)
                    .map(ArgumentValue::Checked)
            }
            value => Some(value),
        }
    }

    fn fit_part(
        &mut self,
        part: ArgumentValue<'_>,
        span: Span,
        (place, streams): (Place, Streams),
        ty: &Type,
        stage: Option<Span>,
    ) -> Option<Expr> {
        let mut value = match part {
            ArgumentValue::Checked(value) => value,
            ArgumentValue::Source(source) => {
                self.streams = streams;
                self.optional(source, place, Some(ty))?
            }
            ArgumentValue::Invalid => return None,
        };
        if self.align_element(&mut value, ty) {
            return Some(value);
        }
        if let Some(at) = stage {
            self.error(
                Code::IncompatiblePipelineStage,
                at,
                "the input does not match the type of default",
            );
            return None;
        }
        self.fits(span, value, Some(ty))
    }
}

fn nullable(ty: &Type) -> Type {
    match ty {
        Type::Null | Type::Nullable(_) => ty.clone(),
        _ => Type::nullable(ty.clone()),
    }
}

fn known<'a>(part: &'a ArgumentValue<'_>) -> Option<&'a Type> {
    match part {
        ArgumentValue::Checked(value) => Some(&value.ty),
        _ => None,
    }
}

/// The plan depends on exactly one lazy alternative and a missing-aware input.
fn signature(function: &Function) -> Option<[&str; 2]> {
    let [sig] = function.signatures.as_slice() else {
        return None;
    };
    let [param] = sig.parameters.as_slice() else {
        return None;
    };
    let [value, fallback] = sig.arguments.as_slice() else {
        return None;
    };
    (!param.explicit
        && param.constraint.is_none()
        && sig.returns == param.name
        && !sig.returns_missing
        && value.missing
        && !value.lazy
        && !fallback.missing
        && fallback.lazy
        && sig.arguments.iter().all(|arg| {
            arg.ty == param.name && arg.default.is_none() && !arg.named && !arg.variadic
        }))
    .then_some([&value.name, &fallback.name])
}
