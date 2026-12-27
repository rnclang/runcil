//! Types in the plan.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The type of a variable, an expression or a field of a record.
///
/// In JSON a type is a string in the type grammar of the language:
/// the primitive types, `list[T]`, `map[T]` and `T?` for
/// the nullable form of `T`, and the resource type `stream`. The inferred
/// type `null` is reserved for expressions. A record type is the name of an entry of
/// [`Plan::types`](crate::Plan::types), such as `core/exec.result`.
///
/// The name of a record type is a word and an optional type in parentheses:
/// `core/exec.result(list[string])`. The word has no white space and none of
/// the characters `[`, `]`, `(`, `)` and `?`, and it is none of the names of
/// the other types. So the text of a type reads back to the same type.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Type {
    /// `any`: data with a dynamic type, including null.
    Any,
    /// `string`: a sequence of Unicode scalar values.
    String,
    /// `bytes`: an arbitrary sequence of octets.
    Bytes,
    /// `int`: a whole number of 64 bits.
    Int,
    /// `bool`: `true` or `false`.
    Bool,
    /// `float`: a finite IEEE 754 binary64 value.
    Float,
    /// `datetime`: an instant with nanosecond precision.
    Datetime,
    /// `duration`: a signed number of nanoseconds.
    Duration,
    /// `list[T]`: a list of values of the type `T`.
    List(Box<Type>),
    /// `map[T]`: a map from strings to values of the type `T`.
    Map(Box<Type>),
    /// The inferred type of a null literal. It cannot be declared in source.
    Null,
    /// The type of `[]`'s elements and of `{}` while the check looks for it
    /// in the other parts of an expression (language.md, section 4.11). It
    /// fits every type but null. No plan has it, and its text is no type.
    Unknown,
    /// `T?`: a value of the type `T`, or null.
    Nullable(Box<Type>),
    /// A record type of [`Plan::types`](crate::Plan::types), by its name.
    Record(String),
    /// `stream`: a reference to bytes outside the scenario, which only an
    /// operation reads (network.md, section 10). It is no data type: no
    /// other type takes it, and only `bytes` widens to it, because a stream
    /// made of a value gives the bytes of that value.
    Stream,
}

impl Type {
    /// `list[item]`.
    pub fn list(item: Type) -> Type {
        Type::List(Box::new(item))
    }

    /// `map[value]`.
    pub fn map(value: Type) -> Type {
        Type::Map(Box::new(value))
    }

    /// Whether this is `string` or `string?`.
    pub fn is_text(&self) -> bool {
        match self {
            Type::String => true,
            Type::Nullable(inner) => **inner == Type::String,
            _ => false,
        }
    }

    /// `inner?`.
    pub fn nullable(inner: Type) -> Type {
        Type::Nullable(Box::new(inner))
    }

    /// Whether a value of this type can take the wider type without
    /// changing its representation. Record permutations are handled separately.
    pub fn widens_to(&self, target: &Type) -> bool {
        if self == target {
            return true;
        }
        match (self, target) {
            (Type::Unknown, target) => *target != Type::Null,
            // A record under any becomes a map, even in a nested list.
            // That conversion needs an operation, never a no-op widening.
            (Type::Record(_), Type::Any) => false,
            // A stream is no data (network.md, section 10.3).
            (Type::Stream, Type::Any) => false,
            (Type::List(inner) | Type::Map(inner) | Type::Nullable(inner), Type::Any) => {
                inner.widens_to(target)
            }
            (_, Type::Any) => true,
            (Type::Null, Type::Nullable(_)) => true,
            (Type::Nullable(a), Type::Nullable(b))
            | (Type::List(a), Type::List(b))
            | (Type::Map(a), Type::Map(b)) => a.widens_to(b),
            (_, Type::Nullable(inner)) => self.widens_to(inner),
            (Type::Bytes, Type::Stream) => true,
            _ => false,
        }
    }

    /// Whether this type provides a record layout for a binding, including
    /// inside a list, map or nullable value.
    pub fn contains_record(&self) -> bool {
        let mut ty = self;
        while let Type::List(inner) | Type::Map(inner) | Type::Nullable(inner) = ty {
            ty = inner;
        }
        matches!(ty, Type::Record(_))
    }

    /// The pairs of types in values.md, section 10.2. Exactness, null
    /// and UTF-8 validity are properties of the individual value.
    pub(crate) fn converts_to(&self, target: &Type) -> bool {
        if self == target || matches!(self, Type::Any) || matches!(target, Type::Any) {
            return true;
        }
        match (self, target) {
            (Type::Null, Type::Nullable(_)) => true,
            (Type::Nullable(from), to) => from.converts_to(to),
            (from, Type::Nullable(to)) => from.converts_to(to),
            (Type::List(from), Type::List(to)) | (Type::Map(from), Type::Map(to)) => {
                from.converts_to(to)
            }
            (Type::Int, Type::Float)
            | (Type::Float, Type::Int)
            | (Type::String, Type::Bytes)
            | (Type::Bytes, Type::String) => true,
            (from, Type::String) => from.scalar(),
            _ => false,
        }
    }

