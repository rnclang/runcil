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
        } else if !matches!(name.as_str(), "parse" | "len" | "trim") {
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
        let function = function?;
        if name == "parse" {
            self.parse_call(call, function, values, place)
        } else {
            self.unary_call(call, function, values, place)
        }
    }

    /// One eager argument. An overload is selected before checking
    /// nullability. An untyped empty list waits for its element type.
    fn unary_call(
        &mut self,
        call: &ast::Call,
        function: &Function,
        mut values: Vec<Option<Expr>>,
        place: Place,
    ) -> Option<Expr> {
        let name = &function.name;
        let at = call.path[0].span;

        let actual = values
            .first()
            .and_then(Option::as_ref)
            .map(|v| match &v.ty {
                Type::Nullable(inner) => inner.as_ref(),
                ty => ty,
            });
        let (arg, want, ty) = if name == "len" {
            let mismatch = |checker: &mut Self| {
                checker.error(
                    Code::TypeMismatch,
                    at,
                    "no signature of len fits these arguments",
                );
                None
            };
            let [arg] = call.args.as_slice() else {
                return mismatch(self);
            };
            let explicit = match call.types.as_slice() {
                [] => None,
                [id] => Some(self.type_name(id)?),
                _ => return mismatch(self),
            };
            let Some(sig) = function.signatures.iter().find(|sig| {
                let [param] = sig.arguments.as_slice() else {
                    return false;
                };
                if arg.name.as_ref().is_some_and(|n| n.name != param.name)
                    || call.types.len() > sig.parameters.len()
                {
                    return false;
                }
                match (param.ty.as_str(), actual) {
                    ("string", Some(Type::String))
                    | ("bytes", Some(Type::Bytes))
                    | ("list[T]", None) => true,
                    ("list[T]", Some(Type::List(inner))) | ("map[T]", Some(Type::Map(inner))) => {
                        explicit.as_ref().is_none_or(|t| t == inner.as_ref())
                    }
                    _ => false,
                }
            }) else {
                return mismatch(self);
            };
            let Some(want) = actual.cloned().or_else(|| explicit.map(Type::list)) else {
                self.error(
                    Code::CannotInferType,
                    arg.value.span(),
                    "cannot infer the element type of an empty list",
                );
                return None;
            };
            if sig.returns != "int" {
                self.error(Code::NotSupported, at, "unsupported contract for len");
                return None;
            }
            (arg, want, Type::Int)
        } else {
            if let Some(id) = call.types.first() {
                self.error(
                    Code::InvalidTypeArguments,
                    id.span,
                    "trim takes no type arguments",
                );
                return None;
            }
            let [sig] = function.signatures.as_slice() else {
                self.error(Code::NotSupported, at, "unsupported contract for trim");
                return None;
            };
            let [input] = sig.arguments.as_slice() else {
                self.error(Code::NotSupported, at, "trim needs one string argument");
                return None;
            };
            if input.ty != "string"
                || sig.returns != "string"
                || sig.returns_missing
                || !sig.parameters.is_empty()
            {
                self.error(Code::NotSupported, at, "unsupported contract for trim");
                return None;
            }
            (
                self.single_argument(call, &input.name)?,
                Type::String,
                Type::String,
            )
        };
        let value = match values.pop()? {
            Some(value) => self.fits(arg.value.span(), value, Some(&want))?,
            None => self.value(&arg.value, place, Some(&want))?,
        };
        Some(Expr {
            at: self.pos(at),
            ty,
            kind: ExprKind::Call {
                function: name.clone(),
                args: vec![value],
            },
        })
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
        let arg = self.single_argument(call, input)?;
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

    /// Bind one required argument for a function with a single signature.
    fn single_argument<'s>(
        &mut self,
        call: &'s ast::Call,
        input: &str,
    ) -> Option<&'s ast::CallArg> {
        let function = call.name();
        let name = call.path[0].span;
        for (index, arg) in call.args.iter().enumerate() {
            match &arg.name {
                None if index > 0 => {
                    self.error(
                        Code::TooManyArguments,
                        arg.value.span(),
                        format!("{function} takes one argument"),
                    );
                    return None;
                }
                Some(label) if label.name != input => {
                    self.error(
                        Code::UnknownArgument,
                        label.span,
                        format!("{function} has no argument named {}", label.name),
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
                format!("{function} needs the argument {input}"),
            );
            return None;
        };
        Some(arg)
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
