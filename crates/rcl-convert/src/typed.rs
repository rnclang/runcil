//! An expression of Runcil with what the converter knows about it: its type,
//! its precedence, whether it can be absent, and the text that the input
//! gives.

use crate::source;
use crate::value::is_name;

/// The type of an expression, as far as the converter knows it.
#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    /// `string`.
    Str,
    /// `int`.
    Int,
    /// `bool`.
    Bool,
    /// `float`.
    Float,
    /// `any`: a part of a decoded document.
    Any,
    /// A list of values of one type.
    List(Box<Ty>),
    /// `[]`, whose elements have no type yet.
    Empty,
    /// A record.
    Record(Vec<Field>),
    /// A map: a mapping whose keys only a run knows.
    Map(Box<Ty>),
    /// The result of an operation.
    Result(Kind),
    /// Whether a task of another module changed something: a record with the
    /// one field `changed`. The other fields of the result stay in the module.
    Decision,
    /// An entry of a file search. Only its path has a translation.
    FileMatch,
    /// `r.stat` of the result of the module `stat`.
    Stat,
    /// `r.stat.mode`, which Ansible gives as a string of octal digits.
    Mode,
    /// `r.content` of the module `slurp`: text in the form of base64.
    Encoded,
    /// The name of a distribution, which Ansible and os-release write
    /// differently.
    Distribution,
    /// The name of a family of systems.
    Family,
    /// The major version of the system: a string in Ansible, an `int` here.
    Major,
    /// The program that starts the services. The code says whether it is
    /// systemd.
    ServiceManager,
}

/// The reason for a use of the fact `ansible_service_mgr`.
pub const SERVICE_MANAGER: &str = "ansible_service_mgr is converted only in a comparison with systemd: read the manager with a step, such as exec.read";

/// A field of a record.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    /// The name.
    pub name: String,
    /// The type.
    pub ty: Ty,
    /// The field can be missing.
    pub optional: bool,
}

/// The operations by the fields of their results.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `exec` and `sh`.
    Process,
    /// A directory search in traversal order.
    Find,
    /// `fs.stat`.
    Stat,
    /// `fs.read`.
    Read,
    /// `http.get` and the other requests.
    Http,
    /// A step with `each`.
    Loop,
    /// Every other operation: only the common fields are converted.
    Other,
}

impl Ty {
    /// A list of strings.
    pub fn strings() -> Ty {
        Ty::List(Box::new(Ty::Str))
    }

    /// Whether the type has a text of its own in an insertion.
    pub fn is_scalar(&self) -> bool {
        matches!(self, Ty::Str | Ty::Int | Ty::Bool | Ty::Float)
    }

