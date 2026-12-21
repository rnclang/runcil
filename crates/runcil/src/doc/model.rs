//! Public facts only. Renderers never receive a plan, a source file,
//! resource contents or the text of a redacted expression.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use rcl_check::Checked;
use rcl_plan::{Plan, Type};
use rcl_project::Project;
use rcl_syntax::{
    Parsed,
    ast::{Decl, TemplatePart},
};
use serde::Serialize;

#[derive(Default)]
pub(super) struct Selection {
    entries: BTreeMap<String, Entry>,
    // Sort by logical path and declaration position, independent of which
    // entry first refers to a particular signature.
    templates: BTreeMap<(String, u32), Template>,
}

#[derive(Serialize)]
pub(super) struct Document {
    version: u8,
    pub entries: Vec<Entry>,
    pub templates: Vec<Template>,
}

#[derive(Serialize)]
pub(super) struct Entry {
    pub id: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<String>,
    pub params: Vec<Parameter>,
    pub imports: Vec<Import>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Output>,
}

#[derive(Serialize)]
pub(super) struct Import {
    pub alias: String,
    pub path: String,
    pub refs: Vec<String>,
}

#[derive(Serialize)]
pub(super) struct Template {
    pub id: String,
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    pub params: Vec<Parameter>,
    pub output: Output,
}

#[derive(Serialize)]
pub(super) struct Parameter {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    #[serde(rename = "type")]
    pub ty: String,
    pub required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub positional: Option<bool>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub default: Option<DefaultValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum DefaultValue {
    DefaultSource(String),
    DefaultRedacted(bool),
}

#[derive(Serialize)]
pub(super) struct Output {
    #[serde(rename = "type")]
    pub ty: String,
}

impl Document {
    /// Resolve import links using only the public signatures.
    pub fn template_names(&self) -> HashMap<&str, &str> {
        self.templates
            .iter()
            .map(|t| (t.id.as_str(), t.name.as_str()))
            .collect()
    }
}

impl Selection {
    pub fn add(
        &mut self,
        project: &Project,
        checked: &Checked,
        show_defaults: bool,
    ) -> Result<(), &'static str> {
        let path = project.entry();
        if self.entries.contains_key(path) {
            return Ok(());
        }
        let source = project.entry_syntax();
        let id = file_id(path);
        let plan = &checked.plan;
        let params: Vec<_> = plan
            .command_line
            .iter()
            .map(|opt| {
                let var = plan.var(opt.param);
                Parameter {
                    id: parameter_id(&id, &var.name),
                    name: var.name.clone(),
                    option: Some(format!("--{}", opt.option)),
                    ty: var.ty.source_name(),
                    required: opt.default_text.is_none(),
                    positional: Some(opt.primary),
                    default: opt.default_text.as_ref().map(|text| {
                        if show_defaults && checked.literal_defaults.contains(&opt.param) {
                            DefaultValue::DefaultSource(text.clone())
                        } else {
                            DefaultValue::DefaultRedacted(true)
                        }
                    }),
                    doc: opt.doc.clone(),
                }
            })
            .collect();

        self.signatures(source, None);
        let imports = project
            .imports()
            .map(|(alias, file)| Import {
                alias: alias.to_owned(),
                path: file.source.name().to_owned(),
                refs: checked
                    .template_refs
                    .get(alias)
                    .map_or_else(Vec::new, |names| self.signatures(file, Some(names))),
            })
            .collect();

        let output = plan
            .scenario
            .output
            .as_ref()
            .map(|value| public_type(plan, &value.ty).map(|ty| Output { ty }))
            .transpose()?;
        let scenario = !params.is_empty() || !source.file.items.is_empty() || output.is_some();
        let usage = scenario.then(|| usage(path, plan));
        self.entries.insert(
            path.to_owned(),
            Entry {
                id,
                path: path.to_owned(),
                doc: source.file_documentation(),
                usage,
                params,
                imports,
                output,
            },
        );
        Ok(())
    }

