//! The resource type `stream` (network.md, section 10.3): where a stream
//! can stand, and how a value becomes one.

use std::collections::BTreeSet;

use rcl_diag::{Code, Span};
use rcl_plan::{Expr, ExprKind, Level, Type};
use rcl_syntax::ast;

use crate::{Checker, Place};

/// What the place of an expression takes besides data. Every expression
/// starts with [`Streams::None`]: a part of an expression is a place for
/// data unless its parent passes its own value on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Streams {
    /// A place for data: a stream is `RCL2402`, and so is a record that
    /// holds one, such as the result of `fs.stream`.
    #[default]
    None,
    /// The base of a field: a record that holds a stream, but no stream.
    Base,
    /// An argument of the type `stream` and a value of a `values` block.
    /// The choices of `if`, `??` and `match` in them pass it on.
    Any,
}

impl Checker<'_> {
    /// Whether a value of the type is a stream or holds one.
    pub(crate) fn holds_stream(&self, ty: &Type) -> bool {
        let mut pending = vec![ty];
        let mut seen = BTreeSet::new();
        while let Some(ty) = pending.pop() {
            match ty {
                Type::Stream => return true,
                Type::List(inner) | Type::Map(inner) | Type::Nullable(inner) => {
                    pending.push(inner);
                }
                Type::Record(name) if seen.insert(name.as_str()) => {
                    if let Some(record) = self.records.get(name) {
                        pending.extend(record.fields.iter().map(|f| &f.ty));
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// Reports `RCL2402` at `span` for a value that its place does not take.
    pub(crate) fn stream_place(&mut self, span: Span, value: &Expr, place: Streams) -> Option<()> {
        let escapes = match place {
            Streams::Any => false,
            Streams::Base => is_stream(&value.ty),
            Streams::None => self.holds_stream(&value.ty),
        };
        if escapes {
            self.error(
                Code::ResourceEscape,
                span,
                if is_stream(&value.ty) {
                    "a stream is no data; only an argument of the type stream reads it"
                } else {
                    "this value holds a stream, which is no data"
                },
            );
            return None;
        }
        Some(())
    }

    /// An argument of the type `stream`: a stream, or a `bytes` or `string`
    /// value that makes one (network.md, sections 10.1 to 10.3).
    pub(crate) fn stream_input(
        &mut self,
        expr: &ast::Expr,
        place: Place,
        required: bool,
    ) -> Option<Expr> {
        // A byte context can infer a generic result such as first([]).
        // Probe in an isolated checker, so that a string keeps its type.
        let mut hinted = self.clone();
        let inferred = hinted.optional(expr, place, Some(&Type::Bytes));
        let value = if inferred.as_ref().is_some_and(|v| v.ty == Type::Bytes)
            && hinted.diags.len() == self.diags.len()
        {
            *self = hinted;
            inferred?
        } else {
            self.streams = Streams::Any;
            self.optional(expr, place, Some(&Type::Stream))?
        };
        let span = super::expr::ungroup(expr).span();
        self.wrap_argument(value, span, required, |checker, value| {
            checker.fits(span, value, Some(&Type::Stream))
        })
    }
}

/// Whether a value of the type is a stream, which can be missing.
fn is_stream(ty: &Type) -> bool {
    match ty {
        Type::Nullable(inner) => **inner == Type::Stream,
        ty => *ty == Type::Stream,
    }
}

/// A string as a stream gives its UTF-8 encoding: the bytes that the
/// engine reads (network.md, section 10.1). Bytes stay as they are.
pub(crate) fn encode(value: Expr) -> Expr {
    let ty = match &value.ty {
        Type::String => Type::Bytes,
        Type::Nullable(inner) if **inner == Type::String => Type::nullable(Type::Bytes),
        _ => return value,
    };
    Expr {
        at: value.at.clone(),
        ty,
        level: Level::Public,
        kind: ExprKind::Call {
            function: "convert".into(),
            args: vec![value],
            argument_indices: Vec::new(),
        },
    }
}
