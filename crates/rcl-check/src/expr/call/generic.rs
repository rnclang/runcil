//! Calls with one inferred type parameter. A list or map supplies its
//! element type, min and max take a common type, and document encoders
//! preserve the value's own type, including nullability.

use rcl_contract::{Function, Signature};
use rcl_diag::{Code, Span};
use rcl_plan::{Expr, ExprKind, Level, Type};
use rcl_syntax::ast;

use super::{Argument, ArgumentValue, eager::permutation};
use crate::expr::{self, Peers, open};
use crate::{Checker, Place};

impl Checker<'_> {
    #[allow(clippy::too_many_arguments)] // The call and what its place says.
    pub(super) fn generic_call(
        &mut self,
        call: &ast::Call,
        function: &Function,
        mut args: Vec<Argument<'_>>,
        place: Place,
        piped: bool,
        expected: Option<&Type>,
        peers: &Peers,
    ) -> Option<Expr> {
        let at = call.path[0].span;
        let name = &function.name;
        let overload = function.signatures.len() > 1;
        let mismatch = if piped {
            Code::IncompatiblePipelineStage
        } else {
            Code::TypeMismatch
        };
        for arg in &mut args {
            if let ArgumentValue::Source(source) = arg.value
                && open::braces(source)
            {
                arg.value = ArgumentValue::Braces(source);
            }
        }
        let before = self.diags.len();
        let explicit = call.types.first().and_then(|t| self.type_name(t));
        if !call.types.is_empty() && explicit.is_none() {
            // An error inside an argument takes precedence over a bad
            // type argument. It cannot depend on the unresolved type.
            let errors = self.diags.split_off(before);
            self.prepare_inputs(&mut args, place, |_| None)?;
            self.diags.extend(errors);
            return None;
        }
        let hints = explicit.as_ref().map(|t| hints(call, &args, function, t));
        self.prepare_inputs(&mut args, place, |i| hints.as_ref()?.get(i)?.as_ref())?;
        if let Some(extra) = call.types.get(1) {
            self.values_in_braces(&args, place)?;
            if overload {
                self.error(
                    mismatch,
                    at,
                    format!("no signature of {name} takes these types"),
                );
            } else {
                self.error(
                    Code::InvalidTypeArguments,
                    extra.span,
                    format!("{name} takes one type argument"),
                );
            }
            return None;
        }
        let mut selected = None;
        for sig in &function.signatures {
            let slots = match Self::bind_inputs(call, sig, &args) {
                Ok(slots) => slots,
                Err(_) if overload => continue,
                Err((code, span, message)) => {
                    self.values_in_braces(&args, place)?;
                    self.error(code, span, message);
                    return None;
                }
            };
            if !overload
                || args
                    .iter()
                    .zip(&slots)
                    .all(|(arg, &i)| accepts(self, param(sig, i), arg, explicit.as_ref()))
            {
                selected = Some((sig, slots));
                break;
            }
        }
        let Some((sig, mut slots)) = selected else {
            self.values_in_braces(&args, place)?;
            self.error(
                mismatch,
                at,
                format!("no signature of {name} fits these arguments"),
            );
            return None;
        };
        let [parameter] = sig.parameters.as_slice() else {
            self.error(
                Code::NotSupported,
                at,
                format!("unsupported signature of {name}"),
            );
            return None;
        };
        if !supported(function, sig) {
            self.error(
                Code::NotSupported,
                at,
                format!("unsupported signature of {name}"),
            );
            return None;
        }
        self.typed_braces(&mut args, &slots, sig, explicit.as_ref(), place)?;
        let elem = match (explicit, args.first().map(|a| &a.value)) {
            (Some(t), _) => t,
            // `expose` returns its argument as it is, a nullable one too.
            (None, Some(ArgumentValue::Checked(value))) if name == "expose" => value.ty.clone(),
            (None, _) => {
                let given = self.infer_element(sig, &args, &slots, at, piped)?;
                let elem = self.element_of_place(sig, given, expected, peers, at);
                if self.unknown(&elem) {
                    if peers.open && sig.returns.contains('T') {
                        // The parts around the call can still give the type.
                        let ty = substitute(&sig.returns, &elem)?;
                        return Some(self.half_known(at, ty));
                    }
                    self.unknown_element(&args, &slots, sig, &elem, place, at);
                    return None;
                }
                elem
            }
        };
        if parameter.constraint.as_deref() == Some("ordered") && !elem.ordered() {
            self.error(
                Code::InvalidTypeArguments,
                call.types.first().map_or(at, |id| id.span),
                format!("{name} needs an ordered element type, got {elem}"),
            );
            return None;
        }
        if parameter.constraint.as_deref() == Some("record") && elem.record().is_none() {
            self.error(
                Code::InvalidTypeArguments,
                call.types.first().map_or(at, |id| id.span),
                format!("{name} needs a record element type, got {elem}"),
            );
            return None;
        }
        let Some(ty) = substitute(&sig.returns, &elem) else {
            self.error(
                Code::NotSupported,
                at,
                format!("unsupported result type of {name}"),
            );
            return None;
        };
        let mut inputs = Vec::new();
        let mut sort_key = None;
        for (i, (arg, &slot)) in args.into_iter().zip(&slots).enumerate() {
            let Some(want) = substitute(param(sig, slot), &elem) else {
                self.error(
                    Code::NotSupported,
                    at,
                    format!("unsupported input type of {name}"),
                );
                return None;
            };
            if name == "sortBy" && slot == 1 {
                sort_key = Some((i, arg.span));
            }
            inputs.push(self.checked_input(arg, &want, place, (i == 0 && piped).then_some(at))?);
        }
        if let Some((i, span)) = sort_key {
            self.sort_field(&elem, &inputs[i], span)?;
        }
        for (value, &slot) in inputs.iter().zip(&slots) {
            let arg = &sig.arguments[slot.min(sig.arguments.len() - 1)];
            if (arg.minimum.is_some() || arg.maximum.is_some())
                && let Ok(Some(value)) = rcl_fold::eval(value, &self.records, &self.budget)
                && let Some(n) = value.as_int()
                && (arg.minimum.is_some_and(|min| n < min)
                    || arg.maximum.is_some_and(|max| n > max))
            {
                self.error(
                    Code::InvalidArgument,
                    at,
                    format!("{name} has an out-of-range {} of {n}", arg.name),
                );
                return None;
            }
        }
        if name == "expose" && self.mark(&mut inputs[0]) != Level::Public {
            self.notes.exposed.insert(at.start);
        }
        // Defaults follow the explicit arguments in evaluation order.
        if name == "json" && slots == [0] {
            inputs.push(Expr {
                at: self.pos(at),
                ty: Type::Int,
                level: Level::Public,
                kind: ExprKind::Int { value: 0 },
            });
            slots.push(1);
        }
        let argument_indices = permutation(slots);
        if !rcl_plan::valid_call(name, &inputs, &argument_indices, &ty) {
            self.error(
                Code::NotSupported,
                at,
                format!("unsupported signature of {name}"),
            );
            return None;
        }
        Some(Expr {
            at: self.pos(at),
            ty,
            level: Level::Public,
            kind: ExprKind::Call {
                function: name.clone(),
                args: inputs,
                argument_indices,
            },
        })
    }

    /// A computed key uses the same check in the native function, even
    /// when the input list contains no records.
    fn sort_field(&mut self, elem: &Type, key: &Expr, at: Span) -> Option<()> {
        let Ok(Some(value)) = rcl_fold::eval(key, &self.records, &self.budget) else {
            return Some(());
        };
        let name = value.as_str()?;
        let Some((_, field)) = self.lookup_field(elem, name) else {
            self.error(
                Code::UnknownField,
                at,
                format!("{elem} has no field {name:?}"),
            );
            return None;
        };
        if field.optional || !field.ty.ordered() {
            self.error(Code::TypeMismatch, at,
                format!("sortBy needs an ordered field that is always present and never null, got {name:?}"));
            return None;
        }
        Some(())
    }

    /// The type parameter that the arguments give. It is unknown, or
    /// unknown in part, where they leave it open.
    fn infer_element(
        &mut self,
        sig: &Signature,
        args: &[Argument<'_>],
        slots: &[usize],
        at: Span,
        piped: bool,
    ) -> Option<Type> {
        let mut inferred = None;
        let mut only_literals = true;
        for (i, (arg, &slot)) in args.iter().zip(slots).enumerate() {
            let form = param(sig, slot);
            if !form.contains('T') {
                continue;
            }
            let decimal =
                matches!(arg.value, ArgumentValue::Source(source) if self.decimal(source));
            let candidate = match &arg.value {
                ArgumentValue::Checked(Expr { ty, .. }) | ArgumentValue::Open(_, ty)
                    if form == "T"
                        && sig.parameters[0].constraint.as_deref() == Some("serializable") =>
                {
                    Some(ty)
                }
                ArgumentValue::Checked(Expr { ty, .. }) | ArgumentValue::Open(_, ty) => {
                    extract(form, expr::required(ty))
                }
                ArgumentValue::Source(_) if form == "T" && decimal => {
                    Some(if inferred == Some(Type::Float) {
                        &Type::Float
                    } else {
                        &Type::Int
                    })
                }
                _ => None,
            };
            let Some(candidate) = candidate else {
                if piped && i == 0 {
                    self.error(
                        Code::IncompatiblePipelineStage,
                        at,
                        "the input has the wrong collection type",
                    );
                } else if matches!(&arg.value, ArgumentValue::Checked(v) if v.ty == Type::Null) {
                    self.error(Code::NullValueRead, arg.span, "a collection cannot be null");
                } else {
                    self.error(Code::TypeMismatch, arg.span, format!("expected {form}"));
                }
                return None;
            };
            // Only a decimal literal that is itself an argument can
            // become a float. Neither an int variable nor a nested list
            // of ints receives this conversion.
            if only_literals && *candidate == Type::Float && inferred == Some(Type::Int) {
                inferred = Some(Type::Float);
            }
            only_literals &= decimal || *candidate == Type::Unknown;
            inferred = Some(if let Some(prev) = &inferred {
                let Some(common) = self.common_type(prev, candidate, arg.span) else {
                    self.error(
                        Code::TypeMismatch,
                        arg.span,
                        "the arguments have incompatible types",
                    );
                    return None;
                };
                common
            } else {
                candidate.clone()
            });
        }
        Some(inferred.unwrap_or(Type::Unknown))
    }

    /// The type parameter, with the expected type of the call and the type
    /// of the parts next to it where the arguments leave it open.
    fn element_of_place(
        &mut self,
        sig: &Signature,
        given: Type,
        expected: Option<&Type>,
        peers: &Peers,
        at: Span,
    ) -> Type {
        let mut elem = given;
        for ty in expected.into_iter().chain(&peers.ty) {
            if self.unknown(&elem)
                && let Some(ty) = extract(&sig.returns, expr::required(ty))
                && let Some(common) = self.common_type(&elem, ty, at)
            {
                elem = common;
            }
        }
        elem
    }

    /// `RCL2307` at the innermost argument that leaves the type parameter
    /// unknown, or at the name of the function.
    fn unknown_element(
        &mut self,
        args: &[Argument<'_>],
        slots: &[usize],
        sig: &Signature,
        elem: &Type,
        place: Place,
        at: Span,
    ) {
        let before = self.diags.len();
        for (arg, &slot) in args.iter().zip(slots) {
            if let ArgumentValue::Open(source, _) = arg.value {
                let shape = substitute(param(sig, slot), elem).unwrap_or(Type::Unknown);
                let braces = open::braces(source).then_some(&shape);
                if self.second_look(source, place, braces, &shape).is_none() {
                    break;
                }
            }
        }
        if self.diags.len() == before {
            self.error(
                Code::CannotInferType,
                at,
                "cannot infer the type parameter of the function",
            );
        }
    }

    /// Check braces after the choice of the signature. A parameter of the
    /// type `map[T]` makes them a map before `T` is known.
    fn typed_braces(
        &mut self,
        args: &mut [Argument<'_>],
        slots: &[usize],
        sig: &Signature,
        explicit: Option<&Type>,
        place: Place,
    ) -> Option<()> {
        for (arg, &slot) in args.iter_mut().zip(slots) {
            let ArgumentValue::Braces(source) = arg.value else {
                continue;
            };
            let shape = substitute(param(sig, slot), explicit.unwrap_or(&Type::Unknown));
            let value = self.first_look(source, place, shape.as_ref())?;
            arg.value = if self.unknown(&value.ty) {
                ArgumentValue::Open(source, value.ty)
            } else {
                ArgumentValue::Checked(value)
            };
        }
        Some(())
    }

    /// The errors inside braces come before an error of the call, as far as
    /// they do not need the type of the parameter.
    fn values_in_braces(&mut self, args: &[Argument<'_>], place: Place) -> Option<()> {
        for arg in args {
            if let ArgumentValue::Braces(source) = arg.value
                && let ast::Expr::Record(fields) = expr::ungroup(source)
            {
                for field in &fields.fields {
                    self.first_look(&field.value, place, None)?;
                }
            }
        }
        Some(())
    }
}

fn supported(function: &Function, sig: &Signature) -> bool {
    let name = function.name.as_str();
    if name == "sortBy" {
        return function.rule.as_deref() == Some("sortBy")
            && sig.returns == "list[T]"
            && !sig.returns_missing
            && matches!(sig.parameters.as_slice(), [t] if !t.explicit && t.name == "T" && t.constraint.as_deref() == Some("record"))
            && matches!(sig.arguments.as_slice(), [items, field]
                if items.name == "items" && items.ty == "list[T]"
                && field.name == "field" && field.ty == "string")
            && sig.arguments.iter().all(|a| {
                !a.lazy
                    && !a.missing
                    && !a.named
                    && !a.variadic
                    && a.default.is_none()
                    && a.format.is_none()
                    && a.minimum.is_none()
                    && a.maximum.is_none()
            });
    }
    // The checker gives the result the mark (language.md, section 24.4).
    if name == "expose" {
        return function.rule.as_deref() == Some("expose")
            && sig.returns == "T"
            && !sig.returns_missing
            && matches!(sig.parameters.as_slice(), [t] if !t.explicit && t.name == "T" && t.constraint.is_none())
            && matches!(sig.arguments.as_slice(), [value]
                if value.ty == "T" && !value.lazy && !value.missing && !value.named
                && !value.variadic && value.default.is_none() && value.format.is_none());
    }
    if function.rule.is_some() {
        return false;
    }
    if matches!(name, "json" | "yaml") {
        let [item, tail @ ..] = sig.arguments.as_slice() else {
            return false;
        };
        return !sig.returns_missing
            && sig.returns == "string"
            && matches!(sig.parameters.as_slice(), [t] if !t.explicit && t.name == "T" && t.constraint.as_deref() == Some("serializable"))
            && !sig
                .arguments
                .iter()
                .any(|a| a.lazy || a.missing || a.variadic || a.format.is_some())
            && item.ty == "T"
            && !item.named
            && item.default.is_none()
            && matches!((name, tail), ("yaml", []) | ("json", [_]))
            && tail.iter().all(|indent| {
                indent.ty == "int"
                    && indent.named
                    && indent.default.as_deref() == Some("0")
                    && indent.minimum == Some(0)
                    && indent.maximum == Some(16)
            });
    }
    sig.returns_missing == matches!(name, "at" | "first" | "last")
        && sig.parameters.iter().all(|p| {
            p.name == "T"
                && !p.explicit
                && matches!(
                    p.constraint.as_deref(),
                    None | Some("comparable" | "ordered")
                )
        })
        && sig.arguments.iter().all(|a| {
            !a.lazy
                && !a.missing
                && a.default.is_none()
                && a.maximum.is_none()
                && a.format.is_none()
        })
}

// Named arguments can identify one overload by themselves. While both
// signatures of at are possible, only a list literal identifies its form.
fn hints(
    call: &ast::Call,
    args: &[Argument<'_>],
    function: &Function,
    t: &Type,
) -> Vec<Option<Type>> {
    let mut bound = function.signatures.iter().filter_map(|sig| {
        Checker::bind_inputs(call, sig, args)
            .ok()
            .map(|slots| (sig, slots))
    });
    let Some((sig, slots)) = bound.next() else {
        return Vec::new();
    };
    let ambiguous = bound.next().is_some();
    args.iter()
        .zip(slots)
        .map(|(arg, i)| {
            let form = param(sig, i);
            if ambiguous
                && !(form.starts_with("list[")
                    && matches!(arg.value, ArgumentValue::Source(source) if list_literal(source)))
            {
                return None;
            }
            substitute(form, t)
        })
        .collect()
}

fn list_literal(e: &ast::Expr) -> bool {
    match e {
        ast::Expr::List { .. } => true,
        ast::Expr::Paren { inner, .. } => list_literal(inner),
        _ => false,
    }
}

/// A variadic parameter describes the entire tail of the argument array.
fn param(sig: &Signature, index: usize) -> &str {
    &sig.arguments[index.min(sig.arguments.len() - 1)].ty
}

fn substitute(form: &str, t: &Type) -> Option<Type> {
    Some(match form {
        "T" => t.clone(),
        "list[T]" => Type::list(t.clone()),
        "list[list[T]]" => Type::list(Type::list(t.clone())),
        "map[T]" => Type::map(t.clone()),
        "list[string]" => Type::list(Type::String),
        "string" => Type::String,
        "int" => Type::Int,
        _ => return None,
    })
}

fn extract<'a>(form: &str, ty: &'a Type) -> Option<&'a Type> {
    match (form, ty) {
        // Every part of an unknown type is unknown.
        ("T", t) | (_, t @ Type::Unknown) => Some(t),
        ("list[T]", Type::List(t)) | ("map[T]", Type::Map(t)) => Some(t),
        ("list[list[T]]", Type::List(t)) => extract("list[T]", t),
        _ => None,
    }
}

fn accepts(checker: &Checker<'_>, form: &str, arg: &Argument<'_>, explicit: Option<&Type>) -> bool {
    match &arg.value {
        // Empty braces fit every map type and every record type.
        ArgumentValue::Open(_, Type::Unknown) | ArgumentValue::Braces(_) => {
            form.starts_with("map[")
                || (form == "T"
                    && explicit
                        .is_none_or(|t| matches!(t, Type::Map(_) | Type::Record(_) | Type::Any)))
        }
        ArgumentValue::Checked(Expr { ty, .. }) | ArgumentValue::Open(_, ty) => {
            let ty = expr::required(ty);
            match form {
                "int" => ty == &Type::Int,
                "string" => ty == &Type::String,
                _ => extract(form, ty)
                    .is_some_and(|item| explicit.is_none_or(|t| checker.assignable(item, t))),
            }
        }
        // A decimal literal.
        ArgumentValue::Source(_) => {
            form == "int"
                || (form == "T" && explicit.is_none_or(|t| matches!(t, Type::Int | Type::Float)))
        }
        ArgumentValue::Invalid => false,
    }
}
