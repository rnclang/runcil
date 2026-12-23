//! Binding of eager standard functions (language.md, section 8.6).
//! The plan stores arguments in evaluation order and the destination of
//! each one separately. Defaults follow the explicit arguments.

use rcl_contract::{Function, Signature};
use rcl_diag::{Code, Span};
use rcl_plan::{Expr, ExprKind, Level, Type};
use rcl_syntax::ast;

use super::{Argument, ArgumentValue};
use crate::{Checker, Place, expr};

impl Checker<'_> {
    pub(super) fn fixed_call(
        &mut self,
        call: &ast::Call,
        function: &Function,
        mut args: Vec<Argument<'_>>,
        place: Place,
        piped: bool,
        (inputs, ty): (Vec<Type>, Type),
    ) -> Option<Expr> {
        let at = call.path[0].span;
        let name = &function.name;
        let Some(sig) = fixed_contract(function, &inputs, &ty) else {
            self.error(
                Code::NotSupported,
                at,
                format!("unsupported signature of {name}"),
            );
            return None;
        };
        // A binding error must wait for errors inside the arguments. A
        // successful binding supplies hints to lists and other expressions
        // that pass their expected type to their parts.
        let binding = if let Some(id) = call.types.first() {
            Err((
                Code::InvalidTypeArguments,
                id.span,
                format!("{name} takes no type arguments"),
            ))
        } else {
            Self::bind_inputs(call, sig, &args)
        };
        self.prepare_inputs(&mut args, place, |i| {
            binding.as_ref().ok().map(|slots| &inputs[slots[i]])
        })?;
        let slots = binding
            .map_err(|(code, at, msg)| self.error(code, at, msg))
            .ok()?;
        let mut values = Vec::new();
        let mut formats = Vec::new();
        for (i, (arg, &slot)) in args.into_iter().zip(&slots).enumerate() {
            let stage = (piped && i == 0).then_some(at);
            if let Some(format) = &sig.arguments[slot].format {
                formats.push((i, arg.span, format.as_str()));
            }
            values.push(self.checked_input(arg, &inputs[slot], place, stage)?);
        }
        // A format is a contract restriction even for a call that a
        // short-circuiting expression never evaluates. Folding will report
        // errors in evaluating the argument only if that path is taken.
        for (i, span, format) in formats {
            if let Ok(Some(value)) = rcl_fold::eval(&values[i], &self.records, &self.budget)
                && let Err((code, message)) = rcl_fold::check_format(format, &value)
            {
                let position = if code == Code::InvalidPattern {
                    span
                } else {
                    at
                };
                self.error(code, position, message);
                return None;
            }
        }
        Some(Expr {
            at: self.pos(at),
            ty,
            level: Level::Public,
            kind: ExprKind::Call {
                function: name.clone(),
                args: values,
                argument_indices: permutation(slots),
            },
        })
    }

    /// Check inner expressions before reporting errors of the call itself.
    /// Decimal literals and braces wait for the type of the parameter.
    pub(super) fn prepare_inputs<'t>(
        &mut self,
        args: &mut [Argument<'_>],
        place: Place,
        hint: impl Fn(usize) -> Option<&'t Type>,
    ) -> Option<()> {
        for (i, arg) in args.iter_mut().enumerate() {
            match arg.value {
                ArgumentValue::Checked(_) | ArgumentValue::Open(..) | ArgumentValue::Braces(_) => {}
                ArgumentValue::Invalid => return None,
                ArgumentValue::Source(source) if self.decimal(source) => {}
                ArgumentValue::Source(source) => {
                    let value = self.first_look(source, place, hint(i))?;
                    arg.value = if self.unknown(&value.ty) {
                        ArgumentValue::Open(source, value.ty)
                    } else {
                        ArgumentValue::Checked(value)
                    };
                }
            }
        }
        Some(())
    }

    pub(super) fn bind_inputs(
        call: &ast::Call,
        sig: &Signature,
        args: &[Argument<'_>],
    ) -> Result<Vec<usize>, (Code, Span, String)> {
        let params = &sig.arguments;
        let mut seen = vec![false; params.len()];
        let mut slots = Vec::with_capacity(args.len());
        for (index, arg) in args.iter().enumerate() {
            let slot = if let Some(label) = arg.name {
                let Some(slot) = params.iter().position(|p| p.name == label.name) else {
                    return Err((
                        Code::UnknownArgument,
                        label.span,
                        format!("{} has no argument {:?}", call.name(), label.name),
                    ));
                };
                if seen[slot] {
                    return Err((
                        Code::DuplicateBinding,
                        label.span,
                        format!("the argument {:?} is given twice", label.name),
                    ));
                }
                slot
            } else if params
                .get(index)
                .or_else(|| params.last().filter(|p| p.variadic))
                .is_some_and(|p| !p.named)
            {
                index
            } else {
                return Err((
                    Code::TooManyArguments,
                    arg.span,
                    format!("too many positional arguments to {}", call.name()),
                ));
            };
            // Extra positional inputs share the last contract parameter,
            // but each still occupies its own slot in the call.
            seen[slot.min(params.len() - 1)] = true;
            slots.push(slot);
        }
        for (param, given) in params.iter().zip(seen) {
            if !given && !param.variadic && param.default.is_none() {
                return Err((
                    Code::MissingArgument,
                    call.path[0].span,
                    format!("{} requires {}", call.name(), param.name),
                ));
            }
        }
        Ok(slots)
    }

    pub(super) fn checked_input(
        &mut self,
        arg: Argument<'_>,
        want: &Type,
        place: Place,
        stage: Option<Span>,
    ) -> Option<Expr> {
        let value = match arg.value {
            ArgumentValue::Checked(value) => value,
            ArgumentValue::Source(source)
            | ArgumentValue::Open(source, _)
            | ArgumentValue::Braces(source) => self.optional(source, place, Some(want))?,
            ArgumentValue::Invalid => return None,
        };
        if let Some(at) = stage
            && !self.assignable(&value.ty, want)
        {
            self.error(
                Code::IncompatiblePipelineStage,
                at,
                format!("the first argument of this stage must be {want}"),
            );
            return None;
        }
        // Type compatibility takes precedence over presence and nullability.
        if value.ty != Type::Null && !self.assignable(expr::required(&value.ty), want) {
            return self.fits(arg.span, value, Some(want));
        }
        let value = self.require_present(value, arg.span)?;
        self.fits(arg.span, value, Some(want))
    }
}

pub(super) fn permutation(slots: Vec<usize>) -> Vec<u32> {
    if slots.iter().copied().eq(0..slots.len()) {
        Vec::new()
    } else {
        slots
            .into_iter()
            .map(|i| u32::try_from(i).expect("fewer than 2^32 arguments"))
            .collect()
    }
}

fn fixed_contract<'a>(function: &'a Function, inputs: &[Type], ty: &Type) -> Option<&'a Signature> {
    let [sig] = function.signatures.as_slice() else {
        return None;
    };
    (function.rule.is_none()
        && sig.parameters.is_empty()
        && sig.returns_missing == (function.name == "regex.find")
        && sig.returns == ty.to_string()
        && inputs.len() == sig.arguments.len()
        && sig.arguments.iter().zip(inputs).all(|(p, t)| {
            p.ty == t.to_string()
                && !p.variadic
                && !p.lazy
                && !p.missing
                && p.default.is_none()
                && p.minimum.is_none()
                && p.maximum.is_none()
                && matches!(p.format.as_deref(), None | Some("regex" | "version"))
        }))
    .then_some(sig)
}
