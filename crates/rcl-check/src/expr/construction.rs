//! Typed record and map literals and typed blocks, and the construction of a
//! declared record, also when a block has an expected record type.

use std::collections::{HashMap, HashSet};

use rcl_diag::{Code, Span};
use rcl_plan::{BinaryOp, Constant, Expr, ExprKind, Field, Level, MapEntry, Pos, Presence, Type};
use rcl_syntax::ast;

use super::{Peers, required, widen};
use crate::{Checker, Place};

impl Checker<'_> {
    /// A typed record literal, a typed map literal or a typed block
    /// (language.md, section 4.4).
    /// The type decides the value, whatever type its place expects.
    pub(super) fn construct(&mut self, construct: &ast::Construct, place: Place) -> Option<Expr> {
        let at = construct.ty.span;
        let declared = self.type_name(&construct.ty)?;
        let message = match (&construct.body, &declared) {
            (ast::Body::Braces(fields) | ast::Body::Fields(fields), Type::Record(name)) => {
                return self.construct_record(name, fields, place, at);
            }
            (ast::Body::Braces(fields) | ast::Body::Fields(fields), Type::Map(_))
                if fields.forward.is_none() =>
            {
                let mut value = self.map(fields, &declared, place)?;
                value.at = self.pos(at);
                return Some(value);
            }
            (ast::Body::Elements(block), Type::List(_)) => {
                let peers = Peers::default();
                return self.list(block.values(), at, place, Some(&declared), &peers);
            }
            (ast::Body::Braces(fields) | ast::Body::Fields(fields), _)
                if fields.forward.is_some() =>
            {
                format!("forward needs a record type, not {declared}")
            }
            (ast::Body::Braces(_), _) => {
                format!("braces after a type need a record type or a map type, not {declared}")
            }
            (ast::Body::Fields(_), Type::List(_)) => {
                format!("{declared} takes a block of elements, each after a dash")
            }
            (ast::Body::Fields(_), _) => {
                format!("a block of fields needs a record type or a map type, not {declared}")
            }
            (ast::Body::Elements(_), _) => {
                format!("a block of elements needs a list type, not {declared}")
            }
        };
        self.error(Code::TypeMismatch, at, message);
        None
    }

    pub(super) fn construct_record(
        &mut self,
        name: &str,
        block: &ast::Fields,
        place: Place,
        at: Span,
    ) -> Option<Expr> {
        let declared = self.records.get(name)?.fields.clone();
        let indices: HashMap<_, _> = declared
            .iter()
            .enumerate()
            .map(|(i, field)| (field.name.as_str(), i))
            .collect();
        // Validate the shape before checking values. An unknown key can
        // also leave a required field absent at the very same position.
        let mut seen = HashSet::new();
        let mut slots = Vec::new();
        for field in &block.fields {
            let key = self.name_key(&field.key)?;
            let Some(&i) = indices.get(key.as_str()) else {
                self.error(
                    Code::UnknownField,
                    field.key.span(),
                    format!("{name} has no field {key:?}"),
                );
                return None;
            };
            if !seen.insert(i) {
                self.error(
                    Code::DuplicateBinding,
                    field.key.span(),
                    format!("the key {key:?} occurs twice"),
                );
                return None;
            }
            slots.push(i);
        }
        let mut forwarded = Vec::new();
        if let Some(fwd) = &block.forward {
            let span = fwd.source.span();
            for (i, value) in self.select_fields(fwd, &indices, place)? {
                // An explicit binding wins even if its value is missing.
                if seen.insert(i) {
                    let field = self.bind_field(value, span, &declared[i], &self.pos(at))?;
                    forwarded.push((i, field));
                }
            }
        }
        let mut defaults = Vec::new();
        for (i, field) in declared.iter().enumerate() {
            if seen.contains(&i) {
                continue;
            }
            if let Some(value) = &field.default {
                defaults.push((i, value));
            } else if !field.optional {
                self.error(
                    Code::MissingArgument,
                    at,
                    format!("{name} requires the field {:?}", field.name),
                );
                return None;
            }
        }

        let at = self.pos(at);
        let mut fields = Vec::new();
        for (field, &i) in block.fields.iter().zip(&slots) {
            let value = self.optional(&field.value, place, Some(&declared[i].ty))?;
            let span = super::ungroup(&field.value).span();
            fields.push(self.bind_field(value, span, &declared[i], &at)?);
        }
        for (i, value) in forwarded {
            fields.push(value);
            slots.push(i);
        }
        for (i, value) in defaults {
            fields.push(default_expr(value, &declared[i].ty, &at, &self.records));
            slots.push(i);
        }
        let field_indices = if slots.iter().copied().eq(0..slots.len()) {
            Vec::new()
        } else {
            slots
                .into_iter()
                .map(|i| u32::try_from(i).expect("fewer than 2^32 fields"))
                .collect()
        };
        Some(Expr {
            ty: Type::Record(name.into()),
            at,
            level: Level::Public,
            kind: ExprKind::Record {
                fields,
                field_indices,
                apart: false,
            },
        })
    }

    /// Select shallow reads from an immutable record. The source grammar
    /// allows only a name and a chain of fields, so no call is repeated.
    pub(crate) fn select_fields(
        &mut self,
        fwd: &ast::Forward,
        indices: &HashMap<&str, usize>,
        place: Place,
    ) -> Option<Vec<(usize, Expr)>> {
        let span = fwd.source.span();
        let base = self.value(&fwd.source, place, None)?;
        let Some(record) = base.ty.record().and_then(|name| self.records.get(name)) else {
            self.error(
                Code::InvalidForward,
                span,
                "forward needs a record of known type",
            );
            return None;
        };
        let mut names = HashSet::new();
        for name in &fwd.names {
            if !record.fields.iter().any(|field| field.name == name.name) {
                self.error(
                    Code::InvalidForward,
                    name.span,
                    format!("the source has no field {:?}", name.name),
                );
                return None;
            }
            if !fwd.except && !indices.contains_key(name.name.as_str()) {
                self.error(
                    Code::UnknownArgument,
                    name.span,
                    format!("the receiver has no field {:?}", name.name),
                );
                return None;
            }
            names.insert(name.name.as_str());
        }
        let mut values = Vec::new();
        for (index, field) in record.fields.iter().enumerate() {
            if !names.is_empty() && names.contains(field.name.as_str()) == fwd.except {
                continue;
            }
            if let Some(&i) = indices.get(field.name.as_str()) {
                let value = self.read_field(base.clone(), (index, field.clone()), span);
                values.push((i, self.narrow(value)));
            }
        }
        Some(values)
    }

    fn bind_field(&mut self, value: Expr, span: Span, member: &Field, at: &Pos) -> Option<Expr> {
        let ty = &member.ty;
        // Report the wrong type before a missing or null value.
        if value.ty != Type::Null && !self.assignable(required(&value.ty), ty) {
            return self.fits(span, value, Some(ty));
        }
        let value = if !member.optional && member.default.is_none() {
            self.require_present(value, span)?
        } else {
            value
        };
        let value = self.fits(span, value, Some(ty))?;
        if let Some(default) = &member.default
            && self.presence(&value) == Presence::Optional
        {
            // A supplied null owns its slot. Only absence selects the default.
            return Some(Expr {
                at: value.at.clone(),
                ty: ty.clone(),
                level: Level::Public,
                kind: ExprKind::Binary {
                    op: BinaryOp::Default,
                    left: Box::new(value),
                    right: Box::new(default_expr(default, ty, at, &self.records)),
                },
            });
        }
        Some(value)
    }
}

