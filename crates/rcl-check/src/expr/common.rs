//! Common types of inferred list elements, branches and arguments.
//! Follow language.md section 4.11 from left to right.

use std::collections::BTreeMap;

use rcl_diag::Span;
use rcl_plan::{Field, RecordType, Type};

use crate::Checker;

use super::required;

enum Work<'a> {
    Pair(&'a Type, &'a Type),
    Wrap(fn(Type) -> Type),
    Record((&'a str, &'a str), Vec<(&'a Field, &'a Field)>),
}

impl Checker<'_> {
    /// Prefer an existing type, including its field order. Synthesize a
    /// layout only when neither input can represent both values.
    pub(crate) fn common_type(&mut self, left: &Type, right: &Type, at: Span) -> Option<Type> {
        use Type::{List, Map, Null, Nullable, Record};
        // A chain of declarations can be much deeper than a single
        // expression. Finish children first and share repeated pairs.
        let mut pending = vec![Work::Pair(left, right)];
        let mut results = Vec::<Type>::new();
        let mut layouts = Vec::new();
        let mut merged = BTreeMap::new();
        while let Some(work) = pending.pop() {
            let (a, b) = match work {
                Work::Pair(a, b) => (a, b),
                Work::Wrap(wrap) => {
                    let child = results.pop()?;
                    results.push(wrap(child));
                    continue;
                }
                Work::Record(key, pairs) => {
                    let name = format!(
                        "record.common.{}.{}.{}.{}",
                        self.catalog.module,
                        self.scope,
                        at.start,
                        self.records.len() + layouts.len()
                    );
                    let start = results.len() - pairs.len();
                    let fields = pairs
                        .into_iter()
                        .zip(results.drain(start..))
                        .map(|((a, b), ty)| Field {
                            name: a.name.clone(),
                            ty,
                            optional: a.optional || b.optional,
                            default: None,
                        })
                        .collect();
                    layouts.push(RecordType {
                        name: name.clone(),
                        fields,
                    });
                    merged.insert(key, name.clone());
                    results.push(Record(name));
                    continue;
                }
            };
            if let (Record(a), Record(b)) = (a, b)
                && let Some(name) = merged.get(&(a.as_str(), b.as_str()))
            {
                results.push(Record(name.clone()));
                continue;
            }
            if self.assignable(b, a) {
                results.push(a.clone());
            } else if self.assignable(a, b) {
                results.push(b.clone());
            } else {
                match (a, b) {
                    (Null, ty) | (ty, Null) => results.push(Type::nullable(ty.clone())),
                    (Nullable(_), _) | (_, Nullable(_)) => {
                        pending.push(Work::Wrap(Type::nullable));
                        pending.push(Work::Pair(required(a), required(b)));
                    }
                    (List(a), List(b)) => {
                        pending.push(Work::Wrap(Type::list));
                        pending.push(Work::Pair(a, b));
                    }
                    (Map(a), Map(b)) => {
                        pending.push(Work::Wrap(Type::map));
                        pending.push(Work::Pair(a, b));
                    }
                    (Record(a), Record(b)) => {
                        let first = &self.records.get(a)?.fields;
                        let second = &self.records.get(b)?.fields;
                        if first.len() != second.len() {
                            return None;
                        }
                        let mut by_name: BTreeMap<_, _> =
                            second.iter().map(|f| (&f.name, f)).collect();
                        let mut pairs = Vec::with_capacity(first.len());
                        for field in first {
                            pairs.push((field, by_name.remove(&field.name)?));
                        }
                        let tasks: Vec<_> = pairs
                            .iter()
                            .rev()
                            .map(|&(x, y)| Work::Pair(&x.ty, &y.ty))
                            .collect();
                        pending.push(Work::Record((a, b), pairs));
                        pending.extend(tasks);
                    }
                    _ => return None,
                }
            }
        }
        // Publish only complete layouts. A failed join leaves no types behind.
        self.records
            .extend(layouts.into_iter().map(|r| (r.name.clone(), r)));
        results.pop()
    }
}
