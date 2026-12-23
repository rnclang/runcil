//! Typed document decoders. Resolve the result before emitting a call
//! so native code can pass the schema, including the fields of a record.

use rcl_contract::{Function, Signature};
use rcl_diag::Code;
use rcl_plan::{Expr, ExprKind, Level, Type};
use rcl_syntax::ast;

use super::{Argument, eager};
use crate::{Checker, Place};

impl Checker<'_> {
    /// Resolve S11 to the same explicit target as `decode[any]`.
    /// The expected type of the enclosing expression never changes it.
    pub(super) fn decode_call(
        &mut self,
        call: &ast::Call,
        function: &Function,
        mut args: Vec<Argument<'_>>,
        place: Place,
        piped: bool,
    ) -> Option<Expr> {
        let at = call.path[0].span;
        let name = &function.name;
        let Some(sig) = signature(function) else {
            self.error(
                Code::NotSupported,
                at,
                format!("unsupported signature of {name}"),
            );
            return None;
        };
        self.prepare_inputs(&mut args, place, |_| Some(&Type::String))?;
        if let Some(extra) = call.types.get(1) {
            self.error(
                Code::InvalidTypeArguments,
                extra.span,
                format!("{name} takes one type argument"),
            );
            return None;
        }
        let mut slots = Self::bind_inputs(call, sig, &args)
            .map_err(|(code, at, msg)| self.error(code, at, msg))
            .ok()?;
        let ty = match call.types.first() {
            Some(target) => self.type_name(target)?,
            None => Type::Any,
        };
        let mut inputs = Vec::with_capacity(2);
        for (i, arg) in args.into_iter().enumerate() {
            inputs.push(self.checked_input(
                arg,
                &Type::String,
                place,
                (piped && i == 0).then_some(at),
            )?);
        }
        if let Some(i) = slots.iter().position(|&slot| slot == 1) {
            if let Ok(Some(value)) = rcl_fold::eval(&inputs[i], &self.records, &self.budget)
                && let Err((code, message)) = rcl_fold::check_format("json-pointer", &value)
            {
                self.error(code, at, message);
                return None;
            }
        } else {
            // The empty JSON Pointer selects the whole document.
            slots.push(1);
            inputs.push(Expr {
                at: self.pos(at),
                ty: Type::String,
                level: Level::Public,
                kind: ExprKind::String {
                    value: String::new(),
                },
            });
        }
        Some(Expr {
            at: self.pos(at),
            ty,
            level: Level::Public,
            kind: ExprKind::Call {
                function: name.clone(),
                args: inputs,
                argument_indices: eager::permutation(slots),
            },
        })
    }
}

/// Require the same ABI for both formats. A contract change must update
/// the checker and the default argument together.
fn signature(function: &Function) -> Option<&Signature> {
    let [sig] = function.signatures.as_slice() else {
        return None;
    };
    let [param] = sig.parameters.as_slice() else {
        return None;
    };
    let [text, pointer] = sig.arguments.as_slice() else {
        return None;
    };
    (param.explicit
        && param.constraint.as_deref() == Some("serializable")
        && sig.returns == param.name
        && !sig.returns_missing
        && text.name == "text"
        && !text.named
        && text.default.is_none()
        && text.format.is_none()
        && pointer.name == "at"
        && pointer.named
        && pointer.default.as_deref() == Some("")
        && pointer.format.as_deref() == Some("json-pointer")
        && sig.arguments.iter().all(|arg| {
            arg.ty == "string"
                && !arg.variadic
                && !arg.lazy
                && !arg.missing
                && arg.minimum.is_none()
                && arg.maximum.is_none()
        }))
    .then_some(sig)
}