    /// The function that joins maps of the type. Values of different types
    /// do not say themselves that they are `any`.
    pub fn merge(&self) -> &'static str {
        match self {
            Ty::Map(t) if **t == Ty::Any => "merge[any]",
            _ => "merge",
        }
    }

    /// Whether an empty list in it has elements of an unknown type.
    pub fn open(&self) -> bool {
        match self {
            Ty::List(t) => **t == Ty::Empty || t.open(),
            Ty::Record(fields) => fields.iter().any(|f| f.ty == Ty::Empty || f.ty.open()),
            Ty::Map(t) => **t == Ty::Empty || t.open(),
            _ => false,
        }
    }

    /// Whether values of the type can have other fields than one another, at
    /// any depth.
    pub fn varies(&self) -> bool {
        match self {
            Ty::List(t) | Ty::Map(t) => t.varies(),
            Ty::Record(fields) => fields.iter().any(|f| f.optional || f.ty.varies()),
            _ => false,
        }
    }

    /// The type with strings as the elements of the empty lists in it.
    pub fn closed(&self) -> Ty {
        match self {
            Ty::Empty => Ty::strings(),
            Ty::List(t) => Ty::List(Box::new(t.closed())),
            Ty::Map(t) => Ty::Map(Box::new(t.closed())),
            Ty::Record(fields) => Ty::Record(
                fields
                    .iter()
                    .map(|f| Field {
                        ty: f.ty.closed(),
                        ..f.clone()
                    })
                    .collect(),
            ),
            ty => ty.clone(),
        }
    }

    /// The type of a value that is data. `None` for a value without a type
    /// of its own, such as null.
    pub fn of(a: &crate::args::Arg) -> Option<Ty> {
        use crate::args::Arg;
        use crate::value::Scalar;
        Some(match a {
            Arg::Scalar { value, .. } => match value {
                Scalar::Str(_) => Ty::Str,
                Scalar::Int(_) => Ty::Int,
                Scalar::Float(_) => Ty::Float,
                Scalar::Bool(_) => Ty::Bool,
                _ => return None,
            },
            Arg::List(items) => {
                let mut types = items.iter().map(Ty::of);
                let Some(first) = types.next() else {
                    return Some(Ty::Empty);
                };
                Ty::List(Box::new(types.try_fold(first?, |a, b| a.common(&b?))?))
            }
            Arg::Map(entries) => {
                let fields = entries.iter().map(|(name, v)| {
                    Some(Field {
                        name: crate::value::is_name(&name.text).then(|| name.text.clone())?,
                        ty: Ty::of(v)?,
                        optional: false,
                    })
                });
                Ty::Record(fields.collect::<Option<_>>()?)
            }
        })
    }

    /// The type of a value that is one of two. Mappings with different fields
    /// have none, because the two sides of a choice have one type.
    pub fn same(&self, other: &Ty) -> Option<Ty> {
        fn mapping(t: &Ty) -> bool {
            match t {
                Ty::List(t) => mapping(t),
                t => matches!(t, Ty::Record(_)),
            }
        }
        let ty = self.common(other)?;
        (self == other || !mapping(self) || !mapping(other)).then_some(ty)
    }

    /// The type of a place that takes values of both types.
    pub fn common(&self, other: &Ty) -> Option<Ty> {
        match (self, other) {
            (a, b) if a == b => Some(a.clone()),
            (Ty::Empty, l @ Ty::List(_)) | (l @ Ty::List(_), Ty::Empty) => Some(l.clone()),
            (Ty::List(a), Ty::List(b)) => Some(Ty::List(Box::new(a.common(b)?))),
            (Ty::Map(a), Ty::Map(b)) => Some(Ty::Map(Box::new(a.common(b)?))),
            (Ty::Record(a), Ty::Record(b)) => {
                let mut fields = Vec::new();
                for f in a {
                    let twin = b.iter().find(|g| g.name == f.name);
                    fields.push(Field {
                        name: f.name.clone(),
                        ty: match twin {
                            Some(g) => f.ty.common(&g.ty)?,
                            None => f.ty.clone(),
                        },
                        optional: f.optional || twin.is_none_or(|g| g.optional),
                    });
                }
                for g in b.iter().filter(|g| a.iter().all(|f| f.name != g.name)) {
                    fields.push(Field {
                        optional: true,
                        ..g.clone()
                    });
                }
                Some(Ty::Record(fields))
            }
            _ => None,
        }
    }
}

impl Ty {
    /// A fallback for a lookup by one of the map's own keys. It is never
    /// taken, but it must have the value type even for an empty role default.
    pub fn entry_default(&self) -> Option<String> {
        match self {
            Ty::Map(_) => Some("{}".into()),
            Ty::Record(fields) => {
                let mut entries = Vec::new();
                for field in fields.iter().filter(|f| !f.optional) {
                    let key = if is_name(&field.name) {
                        field.name.clone()
                    } else {
                        source::string(&field.name)
                    };
                    entries.push(format!("{key}: {}", field.ty.entry_default()?));
                }
                Some(format!("{{{}}}", entries.join(", ")))
            }
            _ => self.stand_in().map(str::to_owned),
        }
    }

    /// The value that stands where a map has no entry. The converter reads
    /// only keys that the map has, so no run gets it.
    pub fn stand_in(&self) -> Option<&'static str> {
        Some(match self {
            Ty::Str => "\"\"",
            Ty::Int => "0",
            Ty::Float => "0.0",
            Ty::Bool => "false",
            Ty::List(_) | Ty::Empty => "[]",
            _ => return None,
        })
    }
}

