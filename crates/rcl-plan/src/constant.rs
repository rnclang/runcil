//! Typed constants that the plan can pass to the parameter binder.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{RecordType, Type};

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
    /// A finite binary64 value stored as its IEEE 754 bit pattern.
    Float(u64),
    /// An instant in the runtime's UTC text form.
    Datetime(String),
    /// A signed number of nanoseconds.
    Duration(i64),
    /// A Unicode string.
    String(String),
    /// Bytes.
    Bytes(Vec<u8>),
    /// Values of one element type.
    List(Vec<Constant>),
    /// Named values of one element type.
    Map(BTreeMap<String, Constant>),
    /// The fields of a record that are present, by their names.
    Record(BTreeMap<String, Constant>),
}

impl Constant {
    /// Whether the constant has the type `ty`. `record` gives the layout of
    /// a record type.
    pub(super) fn fits<'a>(
        &self,
        ty: &Type,
        record: &impl Fn(&str) -> Option<&'a RecordType>,
    ) -> bool {
        let fits = |value: &Self, ty: &Type| value.fits(ty, record);
        match (self, ty) {
            (
                Self::Null
                | Self::Bool(_)
                | Self::Int(_)
                | Self::String(_)
                | Self::Bytes(_)
                | Self::Duration(_),
                Type::Any,
            )
            | (Self::Null, Type::Nullable(_))
            | (Self::Bool(_), Type::Bool)
            | (Self::Int(_), Type::Int)
            | (Self::String(_), Type::String)
            | (Self::Bytes(_), Type::Bytes)
            | (Self::Duration(_), Type::Duration) => true,
            (Self::Float(bits), Type::Float | Type::Any) => f64::from_bits(*bits).is_finite(),
            (Self::Datetime(s), Type::Datetime | Type::Any) => utc_instant(s),
            (Self::List(items), Type::Any) => items.iter().all(|v| fits(v, ty)),
            (Self::Map(items), Type::Any) => items.values().all(|v| fits(v, ty)),
            (_, Type::Nullable(inner)) => fits(self, inner),
            (Self::List(items), Type::List(inner)) => items.iter().all(|v| fits(v, inner)),
            (Self::Map(items), Type::Map(inner)) => items.values().all(|v| fits(v, inner)),
            (Self::Record(values), Type::Record(name)) => record(name).is_some_and(|declared| {
                let fields = &declared.fields;
                values
                    .keys()
                    .all(|name| fields.iter().any(|f| f.name == *name))
                    && fields.iter().all(|field| match values.get(&field.name) {
                        Some(value) => fits(value, &field.ty),
                        None => field.optional,
                    })
            }),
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
            Self::Float(bits) => json!({"$float": f64::from_bits(*bits).to_string()}),
            Self::Datetime(text) => json!({"$datetime": text}),
            Self::Duration(n) => json!({"$duration": format!("{n}ns")}),
            Self::String(s) => Value::String(s.clone()),
            Self::Bytes(bytes) => json!({"$bytes": base64(bytes)}),
            Self::List(items) => Value::Array(items.iter().map(Self::json).collect()),
            Self::Map(items) => {
                let map: Value = items.iter().map(|(k, v)| (k.clone(), v.json())).collect();
                json!({"$map": map})
            }
            // The name of a field is an identifier, so it is no marker.
            Self::Record(fields) => fields.iter().map(|(k, v)| (k.clone(), v.json())).collect(),
        }
    }
}

/// The base64 form with padding (RFC 4648, section 4), as the notation has it.
fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let byte = |i: usize| u32::from(group.get(i).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..4 {
            out.push(if i <= group.len() {
                char::from(DIGITS[(bits >> (18 - 6 * i)) as usize & 63])
            } else {
                '='
            });
        }
    }
    out
}

// The fold crate writes UTC with an optional fractional second. Validate
// that subset before a plan can pass text to the runtime's default reader.
fn utc_instant(text: &str) -> bool {
    let Some(utc) = text.strip_suffix('Z') else {
        return false;
    };
    let main = match utc.split_once('.') {
        Some((main, f)) if (1..=9).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_digit()) => {
            main
        }
        Some(_) => return false,
        None => utc,
    };
    if main.len() != 19
        || !main.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            10 => b == b'T',
            13 | 16 => b == b':',
            _ => b.is_ascii_digit(),
        })
    {
        return false;
    }
    // The positions above contain only ASCII digits and fixed separators.
    let number = |s: &str| s.bytes().fold(0u32, |n, b| n * 10 + u32::from(b - b'0'));
    let year = number(&main[..4]);
    let days = match number(&main[5..7]) {
        2 if year.is_multiple_of(400) || year.is_multiple_of(4) && !year.is_multiple_of(100) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return false,
    };
    year > 0
        && (1..=days).contains(&number(&main[8..10]))
        && number(&main[11..13]) < 24
        && number(&main[14..16]) < 60
        && number(&main[17..]) < 60
}
