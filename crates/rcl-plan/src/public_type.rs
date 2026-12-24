//! Source names and anonymous shapes in public signatures.

use crate::{Plan, Type};

impl Plan {
    /// Spell a type for documentation and help. Expand records with
    /// private layout identities so the reader sees their fields.
    ///
    /// # Errors
    ///
    /// A record layout is missing or the type expands beyond 128 levels
    /// or 1 MiB. Sharing a subrecord twice at each level can otherwise
    /// double the text for every declaration in the source.
    pub fn public_type(&self, ty: &Type) -> Result<String, &'static str> {
        self.public_type_with(ty, &|_| None)
    }

    /// [`Plan::public_type`] with the names that `named` gives record types,
    /// by their names in the plan.
    ///
    /// # Errors
    ///
    /// As for [`Plan::public_type`].
    pub fn public_type_with(
        &self,
        ty: &Type,
        named: &dyn Fn(&str) -> Option<String>,
    ) -> Result<String, &'static str> {
        fn append(
            plan: &Plan,
            ty: &Type,
            named: &dyn Fn(&str) -> Option<String>,
            depth: usize,
            out: &mut String,
        ) -> Result<(), &'static str> {
            if depth > 128 {
                return Err("type is too deeply nested to display. Use a named record");
            }
            match ty {
                Type::List(t) | Type::Map(t) => {
                    out.push_str(if matches!(ty, Type::List(_)) {
                        "list["
                    } else {
                        "map["
                    });
                    append(plan, t, named, depth + 1, out)?;
                    out.push(']');
                }
                Type::Nullable(t) => {
                    append(plan, t, named, depth + 1, out)?;
                    out.push('?');
                }
                Type::Record(name) if let Some(text) = named(name) => out.push_str(&text),
                Type::Record(name)
                    if name.starts_with("record.")
                        || name.contains('/')
                        || name.starts_with("module.")
                        || name.starts_with("operation.") =>
                {
                    let record = plan.record(name).ok_or("missing record layout")?;
                    out.push('{');
                    for (i, field) in record.fields.iter().enumerate() {
                        if i != 0 {
                            out.push_str(", ");
                        }
                        out.push_str(&field.name);
                        if field.optional {
                            out.push('?');
                        }
                        out.push_str(": ");
                        append(plan, &field.ty, named, depth + 1, out)?;
                    }
                    out.push('}');
                }
                _ => out.push_str(&ty.source_name()),
            }
            if out.len() > (1 << 20) {
                return Err("expanded type exceeds 1 MiB. Use a named record");
            }
            Ok(())
        }
        let mut text = String::new();
        append(self, ty, named, 0, &mut text)?;
        Ok(text)
    }
}