/// Whether and why an expression can have no value.
#[derive(Debug, Clone, PartialEq)]
pub enum Absent {
    /// It always has one.
    Never,
    /// The value can be null; the text is the expression in its place.
    Null(&'static str),
    /// The step that gives it can be skipped or fail; the text is the
    /// expression in its place.
    Skipped(&'static str),
    /// The playbook does not always define it: its name.
    Undefined(String),
    /// `default(omit)`: a missing value leaves the argument out.
    Omit,
}

/// The texts that the input gives for a value. Ansible puts the text of a
/// value into a command before it splits the command or runs it, so the
/// converter has to know what stands in it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Given {
    /// The texts of a string, with U+0000 in the place of what the input does
    /// not give.
    pub texts: Vec<String>,
    /// String parameters whose values can reach this expression without
    /// conversion. An explicit string filter ends that requirement.
    pub string_params: Vec<String>,
    /// The value has no other text: nobody gives another one in a run, and a
    /// text that is not in the list is one plain word.
    pub all: bool,
    /// All alternatives come from literal texts. A word with no specified
    /// value cannot serve as a permission or a checksum.
    literal: bool,
    /// The texts of the elements of a list, together.
    element: Option<Box<Given>>,
    /// The texts of the fields of a record.
    fields: Vec<(String, Given)>,
    /// All alternatives have the same keys in the same order.
    fixed_keys: bool,
    /// The fields of the record whose keys are not strings in the YAML file.
    pub others: Vec<String>,
    /// A Boolean or a number that is true in every run, as its text is.
    pub holds: bool,
}

impl Given {
    /// Whether a mapping here or inside a list or record has a non-string key.
    pub fn has_non_string_key(&self) -> bool {
        !self.others.is_empty()
            || self
                .element
                .as_deref()
                .is_some_and(Self::has_non_string_key)
            || self.fields.iter().any(|(_, v)| v.has_non_string_key())
    }

    /// Keep word boundaries visible through a string filter. The result
    /// no longer constrains the type of the original parameter.
    pub fn map_text(&self, change: impl Fn(&str) -> String) -> Given {
        Given {
            texts: self.texts.iter().map(|t| change(t)).collect(),
            all: self.all,
            ..Given::default()
        }
    }

    /// One text.
    pub fn text(s: &str) -> Given {
        Given {
            texts: vec![s.to_owned()],
            all: true,
            literal: true,
            ..Given::default()
        }
    }

    /// Whether the recorded texts cover every possible string.
    pub fn only_literals(&self) -> bool {
        self.all && self.literal && !self.texts.is_empty()
    }

    /// A word without a character that a command reads, such as a number or
    /// the name of a host.
    pub fn word() -> Given {
        Given {
            all: true,
            ..Given::default()
        }
    }

    /// A list of values.
    pub fn list<'a>(items: impl IntoIterator<Item = &'a Given>) -> Given {
        let element = items.into_iter().cloned().reduce(Given::or);
        Given {
            all: element.is_some(),
            element: element.map(Box::new),
            ..Given::default()
        }
    }

    /// A record.
    pub fn record(fields: Vec<(String, Given)>) -> Given {
        Given {
            all: true,
            fields,
            fixed_keys: true,
            ..Given::default()
        }
    }

    /// The entries of a mapping with these fields, each with `key` and `value`.
    pub fn entries(&self) -> Given {
        let entry = |(key, value): &(String, Given)| {
            Given::record(vec![
                ("key".into(), Given::text(key)),
                ("value".into(), value.clone()),
            ])
        };
        let entries: Vec<Given> = self.fields.iter().map(entry).collect();
        let list = Given::list(&entries);
        Given {
            all: list.all && self.all,
            ..list
        }
    }

    /// The exact key order can be lost when a loop joins two records or
    /// when a caller can replace a default.
    pub fn keys(&self) -> Option<impl Iterator<Item = &str>> {
        (self.all && self.fixed_keys && self.others.is_empty())
            .then(|| self.fields.iter().map(|(name, _)| name.as_str()))
    }

    /// The value of a parameter: a caller can give another one.
    pub fn open(self) -> Given {
        Given {
            all: false,
            holds: false,
            ..self
        }
    }

    /// The parameters whose texts are in the value, also inside of it.
    pub fn params(&self) -> Vec<String> {
        let mut out = self.string_params.clone();
        let inner = self.element.as_deref().into_iter();
        for given in inner.chain(self.fields.iter().map(|(_, given)| given)) {
            out.extend(given.params());
        }
        out
    }