/// Materialize the already checked default with its declared type. No
/// references from the caller can enter a constant declared in another scope.
pub(crate) fn default_expr(
    value: &Constant,
    ty: &Type,
    at: &Pos,
    records: &rcl_fold::Records,
) -> Expr {
    let string = |s: &str| Expr {
        ty: Type::String,
        at: at.clone(),
        level: Level::Public,
        kind: ExprKind::String {
            value: s.to_owned(),
        },
    };
    let (actual, kind) = match value {
        Constant::Null => (Type::Null, ExprKind::Null),
        Constant::Int(n) => (Type::Int, ExprKind::Int { value: *n }),
        Constant::Float(bits) => (Type::Float, ExprKind::Float { bits: *bits }),
        Constant::Bool(value) => (Type::Bool, ExprKind::Bool { value: *value }),
        Constant::String(s) => (Type::String, string(s).kind),
        Constant::Bytes(bytes) => (
            Type::Bytes,
            ExprKind::Bytes {
                value: bytes.clone(),
            },
        ),
        Constant::Duration(ns) => (Type::Duration, ExprKind::Duration { nanos: *ns }),
        Constant::Datetime(s) => (
            Type::Datetime,
            ExprKind::Parse {
                text: Box::new(string(s)),
            },
        ),
        Constant::List(values) => {
            let element = match required(ty) {
                Type::List(t) => t.as_ref(),
                _ => &Type::Any,
            };
            let items = values
                .iter()
                .map(|v| default_expr(v, element, at, records))
                .collect();
            (Type::list(element.clone()), ExprKind::List { items })
        }
        Constant::Record(values) => {
            let ty = required(ty);
            let declared = ty.record().and_then(|name| records.get(name));
            let declared = declared.expect("the record type of a checked default");
            let mut fields = Vec::new();
            let mut field_indices = Vec::new();
            for (index, field) in declared.fields.iter().enumerate() {
                if let Some(value) = values.get(&field.name) {
                    fields.push(default_expr(value, &field.ty, at, records));
                    field_indices.push(u32::try_from(index).expect("fewer than 2^32 fields"));
                }
            }
            if field_indices.len() == declared.fields.len() {
                field_indices.clear();
            }
            let kind = ExprKind::Record {
                fields,
                field_indices,
                apart: false,
            };
            (ty.clone(), kind)
        }
        Constant::Map(values) => {
            let element = match required(ty) {
                Type::Map(t) => t.as_ref(),
                _ => &Type::Any,
            };
            let entries = values
                .iter()
                .map(|(key, value)| MapEntry {
                    key: string(key),
                    value: default_expr(value, element, at, records),
                })
                .collect();
            (Type::map(element.clone()), ExprKind::Map { entries })
        }
    };
    let mut result = Expr {
        ty: actual,
        at: at.clone(),
        level: Level::Public,
        kind,
    };
    widen(&mut result, ty);
    result
}
