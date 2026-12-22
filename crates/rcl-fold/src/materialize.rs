//! Write evaluated data back into a checked expression without changing its type.

use rcl_plan::{Expr, ExprKind, MapEntry, Pos, Type};
use rcl_value::Value;

/// Represent a computed value with literal nodes. Keep the original
/// position even when a whole tree reduces to one node. Only a value
/// with the checked type (possibly widened) can replace an expression.
pub fn literal_expr(value: &Value, ty: &Type, at: &Pos) -> Option<Expr> {
    let node = |ty, kind| Expr {
        ty,
        level: rcl_plan::Level::Public,
        kind,
        at: at.clone(),
    };
    let inner = match ty {
        Type::Nullable(t) => t.as_ref(),
        _ => ty,
    };
    let literal = if value.is_missing() {
        return Some(node(ty.clone(), ExprKind::Missing));
    } else if value.is_null() {
        node(Type::Null, ExprKind::Null)
    } else if let Some(value) = value.as_bool() {
        node(Type::Bool, ExprKind::Bool { value })
    } else if let Some(value) = value.as_int() {
        node(Type::Int, ExprKind::Int { value })
    } else if let Some(value) = value.as_str() {
        node(
            Type::String,
            ExprKind::String {
                value: value.to_owned(),
            },
        )
    } else if let Some(value) = value.as_bytes() {
        node(
            Type::Bytes,
            ExprKind::Bytes {
                value: value.to_vec(),
            },
        )
    } else if let Some(value) = value.as_float() {
        node(
            Type::Float,
            ExprKind::Float {
                bits: value.to_bits(),
            },
        )
    } else if let Some(nanos) = value.as_duration() {
        node(Type::Duration, ExprKind::Duration { nanos })
    } else if let Some((seconds, nanos)) = value.as_datetime() {
        node(Type::Datetime, ExprKind::Datetime { seconds, nanos })
    } else if let Some(values) = value.as_list() {
        let item = match inner {
            Type::List(t) => t.as_ref(),
            Type::Any => &Type::Any,
            _ => return None,
        };
        let items = values
            .iter()
            .map(|v| literal_expr(v, item, at))
            .collect::<Option<_>>()?;
        node(Type::list(item.clone()), ExprKind::List { items })
    } else {
        let values = value.as_map()?;
        let item = match inner {
            Type::Map(t) => t.as_ref(),
            Type::Any => &Type::Any,
            _ => return None,
        };
        let entries = values
            .iter()
            .map(|(key, value)| {
                Some(MapEntry {
                    key: node(
                        Type::String,
                        ExprKind::String {
                            value: key.to_owned(),
                        },
                    ),
                    value: literal_expr(value, item, at)?,
                })
            })
            .collect::<Option<_>>()?;
        node(Type::map(item.clone()), ExprKind::Map { entries })
    };
    if literal.ty == *ty {
        Some(literal)
    } else if literal.ty.widens_to(ty) {
        Some(node(
            ty.clone(),
            ExprKind::Widen {
                value: Box::new(literal),
            },
        ))
    } else {
        None
    }
}