    /// Whether a value of this type fits a place of the target data type
    /// (language.md, section 4.10). Assignment can change record layouts.
    pub fn assignable_to<'a>(
        &'a self,
        target: &'a Type,
        record: impl Fn(&str) -> Option<&'a crate::RecordType>,
    ) -> bool {
        use Type::{Any, List, Map, Null, Nullable, Record};
        let mut pending = vec![(self, target)];
        let mut seen = std::collections::BTreeSet::new();
        while let Some((from, to)) = pending.pop() {
            match (from, to) {
                (Type::Unknown, Null) => return false,
                (Type::Unknown, _) => {}
                // A stream is no data (network.md, section 10.3).
                (Type::Stream, Any) => return false,
                // A value makes a stream of its bytes, a string of its
                // UTF-8 encoding.
                (Type::String | Type::Bytes, Type::Stream) => {}
                (_, Any) | (Null, Nullable(_)) => {}
                (Nullable(a), Nullable(b)) | (List(a), List(b)) | (Map(a), Map(b)) => {
                    pending.push((a, b));
                }
                (a, Nullable(b)) => pending.push((a, b)),
                (Record(a), Record(b)) if a != b => {
                    if !seen.insert((a, b)) {
                        continue;
                    }
                    let (Some(a), Some(b)) = (record(a), record(b)) else {
                        return false;
                    };
                    let mut fields: std::collections::BTreeMap<_, _> =
                        b.fields.iter().map(|f| (&f.name, f)).collect();
                    if fields.len() != b.fields.len() {
                        return false;
                    }
                    for source in &a.fields {
                        let Some(dest) = fields.remove(&source.name) else {
                            return false;
                        };
                        if source.optional && !dest.optional {
                            return false;
                        }
                        pending.push((&source.ty, &dest.ty));
                    }
                    if fields.values().any(|f| !f.optional) {
                        return false;
                    }
                }
                _ if from == to => {}
                _ => return false,
            }
        }
        true
    }

    /// Whether this type can occur as the target of an `is T` test.
    /// The null literal has no name. Its predicate is `is null`.
    pub fn can_test<'a>(
        &'a self,
        target: &'a Type,
        record: impl Fn(&str) -> Option<&'a crate::RecordType>,
    ) -> bool {
        let mut inner = target;
        while let Type::List(t) | Type::Map(t) | Type::Nullable(t) = inner {
            if matches!(inner, Type::Nullable(_)) && matches!(**t, Type::Nullable(_) | Type::Any) {
                return false;
            }
            inner = t;
        }
        *inner != Type::Null && target.assignable_to(self, record)
    }

    /// Whether equality is defined for two data types (section 8.8).
    /// Only the outer operand may differ in nullability. Compare records
    /// structurally, ignoring declaration names, order and field defaults.
    /// When one operand is `any`, a record on the other side must first
    /// be assigned to `any` so both operands use the dynamic representation.
    pub fn can_equal<'a>(
        &'a self,
        other: &'a Type,
        record: impl Fn(&str) -> Option<&'a crate::RecordType>,
    ) -> bool {
        use Type::{Any, List, Map, Null, Nullable, Record};
        let base = |t: &'a Type| match t {
            Nullable(inner) => inner.as_ref(),
            t => t,
        };
        let (left, right) = (base(self), base(other));
        if *left == Any || *right == Any {
            return self.widens_to(&Any) && other.widens_to(&Any);
        }
        if matches!((self, other), (Null, Nullable(_)) | (Nullable(_), Null)) {
            return true;
        }

        // Repeated fields can share entire subtrees. Visit each pair of
        // layouts once and keep deeply nested definitions off the stack.
        let mut seen = std::collections::BTreeSet::new();
        let mut pending = vec![(left, right)];
        while let Some((a, b)) = pending.pop() {
            match (a, b) {
                (List(a), List(b)) | (Map(a), Map(b)) | (Nullable(a), Nullable(b)) => {
                    pending.push((a, b));
                }
                (Record(a), Record(b)) if a != b => {
                    if !seen.insert((a, b)) {
                        continue;
                    }
                    let (Some(a), Some(b)) = (record(a), record(b)) else {
                        return false;
                    };
                    if a.fields.len() != b.fields.len() {
                        return false;
                    }
                    // Pair fields one to one, even for an unvalidated layout.
                    let mut fields: std::collections::BTreeMap<_, _> =
                        b.fields.iter().map(|f| (&f.name, f)).collect();
                    for field in &a.fields {
                        let Some(other) = fields.remove(&field.name) else {
                            return false;
                        };
                        if field.optional != other.optional {
                            return false;
                        }
                        pending.push((&field.ty, &other.ty));
                    }
                }
                _ if a == b => {}
                _ => return false,
            }
        }
        true
    }

    /// Whether this type satisfies the scalar constraint.
    pub fn scalar(&self) -> bool {
        matches!(
            self,
            Type::String | Type::Int | Type::Float | Type::Bool | Type::Duration | Type::Datetime
        )
    }

    /// Whether values of the type admit order comparisons.
    pub fn ordered(&self) -> bool {
        matches!(
            self,
            Type::Int | Type::Float | Type::String | Type::Duration | Type::Datetime
        )
    }

    /// Spell concrete generic arguments as they appear in source and
    /// command help. The plan uses parentheses for record identities.
    pub fn source_name(&self) -> String {
        let name = self.to_string();
        if name.contains('(') && !name.contains('/') {
            name.replace('(', "[").replace(')', "]").replace(',', ", ")
        } else {
            name
        }
    }

    /// The name of the record type, if this is one.
    pub fn record(&self) -> Option<&str> {
        match self {
            Type::Record(name) => Some(name),
            _ => None,
        }
    }
}

