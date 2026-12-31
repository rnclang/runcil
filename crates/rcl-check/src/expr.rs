//! Expressions: names, types, presence and the plan nodes.

mod call;
mod common;
mod construction;
pub(super) use construction::default_expr;
mod open;
pub(crate) use open::{Peers, needs_type};
mod presence;
mod selection;

use rcl_diag::{Code, Span};
use rcl_plan::{BinaryOp, Each, Expr, ExprKind, Field, Level, RecordType, Type, VarId, VarKind};
use rcl_syntax::ast::{self, BinOp, Piece};

use crate::stream::Streams;
use crate::{Checker, Decl, PREDECLARED, Place};

/// A field of a predeclared record names one parameter. Keep its key
/// until the caller knows whether this is a parameter dependency.
pub(super) enum Read<'e> {
    Name(&'e str),
    Field(&'e str, &'e str),
    Index(&'e str, &'e ast::Expr),
}

/// The names that an expression reads at its roots, with repetitions.
pub(super) fn names<'e>(checker: &mut Checker, expr: &'e ast::Expr, out: &mut Vec<Read<'e>>) {
    value_names(checker, expr, None, out);
}

fn string_names<'e>(checker: &mut Checker, s: &'e ast::Str, out: &mut Vec<Read<'e>>) {
    for piece in &s.pieces {
        match piece {
            Piece::Name(id) => out.push(Read::Name(&id.name)),
            Piece::Insert { expr, .. } | Piece::Fragments { expr, .. } => names(checker, expr, out),
            Piece::Text { .. } | Piece::Escape { .. } => {}
        }
    }
}

/// A map reads its keys as expressions. Record labels create no dependency.
/// Propagate the element type through nested blocks and collect items.
fn field_names<'e>(
    checker: &mut Checker,
    fields: &'e ast::Fields,
    ty: Option<&Type>,
    out: &mut Vec<Read<'e>>,
) {
    if let Some(fwd) = &fields.forward {
        names(checker, &fwd.source, out);
    }
    let shape = ty.map(required);
    let element = match shape {
        Some(Type::Map(element)) => Some(element.as_ref()),
        _ => None,
    };
    let record = shape.and_then(Type::record);
    for field in &fields.fields {
        if element.is_some() {
            match &field.key {
                ast::Key::Name(_) => {}
                ast::Key::Str(s) => string_names(checker, s, out),
            }
        }
        let expected = element.cloned().or_else(|| {
            let record = checker.records.get(record?)?;
            let key = match &field.key {
                ast::Key::Name(id) => &id.name,
                ast::Key::Str(s) => &s.literal()?,
            };
            record
                .fields
                .iter()
                .find(|f| f.name == *key)
                .map(|f| f.ty.clone())
        });
        value_names(checker, &field.value, expected.as_ref(), out);
    }
}

/// The elements of a list read their names with the element type of the
/// list, if one is expected.
fn element_names<'e>(
    checker: &mut Checker,
    items: impl Iterator<Item = &'e ast::Expr>,
    expected: Option<&Type>,
    out: &mut Vec<Read<'e>>,
) {
    let item = match expected.map(required) {
        Some(Type::List(t)) => Some(t.as_ref()),
        _ => None,
    };
    for value in items {
        value_names(checker, value, item, out);
    }
}

/// A map of values without a known type.
static ANY_MAP: std::sync::LazyLock<Type> = std::sync::LazyLock::new(|| Type::map(Type::Unknown));

/// Whether the function takes a map as its argument at `index`, or as the
/// one with the name `label`. The keys of braces there can insert values.
fn takes_map(
    checker: &Checker,
    call: &ast::Call,
    index: usize,
    label: Option<&ast::Ident>,
) -> bool {
    let name = call.name();
    let function = checker.contracts.iter().find_map(|c| c.function(&name));
    function.is_some_and(|function| {
        function.signatures.iter().any(|sig| {
            match label {
                Some(label) => sig.arguments.iter().find(|arg| arg.name == label.name),
                None => sig
                    .arguments
                    .get(index)
                    .or_else(|| sig.arguments.last().filter(|arg| arg.variadic)),
            }
            .is_some_and(|arg| arg.ty.starts_with("map["))
        })
    })
}

/// The arguments of a call without the first `skip`. A stage of a pipeline
/// gets its first argument from the left, so `offset` is 1 there.
fn argument_names<'e>(
    checker: &mut Checker,
    call: &'e ast::Call,
    skip: usize,
    offset: usize,
    out: &mut Vec<Read<'e>>,
) {
    for (index, arg) in call.args.iter().enumerate().skip(skip) {
        let map = takes_map(checker, call, index + offset, arg.name.as_ref());
        value_names(
            checker,
            &arg.value,
            map.then_some(&ANY_MAP).map(|t| &**t),
            out,
        );
    }
}

fn parameter_record(mut expr: &ast::Expr) -> Option<&ast::Ident> {
    while let ast::Expr::Paren { inner, .. } = expr {
        expr = inner;
    }
    match expr {
        ast::Expr::Name(root) if matches!(root.name.as_str(), "args" | "params") => Some(root),
        _ => None,
    }
}

fn value_names<'e>(
    checker: &mut Checker,
    expr: &'e ast::Expr,
    expected: Option<&Type>,
    out: &mut Vec<Read<'e>>,
) {
    match expr {
        ast::Expr::Name(id) => out.push(Read::Name(&id.name)),
        ast::Expr::Pipeline { input, stages, .. } => {
            let map = stages
                .first()
                .is_some_and(|stage| takes_map(checker, &stage.call, 0, None));
            value_names(checker, input, map.then_some(&ANY_MAP).map(|t| &**t), out);
            for stage in stages {
                argument_names(checker, &stage.call, 0, 1, out);
            }
        }
        ast::Expr::Field { base, name, .. } => match parameter_record(base) {
            Some(root) => out.push(Read::Field(&root.name, &name.name)),
            None => names(checker, base, out),
        },
        ast::Expr::Index { base, index, .. } => {
            if let Some(root) = parameter_record(base) {
                out.push(Read::Index(&root.name, index));
            } else {
                names(checker, base, out);
            }
            names(checker, index, out);
        }
        ast::Expr::Call(call) => {
            let first = usize::from(call.path.len() == 1 && call.path[0].name == "render");
            argument_names(checker, call, first, 0, out);
        }
        ast::Expr::Str(s) => string_names(checker, s, out),
        ast::Expr::List { items, .. } => element_names(checker, items.iter(), expected, out),
        ast::Expr::Elements(block) => element_names(checker, block.values(), expected, out),
        ast::Expr::Fields(fields) | ast::Expr::Record(fields) => {
            field_names(checker, fields, expected, out);
        }
        ast::Expr::Construct(construct) => {
            // A type argument can turn a field into a map, whose quoted
            // keys can read names.
            let ty = checker.probe(|c| c.type_name(&construct.ty));
            match &construct.body {
                ast::Body::Braces(fields) | ast::Body::Fields(fields) => {
                    field_names(checker, fields, ty.as_ref(), out);
                }
                ast::Body::Elements(block) => {
                    element_names(checker, block.values(), ty.as_ref(), out);
                }
            }
        }
        ast::Expr::Match(value) => {
            names(checker, &value.subject, out);
            for arm in &value.arms {
                value_names(checker, &arm.value, expected, out);
            }
        }
        ast::Expr::Collect(collect) => {
            // The check reads no tree with a syntax error, so each and item
            // are there.
            let (Some(each), Some(value)) = (&collect.each, &collect.item) else {
                return;
            };
            names(checker, &each.items, out);
            let local: Vec<&str> = each.names.iter().map(|n| n.name.as_str()).collect();
            let mut body = Vec::new();
            if let Some((_, when)) = &collect.when {
                names(checker, when, &mut body);
            }
            if let Some((_, key)) = &collect.key {
                names(checker, key, &mut body);
            }
            let item = match expected.map(required) {
                Some(Type::List(t) | Type::Map(t)) => Some(t.as_ref()),
                _ => None,
            };
            match &**value {
                ast::ArgValue::Expr(expr) => value_names(checker, expr, item, &mut body),
                ast::ArgValue::Fields(fields) => field_names(checker, fields, item, &mut body),
            }
            out.extend(
                body.into_iter()
                    .filter(|read| !matches!(read, Read::Name(name) if local.contains(name))),
            );
        }
        ast::Expr::Paren { inner, .. } => value_names(checker, inner, expected, out),
        ast::Expr::Not { operand, .. }
        | ast::Expr::Negative { operand, .. }
        | ast::Expr::Test { operand, .. } => names(checker, operand, out),
        ast::Expr::Conditional {
            value,
            condition,
            fallback,
            ..
        } => {
            value_names(checker, value, expected, out);
            names(checker, condition, out);
            value_names(checker, fallback, expected, out);
        }
        ast::Expr::Binary { left, right, .. } => {
            names(checker, left, out);
            names(checker, right, out);
        }
        ast::Expr::Int(_)
        | ast::Expr::Float(_)
        | ast::Expr::Duration(_)
        | ast::Expr::Bool(..)
        | ast::Expr::Null(_)
        | ast::Expr::Embed(_) => {}
    }
}

/// Indices of the declarations in the same group that an expression reads.
pub(super) fn dependencies(
    checker: &mut Checker,
    expr: &ast::Expr,
    indices: &std::collections::HashMap<&str, usize>,
) -> Vec<usize> {
    dependencies_within(checker, expr, indices, &[])
}

/// Like [dependencies], for an expression in the scope of the names of an
/// `each`, which hide the declarations of the group.
pub(super) fn dependencies_within(
    checker: &mut Checker,
    expr: &ast::Expr,
    indices: &std::collections::HashMap<&str, usize>,
    local: &[ast::Ident],
) -> Vec<usize> {
    let mut references = Vec::new();
    names(checker, expr, &mut references);
    references
        .iter()
        .filter_map(|read| match read {
            Read::Name(name) if !local.iter().any(|id| id.name == *name) => {
                indices.get(name).copied()
            }
            Read::Name(_) | Read::Field(..) | Read::Index(..) => None,
        })
        .collect()
}

