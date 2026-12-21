//! Construction of a declared record, including implicit construction when
//! a block has an expected record type.

use std::collections::{HashMap, HashSet};

use rcl_diag::{Code, Span};
use rcl_plan::{BinaryOp, Constant, Expr, ExprKind, Field, MapEntry, Pos, Presence, Type};
use rcl_syntax::ast;

use super::{required, widen};
use crate::{Checker, Place};

impl Checker<'_> {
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
            fields.push(self.construct_field(&field.value, &declared[i], place, &at)?);
        }
        for (i, value) in defaults {
            fields.push(default_expr(value, &declared[i].ty, &at));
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
            kind: ExprKind::Record {
                fields,
                field_indices,
            },
        })
    }

    fn construct_field(
        &mut self,
        source: &ast::Expr,
        member: &Field,
        place: Place,
        at: &Pos,
    ) -> Option<Expr> {
        let ty = &member.ty;
        let value = self.optional(source, place, Some(ty))?;
        let span = super::ungroup(source).span();
        // Report the wrong type before a missing or null value.
        if value.ty != Type::Null && !required(&value.ty).widens_to(ty) {
            return self.fits(span, value, Some(ty));
        }
        let value = if !member.optional && member.default.is_none() {
            self.require_present(value, span, place)?
        } else {
            value
        };
        let value = self.fits(span, value, Some(ty))?;
        if let Some(default) = &member.default
            && self.presence(&value, place) == Presence::Optional
        {
            // A supplied null owns its slot. Only absence selects the default.
            return Some(Expr {
                at: value.at.clone(),
                ty: ty.clone(),
                kind: ExprKind::Binary {
                    op: BinaryOp::Default,
                    left: Box::new(value),
                    right: Box::new(default_expr(default, ty, at)),
                },
            });
        }
        Some(value)
    }
}

/// Materialize the already checked default with its declared type. No
/// references from the caller can enter a constant declared in another scope.
pub(crate) fn default_expr(value: &Constant, ty: &Type, at: &Pos) -> Expr {
    let string = |s: &str| Expr {
        ty: Type::String,
        at: at.clone(),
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
                .map(|v| default_expr(v, element, at))
                .collect();
            (Type::list(element.clone()), ExprKind::List { items })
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
                    value: default_expr(value, element, at),
                })
                .collect();
            (Type::map(element.clone()), ExprKind::Map { entries })
        }
    };
    let mut result = Expr {
        ty: actual,
        at: at.clone(),
        kind,
    };
    widen(&mut result, ty);
    result
}
