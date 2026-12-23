//! Explicit conversion works on a typed value. Binding uses the same
//! record layout as a document decoder and can supply field defaults.

use rcl_contract::Function;
use rcl_diag::Code;
use rcl_plan::{Expr, ExprKind, Level};
use rcl_syntax::ast;

use super::{Argument, ArgumentValue};
use crate::{Checker, Place};

impl Checker<'_> {
    /// Check `convert[T, S]` or `bind[T, S]`. The required T names the result.
    /// The optional S tells the checker how to type the input expression.
    pub(super) fn conversion_call(
        &mut self,
        call: &ast::Call,
        function: &Function,
        mut args: Vec<Argument<'_>>,
        place: Place,
        piped: bool,
    ) -> Option<Expr> {
        let at = call.path[0].span;
        let name = &function.name;
        if !supported(function) {
            self.error(
                Code::NotSupported,
                at,
                format!("unsupported signature of {name}"),
            );
            return None;
        }
        let sig = &function.signatures[0];
        // An explicitly written S can type an empty collection or literal.
        // Report errors inside an argument before errors of the outer call.
        let mark = self.diags.len();
        let source = call.types.get(1).and_then(|id| self.type_name(id));
        let errors = self.diags.split_off(mark);
        self.prepare_inputs(&mut args, place, |_| source.as_ref())?;
        let Some(target) = call.types.first() else {
            self.error(
                Code::InvalidTypeArguments,
                at,
                format!("{name} needs a result type"),
            );
            return None;
        };
        if let Some(extra) = call.types.get(2) {
            self.error(
                Code::InvalidTypeArguments,
                extra.span,
                format!("{name} takes at most two type arguments"),
            );
            return None;
        }
        Self::bind_inputs(call, sig, &args)
            .map_err(|(code, at, msg)| self.error(code, at, msg))
            .ok()?;
        let ty = self.type_name(target)?;
        if !errors.is_empty() {
            self.diags.extend(errors);
            return None;
        }
        if name == "bind" && !ty.contains_record() {
            self.error(
                Code::TypeMismatch,
                target.span,
                "bind needs a target that contains a record",
            );
            return None;
        }

        let arg = args.pop()?;
        let span = arg.span;
        let input = if let Some(want) = source {
            self.checked_input(arg, &want, place, piped.then_some(at))?
        } else {
            match arg.value {
                ArgumentValue::Checked(value) => value,
                ArgumentValue::Source(source)
                | ArgumentValue::Open(source, _)
                | ArgumentValue::Braces(source) => self.optional(source, place, None)?,
                ArgumentValue::Invalid => return None,
            }
        };
        if !rcl_plan::valid_call(name, std::slice::from_ref(&input), &[], &ty) {
            let code = if piped {
                Code::IncompatiblePipelineStage
            } else {
                Code::TypeMismatch
            };
            self.error(
                code,
                if piped { at } else { span },
                format!("{name} cannot use {} as the source for {ty}", input.ty),
            );
            return None;
        }
        let input = self.require_present(input, span)?;
        Some(Expr {
            at: self.pos(at),
            ty,
            level: Level::Public,
            kind: ExprKind::Call {
                function: name.clone(),
                args: vec![input],
                argument_indices: Vec::new(),
            },
        })
    }
}

fn supported(function: &Function) -> bool {
    let [sig] = function.signatures.as_slice() else {
        return false;
    };
    let [target, source] = sig.parameters.as_slice() else {
        return false;
    };
    let [arg] = sig.arguments.as_slice() else {
        return false;
    };
    function.rule.as_ref() == Some(&function.name)
        && target.explicit
        && !source.explicit
        && target.constraint.is_none()
        && source.constraint.is_none()
        && sig.returns == target.name
        && !sig.returns_missing
        && arg.name == "value"
        && arg.ty == source.name
        && arg.default.is_none()
        && !arg.named
        && !arg.lazy
        && !arg.variadic
        && !arg.missing
        && arg.minimum.is_none()
        && arg.maximum.is_none()
        && arg.format.is_none()
}
