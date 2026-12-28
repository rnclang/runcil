//! Public facts only. Renderers never receive a plan, a source file,
//! resource contents or the text of a redacted expression.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

use rcl_check::Checked;
use rcl_plan::{Plan, Scenario, Step};
use rcl_project::Project;
use rcl_syntax::{
    Parsed,
    ast::{self, Decl, TemplatePart},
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
    /// Inputs a caller supplies when it uses this entry as a module.
    #[serde(flatten)]
    pub bindings: Bindings,
    /// The tags that the annotations of the file write.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// The operations that the file declares.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<Operation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub handlers: Vec<Handler>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Output>,
}

#[derive(Serialize)]
pub(super) struct Operation {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    pub params: Vec<Parameter>,
    /// Inputs a caller supplies to this operation in its own `using` block.
    #[serde(flatten)]
    pub bindings: Bindings,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub handlers: Vec<Handler>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<Output>,
}

/// Only what the caller supplies in `using`. A configured session is local
/// to the declaration and its settings never reach a renderer.
#[derive(Default, Serialize)]
pub(super) struct Bindings {
    /// Required secret declarations in source order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<Binding>,
    /// Required sessions in source order, excluding locally configured ones.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<Binding>,
}

/// The public part of a required secret or session declaration.
#[derive(Serialize)]
pub(super) struct Binding {
    /// Name the caller uses on the left side of the binding.
    pub name: String,
    /// Declared type name, serialized as `type`.
    #[serde(rename = "type")]
    pub ty: String,
    /// Documentation attached to the declaration, if present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Handler {
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

/// Visit each deferred module once per list, even in a diamond of imports.
/// A pending slice ends with the declarations of its scope. Neither hooks
/// nor the steps of handlers can give handlers to the enclosing scope.
fn handlers(project: &Project, checked: &Checked, scenario: &Scenario) -> Vec<Handler> {
    let mut list = Vec::new();
    let mut visited = HashSet::new();
    let mut pending = vec![(scenario.steps.as_slice(), scenario.handlers.as_slice())];
    while let Some((steps, own)) = pending.pop() {
        let Some((step, rest)) = steps.split_first() else {
            list.extend(own.iter().map(|h| Handler {
                path: project.shown(&h.at.file),
                name: h.name.clone(),
                doc: checked.handler_docs.get(&h.at).cloned(),
            }));
            continue;
        };
        pending.push((rest, own));
        match step {
            Step::Operation(op) if op.defer_handlers => {
                if let Some(call) = &op.module
                    && visited.insert(call.module)
                {
                    let child = &checked.plan.modules[call.module as usize].scenario;
                    pending.push((&child.steps, &child.handlers));
                }
            }
            Step::Group(group) if group.defer_handlers => {
                pending.push((&group.steps.steps, &group.steps.handlers));
            }
            Step::Match(_) => {
                for case in step.sequences().into_iter().rev() {
                    pending.push((&case.steps, &case.handlers));
                }
            }
            _ => {}
        }
    }
    list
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
    /// The marker of a scenario parameter: `single`, `command` or `utf8`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<&'static str>,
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

/// The name of a record type of the prelude in a document about `file`.
fn prelude_type(name: &str, file: &ast::File) -> Option<String> {
    rcl_plan::prelude_type(name, |name| {
        file.declarations
            .iter()
            .any(|decl| matches!(decl, Decl::Record(record) if record.name.name == name))
    })
}

/// A written type, in which a name after the alias of the prelude has the
/// name that the document gives the type.
fn written(ty: &ast::TypeRef, file: &ast::File) -> String {
    let mut ty = ty.clone();
    rename(&mut ty, file);
    ty.to_string()
}

fn rename(ty: &mut ast::TypeRef, file: &ast::File) {
    let of_prelude = |alias: &str| {
        file.declarations.iter().any(|decl| {
            matches!(decl, Decl::Import(import)
                if import.alias.name == alias
                    && import.path.literal().as_deref() == Some("std/prelude"))
        })
    };
    if let Some((alias, name)) = ty.name.split_once('.')
        && of_prelude(alias)
        && let Some(name) = prelude_type(&format!("core/{name}"), file)
    {
        ty.name = name;
    }
    for arg in &mut ty.args {
        rename(arg, file);
    }
}

/// The word of the marker of the scenario parameter `name`, if it has one.
fn marker(file: &rcl_syntax::ast::File, name: &str) -> Option<&'static str> {
    use rcl_syntax::ast::{Decl, ParamEntry};
    file.declarations
        .iter()
        .filter_map(|decl| match decl {
            Decl::Params(params) => Some(&params.entries),
            _ => None,
        })
        .flatten()
        .find_map(|entry| match entry {
            ParamEntry::Named(param) if param.name.name == name => param.marker,
            _ => None,
        })
        .map(|marker| marker.kind.word())
}

/// Where the parameters of a scenario or of a declared operation come from.
struct Signature<'a> {
    plan: &'a Plan,
    /// The identifier of the entry or of the operation.
    owner: &'a str,
    file: &'a ast::File,
    variables: &'a [rcl_plan::Variable],
    literal_defaults: &'a HashSet<rcl_plan::VarId>,
    show_defaults: bool,
}