    /// Drop a field without claiming that the source had fixed keys or order.
    pub(crate) fn without_field(mut self, name: &str) -> Given {
        self.fields.retain(|(field, _)| field != name);
        self
    }

    /// An element of the list.
    pub fn element(&self) -> Given {
        self.part(self.element.as_deref())
    }

    /// The field `name` of the record.
    pub fn field(&self, name: &str) -> Given {
        self.part(self.fields.iter().find(|(n, _)| n == name).map(|(_, g)| g))
    }

    fn part(&self, part: Option<&Given>) -> Given {
        let part = part.cloned().unwrap_or_default();
        Given {
            all: part.all && self.all,
            holds: part.holds && self.all,
            ..part
        }
    }

    /// What one of two values has.
    pub fn or(self, other: Given) -> Given {
        let mut out = self;
        out.all &= other.all;
        out.holds &= other.holds;
        out.literal &= other.literal;
        out.fixed_keys = out.fixed_keys
            && other.fixed_keys
            && out
                .fields
                .iter()
                .map(|(k, _)| k)
                .eq(other.fields.iter().map(|(k, _)| k));
        for param in other.string_params {
            if !out.string_params.contains(&param) {
                out.string_params.push(param);
            }
        }
        for text in other.texts {
            if !out.texts.contains(&text) {
                out.texts.push(text);
            }
        }
        out.element = match (out.element, other.element) {
            (Some(a), Some(b)) => Some(Box::new(a.or(*b))),
            (a, b) => a.or(b),
        };
        out.others.extend(other.others);
        for (name, given) in other.fields {
            match out.fields.iter_mut().find(|(n, _)| *n == name) {
                Some((_, own)) => *own = std::mem::take(own).or(given),
                None => out.fields.push((name, given)),
            }
        }
        out
    }
}

/// The precedence of an expression, from `if` to a name.
pub mod level {
    /// `a if b else c`.
    pub const IF: u8 = 1;
    /// `a ?? b`.
    pub const ELSE: u8 = 2;
    /// `a or b`.
    pub const OR: u8 = 3;
    /// `a and b`.
    pub const AND: u8 = 4;
    /// `not a`.
    pub const NOT: u8 = 5;
    /// A comparison or a test.
    pub const TEST: u8 = 6;
    /// `a + b`.
    pub const SUM: u8 = 7;
    /// `a * b`.
    pub const PRODUCT: u8 = 8;
    /// A name, a literal, a call, a field.
    pub const ATOM: u8 = 10;
}

/// A part of a text.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// Text that the input gives.
    Text(String),
    /// An expression whose text in an insertion is the one that Ansible
    /// writes.
    Code(Code),
    /// A list whose elements are words of a command.
    Words(String),
}

/// An expression that stands in a text.
#[derive(Debug, Clone, PartialEq)]
pub struct Code {
    /// The expression.
    pub code: String,
    /// Its precedence.
    pub level: u8,
    /// It has the type `string`.
    pub string: bool,
    /// Its text, if the input gives it.
    pub known: Option<String>,
    /// The texts that it can have.
    pub given: Given,
}

/// An expression of Runcil.
#[derive(Debug, Clone, PartialEq)]
pub struct Typed {
    /// The source.
    pub code: String,
    /// The precedence of the source.
    pub level: u8,
    /// The type.
    pub ty: Ty,
    /// Whether it can have no value.
    pub absent: Absent,
    /// The parts of a text that is written in place.
    pub parts: Option<Vec<Part>>,
    /// The text of a string that the input gives.
    pub known: Option<String>,
    /// The texts that the value can have.
    pub given: Given,
    /// The source and the precedence of the negated condition, where it is
    /// shorter than `not (...)`.
    pub not: Option<(String, u8)>,
    /// What has a value where the condition is true.
    pub yes: Vec<String>,
    /// What has a value where the condition is false.
    pub no: Vec<String>,
    /// The value is a secret.
    pub secret: bool,
}

