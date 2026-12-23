//! Records of a check. The runtime names a record type by a description that
//! is never freed, and reads the fields of a type through a trait.

use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex, PoisonError};

use rcl_plan::Type;
use rcl_value::ops::{Shape, TestType};
use rcl_value::value::{Kind, RecordType};

/// The record types of a program, by their names in the plan.
pub type Records = BTreeMap<String, rcl_plan::RecordType>;

/// The name of a record type in the plan with the names of its fields.
type Key = (String, Vec<String>);

/// The description of the record type `ty`.
pub(crate) fn layout(ty: &Type, records: &Records) -> Option<&'static RecordType> {
    // A tool that stays open, such as an editor, checks the same types again
    // and again, so each description is made once.
    static KNOWN: LazyLock<Mutex<HashMap<Key, &'static RecordType>>> =
        LazyLock::new(Mutex::default);
    let record = records.get(ty.record()?)?;
    let names = record.fields.iter().map(|f| f.name.clone()).collect();
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = known.entry((record.name.clone(), names));
    Some(entry.or_insert_with_key(|(_, fields)| {
        let fields: Vec<&str> = fields.iter().map(String::as_str).collect();
        RecordType::leak(&ty.source_name(), &fields)
    }))
}

/// A type of the plan for a test or a conversion of the runtime.
#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    ty: &'a Type,
    records: &'a Records,
}

impl<'a> View<'a> {
    pub fn new(ty: &'a Type, records: &'a Records) -> Self {
        Self { ty, records }
    }
}

impl TestType for View<'_> {
    fn shape(self) -> Option<Shape<Self>> {
        let inner = |ty| View::new(ty, self.records);
        Some(match self.ty {
            Type::Any => Shape::Any,
            Type::Bool => Shape::Exact(Kind::Bool),
            Type::Int => Shape::Exact(Kind::Int),
            Type::Float => Shape::Exact(Kind::Float),
            Type::Duration => Shape::Exact(Kind::Duration),
            Type::Datetime => Shape::Exact(Kind::Datetime),
            Type::String => Shape::Exact(Kind::String),
            Type::Bytes => Shape::Exact(Kind::Bytes),
            Type::Null => Shape::Exact(Kind::Null),
            Type::Nullable(ty) => Shape::Nullable(inner(ty)),
            Type::List(ty) => Shape::List(inner(ty)),
            Type::Map(ty) => Shape::Map(inner(ty)),
            Type::Record(_) => Shape::Record(layout(self.ty, self.records)?),
            Type::Stream | Type::Unknown => return None,
        })
    }

    fn member(self, index: usize) -> Option<(Self, bool)> {
        let record = self.records.get(self.ty.record()?)?;
        let field = record.fields.get(index)?;
        Some((View::new(&field.ty, self.records), field.optional))
    }
}