/// The first name or call of `render` in an expression: the position of
/// `RCL2208` where a constant expression is required (language.md, 8.10).
pub(super) fn first_variable(expr: &ast::Expr) -> Option<Span> {
    let mut found = Vec::new();
    let mut pending = vec![expr];
    while let Some(expr) = pending.pop() {
        match expr {
            ast::Expr::Name(id) => found.push(id.span),
            ast::Expr::Str(s) => string_variables(s, &mut found, &mut pending),
            ast::Expr::Call(call) => call_variables(call, &mut found, &mut pending),
            ast::Expr::Embed(file) => found.push(file.span),
            ast::Expr::Pipeline { input, stages, .. } => {
                pending.push(input);
                for stage in stages {
                    call_variables(&stage.call, &mut found, &mut pending);
                }
            }
            ast::Expr::Collect(collect) => {
                pending.extend(collect.each.iter().map(|each| &each.items));
                pending.extend(collect.when.iter().map(|(_, e)| e));
                pending.extend(collect.key.iter().map(|(_, e)| e));
                match collect.item.as_deref() {
                    Some(ast::ArgValue::Expr(item)) => pending.push(item),
                    Some(ast::ArgValue::Fields(fields)) => {
                        field_variables(fields, &mut found, &mut pending);
                    }
                    None => {}
                }
            }
            ast::Expr::Match(value) => {
                pending.push(&value.subject);
                pending.extend(value.arms.iter().map(|arm| &arm.value));
            }
            ast::Expr::Fields(fields) | ast::Expr::Record(fields) => {
                field_variables(fields, &mut found, &mut pending);
            }
            ast::Expr::Construct(construct) => match &construct.body {
                ast::Body::Braces(fields) | ast::Body::Fields(fields) => {
                    field_variables(fields, &mut found, &mut pending);
                }
                ast::Body::Elements(block) => pending.extend(block.values()),
            },
            ast::Expr::Index { base, index, .. } => {
                pending.push(base);
                pending.push(index);
            }
            ast::Expr::Elements(block) => pending.extend(block.values()),
            ast::Expr::List { items, .. } => pending.extend(items),
            ast::Expr::Field { base: operand, .. }
            | ast::Expr::Paren { inner: operand, .. }
            | ast::Expr::Not { operand, .. }
            | ast::Expr::Negative { operand, .. }
            | ast::Expr::Test { operand, .. } => pending.push(operand),
            ast::Expr::Conditional {
                value,
                condition,
                fallback,
                ..
            } => pending.extend([value.as_ref(), condition, fallback]),
            ast::Expr::Binary { left, right, .. } => pending.extend([left.as_ref(), right]),
            ast::Expr::Int(_)
            | ast::Expr::Float(_)
            | ast::Expr::Duration(_)
            | ast::Expr::Bool(..)
            | ast::Expr::Null(_) => {}
        }
    }
    found.into_iter().min_by_key(|span| span.start)
}

/// A call of `render` is not constant. Its first argument names a template.
fn call_variables<'e>(
    call: &'e ast::Call,
    found: &mut Vec<Span>,
    pending: &mut Vec<&'e ast::Expr>,
) {
    let render = call.path.len() == 1 && call.path[0].name == "render";
    if render {
        found.push(call.path[0].span);
    }
    pending.extend(
        call.args
            .iter()
            .skip(usize::from(render))
            .map(|arg| &arg.value),
    );
}

fn string_variables<'e>(s: &'e ast::Str, found: &mut Vec<Span>, pending: &mut Vec<&'e ast::Expr>) {
    for piece in &s.pieces {
        match piece {
            Piece::Name(id) => found.push(id.span),
            Piece::Insert { expr, .. } | Piece::Fragments { expr, .. } => pending.push(expr),
            Piece::Text { .. } | Piece::Escape { .. } => {}
        }
    }
}

fn field_variables<'e>(
    fields: &'e ast::Fields,
    found: &mut Vec<Span>,
    pending: &mut Vec<&'e ast::Expr>,
) {
    pending.extend(fields.forward.iter().map(|forward| &forward.source));
    for field in &fields.fields {
        if let ast::Key::Str(key) = &field.key {
            string_variables(key, found, pending);
        }
        pending.push(&field.value);
    }
}

/// The text of the type for a message.
fn show(ty: &Type) -> String {
    ty.source_name()
}

/// Whether a value of the type can be inserted into a string.
pub(crate) fn insertable(ty: &Type) -> bool {
    ty.scalar()
}

