//! Typed constants that the plan can pass to the parameter binder.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Type;

/// A checked field default. An explicit null survives a plan round trip
/// independently of a field without a default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Constant {
    /// An explicit null.
    Null,
    /// A boolean.
    Bool(bool),
    /// A signed 64-bit integer.
    Int(i64),
    /// A signed number of nanoseconds.
    Duration(i64),
    /// A Unicode string.
    String(String),
    /// Values of one element type.
    List(Vec<Constant>),
    /// Named values of one element type.
    Map(BTreeMap<String, Constant>),
}

impl Constant {
    pub(super) fn fits(&self, ty: &Type) -> bool {
        match (self, ty) {
            (Self::Null, Type::Nullable(_))
            | (Self::Bool(_), Type::Bool)
            | (Self::Int(_), Type::Int)
            | (Self::String(_), Type::String)
            | (Self::Duration(_), Type::Duration) => true,
            (_, Type::Nullable(inner)) => self.fits(inner),
            (Self::List(items), Type::List(inner)) => items.iter().all(|v| v.fits(inner)),
            (Self::Map(items), Type::Map(inner)) => items.values().all(|v| v.fits(inner)),
            _ => false,
        }
    }

    /// The runtime's typed value notation for the default_value member.
    /// No source expression or unchecked serialized text reaches the decoder.
    pub fn notation(&self) -> String {
        self.json().to_string()
    }

    fn json(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(b) => Value::Bool(*b),
            Self::Int(n) if n.unsigned_abs() > (1 << 53) - 1 => json!({"$int": n.to_string()}),
            Self::Int(n) => Value::from(*n),
            Self::Duration(n) => json!({"$duration": format!("{n}ns")}),
            Self::String(s) => Value::String(s.clone()),
            Self::List(items) => Value::Array(items.iter().map(Self::json).collect()),
            Self::Map(items) => {
                let map: Value = items.iter().map(|(k, v)| (k.clone(), v.json())).collect();
                json!({"$map": map})
            }
        }
    }
}
