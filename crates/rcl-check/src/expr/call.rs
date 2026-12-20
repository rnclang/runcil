//! Standard functions. Keep the error order of language.md, section 8.6.

use rcl_contract::Function;
use rcl_diag::Code;
use rcl_plan::{Expr, ExprKind, Type};
use rcl_syntax::ast;

use crate::{Checker, Place};

impl Checker<'_> {
    pub(super) fn call_expr(&mut self, call: &ast::Call, place: Place) -> Option<Expr> {
        let name = call.name();
        let at = call.path[0].span;
        let function = self.contracts.iter().find_map(|c| c.function(&name));
        if function.is_none() {
            self.error(
                Code::UnknownFunction,
                at,
                format!("no function named {name}"),
            );
        } else if name == "render" {
            return self.render(call, place);
        } else if name != "parse" {
            self.error(
                Code::NotSupported,
                at,
                format!("checking {name} is still in development"),
            );
            return None;
        }
        // Check the inside of every argument, even after an unknown name.
        // An empty list needs its expected type in the last step instead.
        let mut values = Vec::with_capacity(call.args.len());
        let mut failed = false;
        for arg in &call.args {
            if super::is_empty_list(&arg.value) {
                values.push(None);
            } else {
                let value = self.expr(&arg.value, place, None);
                failed |= value.is_none();
                values.push(value);
            }
        }
        if failed {
            return None;
        }
        self.parse_call(call, function?, values, place)
    }

    fn parse_call(
        &mut self,
        call: &ast::Call,
        function: &Function,
        mut values: Vec<Option<Expr>>,
        place: Place,
    ) -> Option<Expr> {
        let name = call.path[0].span;
        // The lowering uses one type descriptor and one string. Fail closed
        // if a new contract no longer matches this interface.
        let Some((param, input)) = parse_signature(function) else {
            self.error(Code::NotSupported, name, "unsupported contract for parse");
            return None;
        };
        let Some(target) = call.types.first() else {
            self.error(
                Code::InvalidTypeArguments,
                name,
                format!("parse needs the type argument {param}"),
            );
            return None;
        };
        if let Some(extra) = call.types.get(1) {
            self.error(
                Code::InvalidTypeArguments,
                extra.span,
                "parse takes one type argument",
            );
            return None;
        }
        for (index, arg) in call.args.iter().enumerate() {
            match &arg.name {
                None if index > 0 => {
                    self.error(
                        Code::TooManyArguments,
                        arg.value.span(),
                        "parse takes one argument",
                    );
                    return None;
                }
                Some(label) if label.name != input => {
                    self.error(
                        Code::UnknownArgument,
                        label.span,
                        format!("parse has no argument named {}", label.name),
                    );
                    return None;
                }
                Some(label) if index > 0 => {
                    self.error(
                        Code::DuplicateBinding,
                        label.span,
                        format!("the argument {input} is given twice"),
                    );
                    return None;
                }
                _ => {}
            }
        }
        let Some(arg) = call.args.first() else {
            self.error(
                Code::MissingArgument,
                name,
                format!("parse needs the argument {input}"),
            );
            return None;
        };
        let ty = self.type_name(target)?;
        if !matches!(ty, Type::String | Type::Int | Type::Bool | Type::Duration) {
            self.error(
                Code::InvalidTypeArguments,
                target.span,
                "parse needs a scalar type",
            );
            return None;
        }
        let expected = Some(&Type::String);
        let text = match values.pop()? {
            Some(value) => self.fits(arg.value.span(), value, expected)?,
            None => self.value(&arg.value, place, expected)?,
        };
        Some(Expr {
            at: self.pos(name),
            ty,
            kind: ExprKind::Parse {
                text: Box::new(text),
            },
        })
    }
}

fn parse_signature(function: &Function) -> Option<(&str, &str)> {
    let [sig] = function.signatures.as_slice() else {
        return None;
    };
    let [param] = sig.parameters.as_slice() else {
        return None;
    };
    let [arg] = sig.arguments.as_slice() else {
        return None;
    };
    (param.explicit
        && param.constraint.as_deref() == Some("scalar")
        && sig.returns == param.name
        && !sig.returns_missing
        && arg.ty == "string"
        && !arg.named
        && !arg.variadic
        && !arg.lazy
        && !arg.missing
        && arg.default.is_none())
    .then_some((&param.name, &arg.name))
}
