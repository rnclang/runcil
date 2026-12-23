//! Standard functions. Keep the error order of language.md, section 8.6.

mod conversion;
mod decode;
mod eager;
mod fallback;
mod generic;

use rcl_contract::Function;
use rcl_diag::{Code, Span};
use rcl_plan::{Expr, ExprKind, Level, Type};
use rcl_syntax::ast;

use super::{Peers, open};
use crate::{Checker, Place};

/// The first argument of a stage can already be a checked expression.
struct Argument<'a> {
    name: Option<&'a ast::Ident>,
    span: Span,
    value: ArgumentValue<'a>,
}

enum ArgumentValue<'a> {
    Checked(Expr),
    /// Not checked yet, such as a decimal literal.
    Source(&'a ast::Expr),
    /// An argument that leaves a part of its type unknown, such as `[]`,
    /// and the type of the first look at it.
    Open(&'a ast::Expr, Type),
    /// Braces, whose meaning depends on the parameter (language.md, section
    /// 8.6).
    Braces(&'a ast::Expr),
    Invalid,
}

impl<'a> Argument<'a> {
    fn source(name: Option<&'a ast::Ident>, expr: &'a ast::Expr) -> Self {
        Self {
            name,
            span: expr.span(),
            value: ArgumentValue::Source(expr),
        }
    }
}

impl Checker<'_> {
    pub(super) fn call_expr(
        &mut self,
        call: &ast::Call,
        place: Place,
        expected: Option<&Type>,
        peers: &Peers,
    ) -> Option<Expr> {
        self.check_call(call, place, None, expected, peers)
    }

    /// Check stages from left to right. Move the result of each stage into
    /// the next one so that evaluating a pipeline never repeats its prefix.
    pub(super) fn pipeline(
        &mut self,
        input: &ast::Expr,
        stages: &[ast::Stage],
        place: Place,
        expected: Option<&Type>,
        peers: &Peers,
    ) -> Option<Expr> {
        let mut left = Argument::source(None, input);
        for (index, stage) in stages.iter().enumerate() {
            let at = stage.call.span;
            let last = index + 1 == stages.len();
            let hint = expected.filter(|_| last);
            let peers = if last { peers } else { &Peers::default() };
            let result = self.check_call(&stage.call, place, Some(left), hint, peers);
            left = Argument {
                name: None,
                span: at,
                value: result.map_or(ArgumentValue::Invalid, ArgumentValue::Checked),
            };
        }
        match left.value {
            ArgumentValue::Checked(value) => Some(value),
            _ => None,
        }
    }

    fn check_call(
        &mut self,
        call: &ast::Call,
        place: Place,
        left: Option<Argument<'_>>,
        expected: Option<&Type>,
        peers: &Peers,
    ) -> Option<Expr> {
        let piped = left.is_some();
        let name = call.name();
        let fixed = rcl_plan::fixed_signature(&name);
        let at = call.path[0].span;
        let function = self.contracts.iter().find_map(|c| c.function(&name));
        if function.is_none() {
            self.error(
                Code::UnknownFunction,
                at,
                format!("no function named {name}"),
            );
        } else if name == "render" {
            if place == Place::FieldDefault {
                self.error(
                    Code::NotConstant,
                    at,
                    "a field default cannot render a template",
                );
                return None;
            }
            if piped {
                self.error(
                    Code::IncompatiblePipelineStage,
                    at,
                    "render cannot be a pipeline stage",
                );
                return None;
            }
            return self.render(call, place);
        } else if fixed.is_none()
            && !matches!(
                name.as_str(),
                "convert" | "bind" | "json.decode" | "yaml.decode"
            )
            && !rcl_plan::generic_function(&name)
            && !matches!(name.as_str(), "parse" | "len" | "sha256" | "default")
        {
            // Even while a call is unsupported, its inputs may read a
            // parameter and close a default cycle.
            for arg in &call.args {
                self.first_look(&arg.value, place, None);
            }
            self.error(
                Code::NotSupported,
                at,
                format!("checking {name} is still in development"),
            );
            return None;
        }
        let mut args = Vec::with_capacity(call.args.len() + usize::from(piped));
        args.extend(left);
        args.extend(
            call.args
                .iter()
                .map(|arg| Argument::source(arg.name.as_ref(), &arg.value)),
        );
        if matches!(name.as_str(), "convert" | "bind") {
            return self.conversion_call(call, function?, args, place, piped);
        }
        if matches!(name.as_str(), "json.decode" | "yaml.decode") {
            return self.decode_call(call, function?, args, place, piped);
        }
        if name == "default" {
            return self.default_call(call, function?, args, (place, peers), piped, expected);
        }
        if rcl_plan::generic_function(&name) {
            return self.generic_call(call, function?, args, place, piped, expected, peers);
        }
        if let Some(signature) = fixed {
            return self.fixed_call(call, function?, args, place, piped, signature);
        }
        // Check each ordinary input, including a previous pipeline stage.
        // `len` takes a map and no record, so braces are a map there.
        let braces = (name == "len").then(|| Type::map(Type::Unknown));
        for arg in &mut args {
            arg.value = match std::mem::replace(&mut arg.value, ArgumentValue::Invalid) {
                ArgumentValue::Checked(value) => self
                    .require_present(value, arg.span)
                    .map_or(ArgumentValue::Invalid, ArgumentValue::Checked),
                ArgumentValue::Source(expr) => {
                    let shape = braces.as_ref().filter(|_| open::braces(expr));
                    match self.first_look(expr, place, shape) {
                        Some(value) if self.unknown(&value.ty) => {
                            ArgumentValue::Open(expr, value.ty)
                        }
                        Some(value) => self
                            .require_present(value, super::ungroup(expr).span())
                            .map_or(ArgumentValue::Invalid, ArgumentValue::Checked),
                        None => ArgumentValue::Invalid,
                    }
                }
                value => value,
            };
        }
        if args
            .iter()
            .any(|arg| matches!(arg.value, ArgumentValue::Invalid))
        {
            return None;
        }
        let function = function?;
        if name == "parse" {
            self.parse_call(call, function, args, place, piped)
        } else {
            self.unary_overload(call, function, args, place, piped)
        }
    }

    fn call_input(
        &mut self,
        arg: Argument<'_>,
        place: Place,
        want: &Type,
        stage: Option<Span>,
    ) -> Option<Expr> {
        if let Some(at) = stage {
            let fits = match &arg.value {
                ArgumentValue::Checked(Expr { ty, .. }) | ArgumentValue::Open(_, ty) => {
                    self.assignable(ty, want)
                }
                ArgumentValue::Source(_) | ArgumentValue::Braces(_) => true,
                ArgumentValue::Invalid => return None,
            };
            if !fits {
                self.error(
                    Code::IncompatiblePipelineStage,
                    at,
                    format!(
                        "the first argument of this stage must be {}",
                        super::show(want)
                    ),
                );
                return None;
            }
        }
        match arg.value {
            ArgumentValue::Checked(value) => self.fits(arg.span, value, Some(want)),
            ArgumentValue::Source(expr)
            | ArgumentValue::Open(expr, _)
            | ArgumentValue::Braces(expr) => self.value(expr, place, Some(want)),
            ArgumentValue::Invalid => None,
        }
    }

    /// One eager argument. An overload is selected before checking
    /// nullability. A type argument can give an empty collection its type.
    fn unary_overload(
        &mut self,
        call: &ast::Call,
        function: &Function,
        mut args: Vec<Argument<'_>>,
        place: Place,
        piped: bool,
    ) -> Option<Expr> {
        let name = &function.name;
        let ty = if name == "len" {
            Type::Int
        } else {
            Type::String
        };
        let at = call.path[0].span;

        let actual = match args.first().map(|arg| &arg.value) {
            Some(ArgumentValue::Checked(Expr { ty, .. }) | ArgumentValue::Open(_, ty)) => {
                Some(super::required(ty).clone())
            }
            _ => None,
        };
        let want = {
            let mismatch = |checker: &mut Self| {
                checker.error(
                    if piped {
                        Code::IncompatiblePipelineStage
                    } else {
                        Code::TypeMismatch
                    },
                    at,
                    format!("no signature of {name} fits these arguments"),
                );
                None
            };
            let [arg] = args.as_slice() else {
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
                if arg.name.is_some_and(|n| n.name != param.name)
                    || call.types.len() > sig.parameters.len()
                {
                    return false;
                }
                match (param.ty.as_str(), &actual) {
                    ("string", Some(Type::String)) | ("bytes", Some(Type::Bytes)) => true,
                    ("list[T]", Some(Type::List(inner))) | ("map[T]", Some(Type::Map(inner))) => {
                        explicit
                            .as_ref()
                            .is_none_or(|t| t == inner.as_ref() || self.unknown(inner))
                    }
                    _ => false,
                }
            }) else {
                return mismatch(self);
            };
            let want = match (actual?, explicit) {
                (Type::List(_), Some(item)) => Type::list(item),
                (Type::Map(_), Some(item)) => Type::map(item),
                (ty, _) => ty,
            };
            if sig.returns != ty.to_string()
                || (name == "sha256" && !matches!(want, Type::String | Type::Bytes))
            {
                self.error(
                    Code::NotSupported,
                    at,
                    format!("unsupported contract for {name}"),
                );
                return None;
            }
            want
        };
        let value = self.call_input(args.pop()?, place, &want, piped.then_some(at))?;
        debug_assert!(!self.unknown(&value.ty));
        Some(Expr {
            at: self.pos(at),
            ty,
            level: Level::Public,
            kind: ExprKind::Call {
                function: name.clone(),
                args: vec![value],
                argument_indices: Vec::new(),
            },
        })
    }

    fn parse_call(
        &mut self,
        call: &ast::Call,
        function: &Function,
        mut args: Vec<Argument<'_>>,
        place: Place,
        piped: bool,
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
        self.single_argument(call, &args, input)?;
        let ty = self.type_name(target)?;
        if !ty.scalar() {
            self.error(
                Code::InvalidTypeArguments,
                target.span,
                "parse needs a scalar type",
            );
            return None;
        }
        let text = self.call_input(args.pop()?, place, &Type::String, piped.then_some(name))?;
        Some(Expr {
            at: self.pos(name),
            ty,
            level: Level::Public,
            kind: ExprKind::Parse {
                text: Box::new(text),
            },
        })
    }

    /// Bind one required argument for a function with a single signature.
    fn single_argument(
        &mut self,
        call: &ast::Call,
        args: &[Argument<'_>],
        input: &str,
    ) -> Option<()> {
        let function = call.name();
        let name = call.path[0].span;
        for (index, arg) in args.iter().enumerate() {
            match &arg.name {
                None if index > 0 => {
                    self.error(
                        Code::TooManyArguments,
                        arg.span,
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
        if args.is_empty() {
            self.error(
                Code::MissingArgument,
                name,
                format!("{function} needs the argument {input}"),
            );
            return None;
        }
        Some(())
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