impl fmt::Display for Type {
    /// Writes the type in the type grammar, such as `list[string]`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Any => f.write_str("any"),
            Type::String => f.write_str("string"),
            Type::Bytes => f.write_str("bytes"),
            Type::Int => f.write_str("int"),
            Type::Bool => f.write_str("bool"),
            Type::Duration => f.write_str("duration"),
            Type::Float => f.write_str("float"),
            Type::Datetime => f.write_str("datetime"),
            Type::Null => f.write_str("null"),
            Type::Unknown => f.write_str("?"),
            Type::List(item) => write!(f, "list[{item}]"),
            Type::Map(value) => write!(f, "map[{value}]"),
            Type::Nullable(inner) => write!(f, "{inner}?"),
            Type::Record(name) => f.write_str(name),
            Type::Stream => f.write_str("stream"),
        }
    }
}

/// The error of reading a text that is not a type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadType(pub String);

impl fmt::Display for BadType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a type", self.0)
    }
}

impl std::error::Error for BadType {}

impl FromStr for Type {
    type Err = BadType;

    /// Reads a type that [`Display`](fmt::Display) wrote.
    fn from_str(s: &str) -> Result<Type, BadType> {
        let bad = || BadType(s.to_owned());
        if let Some(inner) = s.strip_suffix('?') {
            let inner: Type = inner.parse().map_err(|_| bad())?;
            // A nullable type of a nullable type has no text of its own.
            if matches!(inner, Type::Nullable(_) | Type::Null) {
                return Err(bad());
            }
            return Ok(Type::nullable(inner));
        }
        if let Some(rest) = s.strip_suffix(']') {
            if let Some(item) = rest.strip_prefix("list[") {
                return Ok(Type::list(item.parse().map_err(|_| bad())?));
            }
            if let Some(value) = rest.strip_prefix("map[") {
                return Ok(Type::map(value.parse().map_err(|_| bad())?));
            }
            if let Some(record) = rest.strip_prefix("partial[")
                && matches!(record.parse::<Type>(), Ok(Type::Record(_)))
            {
                return Ok(Type::Record(s.to_owned()));
            }
            return Err(bad());
        }
        Ok(match s {
            "any" => Type::Any,
            "string" => Type::String,
            "bytes" => Type::Bytes,
            "int" => Type::Int,
            "bool" => Type::Bool,
            "duration" => Type::Duration,
            "float" => Type::Float,
            "datetime" => Type::Datetime,
            "null" => Type::Null,
            "stream" => Type::Stream,
            _ if record_name(s) => Type::Record(s.to_owned()),
            _ => return Err(bad()),
        })
    }
}

/// A record name can carry one or more concrete types in parentheses.
fn record_name(s: &str) -> bool {
    let (word, arg) = match s.split_once('(') {
        Some((word, rest)) => match rest.strip_suffix(')') {
            Some(arg) => (word, Some(arg)),
            None => return false,
        },
        None => (s, None),
    };
    let plain = |c: char| !c.is_whitespace() && !"[]()?,".contains(c);
    !word.is_empty()
        && word.chars().all(plain)
        && !matches!(
            word,
            "string"
                | "bytes"
                | "int"
                | "bool"
                | "duration"
                | "float"
                | "datetime"
                | "any"
                | "null"
                | "list"
                | "map"
                | "stream"
        )
        && arg.is_none_or(record_arguments)
}

/// A comma separates arguments only outside a nested record instance.
fn record_arguments(args: &str) -> bool {
    let mut depth = 0usize;
    let mut start = 0;
    for (i, ch) in args.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => return false,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                if args[start..i].parse::<Type>().is_err() {
                    return false;
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    depth == 0 && args[start..].parse::<Type>().is_ok()
}

impl Serialize for Type {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Type {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Type, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}