impl Typed {
    /// An expression of a type and a precedence.
    pub fn new(code: impl Into<String>, ty: Ty, level: u8) -> Typed {
        let code = code.into();
        let holds = match ty {
            Ty::Bool => code == "true",
            Ty::Int | Ty::Float => code.parse::<f64>().is_ok_and(|n| n != 0.0),
            _ => false,
        };
        Typed {
            code,
            level,
            ty,
            absent: Absent::Never,
            parts: None,
            known: None,
            given: Given {
                holds,
                ..Given::default()
            },
            not: None,
            yes: Vec::new(),
            no: Vec::new(),
            secret: false,
        }
    }

    /// Whether the condition is true only where the one with the source `part`
    /// is: it is that one, or a part of it between the words `and`.
    pub fn holds(&self, part: &str) -> bool {
        if self.code == part {
            return true;
        }
        // An expression inside a string can have strings of its own.
        if self.level != level::AND || self.code.contains("$(") {
            return false;
        }
        // The words in brackets and in strings are no parts.
        let mut depth = 0;
        let mut quote = None;
        let mut escaped = false;
        let mut start = 0;
        let mut parts = Vec::new();
        for (i, c) in self.code.char_indices() {
            match quote {
                Some(_) if escaped => escaped = false,
                Some('"') if c == '\\' => escaped = true,
                Some(q) if c == q => quote = None,
                Some(_) => {}
                None => match c {
                    '"' | '\'' => quote = Some(c),
                    '(' | '[' | '{' => depth += 1,
                    ')' | ']' | '}' => depth -= 1,
                    ' ' if depth == 0 && self.code[i..].starts_with(" and ") => {
                        parts.push(&self.code[start..i]);
                        start = i + 5;
                    }
                    _ => {}
                },
            }
        }
        parts.push(&self.code[start..]);
        parts.contains(&part)
    }

    /// A value whose text is always one plain word.
    pub fn word(code: impl Into<String>, ty: Ty, level: u8) -> Typed {
        Typed {
            given: Given::word(),
            ..Typed::new(code, ty, level)
        }
    }

    /// A string that the input gives.
    pub fn text(s: &str) -> Typed {
        Typed {
            known: Some(s.to_owned()),
            given: Given::text(s),
            parts: Some(vec![Part::Text(s.to_owned())]),
            ..Typed::new(source::string(s), Ty::Str, level::ATOM)
        }
    }

    /// `true` or `false`.
    pub fn bool(b: bool) -> Typed {
        Typed {
            not: Some(((!b).to_string(), level::ATOM)),
            ..Typed::new(b.to_string(), Ty::Bool, level::ATOM)
        }
    }

    /// The variable `name` where nothing gives it a value.
    pub fn nothing(name: &str) -> Typed {
        Typed {
            absent: Absent::Undefined(name.to_owned()),
            ..Typed::new("null", Ty::Empty, level::ATOM)
        }
    }

    /// Whether no value can stand here.
    pub fn is_nothing(&self) -> bool {
        self.code == "null" && matches!(self.absent, Absent::Undefined(_))
    }

    /// A condition with its negation.
    pub fn test(code: String, level: u8, not: String, not_level: u8) -> Typed {
        Typed {
            not: Some((not, not_level)),
            ..Typed::new(code, Ty::Bool, level)
        }
    }

