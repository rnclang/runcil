//! Two lazy fallbacks share type inference but disagree on explicit null.

use rcl_contract::Function;
use rcl_diag::{Code, Span};
use rcl_plan::{BinaryOp, Expr, ExprKind, Level, Type};
use rcl_syntax::ast;

use super::super::{Peers, required};
use super::{Argument, ArgumentValue};
use crate::stream::Streams;
use crate::{Checker, Place, Presence};

impl Checker<'_> {
    pub(in crate::expr) fn coalesce(
        &mut self,
        [left, right]: [&ast::Expr; 2],
        span: Span,
        place: Place,
        expected: Option<&Type>,
        streams: Streams,
        peers: &Peers,
    ) -> Option<Expr> {
        self.fallback(
            [Argument::source(None, left), Argument::source(None, right)],
            BinaryOp::Coalesce,
            span,
            (place, streams, peers),
            expected,
            false,
        )
    }

    pub(super) fn default_call(
        &mut self,
        call: &ast::Call,
        function: &Function,
        args: Vec<Argument<'_>>,
        (place, peers): (Place, &Peers),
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
            (place, Streams::None, peers),
            explicit.as_ref().or(expected),
            piped,
        )
    }

    fn fallback(
        &mut self,
        [first, second]: [Argument<'_>; 2],
        op: BinaryOp,
        span: Span,
        (place, streams, peers): (Place, Streams, &Peers),
        expected: Option<&Type>,
        piped: bool,
    ) -> Option<Expr> {
        let coalesce = op == BinaryOp::Coalesce;
        let left_span = first.span;
        let right_span = second.span;
        // A type that is not known in full only says what braces are.
        let shape = expected.filter(|ty| self.unknown(ty)).cloned();
        let shape = shape.as_ref();
        let expected = expected.filter(|_| shape.is_none());
        let left_hint = expected.map(|ty| if coalesce { nullable(ty) } else { ty.clone() });
        let left_literal = expected.is_none()
            && matches!(first.value, ArgumentValue::Source(x) if self.decimal(x));
        let right_literal = expected.is_none()
            && matches!(second.value, ArgumentValue::Source(x) if self.decimal(x));
        let settled = Peers {
            ty: peers.ty.clone().filter(|ty| !self.unknown(ty)),
            open: true,
        };
        let context = (place, streams, &settled);
        let float = |value: &Expr| (required(&value.ty) == &Type::Float).then_some(&Type::Float);
        let (left, right) = if left_literal && !right_literal {
            let right = self.fallback_part(&second, context, shape)?;
            let hint = float(&right);
            (self.fallback_part(&first, context, hint.or(shape))?, right)
        } else {
            let left = self.fallback_part(&first, context, left_hint.as_ref().or(shape))?;
            let hint = if right_literal {
                float(&left)
            } else {
                expected
            };
            (left, self.fallback_part(&second, context, hint.or(shape))?)
        };
        let ty = match expected {
            Some(want) => want.clone(),
            None if coalesce && left.ty == Type::Null => right.ty.clone(),
            None => {
                let a = if coalesce {
                    required(&left.ty)
                } else {
                    &left.ty
                };
                let Some(ty) = self.common_type(a, &right.ty, right_span) else {
                    self.error(
                        Code::TypeMismatch,
                        right_span,
                        "the fallback has an incompatible type",
                    );
                    return None;
                };
                ty
            }
        };
        if self.unknown(&ty) && peers.open {
            // The parts around this expression can still give the type.
            return Some(self.half_known(span, ty));
        }
        let ty = match &peers.ty {
            Some(peer) if self.unknown(&ty) => {
                self.common_type(&ty, peer, right_span).unwrap_or(ty)
            }
            _ => ty,
        };
        let hint = expected.or(shape);
        let left = self.fallback_whole(&first, left, (place, streams), hint, &ty)?;
        let right = self.fallback_whole(&second, right, (place, streams), hint, &ty)?;
        let left_ty = if coalesce && matches!(left.ty, Type::Null | Type::Nullable(_)) {
            nullable(&ty)
        } else {
            ty.clone()
        };
        let left = self.fit_part(left, left_span, &left_ty, piped.then_some(span))?;
        let right = self.fit_part(right, right_span, &ty, None)?;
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

    /// The first look at a part, whose type the other one can give.
    fn fallback_part(
        &mut self,
        arg: &Argument<'_>,
        (place, streams, peers): (Place, Streams, &Peers),
        hint: Option<&Type>,
    ) -> Option<Expr> {
        match &arg.value {
            ArgumentValue::Checked(value) => Some(value.clone()),
            ArgumentValue::Source(source) => {
                self.streams = streams;
                self.peers = peers.clone();
                self.optional(source, place, hint)
            }
            ArgumentValue::Open(..) | ArgumentValue::Braces(_) | ArgumentValue::Invalid => None,
        }
    }

    /// The second look at a part whose type the first one left open.
    fn fallback_whole(
        &mut self,
        arg: &Argument<'_>,
        value: Expr,
        (place, streams): (Place, Streams),
        hint: Option<&Type>,
        ty: &Type,
    ) -> Option<Expr> {
        let ArgumentValue::Source(source) = &arg.value else {
            return Some(value);
        };
        if !self.unknown(&value.ty) {
            return Some(value);
        }
        self.streams = streams;
        self.second_look(source, place, hint, ty)
    }

    fn fit_part(
        &mut self,
        mut value: Expr,
        span: Span,
        ty: &Type,
        stage: Option<Span>,
    ) -> Option<Expr> {
        // A text or bytes for a stream need a conversion, which only a value
        // can have. A missing one goes on to the operator as it is.
        let encodes = *required(ty) == Type::Stream && *required(&value.ty) != Type::Stream;
        if encodes && self.assignable(&value.ty, ty) && self.presence(&value) != Presence::Present {
            return self.wrap_argument(value, span, false, |checker, mut value| {
                let aligned = checker.align_element(&mut value, ty);
                aligned.then_some(value)
            });
        }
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