impl Signature<'_> {
    /// Read only the selected declarations of this signature. Both kinds
    /// have simple named types, with no aliases or inferred fields.
    fn bindings(&self, source: &Parsed) -> Bindings {
        let mut bindings = Bindings::default();
        for declaration in &self.file.declarations {
            let (list, name, ty, annotations, span) = match declaration {
                Decl::Secret(s) => (
                    &mut bindings.secrets,
                    &s.name,
                    &s.ty,
                    &s.annotations,
                    s.span,
                ),
                Decl::Session(s) => (
                    &mut bindings.sessions,
                    &s.name,
                    &s.ty,
                    &s.annotations,
                    s.header,
                ),
                _ => continue,
            };
            list.push(Binding {
                name: name.name.clone(),
                ty: ty.name.clone(),
                doc: source.documentation(annotations.first().map_or(span, |a| a.span)),
            });
        }
        bindings
    }

    /// The parameters, without the names of command-line options.
    fn parameters(&self, options: &[rcl_plan::CliOption]) -> Result<Vec<Parameter>, &'static str> {
        let named = |name: &str| prelude_type(name, self.file);
        options
            .iter()
            .map(|opt| {
                let var = self
                    .variables
                    .get(opt.param as usize)
                    .ok_or("missing checked parameter")?;
                Ok(Parameter {
                    id: parameter_id(self.owner, &var.name),
                    name: var.name.clone(),
                    option: None,
                    ty: self.plan.public_type_with(&var.ty, &named)?,
                    required: opt.default_text.is_none(),
                    positional: Some(opt.primary),
                    marker: marker(self.file, &var.name),
                    default: opt.default_text.as_ref().map(|text| {
                        if self.show_defaults && self.literal_defaults.contains(&opt.param) {
                            DefaultValue::DefaultSource(text.clone())
                        } else {
                            DefaultValue::DefaultRedacted(true)
                        }
                    }),
                    doc: opt.doc.clone(),
                })
            })
            .collect()
    }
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
        let named = |name: &str| prelude_type(name, &source.file);
        let returned = |output: Option<&rcl_plan::Expr>| {
            output
                .map(|value| {
                    plan.public_type_with(&value.ty, &named)
                        .map(|ty| Output { ty })
                })
                .transpose()
        };
        let entry = Signature {
            plan,
            owner: &id,
            file: &source.file,
            variables: &plan.variables,
            literal_defaults: &checked.literal_defaults,
            show_defaults,
        };
        let mut params = entry.parameters(&plan.command_line)?;
        for (param, opt) in params.iter_mut().zip(&plan.command_line) {
            param.option = Some(format!("--{}", opt.option));
        }
        let declared = source.file.declarations.iter().filter_map(|d| match d {
            Decl::Operation(operation) => Some(operation),
            _ => None,
        });
        let mut operations = Vec::new();
        for (operation, facts) in declared.zip(&checked.operations) {
            let module = plan
                .modules
                .iter()
                .find(|module| module.id == facts.module)
                .ok_or("missing checked operation")?;
            let name = &operation.name.name;
            let id = format!("{id}--operation--{}", encode(name));
            let signature = Signature {
                plan,
                owner: &id,
                file: &operation.body,
                variables: &module.variables,
                literal_defaults: &facts.literal_defaults,
                show_defaults,
            };
            operations.push(Operation {
                name: name.clone(),
                // The documentation stands before the annotations.
                doc: source.documentation(
                    operation
                        .annotations
                        .first()
                        .map_or(operation.header, |d| d.span),
                ),
                params: signature.parameters(&facts.parameters)?,
                bindings: signature.bindings(source),
                handlers: handlers(project, checked, &module.scenario),
                output: returned(module.scenario.output.as_ref())?,
                id,
            });
        }

        let signatures: HashMap<_, _> = plan
            .templates
            .iter()
            .map(|t| ((t.id.file.as_ref(), t.id.name.as_str()), t))
            .collect();
        let shown = |name: &str| project.shown(name);
        self.signatures(plan, source, None, &signatures, &shown)?;
        let mut imports = Vec::new();
        for (alias, file) in project.imports() {
            let refs = match checked.template_refs.get(alias) {
                Some(names) => self.signatures(plan, file, Some(names), &signatures, &shown)?,
                None => Vec::new(),
            };
            imports.push(Import {
                alias: alias.to_owned(),
                path: project.shown(file.source.name()),
                refs,
            });
        }

        let output = returned(plan.scenario.output.as_ref())?;
        let scenario = !params.is_empty() || !source.file.items.is_empty() || output.is_some();
        let usage = scenario.then(|| usage(path, plan));
        let bindings = entry.bindings(source);
        self.entries.insert(
            path.to_owned(),
            Entry {
                id,
                path: path.to_owned(),
                doc: source.file_documentation(),
                usage,
                params,
                imports,
                bindings,
                tags: rcl_check::tags_of(&source.file).into_iter().collect(),
                operations,
                handlers: handlers(project, checked, &plan.scenario),
                output,
            },
        );
        Ok(())
    }

    fn signatures(
        &mut self,
        plan: &Plan,
        parsed: &Parsed,
        names: Option<&HashSet<String>>,
        signatures: &HashMap<(&str, &str), &rcl_plan::Template>,
        shown: &dyn Fn(&str) -> String,
    ) -> Result<Vec<String>, &'static str> {
        let mut refs = Vec::new();
        let path = parsed.source.name();
        let public = shown(path);
        for decl in &parsed.file.declarations {
            let Decl::Template(t) = decl else { continue };
            let name = &t.name.name;
            if names.is_some_and(|set| !set.contains(name)) {
                continue;
            }
            let key = (path.to_owned(), t.header.start);
            if let Some(template) = self.templates.get(&key) {
                refs.push(template.id.clone());
                continue;
            }
            let id = format!("{}--template--{}", file_id(&public), encode(name));
            // Keep the author's spelling for written types. Inferred
            // types come from parameter slots in declaration order.
            let checked = signatures
                .get(&(path, name.as_str()))
                .ok_or("missing checked template")?;
            let params = t
                .parts
                .iter()
                .filter_map(|part| match part {
                    TemplatePart::Param(p) => Some(p),
                    _ => None,
                })
                .zip(&checked.variables)
                .map(|(p, var)| {
                    Ok(Parameter {
                        id: parameter_id(&id, &p.name.name),
                        name: p.name.name.clone(),
                        option: None,
                        ty: match &p.ty {
                            Some(ty) => written(ty, &parsed.file),
                            None => plan.public_type_with(&var.ty, &|name| {
                                prelude_type(name, &parsed.file)
                            })?,
                        },
                        required: p.default.is_none(),
                        positional: None,
                        marker: None,
                        default: p
                            .default
                            .as_ref()
                            .map(|_| DefaultValue::DefaultRedacted(true)),
                        doc: parsed.documentation(p.span),
                    })
                })
                .collect::<Result<_, &'static str>>()?;
            refs.push(id.clone());
            self.templates.insert(
                key,
                Template {
                    id,
                    path: public.clone(),
                    name: name.clone(),
                    // The documentation stands before the annotations.
                    doc: parsed.documentation(t.annotations.first().map_or(t.header, |d| d.span)),
                    params,
                    output: Output {
                        ty: t
                            .result
                            .as_ref()
                            .map_or_else(|| "string".to_owned(), |ty| written(ty, &parsed.file)),
                    },
                },
            );
        }
        Ok(refs)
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