    fn signatures(&mut self, parsed: &Parsed, names: Option<&HashSet<String>>) -> Vec<String> {
        let mut refs = Vec::new();
        let path = parsed.source.name();
        for decl in &parsed.file.declarations {
            let Decl::Template(t) = decl else { continue };
            let name = &t.name.name;
            if names.is_some_and(|set| !set.contains(name)) {
                continue;
            }
            let template = self
                .templates
                .entry((path.to_owned(), t.header.start))
                .or_insert_with(|| {
                    let id = format!("{}--template--{}", file_id(path), encode(name));
                    // After a successful check these are the declared public
                    // types, free of any module indices used inside the plan.
                    let params = t
                        .parts
                        .iter()
                        .filter_map(|part| {
                            let TemplatePart::Param(p) = part else {
                                return None;
                            };
                            Some(Parameter {
                                id: parameter_id(&id, &p.name.name),
                                name: p.name.name.clone(),
                                option: None,
                                ty: p.ty.to_string(),
                                required: p.default.is_none(),
                                positional: None,
                                default: p
                                    .default
                                    .as_ref()
                                    .map(|_| DefaultValue::DefaultRedacted(true)),
                                doc: parsed.documentation(p.span),
                            })
                        })
                        .collect();
                    Template {
                        id,
                        path: path.to_owned(),
                        name: name.clone(),
                        doc: parsed.documentation(t.header),
                        params,
                        output: Output {
                            ty: t
                                .result
                                .as_ref()
                                .map_or_else(|| "string".to_owned(), ToString::to_string),
                        },
                    }
                });
            refs.push(template.id.clone());
        }
        refs
    }

    pub fn finish(self) -> Document {
        Document {
            version: 1,
            entries: self.entries.into_values().collect(),
            templates: self.templates.into_values().collect(),
        }
    }
}

fn file_id(path: &str) -> String {
    format!("d-{}", encode(path))
}

fn parameter_id(owner: &str, name: &str) -> String {
    format!("{owner}--param--{}", encode(name))
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "_{b:02X}");
        }
    }
    out
}

fn usage(path: &str, plan: &Plan) -> String {
    let path = if path.starts_with('-') {
        format!("./{path}")
    } else {
        path.to_owned()
    };
    let path = if path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"./_-".contains(&b))
    {
        path
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    };
    let mut out = format!("runcil run {path} [options]");
    if let Some(opt) = plan.command_line.iter().find(|opt| opt.primary) {
        if opt.default_text.is_some() {
            let _ = write!(out, " [--] [<{}>]", opt.option);
        } else {
            let _ = write!(out, " [--] <{}>", opt.option);
        }
    }
    out
}

/// Reusing an anonymous value twice at each level can double the type
/// text for every line of source. Bound both nesting and the cumulative
/// size of a single expanded output type before allocating the page.
fn public_type(plan: &Plan, ty: &Type) -> Result<String, &'static str> {
    fn append(plan: &Plan, ty: &Type, depth: usize, out: &mut String) -> Result<(), &'static str> {
        if depth > rcl_syntax::parser::MAX_DEPTH {
            return Err("output type is too deeply nested to document. Use a named record");
        }
        match ty {
            Type::List(t) | Type::Map(t) => {
                out.push_str(if matches!(ty, Type::List(_)) {
                    "list["
                } else {
                    "map["
                });
                append(plan, t, depth + 1, out)?;
                out.push(']');
            }
            Type::Nullable(t) => {
                append(plan, t, depth + 1, out)?;
                out.push('?');
            }
            Type::Record(name)
                if name.starts_with("record.")
                    || name.contains('/')
                    || name.starts_with("module.") =>
            {
                let record = plan.record(name).ok_or("missing output record layout")?;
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
                    append(plan, &field.ty, depth + 1, out)?;
                }
                out.push('}');
            }
            _ => out.push_str(&ty.source_name()),
        }
        if out.len() > (1 << 20) {
            return Err("expanded output type exceeds 1 MiB. Use a named record");
        }
        Ok(())
    }
    let mut text = String::new();
    append(plan, ty, 0, &mut text)?;
    Ok(text)
}