impl Checker<'_> {
    /// Resolve a dependency without reporting errors until the full
    /// check. A failed instance caches only its first diagnostic, so
    /// discard new failures together with the probe's diagnostics.
    pub(super) fn probe<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.diags.len();
        let saved = std::mem::take(&mut self.failed_instances);
        let result = f(self);
        self.failed_instances = saved;
        self.diags.truncate(before);
        result
    }

    /// An expression in a place that requires a present value that is not
    /// null, of the type `expected` if it is given.
    pub(crate) fn value(
        &mut self,
        expr: &ast::Expr,
        place: Place,
        expected: Option<&Type>,
    ) -> Option<Expr> {
        let value = self.expr(expr, place, expected)?;
        self.fits(expr.span(), value, expected)
    }

    /// An argument of the type `ty`, `bytes` or `bytes?`, with the marker
    /// `utf8` also accepts a string. Apply the conversion once to the
    /// complete argument, including a default.
    pub(super) fn utf8_input(
        &mut self,
        expr: &ast::Expr,
        place: Place,
        ty: &Type,
        required: bool,
    ) -> Option<Expr> {
        // A byte context can infer a generic result such as first([]).
        // Probe in an isolated checker: string expressions must retain their
        // own type so the complete argument is encoded only once below.
        let mut hinted = self.clone();
        let inferred = hinted.optional(expr, place, Some(&Type::Bytes));
        let value = if inferred.as_ref().is_some_and(|v| v.ty == Type::Bytes)
            && hinted.diags.len() == self.diags.len()
        {
            *self = hinted;
            inferred?
        } else {
            self.optional(expr, place, None)?
        };
        let span = ungroup(expr).span();
        if !matches!(
            self::required(&value.ty),
            Type::String | Type::Bytes | Type::Null
        ) {
            self.error(Code::TypeMismatch, span, "expected bytes or a string");
            return None;
        }
        self.wrap_argument(value, span, required, |checker, value| {
            // A value that already has the type stays, also a null.
            if checker.assignable(&value.ty, ty) {
                return Some(value);
            }
            let value = checker.fits(span, value, None)?;
            Some(Expr {
                at: value.at.clone(),
                ty: Type::Bytes,
                level: Level::Public,
                kind: ExprKind::Call {
                    function: "convert".into(),
                    args: vec![value],
                    argument_indices: Vec::new(),
                },
            })
        })
    }

    pub(crate) fn assignable(&self, source: &Type, target: &Type) -> bool {
        source.widens_to(target) || source.assignable_to(target, |name| self.records.get(name))
    }

    /// Reports `RCL2304` for a value that can be null and `RCL2301` for one
    /// that is not of the type `expected`.
    pub(super) fn fits(
        &mut self,
        span: Span,
        mut value: Expr,
        expected: Option<&Type>,
    ) -> Option<Expr> {
        // A type that is not known yet refuses nothing.
        let expected = expected.filter(|ty| !self.unknown(ty));
        if let Some(want) = expected
            && self.assignable(&value.ty, want)
        {
            if *required(want) == Type::Stream {
                value = self.encoded(value, want);
            }
            widen(&mut value, want);
            return Some(value);
        }
        if value.ty == Type::Null
            || matches!(&value.ty, Type::Nullable(inner) if expected.is_none_or(|e| self.assignable(inner, e)))
        {
            self.error(Code::NullValueRead, span, "the value can be null");
            return None;
        }
        match expected {
            Some(want) if value.ty != *want => {
                self.error(
                    Code::TypeMismatch,
                    span,
                    format!(
                        "a value of the type {} is expected, not {}",
                        show(want),
                        show(&value.ty)
                    ),
                );
                None
            }
            _ => Some(value),
        }
    }

    /// A present value. The caller decides whether null is allowed.
    pub(crate) fn expr(
        &mut self,
        expr: &ast::Expr,
        place: Place,
        expected: Option<&Type>,
    ) -> Option<Expr> {
        let value = self.optional(expr, place, expected)?;
        self.require_present(value, ungroup(expr).span())
    }

    /// Check an expression where a missing result is meaningful. Nested
    /// operands still follow the rules of their own operators.
    pub(crate) fn optional(
        &mut self,
        expr: &ast::Expr,
        place: Place,
        expected: Option<&Type>,
    ) -> Option<Expr> {
        let value = self.unrefined(expr, place, expected)?;
        let value = self.narrow(value);
        Some(self.one_line(ungroup(expr).span(), value))
    }

    // Only the literal itself can acquire a different type, through any
    // parentheses and at most one minus sign (language.md, section 8.5).
    fn decimal(&self, source: &ast::Expr) -> bool {
        let mut expr = ungroup(source);
        if let ast::Expr::Negative { operand, .. } = expr {
            expr = ungroup(operand);
        }
        matches!(expr, ast::Expr::Int(span) if !self.source.text()[span.start as usize..span.end as usize].starts_with("0o"))
    }

    fn operands(
        &mut self,
        left: &ast::Expr,
        right: &ast::Expr,
        place: Place,
    ) -> Option<(Expr, Expr)> {
        // Defer reading a decimal magnitude until its peer supplies the type.
        // This also admits a large decimal that fits a finite float but not int.
        let reverse = self.decimal(left) && !self.decimal(right);
        let (first, second) = if reverse {
            (right, left)
        } else {
            (left, right)
        };
        let first = self.optional(first, place, None)?;
        let float = required(&first.ty) == &Type::Float && self.decimal(second);
        let second = self.optional(second, place, float.then_some(&Type::Float))?;
        Some(if reverse {
            (second, first)
        } else {
            (first, second)
        })
    }

    /// A part of an expression is a place for data unless its parent
    /// passes its own place on: a choice and parentheses do
    /// (network.md, section 10.3).
    fn unrefined(
        &mut self,
        expr: &ast::Expr,
        place: Place,
        expected: Option<&Type>,
    ) -> Option<Expr> {
        let streams = std::mem::take(&mut self.streams);
        let peers = std::mem::take(&mut self.peers);
        let value = self.unrefined_kind(expr, place, expected, streams, peers)?;
        let choice = matches!(
            expr,
            ast::Expr::Paren { .. }
                | ast::Expr::Conditional { .. }
                | ast::Expr::Match(_)
                | ast::Expr::Binary {
                    op: BinOp::Coalesce,
                    ..
                }
        );
        if !choice {
            self.stream_place(expr.span(), &value, streams)?;
        }
        Some(value)
    }

    fn unrefined_kind(
        &mut self,
        expr: &ast::Expr,
        place: Place,
        expected: Option<&Type>,
        streams: Streams,
        peers: Peers,
    ) -> Option<Expr> {
        let at = self.pos(expr.span());
        let node = |ty: Type, kind: ExprKind| {
            Some(Expr {
                ty,
                at: at.clone(),
                level: Level::Public,
                kind,
            })
        };
        let wants_float = expected.map(required) == Some(&Type::Float);
        match expr {
            ast::Expr::Int(span) if wants_float && self.decimal(expr) => self.float_literal(*span),
            ast::Expr::Int(span) => {
                let text = &self.source.text()[span.start as usize..span.end as usize];
                let value = match text.strip_prefix("0o") {
                    Some(octal) => i64::from_str_radix(octal, 8),
                    None => text.parse(),
                };
                match value {
                    Ok(value) => node(Type::Int, ExprKind::Int { value }),
                    Err(_) => {
                        self.error(
                            Code::ConstantOutOfRange,
                            *span,
                            "the integer is outside the range of int",
                        );
                        None
                    }
                }
            }
            ast::Expr::Bool(value, _) => node(Type::Bool, ExprKind::Bool { value: *value }),
            ast::Expr::Null(_) => node(Type::Null, ExprKind::Null),
            ast::Expr::Float(span) => self.float_literal(*span),
            ast::Expr::Duration(span) => {
                let text = &self.source.text()[span.start as usize..span.end as usize];
                if let Some(nanos) = rcl_fold::parse_duration(text) {
                    node(Type::Duration, ExprKind::Duration { nanos })
                } else {
                    self.error(
                        Code::ConstantOutOfRange,
                        *span,
                        "the duration must fit in whole nanoseconds",
                    );
                    None
                }
            }
            ast::Expr::Str(s) => self.string(s, place),
            ast::Expr::Name(id) => self.name(id, place),
            ast::Expr::Call(call) => self.call_expr(call, place, expected, &peers),
            ast::Expr::Embed(file) if place == Place::FieldDefault => {
                self.error(
                    Code::NotConstant,
                    file.span,
                    "a field default is a constant, and a file of the project is none",
                );
                None
            }
            ast::Expr::Embed(file) => self.embedded(file),
            ast::Expr::Pipeline { input, stages, .. } => {
                self.pipeline(input, stages, place, expected, &peers)
            }
            ast::Expr::Index {
                base,
                index,
                brackets,
            } => self.index(expr, base, index, *brackets, place),
            ast::Expr::Field { base, dot, name } => self.field(expr, base, *dot, name, place),
            ast::Expr::List { items, span } => {
                self.list(items.iter(), *span, place, expected.map(required), &peers)
            }
            ast::Expr::Elements(block) => self.list(
                block.values(),
                block.span,
                place,
                expected.map(required),
                &peers,
            ),
            ast::Expr::Fields(fields) | ast::Expr::Record(fields) => {
                self.fields_among(fields, place, expected.map(required), &peers)
            }
            ast::Expr::Construct(construct) => self.construct(construct, place),
            ast::Expr::Match(value) => self.match_value(value, place, expected, streams, &peers),
            ast::Expr::Collect(collect) => {
                self.collect(collect, place, expected.map(required), &peers)
            }
            ast::Expr::Paren { inner, .. } => {
                self.streams = streams;
                self.peers = peers;
                let value = self.optional(inner, place, expected)?;
                match expected {
                    // The innermost part that does not fit is reported.
                    Some(want)
                        if value.ty != *want
                            && !is_nullable_of(&value.ty, want)
                            && !self.unknown(want) =>
                    {
                        self.fits(inner.span(), value, expected)
                    }
                    _ => Some(value),
                }
            }
            ast::Expr::Negative { op, operand } => {
                // A direct minus is part of the one exceptional magnitude
                // whose positive counterpart cannot be represented.
                let as_float = wants_float && self.decimal(expr);
                if !as_float && let ast::Expr::Int(span) = operand.as_ref() {
                    let text = &self.source.text()[span.start as usize..span.end as usize];
                    if text == "9223372036854775808" {
                        return node(Type::Int, ExprKind::Int { value: i64::MIN });
                    }
                }
                let arg = self.optional(operand, place, as_float.then_some(&Type::Float))?;
                if !matches!(
                    required(&arg.ty),
                    Type::Int | Type::Float | Type::Duration | Type::Null
                ) {
                    self.error(
                        Code::InvalidOperands,
                        *op,
                        format!("- is not defined for {}", show(&arg.ty)),
                    );
                    return None;
                }
                let arg = self.require_present(arg, ungroup(operand).span())?;
                let arg = self.fits(operand.span(), arg, None)?;
                node(
                    arg.ty.clone(),
                    ExprKind::Neg {
                        operand: Box::new(arg),
                    },
                )
            }
            ast::Expr::Conditional {
                value,
                condition,
                fallback,
                keyword,
                ..
            } => {
                let condition = self.value(condition, place, Some(&Type::Bool))?;
                let branches = [value.as_ref(), fallback.as_ref()];
                let [value, fallback]: [Expr; 2] = self
                    .common_values(
                        branches.into_iter(),
                        place,
                        expected,
                        Some(&condition),
                        streams,
                        &peers,
                    )?
                    .try_into()
                    .ok()?;
                Some(Expr {
                    at: self.pos(*keyword),
                    ty: value.ty.clone(),
                    level: Level::Public,
                    kind: ExprKind::Conditional {
                        condition: Box::new(condition),
                        value: Box::new(value),
                        fallback: Box::new(fallback),
                    },
                })
            }
            ast::Expr::Test {
                operand, op, test, ..
            } => self.presence_test(*op, test, operand, place),
            ast::Expr::Not { operand, .. } => {
                let operand = self.value(operand, place, Some(&Type::Bool))?;
                node(
                    Type::Bool,
                    ExprKind::Not {
                        operand: Box::new(operand),
                    },
                )
            }
            ast::Expr::Binary {
                op,
                op_span,
                left,
                right,
            } => self.binary(*op, *op_span, left, right, place, expected, streams, &peers),
        }
    }

    fn float_literal(&mut self, span: Span) -> Option<Expr> {
        let text = &self.source.text()[span.start as usize..span.end as usize];
        if let Some(value) = rcl_fold::parse_float(text) {
            Some(Expr {
                at: self.pos(span),
                ty: Type::Float,
                level: Level::Public,
                kind: ExprKind::Float {
                    bits: value.to_bits(),
                },
            })
        } else {
            self.error(
                Code::ConstantOutOfRange,
                span,
                "the literal is outside the range of float",
            );
            None
        }
    }

    #[allow(clippy::too_many_arguments)] // The operands and what their place says.
    fn binary(
        &mut self,
        op: BinOp,
        op_span: Span,
        left: &ast::Expr,
        right: &ast::Expr,
        place: Place,
        expected: Option<&Type>,
        streams: Streams,
        peers: &Peers,
    ) -> Option<Expr> {
        let at = self.pos(op_span);
        let build = |ty: Type, op: BinaryOp, left: Expr, right: Expr| {
            Some(Expr {
                ty,
                at: at.clone(),
                level: Level::Public,
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
            })
        };
        match op {
            BinOp::And | BinOp::Or => {
                let l = self.value(left, place, Some(&Type::Bool));
                let mark = self.facts.len();
                if let Some(test) = &l {
                    self.assume(test, op == BinOp::And);
                }
                let r = self.value(right, place, Some(&Type::Bool));
                self.facts.truncate(mark);
                let op = if op == BinOp::And {
                    BinaryOp::And
                } else {
                    BinaryOp::Or
                };
                build(Type::Bool, op, l?, r?)
            }
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge => {
                let (l, r) = self.operands(left, right, place)?;
                let Some((operation, ty)) = arithmetic(op, &l.ty, &r.ty) else {
                    self.error(
                        Code::InvalidOperands,
                        op_span,
                        format!(
                            "{} is not defined for {} and {}",
                            op.text(),
                            show(&l.ty),
                            show(&r.ty)
                        ),
                    );
                    return None;
                };
                // An invalid operation wins over absence, and either
                // missing operand wins over a nullable one (section 8.5).
                let l = self.require_present(l, ungroup(left).span())?;
                let r = self.require_present(r, ungroup(right).span())?;
                let l = self.fits(left.span(), l, None)?;
                let r = self.fits(right.span(), r, None)?;
                build(ty, operation, l, r)
            }
            BinOp::Eq | BinOp::NotEq => {
                let (mut l, mut r) = self.compared(left, right, place)?;
                // Equality under any compares maps of present fields. Keep
                // ordinary record equality structural and check it below.
                if l.ty == Type::Any && r.ty.contains_record() {
                    widen(&mut r, &Type::Any);
                } else if r.ty == Type::Any && l.ty.contains_record() {
                    widen(&mut l, &Type::Any);
                }
                if !l.ty.can_equal(&r.ty, |name| self.records.get(name)) {
                    self.error(
                        Code::InvalidOperands,
                        op_span,
                        format!("{} and {} cannot be compared", show(&l.ty), show(&r.ty)),
                    );
                    return None;
                }
                let l = self.require_present(l, ungroup(left).span())?;
                let r = self.require_present(r, ungroup(right).span())?;
                let op = if op == BinOp::Eq {
                    BinaryOp::Eq
                } else {
                    BinaryOp::Ne
                };
                build(Type::Bool, op, l, r)
            }
            BinOp::In | BinOp::NotIn => {
                let member = self.membership(op_span, left, right, place)?;
                if op == BinOp::In {
                    return Some(member);
                }
                Some(Expr {
                    at,
                    ty: Type::Bool,
                    level: Level::Public,
                    kind: ExprKind::Not {
                        operand: Box::new(member),
                    },
                })
            }
            BinOp::Coalesce => {
                self.coalesce([left, right], op_span, place, expected, streams, peers)
            }
        }
    }

    /// The operands of `==` and `!=`. One whose own type is unknown, such as
    /// `[]` and `{}`, gets the type of the other one. If both are unknown,
    /// the first is reported (language.md, section 4.11). Braces and a list
    /// in square brackets can take the type of the other operand too
    /// (section 8.8).
    fn compared(
        &mut self,
        left: &ast::Expr,
        right: &ast::Expr,
        place: Place,
    ) -> Option<(Expr, Expr)> {
        let (reverse, literal) = (self.decimal(left), self.decimal(right));
        // The operand that can take the type of the other one is the second.
        let swap = (reverse || open::written(left)) && !(literal || open::written(right));
        let (first, second) = if swap { (right, left) } else { (left, right) };
        let ordered = |a, b| if swap { (b, a) } else { (a, b) };
        let Some(mut a) = self.first_look(first, place, None) else {
            if open::written(second) {
                self.first_look(second, place, None);
            }
            return None;
        };
        if !open::written(first)
            && let Some(ty) = self.given(second, &a.ty)
        {
            let b = if ty == Type::Any {
                self.own_type_or_any(second, place)?
            } else {
                self.optional(second, place, Some(&ty))
                    .and_then(|b| self.fits(second.span(), b, Some(&ty)))?
            };
            return Some(ordered(a, b));
        }
        let float = required(&a.ty) == &Type::Float && (reverse || literal);
        let mut b = self.first_look(second, place, float.then_some(&Type::Float))?;
        let (open_a, open_b) = (self.unknown(&a.ty), self.unknown(&b.ty));
        if open_a {
            a = self.second_look(first, place, None, &b.ty)?;
            self.align_element(&mut a, required(&b.ty));
            a = self.fits(first.span(), a, Some(required(&b.ty)))?;
        }
        if open_b {
            b = self.second_look(second, place, None, &a.ty)?;
            self.align_element(&mut b, required(&a.ty));
            b = self.fits(second.span(), b, Some(required(&a.ty)))?;
        }
        Some(ordered(a, b))
    }

    /// Only a dynamic left operand can be absent or null throughout a
    /// chain. A string subscript and a dot read share the same operation.
    fn dynamic_read(&mut self, base: Expr, key: Expr, at: Span, key_span: Span) -> Option<Expr> {
        let op = match required(&key.ty) {
            Type::Int => BinaryOp::AnyIndex,
            Type::String => BinaryOp::AnyField,
            Type::Null => {
                self.error(Code::NullValueRead, key_span, "an index cannot be null");
                return None;
            }
            _ => {
                self.error(
                    Code::TypeMismatch,
                    key_span,
                    "an index into any must be a string or an integer",
                );
                return None;
            }
        };
        let key = self.require_present(key, key_span)?;
        let key = self.fits(key_span, key, None)?;
        Some(Expr {
            at: self.pos(at),
            ty: Type::Any,
            level: Level::Public,
            kind: ExprKind::Binary {
                op,
                left: Box::new(base),
                right: Box::new(key),
            },
        })
    }

    fn index(
        &mut self,
        whole: &ast::Expr,
        base: &ast::Expr,
        index: &ast::Expr,
        brackets: Span,
        place: Place,
    ) -> Option<Expr> {
        if parameter_record(base).is_some() {
            let key = self.record_key(index, place)?;
            return self.field(whole, base, brackets, &key, place);
        }
        self.streams = Streams::Base;
        let mut collection = self.optional(base, place, None)?;
        if matches!(required(&collection.ty), Type::Record(_)) {
            let key = self.record_key(index, place)?;
            return self.record_read(whole.span(), base, collection, &key);
        }
        if *required(&collection.ty) == Type::Any {
            widen(&mut collection, &Type::Any);
            let key = self.optional(index, place, None)?;
            return self.dynamic_read(collection, key, brackets, ungroup(index).span());
        }
        self.collection_read(base, collection, brackets, |checker, ty| {
            checker.value(index, place, Some(ty))
        })
    }

    /// Check the receiver before the index. A dot supplies a string literal
    /// directly, so both forms of a map read produce the same reference.
    fn collection_read(
        &mut self,
        base: &ast::Expr,
        collection: Expr,
        at: Span,
        index: impl FnOnce(&mut Self, &Type) -> Option<Expr>,
    ) -> Option<Expr> {
        let collection = self.require_present(collection, ungroup(base).span())?;
        let collection = self.fits(base.span(), collection, None)?;
        let (op, ty, key) = match &collection.ty {
            Type::List(item) => (BinaryOp::ListIndex, (**item).clone(), Type::Int),
            Type::Map(item) => (BinaryOp::MapIndex, (**item).clone(), Type::String),
            other => {
                self.error(
                    Code::InvalidOperands,
                    at,
                    format!("a value of type {other} cannot be indexed"),
                );
                return None;
            }
        };
        let offset = index(self, &key)?;
        Some(Expr {
            at: self.pos(at),
            ty,
            level: Level::Public,
            kind: ExprKind::Binary {
                op,
                left: Box::new(collection),
                right: Box::new(offset),
            },
        })
    }

    /// `left in right`. The check of a literal can check its elements twice,
    /// so an `in` inside another one keeps its result. Without that the time
    /// doubles with every level.
    fn membership(
        &mut self,
        op_span: Span,
        left: &ast::Expr,
        right: &ast::Expr,
        place: Place,
    ) -> Option<Expr> {
        let Some(known) = &self.memberships else {
            self.memberships = Some(crate::Memberships::default());
            let value = self.checked_membership(op_span, left, right, place);
            self.memberships = None;
            return value;
        };
        let key = std::ptr::from_ref(right) as usize;
        if let Some((value, diags)) = known.values.get(&key) {
            self.diags.extend(diags.iter().cloned());
            return value.clone();
        }
        let before = self.diags.len();
        let value = self.checked_membership(op_span, left, right, place);
        let diags = self.diags[before..].to_vec();
        if let Some(known) = &mut self.memberships {
            known.values.insert(key, (value.clone(), diags));
        }
        value
    }

    fn checked_membership(
        &mut self,
        op_span: Span,
        left: &ast::Expr,
        right: &ast::Expr,
        place: Place,
    ) -> Option<Expr> {
        // Braces, [] and an integer literal on the left need the element
        // type of the collection. In the opposite direction a literal list
        // gets the needle's type, unless its own elements are floats and the
        // needle is an integer literal (language.md, section 4.11).
        let literal = ungroup(right);
        let infer_needle = self.decimal(left)
            && (!matches!(literal, ast::Expr::List { .. })
                || self
                    .probe(|checker| checker.optional(right, place, None))
                    .is_some_and(|list| match &list.ty {
                        Type::List(item) => required(item) == &Type::Float,
                        _ => false,
                    }));
        let first = if infer_needle || open::braces(left) {
            None
        } else {
            Some(self.first_look(left, place, None)?)
        };
        let (needle, collection) = if let Some(needle) =
            first.filter(|needle| !self.unknown(&needle.ty) || is_empty_list(right))
        {
            // Both sides can be empty: then the first is reported.
            let needle = if self.unknown(&needle.ty) {
                self.optional(left, place, None)?
            } else {
                needle
            };
            let want = (matches!(literal, ast::Expr::List { .. }) && needle.ty != Type::Null)
                .then(|| Type::list(needle.ty.clone()));
            let collection = self.optional(right, place, want.as_ref())?;
            (needle, collection)
        } else {
            let collection = self.optional(right, place, None)?;
            let expected = match required(&collection.ty) {
                Type::List(item) => Some(item.as_ref()),
                _ => None,
            };
            (self.optional(left, place, expected)?, collection)
        };
        let (op, want) = match required(&collection.ty) {
            Type::List(item) => (BinaryOp::InList, item.as_ref()),
            Type::Map(_) => (BinaryOp::InMap, &Type::String),
            _ => {
                self.error(
                    Code::InvalidOperands,
                    op_span,
                    "membership requires a list or a map",
                );
                return None;
            }
        };
        if needle.ty != Type::Null && !self.assignable(required(&needle.ty), want) {
            self.error(
                Code::InvalidOperands,
                op_span,
                format!(
                    "a value of type {} cannot be tested for membership in {}",
                    needle.ty, collection.ty
                ),
            );
            return None;
        }
        let needle = self.require_present(needle, ungroup(left).span())?;
        let want = want.clone();
        let collection = self.require_present(collection, ungroup(right).span())?;
        let needle = self.fits(left.span(), needle, Some(&want))?;
        let collection = self.fits(right.span(), collection, None)?;
        Some(Expr {
            at: self.pos(op_span),
            ty: Type::Bool,
            level: Level::Public,
            kind: ExprKind::Binary {
                op,
                left: Box::new(needle),
                right: Box::new(collection),
            },
        })
    }

    fn list<'e>(
        &mut self,
        items: impl ExactSizeIterator<Item = &'e ast::Expr>,
        span: Span,
        place: Place,
        expected: Option<&Type>,
        peers: &Peers,
    ) -> Option<Expr> {
        let at = self.pos(span);
        let element = |ty: &Type| match ty {
            Type::List(item) => Some((**item).clone()),
            Type::Any => Some(Type::Any),
            _ => None,
        };
        let element = if items.len() == 0 && expected.is_none_or(|ty| self.unknown(ty)) {
            match self.type_of_empty(span, "[]", peers)? {
                Some(ty) => element(&ty),
                None => return Some(self.half_known(span, Type::list(Type::Unknown))),
            }
        } else {
            expected.and_then(element)
        };
        let out = self.common_values(
            items,
            place,
            element.as_ref(),
            None,
            Streams::None,
            &peers.element(),
        )?;
        // A list for an expected type of another kind does not fit as a
        // whole. The caller reports it.
        let ty = Type::list(
            out.first()
                .map(|v| v.ty.clone())
                .or(element)
                .unwrap_or(Type::String),
        );
        Some(Expr {
            ty,
            at,
            level: Level::Public,
            kind: ExprKind::List { items: out },
        })
    }

    /// Lists, match arms, conditional branches and the values of a map
    /// without a known type share the common type rules. The type of the
    /// values is unknown only if `peers` allows it.
    pub(crate) fn common_values<'a>(
        &mut self,
        items: impl ExactSizeIterator<Item = &'a ast::Expr>,
        place: Place,
        expected: Option<&Type>,
        condition: Option<&Expr>,
        streams: Streams,
        peers: &Peers,
    ) -> Option<Vec<Expr>> {
        // The type map[T] of a function that does not know T yet says that
        // braces are a map, and the values still need a common type.
        let shape = expected.filter(|ty| self.unknown(ty));
        let expected = expected.filter(|_| shape.is_none());
        let settled = peers
            .ty
            .as_ref()
            .filter(|ty| **ty != Type::Null && !self.unknown(ty));
        let mut out = Vec::with_capacity(items.len());
        let mut common = expected.cloned();
        // Direct decimal literals need no bindings. Resolve their magnitude
        // after the other parts have selected int or float.
        let mut only_literals = true;
        let mut failed = false;
        for (index, item) in items.enumerate() {
            let value = if expected.is_none() && self.decimal(item) {
                None
            } else {
                let mark = self.facts.len();
                if let Some(test) = condition {
                    self.assume(test, index == 0);
                }
                // Only a declared type constrains the following expressions.
                // An inferred int can still become int? when a later item is null.
                let hint = expected.filter(|ty| {
                    !matches!(ty, Type::Record(_))
                        || matches!(ungroup(item), ast::Expr::Fields(_) | ast::Expr::Record(_))
                });
                self.streams = streams;
                self.peers = Peers {
                    ty: settled.or(expected).cloned(),
                    open: expected.is_none(),
                };
                let value = match hint {
                    Some(ty) if condition.is_some() => self
                        .optional(item, place, Some(ty))
                        .and_then(|v| self.fits(item.span(), v, Some(ty))),
                    Some(ty) => self.value(item, place, Some(ty)),
                    _ if condition.is_some() => self.optional(item, place, shape),
                    _ => self.expr(item, place, shape),
                };
                self.facts.truncate(mark);
                let Some(value) = value else {
                    failed = true;
                    continue;
                };
                Some(value)
            };
            if expected.is_none() {
                let current = common.as_ref().map(required);
                let part = match &value {
                    Some(v) => &v.ty,
                    None if current == Some(&Type::Float) => &Type::Float,
                    None => &Type::Int,
                };
                if only_literals && required(part) == &Type::Float && current == Some(&Type::Int) {
                    common = Some(if matches!(common, Some(Type::Nullable(_))) {
                        Type::nullable(Type::Float)
                    } else {
                        Type::Float
                    });
                }
                only_literals &= value.is_none() || matches!(part, Type::Null | Type::Unknown);
                common = match &common {
                    None => Some(part.clone()),
                    Some(ty) => match self.common_type(ty, part, item.span()) {
                        Some(ty) => Some(ty),
                        None => {
                            self.error(
                                Code::TypeMismatch,
                                item.span(),
                                "the values have incompatible types",
                            );
                            failed = true;
                            continue;
                        }
                    },
                };
            }
            out.push((index, item, value));
        }
        if failed {
            return None;
        }
        let Some(mut common) = common else {
            return Some(Vec::new());
        };
        if self.unknown(&common) && peers.open {
            // The parts around this expression can still give the type.
            for (_, item, value) in &mut out {
                *value = Some(self.half_known(item.span(), common.clone()));
            }
            return Some(out.into_iter().filter_map(|(.., value)| value).collect());
        }
        if self.unknown(&common)
            && let Some(ty) = &peers.ty
            && let Some(ty) = self.common_type(&common, ty, out.first()?.1.span())
        {
            common = ty;
        }
        let mut values = Vec::with_capacity(out.len());
        for (index, item, value) in out {
            let value = match value {
                None => {
                    let hint = Some(&common).filter(|ty| !matches!(ty, Type::Null | Type::Unknown));
                    self.streams = streams;
                    values.push(self.value(item, place, hint)?);
                    continue;
                }
                Some(value) if self.unknown(&value.ty) => {
                    let mark = self.facts.len();
                    if let Some(test) = condition {
                        self.assume(test, index == 0);
                    }
                    self.streams = streams;
                    let value = self.second_look(item, place, shape, &common);
                    self.facts.truncate(mark);
                    let value = value?;
                    if condition.is_some() {
                        value
                    } else {
                        self.require_present(value, ungroup(item).span())?
                    }
                }
                Some(value) => value,
            };
            let mut value = value;
            if !self.align_element(&mut value, &common) {
                self.error(
                    Code::TypeMismatch,
                    item.span(),
                    "the values have incompatible types",
                );
                return None;
            }
            values.push(value);
        }
        Some(values)
    }

    /// Give a record literal the common type without changing evaluation
    /// order. Field access uses the indices of that type, including in
    /// nested records. Lists can themselves contain record literals.
    pub(crate) fn align_element(&self, value: &mut Expr, common: &Type) -> bool {
        if !self.assignable(&value.ty, common) {
            return false;
        }
        if *required(common) == Type::Stream {
            *value = self.encoded(
                std::mem::replace(
                    value,
                    Expr {
                        at: value.at.clone(),
                        ty: Type::Null,
                        level: Level::Public,
                        kind: ExprKind::Null,
                    },
                ),
                common,
            );
        }
        if value.ty.widens_to(common) {
            widen(value, common);
            return true;
        }
        if let Type::Nullable(inner) = common
            && self.align_element(value, inner)
        {
            widen(value, common);
            return true;
        }
        match (&mut value.kind, common) {
            (
                ExprKind::Record {
                    fields,
                    field_indices,
                    ..
                },
                Type::Record(target),
            ) => {
                let Some(source) = value.ty.record().and_then(|n| self.records.get(n)) else {
                    return false;
                };
                let Some(target) = self.records.get(target) else {
                    return false;
                };
                let by_name: std::collections::HashMap<_, _> = target
                    .fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| (f.name.as_str(), (i, f)))
                    .collect();
                let mut indices = Vec::with_capacity(fields.len());
                for (i, child) in fields.iter_mut().enumerate() {
                    let old = field_indices.get(i).map_or(i, |&n| n as usize);
                    let original = &source.fields[old];
                    let Some(&(index, field)) = by_name.get(original.name.as_str()) else {
                        return false;
                    };
                    if !self.align_element(child, &field.ty) {
                        return false;
                    }
                    indices.push(u32::try_from(index).expect("fewer than 2^32 fields"));
                }
                if indices.iter().enumerate().all(|(i, &v)| i == v as usize) {
                    indices.clear();
                }
                *field_indices = indices;
            }
            (
                ExprKind::Conditional {
                    value, fallback, ..
                },
                _,
            ) => {
                if !self.align_element(value, common) || !self.align_element(fallback, common) {
                    return false;
                }
            }
            (ExprKind::Match { arms, .. }, _) => {
                if !arms
                    .iter_mut()
                    .all(|a| self.align_element(&mut a.value, common))
                {
                    return false;
                }
            }
            (ExprKind::List { items }, Type::List(element)) => {
                if !items.iter_mut().all(|v| self.align_element(v, element)) {
                    return false;
                }
            }
            _ => {
                widen(value, common);
                return true;
            }
        }
        value.ty = common.clone();
        true
    }

    /// Evaluate the source outside the new scope. Both collect and repeated
    /// operations must restore names and facts even if the body fails.
    pub(super) fn with_each<T>(
        &mut self,
        each: &ast::Each,
        place: Place,
        kind: VarKind,
        body: impl FnOnce(&mut Self, Each) -> Option<T>,
    ) -> Option<T> {
        let mut source = self.value(&each.items, place, None)?;
        let (first_ty, element_ty) = match &source.ty {
            Type::List(item) => (Type::Int, (**item).clone()),
            Type::Map(item) => (Type::String, (**item).clone()),
            _ => {
                self.error(
                    Code::TypeMismatch,
                    each.items.span(),
                    format!("each requires a list or map, found {}", source.ty),
                );
                return None;
            }
        };
        let mut seen = std::collections::HashSet::new();
        let mut invalid = false;
        for name in &each.names {
            let issue = if !seen.insert(name.name.as_str()) {
                Some((Code::DuplicateDeclaration, "is declared twice in each"))
            } else if PREDECLARED.contains(&name.name.as_str())
                || (!self.isolated && crate::session::RESERVED.contains(&name.name.as_str()))
                || self.alias(&name.name)
                || self.sessions.contains_key(&name.name)
                || self.names.get(&name.name).is_some_and(|decl| {
                    place == Place::End
                        || matches!(decl.kind, VarKind::Collect | VarKind::Each)
                        || self.visible(decl, place)
                })
            {
                Some((Code::Shadowing, "hides a visible name"))
            } else {
                None
            };
            if let Some((code, message)) = issue {
                self.error(code, name.span, format!("{} {message}", name.name));
                invalid = true;
            }
        }
        if invalid {
            return None;
        }
        let mut ids = Vec::new();
        let mut saved = Vec::new();
        for (index, name) in each.names.iter().enumerate() {
            let ty = if index == 0 && each.names.len() == 2 {
                first_ty.clone()
            } else {
                element_ty.clone()
            };
            let var = self.iteration_var(name, kind, ty);
            let previous = self.names.insert(
                name.name.clone(),
                Decl {
                    var,
                    kind,
                    level: self.levels.len() - 1,
                    item: 0,
                    guarded: false,
                    partial: false,
                },
            );
            saved.push((name.name.clone(), previous));
            ids.push(var);
        }
        // A name of each has the level of the collection (secrets.md,
        // section 2).
        for &var in &ids {
            self.element_level(var, &mut source);
        }
        let mark = self.facts.len();
        let checked = body(
            self,
            Each {
                source,
                first: (ids.len() == 2).then_some(ids[0]),
                element: *ids.last().expect("each has an element"),
            },
        );
        self.facts.truncate(mark);
        for (name, previous) in saved {
            if let Some(previous) = previous {
                self.names.insert(name, previous);
            } else {
                self.names.remove(&name);
            }
        }
        checked
    }

    /// The variable of a name after `for` or `each`. A second check of the
    /// same source inside an `in` takes the variable of the first one.
    fn iteration_var(&mut self, name: &ast::Ident, kind: VarKind, ty: Type) -> VarId {
        let key = std::ptr::from_ref(name) as usize;
        let known = self.memberships.as_ref();
        if let Some(&var) = known.and_then(|known| known.variables.get(&key))
            && self.vars[var as usize].ty == ty
        {
            return var;
        }
        let var = self.new_var(&name.name, kind, Some(ty), self.pos(name.span));
        if let Some(known) = &mut self.memberships {
            known.variables.insert(key, var);
        }
        var
    }

    fn collect(
        &mut self,
        collect: &ast::Collect,
        place: Place,
        expected: Option<&Type>,
        peers: &Peers,
    ) -> Option<Expr> {
        // The check reads no tree with a syntax error, so each and item are
        // there.
        let (Some(each), Some(value)) = (&collect.each, &collect.item) else {
            return None;
        };
        self.with_each(each, place, VarKind::Collect, |checker, each| {
            let when = match &collect.when {
                Some((_, expr)) => Some(Box::new(checker.value(expr, place, Some(&Type::Bool))?)),
                None => None,
            };
            if let Some(test) = &when {
                checker.assume(test, true);
            }
            // The keys of a map are public (secrets.md, section 4).
            let key = match &collect.key {
                Some((_, expr)) => {
                    let mut key = checker.value(expr, place, Some(&Type::String))?;
                    if !checker.sink(
                        rcl_contract::Sink::Reject,
                        crate::secret::Written::Expr(expr),
                        &mut key,
                    ) {
                        return None;
                    }
                    Some(Box::new(key))
                }
                None => None,
            };
            let expected_item = match (expected, key.is_some()) {
                (Some(Type::List(item)), false) | (Some(Type::Map(item)), true) => Some(&**item),
                _ => None,
            };
            let peers = if key.is_some() {
                peers.entry()
            } else {
                peers.element()
            };
            let item = Box::new(match &**value {
                ast::ArgValue::Expr(expr) => {
                    checker.peers = peers;
                    let item = checker.expr(expr, place, expected_item)?;
                    // If nothing expects a type, the items have that of the
                    // expression, as the elements of a list have: it can be
                    // nullable. The literal null has no type.
                    match expected_item {
                        None if item.ty != Type::Null => item,
                        _ => checker.fits(expr.span(), item, expected_item)?,
                    }
                }
                ast::ArgValue::Fields(fields) => {
                    let expected_item = expected_item.map(required);
                    let item = checker.fields_among(fields, place, expected_item, &peers)?;
                    checker.fits(fields.span, item, expected_item)?
                }
            });
            let ty = if key.is_some() {
                Type::map(item.ty.clone())
            } else {
                Type::list(item.ty.clone())
            };
            Some(Expr {
                ty,
                at: checker.pos(collect.marker),
                level: Level::Public,
                kind: ExprKind::Collect {
                    source: Box::new(each.source),
                    first: each.first,
                    element: each.element,
                    when,
                    key,
                    item,
                },
            })
        })
    }

    /// With no expected type a block of fields builds an anonymous record
    /// (language.md, section 11.2). Keep layout and evaluation in source order.
    pub(crate) fn fields(
        &mut self,
        block: &ast::Fields,
        place: Place,
        expected: Option<&Type>,
    ) -> Option<Expr> {
        self.fields_among(block, place, expected, &Peers::default())
    }

    /// A block of fields or braces next to the parts of `peers`.
    fn fields_among(
        &mut self,
        block: &ast::Fields,
        place: Place,
        expected: Option<&Type>,
        peers: &Peers,
    ) -> Option<Expr> {
        if let Some(Type::Record(name)) = expected {
            let at = block
                .fields
                .first()
                .map_or(block.span, |field| field.key.span());
            return self.construct_record(name, block, place, at);
        }
        if let Some(ty) = expected.filter(|ty| **ty != Type::Unknown) {
            return self.map_among(block, ty, place, peers);
        }
        // Empty braces can be a map and a record (language.md, section 11.2).
        if block.fields.is_empty() && block.forward.is_none() {
            return match self.type_of_empty(block.span, "{}", peers)? {
                Some(ty) => self.fields(block, place, Some(&ty)),
                None => Some(self.half_known(block.span, Type::Unknown)),
            };
        }
        self.anonymous_record(block, place, peers)
    }

    /// The record of `outputs`, which has no field for `{}` (language.md,
    /// section 11.2). A dry run judges each of its entries on its own
    /// (dry-run.md, section 3.3).
    pub(crate) fn output_fields(&mut self, block: &ast::Fields, place: Place) -> Option<Expr> {
        let mut value = self.anonymous_record(block, place, &Peers::default())?;
        judge_apart(&mut value);
        Some(value)
    }

    fn anonymous_record(
        &mut self,
        block: &ast::Fields,
        place: Place,
        peers: &Peers,
    ) -> Option<Expr> {
        let mut seen = std::collections::HashSet::new();
        let mut fields = Vec::new();
        let mut values = Vec::new();
        for field in &block.fields {
            let Some(name) = self.name_key(&field.key) else {
                continue;
            };
            if !seen.insert(name.clone()) {
                self.error(
                    Code::DuplicateBinding,
                    field.key.span(),
                    format!("the key {name:?} occurs twice"),
                );
                continue;
            }
            self.peers = peers.part(|ty| {
                let (_, field) = self.lookup_field(ty, &name)?;
                Some(field.ty)
            });
            if let Some(value) = self.optional(&field.value, place, None) {
                fields.push(Field {
                    optional: self.presence(&value) == rcl_plan::Presence::Optional,
                    ..Field::new(name, value.ty.clone())
                });
                values.push(value);
            }
        }
        if values.len() != block.fields.len() {
            return None;
        }
        // A module's templates and its scenario are checked separately.
        // The block's position identifies it in both scopes. The default of a
        // field of an imported type has a position in the file of its module.
        // A template file has positions of its own, and several templates can
        // share it with other types of their parameters.
        let module = self.module;
        let start = block.span.start;
        let name = if std::ptr::eq(self.source, self.module_source) {
            format!("record.{module}.{start}")
        } else {
            format!("record.{module}.{}.{start}", self.scope)
        };
        self.records.insert(
            name.clone(),
            RecordType {
                name: name.clone(),
                fields,
            },
        );
        Some(Expr {
            ty: Type::Record(name),
            at: self.pos(block.span),
            level: Level::Public,
            kind: ExprKind::Record {
                fields: values,
                field_indices: Vec::new(),
                apart: false,
            },
        })
    }

    /// A string literal that is no command line.
    fn string(&mut self, s: &ast::Str, place: Place) -> Option<Expr> {
        // The insertions of a key are sinks; those of its parts are not.
        let sink = self.insertions.take();
        let mut parts: Vec<Expr> = Vec::new();
        let mut fragments = Vec::new();
        let mut text = String::new();
        let mut text_at = None;
        let mut failed = false;
        for piece in &s.pieces {
            match piece {
                Piece::Text { text: t, span } => {
                    text_at.get_or_insert(*span);
                    text.push_str(t);
                }
                Piece::Escape { ch, span } => {
                    text_at.get_or_insert(*span);
                    text.push(*ch);
                }
                Piece::Name(_) | Piece::Insert { .. } | Piece::Fragments { .. } => {
                    if let Some(span) = text_at.take() {
                        parts.push(self.text(span, std::mem::take(&mut text)));
                    }
                    if let Piece::Fragments {
                        expr,
                        indent,
                        line_feed,
                        ..
                    } = piece
                    {
                        let value = self
                            .expr(expr, place, None)
                            .and_then(|value| self.fits(expr.span(), value, None));
                        match value {
                            Some(value) if value.ty == Type::list(Type::String) => {
                                let separator = self.separator_of(expr, &value);
                                fragments.push(rcl_plan::BlockFragment {
                                    index: u32::try_from(parts.len())
                                        .expect("fewer than 2^32 block parts"),
                                    indent: indent.clone(),
                                    line_feed: *line_feed,
                                    separator: separator.is_some(),
                                });
                                parts.push(value);
                                parts.extend(separator);
                            }
                            Some(value) => {
                                self.error(
                                    Code::TypeMismatch,
                                    expr.span(),
                                    format!(
                                        "a fragment needs list[string], got {}",
                                        show(&value.ty)
                                    ),
                                );
                                failed = true;
                            }
                            None => failed = true,
                        }
                    } else {
                        match self.insertion(piece, place, false) {
                            Some(mut value) => {
                                if let Some(sink) = sink
                                    && !failed
                                    && !self.sink(
                                        sink,
                                        crate::secret::Written::At(crate::command::inserted(piece)),
                                        &mut value,
                                    )
                                {
                                    failed = true;
                                }
                                parts.push(value);
                            }
                            None => failed = true,
                        }
                    }
                }
            }
        }
        if failed {
            return None;
        }
        let at = self.pos(s.span);
        if parts.is_empty() {
            return Some(Expr {
                ty: Type::String,
                at,
                level: Level::Public,
                kind: ExprKind::String { value: text },
            });
        }
        if let Some(span) = text_at {
            parts.push(self.text(span, text));
        }
        Some(Expr {
            ty: Type::String,
            at,
            level: Level::Public,
            kind: if fragments.is_empty() {
                ExprKind::Text { parts }
            } else {
                ExprKind::Block { parts, fragments }
            },
        })
    }

    /// The separator of a section that a fragment insertion names
    /// directly, also in parentheses (language.md, section 22.3).
    fn separator_of(&self, source: &ast::Expr, value: &Expr) -> Option<Expr> {
        let ast::Expr::Name(_) = ungroup(source) else {
            return None;
        };
        // A guard can narrow the name; the section stays the same.
        let mut value = value;
        while let ExprKind::Narrow { value: inner, .. } = &value.kind {
            value = inner;
        }
        let ExprKind::Var { var } = value.kind else {
            return None;
        };
        let separator = *self.separators.get(&var)?;
        Some(Expr {
            ty: Type::String,
            at: value.at.clone(),
            level: Level::Public,
            kind: ExprKind::Var { var: separator },
        })
    }

    pub(crate) fn text(&self, span: Span, value: String) -> Expr {
        Expr {
            ty: Type::String,
            at: self.pos(span),
            level: Level::Public,
            kind: ExprKind::String { value },
        }
    }

    /// The value of an insertion `$name` or `$(expression)`: a `string`, an
    /// `int` or a `bool`, and in a command line also a `list[string]`.
    pub(crate) fn insertion(&mut self, piece: &Piece, place: Place, list: bool) -> Option<Expr> {
        let (value, span) = match piece {
            Piece::Name(id) => {
                // A guard or the condition of a section narrows `$name` as
                // it narrows the name in `$(name)` (language.md, section 8.7).
                let v = self.name(id, place)?;
                self.stream_place(id.span, &v, Streams::None)?;
                let v = self.narrow(v);
                let v = self.one_line(id.span, v);
                (self.require_present(v, id.span), id.span)
            }
            Piece::Insert { expr, .. } => (self.expr(expr, place, None), expr.span()),
            Piece::Fragments { span, .. } => {
                self.error(
                    Code::NotSupported,
                    *span,
                    "fragment insertions are not supported yet",
                );
                return None;
            }
            Piece::Text { .. } | Piece::Escape { .. } => unreachable!("an insertion"),
        };
        let value = self.fits(span, value?, None)?;
        let strings = Type::list(Type::String);
        if insertable(&value.ty) || (list && value.ty == strings) {
            return Some(value);
        }
        self.error(
            Code::TypeMismatch,
            span,
            format!("a value of the type {} cannot be inserted", show(&value.ty)),
        );
        None
    }

    /// A name in an expression.
    pub(crate) fn name(&mut self, id: &ast::Ident, place: Place) -> Option<Expr> {
        let at = self.pos(id.span);
        let var = |ty: Type, var| {
            Some(Expr {
                ty,
                at: at.clone(),
                level: Level::Public,
                kind: ExprKind::Var { var },
            })
        };
        if place == Place::FieldDefault
            && (crate::PREDECLARED.contains(&id.name.as_str())
                || self.catalog.hidden.contains(&id.name))
        {
            self.error(
                Code::NotConstant,
                id.span,
                "a field default cannot read a scenario value",
            );
            return None;
        }
        if self.isolated
            && !self.names.contains_key(&id.name)
            && (crate::PREDECLARED.contains(&id.name.as_str())
                || self.catalog.hidden.contains(&id.name))
        {
            self.error(
                Code::NotVisible,
                id.span,
                format!("{} belongs to the scenario", id.name),
            );
            return None;
        }
        match id.name.as_str() {
            "result" => match self.bindings.last() {
                Some(binding) if !self.isolated => {
                    let ty = binding.ty.clone();
                    let id = match binding.var {
                        Some(id) => id,
                        None => {
                            let binding_at = binding.at.clone();
                            let shape = binding.shape.clone();
                            let id = self.new_var(
                                "result",
                                VarKind::ResultBinding,
                                Some(ty.clone()),
                                binding_at,
                            );
                            self.set_shape(id, shape);
                            if let Some(binding) = self.bindings.last_mut() {
                                binding.var = Some(id);
                            }
                            id
                        }
                    };
                    var(ty, id)
                }
                _ => {
                    self.error(
                        Code::NotVisible,
                        id.span,
                        "result can be used only in the output, changedWhen, failedWhen and the hooks of a step",
                    );
                    None
                }
            },
            "args" | "params" => {
                let (record, id) = self.record_var(&id.name);
                var(Type::Record(record), id)
            }
            "run" if place == Place::Default => {
                // The parameters are bound before the run starts.
                self.error(
                    Code::NotVisible,
                    id.span,
                    "a default reads parameters, args and files of the project, and not run",
                );
                None
            }
            "run" => {
                let (record, id) = self.run_record();
                var(Type::Record(record), id)
            }
            name => {
                // A template has a name space of its own without sessions. A
                // name that the file declares comes before `sudo`.
                if !self.isolated
                    && (self.sessions.contains_key(name)
                        || (matches!(name, "target" | "local" | "sudo")
                            && !self.names.contains_key(name)
                            && !self.alias(name)))
                {
                    self.error(
                        Code::ResourceEscape,
                        id.span,
                        format!("the session {name} is no data"),
                    );
                    return None;
                }
                let Some(decl) = self.names.get(name).copied() else {
                    if self.operations.contains(name) {
                        self.error(
                            Code::NotVisible,
                            id.span,
                            format!("{name} is an operation of this file and not a value"),
                        );
                    } else if self.alias(name) {
                        self.error(
                            Code::NotVisible,
                            id.span,
                            format!("{name} is the alias of an import and not a value"),
                        );
                    } else if !self.isolated && self.bound.contains(name) {
                        self.error(
                            Code::NotVisible,
                            id.span,
                            format!("{name} is bound in another scope and is not visible here"),
                        );
                    } else if self.outer.contains(name) {
                        self.error(
                            Code::NotVisible,
                            id.span,
                            format!(
                                "{name} belongs to the scenario of the file: an operation \
                                 gets it as an argument"
                            ),
                        );
                    } else if self.record_names.contains_key(name)
                        || self.generics.contains_key(name)
                    {
                        // A generic type needs its type arguments as well.
                        let ty = if self.generics.contains_key(name) {
                            format!("{name}[...]")
                        } else {
                            name.to_owned()
                        };
                        self.error(
                            Code::UnknownName,
                            id.span,
                            format!(
                                "{name} is a type and no value: \
                                 a typed record without fields is {ty} {{}}"
                            ),
                        );
                    } else {
                        self.error(
                            Code::UnknownName,
                            id.span,
                            format!("the name {name} is not declared"),
                        );
                    }
                    return None;
                };
                if !self.visible(&decl, place) {
                    self.error(
                        Code::NotVisible,
                        id.span,
                        format!("{name} is bound later and cannot be used here"),
                    );
                    return None;
                }
                let Some(ty) = self.var_types[decl.var as usize].clone() else {
                    if self.diags.is_empty() && !self.silenced {
                        self.error(
                            Code::NotVisible,
                            id.span,
                            format!("the value of {name} is not available here"),
                        );
                    }
                    return None;
                };
                var(ty, decl.var)
            }
        }
    }

    /// The variable of a predeclared record, `args` or `params`, and the
    /// name of its record type.
    pub(super) fn record_var(&mut self, name: &str) -> (String, u32) {
        let layout = self.predeclared_layout(name);
        let existing = if name == "args" {
            self.args_var
        } else {
            self.params_var
        };
        let id = existing.unwrap_or_else(|| {
            let at = rcl_plan::Pos::new(self.file.clone(), 1, 1);
            let kind = if name == "args" {
                VarKind::Args
            } else {
                VarKind::Params
            };
            self.new_var(name, kind, Some(Type::Record(layout.clone())), at)
        });
        if name == "args" {
            self.args_var = Some(id);
        } else {
            self.params_var = Some(id);
        }
        (layout, id)
    }

    /// The variable of the predeclared record `run` and the name of its
    /// record type (language.md, section 6.4). No type of a file has a `/`
    /// in its name.
    fn run_record(&mut self) -> (String, u32) {
        let name = "core/run".to_owned();
        // In the order of the record that the runtime gives.
        let layout = RecordType {
            name: name.clone(),
            fields: vec![
                Field::new("started", Type::Datetime),
                Field::new("id", Type::String),
                Field::new("dryRun", Type::Bool),
            ],
        };
        self.records.entry(name.clone()).or_insert(layout);
        let id = self.run_var.unwrap_or_else(|| {
            let at = rcl_plan::Pos::new(self.file.clone(), 1, 1);
            let ty = Type::Record(name.clone());
            self.new_var("run", VarKind::Run, Some(ty), at)
        });
        self.run_var = Some(id);
        (name, id)
    }

    /// The record type of `args` or `params`: the types `Args` and
    /// `Params` of the module (language.md, section 6.5). A module other
    /// than the entry gives it a name of its own in the plan.
    pub(crate) fn predeclared_layout(&mut self, name: &str) -> String {
        let layout = self.predeclared_name(name);
        let fields = self
            .params
            .iter()
            .zip(&self.defaults)
            .map(|(&p, &default)| {
                let variable = &self.vars[p as usize];
                Field {
                    optional: name == "args" && default,
                    ..Field::new(variable.name.clone(), variable.ty.clone())
                }
            })
            .collect();
        self.records.insert(
            layout.clone(),
            rcl_plan::RecordType {
                name: layout.clone(),
                fields,
            },
        );
        layout
    }

    /// The name in the plan of the record type of `args` or `params`.
    pub(crate) fn predeclared_name(&self, name: &str) -> String {
        // The value names args and params do not reserve lowercase type names.
        let base = match name {
            "args" if self.record_names.contains_key(name) => "Args",
            "params" if self.record_names.contains_key(name) => "Params",
            _ => name,
        };
        match (self.operation, self.module) {
            (Some(operation), module) => format!("operation.{module}.{operation}.{base}"),
            (None, 0) => base.to_owned(),
            (None, module) => format!("module.{module}.{base}"),
        }
    }

    /// `base.name`.
    fn field(
        &mut self,
        whole: &ast::Expr,
        base: &ast::Expr,
        dot: Span,
        name: &ast::Ident,
        place: Place,
    ) -> Option<Expr> {
        // A package member resolves through the import, with no runtime
        // record or invocation. Ordinary record reads retain their scope.
        if let ast::Expr::Name(alias) = base
            && !self.names.contains_key(&alias.name)
            && let Some(package) = self.packages.get(&alias.name)
        {
            if let Some(text) = package.constants.get(&name.name) {
                return Some(self.text(whole.span(), text.clone()));
            }
            if package.operations.contains_key(&name.name) {
                self.error(
                    Code::NotVisible,
                    name.span,
                    format!("{}.{} is a package operation", alias.name, name.name),
                );
            } else {
                self.error(
                    Code::UnknownName,
                    name.span,
                    format!("the package {} has no constant {}", alias.name, name.name),
                );
            }
            return None;
        }
        // A parameter through `params` or `args` reads the parameter.
        if place != Place::FieldDefault
            && !self.isolated
            && let Some(root) = parameter_record(base)
        {
            let found = self
                .params
                .iter()
                .zip(&self.defaults)
                .find(|(p, _)| self.vars[**p as usize].name == name.name)
                .map(|(&p, &d)| (p, d));
            let Some((param, default)) = found else {
                self.error(
                    Code::UnknownField,
                    name.span,
                    format!("the scenario has no parameter {}", name.name),
                );
                return None;
            };
            if root.name == "args" && default {
                // A direct parameter slot contains its default even when
                // the caller supplied nothing. Read the unbound record.
                let supplied = self.name(root, place)?;
                let field = self.lookup_field(&supplied.ty, &name.name)?;
                return Some(self.read_field(supplied, field, whole.span()));
            }
            let ty = self.var_types[param as usize].clone()?;
            return Some(Expr {
                ty,
                at: self.pos(whole.span()),
                level: Level::Public,
                kind: ExprKind::Var { var: param },
            });
        }

        self.streams = Streams::Base;
        let mut base_value = self.optional(base, place, None)?;
        if matches!(required(&base_value.ty), Type::Any | Type::Map(_)) {
            let key = Expr {
                ty: Type::String,
                at: self.pos(name.span),
                level: Level::Public,
                kind: ExprKind::String {
                    value: name.name.clone(),
                },
            };
            if matches!(required(&base_value.ty), Type::Map(_)) {
                return self.collection_read(base, base_value, dot, |_, _| Some(key));
            }
            widen(&mut base_value, &Type::Any);
            return self.dynamic_read(base_value, key, dot, name.span);
        }
        self.record_read(whole.span(), base, base_value, name)
    }

    pub(super) fn record_key(&mut self, index: &ast::Expr, place: Place) -> Option<ast::Ident> {
        let span = ungroup(index).span();
        let mut key = self.value(index, place, Some(&Type::String))?;
        if !rcl_fold::is_constant(&key) {
            self.error(Code::NotConstant, span, "a record index must be constant");
            return None;
        }
        let name = self.constant(&mut key)?.as_str()?.to_owned();
        Some(ast::Ident { name, span })
    }

    fn record_read(
        &mut self,
        whole: Span,
        base: &ast::Expr,
        value: Expr,
        name: &ast::Ident,
    ) -> Option<Expr> {
        // Resolve names before reading a possibly absent or null record.
        // Direct fields take precedence over S9 output shorthand.
        let ty = required(&value.ty);
        let mut output = None;
        let selected = self.lookup_field(ty, &name.name).or_else(|| {
            if let ExprKind::Var { var } = value.kind
                && self.vars[var as usize].kind == VarKind::Result
            {
                let field = self.lookup_field(ty, "output")?;
                let member = self.lookup_field(&field.1.ty, &name.name)?;
                output = Some(field);
                return Some(member);
            }
            None
        });
        let Some(selected) = selected else {
            self.error(
                Code::UnknownField,
                name.span,
                format!("{} has no field {}", show(&value.ty), name.name),
            );
            return None;
        };
        let value = self.require_present(value, ungroup(base).span())?;
        let mut value = self.fits(base.span(), value, None)?;
        if let Some(output) = output {
            let inner = self.read_field(value, output, whole);
            value = self.require_present(inner, whole)?;
        }
        Some(self.read_field(value, selected, whole))
    }

    pub(crate) fn lookup_field(&self, ty: &Type, name: &str) -> Option<(usize, Field)> {
        let record = self.records.get(ty.record()?)?;
        record
            .fields
            .iter()
            .enumerate()
            .find(|(_, field)| field.name == name)
            .map(|(index, field)| (index, field.clone()))
    }

    fn read_field(&self, base: Expr, (index, field): (usize, Field), whole: Span) -> Expr {
        Expr {
            ty: field.ty,
            at: self.pos(whole),
            level: Level::Public,
            kind: ExprKind::Field {
                base: Box::new(base),
                name: field.name,
                index: u32::try_from(index).expect("fewer than 2^32 fields"),
            },
        }
    }

    /// Whether the optional fields of a result are present where it is
    /// read (language.md, section 16.9; execution.md, section 9).
    pub(crate) fn present(&self, base: &Expr) -> bool {
        let ExprKind::Var { var } = base.kind else {
            return false;
        };
        let variable = &self.vars[var as usize];
        let decl = self
            .names
            .get(&variable.name)
            .filter(|decl| decl.var == var);
        if decl.is_some_and(|decl| decl.partial) {
            return false;
        }
        if self.known_success(base) {
            return true;
        }
        match variable.kind {
            VarKind::ResultBinding => self
                .bindings
                .iter()
                .any(|b| b.var == Some(var) && b.present),
            VarKind::Result => decl.is_some_and(|decl| !decl.guarded),
            _ => false,
        }
    }
}

