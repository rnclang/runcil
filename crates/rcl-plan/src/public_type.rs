//! Source names and anonymous shapes in public signatures.

use crate::{Plan, Type};

/// The types of the prelude that have a plain name in every file
/// (language.md, section 28.8). `Error` and `FileInfo` have no plain name.
pub const PRELUDE_TYPES: [&str; 4] = ["Host", "Inventory", "HostFacts", "OsRelease"];

/// The name of a record type of the prelude for a reader, by its name in the
/// plan, such as `core/Host`: the plain name if it means the type, and the
/// name of its package before it otherwise (tool.md, section "Public
/// information"). `hidden` says whether a declaration has taken a plain name.
/// `None` for every other type.
pub fn prelude_type(name: &str, hidden: impl Fn(&str) -> bool) -> Option<String> {
    let (_, name) = name.split_once('/')?;
    // The record of the result of an operation has no name.
    if !name.starts_with(|c: char| c.is_ascii_uppercase()) || name.contains(['.', '(']) {
        return None;
    }
    Some(if PRELUDE_TYPES.contains(&name) && !hidden(name) {
        name.to_owned()
    } else {
        format!("std/prelude.{name}")
    })
}

impl Plan {
    /// Spell a type of the entry scenario for its help and its description.
    /// Expand records with private layout identities so the reader sees their
    /// fields.
    ///
    /// # Errors
    ///
    /// A record layout is missing or the type expands beyond 128 levels
    /// or 1 MiB. Sharing a subrecord twice at each level can otherwise
    /// double the text for every declaration in the source.
    pub fn public_type(&self, ty: &Type) -> Result<String, &'static str> {
        let hidden = |name: &str| self.record(name).is_some();
        self.public_type_with(ty, &|name| prelude_type(name, hidden))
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

#[cfg(test)]
mod tests {
    use super::prelude_type;

    #[test]
    fn a_type_of_the_prelude_has_a_name_for_a_reader() {
        let rows = [
            ("core/Host", false, Some("Host")),
            ("core/Host", true, Some("std/prelude.Host")),
            ("core/FileInfo", false, Some("std/prelude.FileInfo")),
            ("core/exec.result", false, None),
            ("core/List(string)", false, None),
            ("Host", false, None),
        ];
        for (name, hidden, want) in rows {
            let got = prelude_type(name, |_| hidden);
            assert_eq!(got.as_deref(), want, "{name} {hidden}");
        }
    }
}