    /// The value of a condition that is `true` or `false` in every run.
    pub fn constant(&self) -> Option<bool> {
        match self.code.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    /// The source, in parentheses if its precedence is below `level`.
    pub fn at(&self, level: u8) -> String {
        if self.level >= level {
            self.code.clone()
        } else {
            format!("({})", self.code)
        }
    }

    /// The value next to one of the same type, such as after `??`. Braces alone
    /// are a record there, and a function for maps makes them a map.
    pub fn beside(&self) -> Typed {
        let braces = self.code.starts_with('{') && self.code != "{}" && self.level == level::ATOM;
        if !braces || !matches!(self.ty, Ty::Map(_)) {
            return self.clone();
        }
        Typed {
            code: format!("{}({})", self.ty.merge(), self.code),
            ..self.clone()
        }
    }

    /// The negated condition.
    pub fn negated(&self) -> Typed {
        let (code, level) = self
            .not
            .clone()
            .unwrap_or_else(|| (format!("not {}", self.at(level::NOT)), level::NOT));
        Typed {
            not: Some((self.code.clone(), self.level)),
            yes: self.no.clone(),
            no: self.yes.clone(),
            secret: self.secret,
            ..Typed::new(code, Ty::Bool, level)
        }
    }

    /// The value of a property.
    pub fn to_value(&self) -> source::Value {
        match &self.parts {
            Some(parts) => text_value(parts),
            None => source::Value::Expr(self.code.clone()),
        }
    }

    /// The expression with a value in every run.
    pub fn present(self) -> Result<Typed, String> {
        match &self.absent {
            Absent::Never => Ok(self),
            Absent::Null(other) | Absent::Skipped(other) => Ok(Typed {
                code: format!("{} ?? {other}", self.at(level::OR)),
                level: level::ELSE,
                absent: Absent::Never,
                parts: None,
                ..self
            }),
            Absent::Undefined(name) => Err(format!("{name}{}", crate::undefined::HINT)),
            Absent::Omit => Err("default(omit) is converted only as the value of an option".into()),
        }
    }

    /// The value in a text, for a place where a test says that it is there.
    pub fn there(self) -> Vec<Part> {
        let string = self.ty == Ty::Str;
        vec![Part::Code(Code {
            code: self.code,
            level: self.level,
            string,
            known: None,
            given: Given::default(),
        })]
    }

    /// The parts of the text that Ansible writes for the value.
    pub fn into_parts(self) -> Result<Vec<Part>, String> {
        let t = self.present()?;
        if let Some(parts) = t.parts {
            return Ok(parts);
        }
        let one = |code: String, level: u8, string: bool| {
            Ok(vec![Part::Code(Code {
                code,
                level,
                string,
                known: t.known.clone(),
                given: match &t.ty {
                    Ty::Str => t.given.clone(),
                    // A number, True and False are plain words.
                    _ => Given::word(),
                },
            })])
        };
        match &t.ty {
            Ty::Str => one(t.code.clone(), t.level, true),
            Ty::Int | Ty::Float if t.code.bytes().all(|b| b.is_ascii_digit() || b == b'.') => {
                Ok(vec![Part::Text(t.code.clone())])
            }
            Ty::Int | Ty::Float | Ty::Major => one(t.code.clone(), t.level, false),
            // Python writes a Boolean as True or False.
            Ty::Bool => match t.constant() {
                Some(b) => Ok(vec![Part::Text(if b { "True" } else { "False" }.into())]),
                None => one(
                    format!("\"True\" if {} else \"False\"", t.at(level::ELSE)),
                    level::IF,
                    true,
                ),
            },
            Ty::Any => Err("a value of a decoded document in a text is not converted: decode it into a type with json.decode[T]".into()),
            Ty::List(_) | Ty::Empty => {
                Err("a list in a text is not converted: join it with a separator".into())
            }
            Ty::Record(_) | Ty::Map(_) => {
                Err("a mapping in a text is not converted: write its fields".into())
            }
            Ty::Distribution | Ty::Family => Err(format!(
                "Ansible writes the name of a system differently in a text: use {} with its own values",
                t.code
            )),
            Ty::ServiceManager => Err(SERVICE_MANAGER.into()),
            Ty::Result(_) | Ty::Decision | Ty::FileMatch | Ty::Stat | Ty::Mode | Ty::Encoded => {
                Err("a whole result in a text is not converted: write its fields".into())
            }
        }
    }

    /// A string with these parts.
    pub fn joined(parts: Vec<Part>) -> Typed {
        let mut merged: Vec<Part> = Vec::new();
        for part in parts {
            match (merged.last_mut(), part) {
                (_, Part::Text(t)) if t.is_empty() => {}
                (Some(Part::Text(last)), Part::Text(t)) => last.push_str(&t),
                (_, part) => merged.push(part),
            }
        }
        if let [Part::Code(c)] = merged.as_slice()
            && c.string
        {
            return Typed {
                known: c.known.clone(),
                given: c.given.clone(),
                ..Typed::new(c.code.clone(), Ty::Str, c.level)
            };
        }
        let fixed = |p: &Part| match p {
            Part::Text(_) => true,
            Part::Code(c) => c.known.is_some() || c.given.all && c.given.texts.is_empty(),
            Part::Words(_) => false,
        };
        Typed {
            known: known(&merged),
            given: Given {
                texts: vec![shown(&merged)],
                all: merged.iter().all(fixed),
                ..Given::default()
            },
            parts: Some(merged.clone()),
            ..Typed::new(quoted(&merged), Ty::Str, level::ATOM)
        }
    }
}

/// The text of the parts, if the input gives all of it.
pub fn known(parts: &[Part]) -> Option<String> {
    parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => Some(t.as_str()),
            Part::Code(c) => c.known.as_deref(),
            Part::Words(_) => None,
        })
        .collect()
}