pub(crate) fn ungroup(mut expr: &ast::Expr) -> &ast::Expr {
    while let ast::Expr::Paren { inner, .. } = expr {
        expr = inner;
    }
    expr
}

pub(super) fn is_empty_list(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::List { items, .. } => items.is_empty(),
        ast::Expr::Paren { inner, .. } => is_empty_list(inner),
        _ => false,
    }
}

/// Choose a signature before diagnosing nullability. A literal null can
/// stand for either operand while selecting a signature (section 8.5).
fn arithmetic(op: BinOp, a: &Type, b: &Type) -> Option<(BinaryOp, Type)> {
    use BinaryOp::*;
    let a = required(a);
    let b = required(b);
    let candidates: &[BinaryOp] = match op {
        BinOp::Add => &[
            Add,
            Concat,
            FloatAdd,
            DurationAdd,
            DatetimeAdd,
            ShiftDatetime,
        ],
        BinOp::Sub => &[Sub, FloatSub, DurationSub, DatetimeSub, DatetimeDiff],
        BinOp::Mul => &[Mul, FloatMul, DurationMul, ScaleDuration],
        BinOp::Div => &[Div, FloatDiv, DurationDiv, DurationRatio],
        BinOp::Rem => &[Rem],
        _ => {
            let ty = match (a, b) {
                (Type::Null, Type::Null) => &Type::Int,
                (Type::Null, ty) | (ty, Type::Null) => ty,
                _ if a == b => a,
                _ => return None,
            };
            if !ty.ordered() {
                return None;
            }
            let cmp = match op {
                BinOp::Lt => Lt,
                BinOp::Le => Le,
                BinOp::Gt => Gt,
                BinOp::Ge => Ge,
                _ => return None,
            };
            return Some((cmp, Type::Bool));
        }
    };
    candidates.iter().find_map(|op| {
        let (left, right, result) = op.arithmetic()?;
        ((*a == Type::Null || *a == left) && (*b == Type::Null || *b == right))
            .then_some((*op, result))
    })
}

/// Keep the source type so validation can check the assignment and the
/// backend can distinguish a static change from a new record layout.
fn widen(value: &mut Expr, target: &Type) {
    if value.ty != *target {
        let inner = Expr {
            at: value.at.clone(),
            ty: std::mem::replace(&mut value.ty, target.clone()),
            level: Level::Public,
            kind: std::mem::replace(&mut value.kind, ExprKind::Null),
        };
        value.kind = ExprKind::Widen {
            value: Box::new(inner),
        };
    }
}

/// Marks the record of `outputs` for a dry run.
pub(crate) fn judge_apart(outputs: &mut Expr) {
    if let ExprKind::Record { apart, .. } = &mut outputs.kind {
        *apart = true;
    }
}

pub(crate) fn required(ty: &Type) -> &Type {
    match ty {
        Type::Nullable(inner) => inner,
        _ => ty,
    }
}

fn is_nullable_of(ty: &Type, of: &Type) -> bool {
    matches!(ty, Type::Nullable(inner) if **inner == *of)
}