/// The text of the parts, with U+0000 in the place of what the input does not
/// give.
pub fn shown(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => t.as_str(),
            Part::Code(c) => c.known.as_deref().unwrap_or("\0"),
            Part::Words(_) => "\0",
        })
        .collect()
}

/// A string literal with these parts.
pub(crate) fn quoted(parts: &[Part]) -> String {
    match parts {
        [] => "\"\"".to_owned(),
        [Part::Text(t)] => source::string(t),
        _ => format!("\"{}\"", inserted(parts, source::escape)),
    }
}

/// The parts with their insertions, as `$name` where nothing that follows
/// could belong to the name, and else as `$(...)`. `escape` writes the text
/// between them.
pub fn inserted(parts: &[Part], escape: fn(&str) -> String) -> String {
    let mut out = String::new();
    for (i, part) in parts.iter().enumerate() {
        let code = match part {
            Part::Text(t) => {
                out.push_str(&escape(t));
                continue;
            }
            Part::Code(c) => &c.code,
            Part::Words(code) => code,
        };
        let joins = matches!(parts.get(i + 1), Some(Part::Text(t))
            if t.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'));
        if is_name(code) && !joins {
            out.push_str(&format!("${code}"));
        } else {
            out.push_str(&format!("$({code})"));
        }
    }
    out
}

/// A property value for a text: a block literal where it has several lines.
pub fn text_value(parts: &[Part]) -> source::Value {
    match parts {
        [Part::Text(t)] => source::text_value(t),
        _ => {
            let block = inserted(parts, |t| t.replace('$', "$$"));
            // Two parts and more: an expression alone has no lines.
            let lines = parts
                .iter()
                .any(|p| matches!(p, Part::Text(t) if t.trim_end_matches('\n').contains('\n')));
            if lines && source::fits_block(&block) {
                source::Value::Insert(block)
            } else {
                source::Value::Expr(quoted(parts))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(code: &str) -> Part {
        Part::Code(Code {
            code: code.into(),
            level: level::ATOM,
            string: true,
            known: None,
            given: Given::default(),
        })
    }

    #[test]
    fn insertions_take_the_short_form_where_they_can() {
        let text = |t: &str| Part::Text(t.into());
        let rows = [
            (vec![text("a "), code("b")], "\"a $b\""),
            (vec![code("b"), text("/c")], "\"$b/c\""),
            (vec![code("b"), text("_c")], "\"$(b)_c\""),
            (vec![code("a.b"), text(".c")], "\"$(a.b).c\""),
            (vec![text("5$ "), code("a")], "\"5$$ $a\""),
            (vec![code("a")], "a"),
            (vec![text("a"), text("b")], "\"ab\""),
            (vec![], "\"\""),
        ];
        for (parts, want) in rows {
            assert_eq!(Typed::joined(parts).code, want);
        }
    }

    #[test]
    fn records_with_other_fields_have_a_common_type() {
        let field = |name: &str, ty: Ty, optional| Field {
            name: name.into(),
            ty,
            optional,
        };
        let a = Ty::Record(vec![
            field("x", Ty::Str, false),
            field("l", Ty::Empty, false),
        ]);
        let b = Ty::Record(vec![
            field("l", Ty::strings(), false),
            field("y", Ty::Int, false),
        ]);
        assert_eq!(
            a.common(&b),
            Some(Ty::Record(vec![
                field("x", Ty::Str, true),
                field("l", Ty::strings(), false),
                field("y", Ty::Int, true),
            ]))
        );
        assert_eq!(Ty::Int.common(&Ty::Str), None);
    }
}
