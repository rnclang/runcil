//! Template declarations and tests. A signature is available throughout
//! the file, including in the body of an earlier template.

mod keys;
mod render;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use rcl_diag::Code;
use rcl_plan::{
    Entry, Expr, ExprKind, Level, Param, Template, TemplateId, TemplateTest, Type, VarId, VarKind,
};
use rcl_syntax::{
    Parsed,
    ast::{self, ArgValue, Decl, Item, SectionPart, TemplatePart},
};

use crate::{Checker, Place, expr, order::order};

#[derive(Default)]
pub(super) struct Catalog {
    /// Index in the project, shared by all scopes of the file.
    pub module: usize,
    /// Scenario names that a template cannot capture.
    pub hidden: HashSet<String>,
    pub(super) resources: crate::resource::Resources,
    pub(super) local: Exports,
    /// A render call supplies only its declared result during this pass.
    resolving_inputs: bool,
    imports: HashMap<String, Exports>,
}

pub(super) type Exports = Rc<HashMap<String, Signature>>;

pub(super) struct Signature {
    id: TemplateId,
    params: Vec<Parameter>,
    /// Unknown after an error, and for a template of data without a
    /// declared type until its data is checked.
    result: Option<Type>,
    /// Empty until every template of the file is checked. The arguments of
    /// `render` in a template are public there.
    keys: keys::Keys,
}

/// A value or a section of a template. Both can read each other in any
/// order but not in a cycle (language.md, section 22.7).
enum Local<'t> {
    Value(&'t ast::Binding),
    Section(&'t ast::Section),
}

impl Local<'_> {
    fn name(&self) -> &ast::Ident {
        match self {
            Local::Value(binding) => &binding.name,
            Local::Section(section) => &section.name,
        }
    }
}

struct Parameter {
    name: String,
    ty: Option<Type>,
    required: bool,
}

impl<'a> Checker<'a> {
    fn isolated(&self, parsed: &'a Parsed) -> Self {
        let mut checker = Self::new(parsed, self.contracts, self.profiles, self.folding);
        checker.catalog = Rc::clone(&self.catalog);
        checker.isolated = true;
        checker.module = self.module;
        checker.param_types.clone_from(&self.param_types);
        checker.budget = Rc::clone(&self.budget);
        // An error in a declaration, such as the type of a parameter,
        // explains a name without a type.
        checker.silenced = self.silenced || !self.diags.is_empty();
        checker.failed_records.clone_from(&self.failed_records);
        checker.record_names.clone_from(&self.record_names);
        checker.record_origins.clone_from(&self.record_origins);
        checker.imports.clone_from(&self.imports);
        checker.packages.clone_from(&self.packages);
        checker.prelude_aliases.clone_from(&self.prelude_aliases);
        checker.operations = self.operations.clone();
        checker.generics.clone_from(&self.generics);
        checker.failed_instances.clone_from(&self.failed_instances);
        for name in self.record_origins.keys() {
            if let Some(record) = self.records.get(name) {
                checker.records.insert(name.clone(), record.clone());
            }
        }
        // Inferred signature types can contain synthetic common records,
        // and the inferred result of a template of data an anonymous one,
        // also in an imported module. Bring in their complete layouts
        // before checking defaults or bodies.
        let mut pending: Vec<_> = self
            .catalog
            .local
            .values()
            .chain(self.catalog.imports.values().flat_map(|e| e.values()))
            .flat_map(|sig| {
                sig.params
                    .iter()
                    .filter_map(|p| p.ty.as_ref())
                    .chain(&sig.result)
            })
            .collect();
        let mut seen = HashSet::new();
        while let Some(ty) = pending.pop() {
            match ty {
                Type::List(inner) | Type::Map(inner) | Type::Nullable(inner) => {
                    pending.push(inner);
                }
                Type::Record(name) if seen.insert(name.clone()) => {
                    if let Some(record) = self.records.get(name) {
                        checker
                            .records
                            .entry(name.clone())
                            .or_insert_with(|| record.clone());
                        pending.extend(record.fields.iter().map(|field| &field.ty));
                    }
                }
                _ => {}
            }
        }
        checker
    }

    pub(super) fn declarations(
        &mut self,
        parsed: &'a Parsed,
        imports: HashMap<String, Exports>,
        module: usize,
        resources: &[rcl_plan::Resource],
        external: &'a HashMap<String, rcl_syntax::TemplateFile>,
    ) -> (
        Vec<Template>,
        Vec<TemplateTest>,
        Vec<crate::parameter::Source<'a>>,
    ) {
        let file = &parsed.file;
        self.module = module;
        if !self.first_pass && crate::parameter::needs_types(file) {
            // A record type embeds the parameters of the file, and the type
            // of one of them comes from its default. The first pass finds
            // it. What it computes is not kept, so it has its own budget.
            let mut first = self.clone();
            first.first_pass = true;
            first.budget = Rc::new((*self.budget).clone());
            let (.., sources) =
                first.declarations(parsed, imports.clone(), module, resources, external);
            let before = first.diags.len();
            first.scenario(file, &sources);
            self.param_types = Some(Rc::new(first.parameter_types()));
            self.failed_types = first.diags.into_iter().nth(before);
        }
        self.declare_operations(file);
        let records = self.record_headers(file, module);
        let mut catalog = Catalog {
            module,
            hidden: crate::parameter::names(file, &records),
            resources: self.resources(file, module, resources),
            imports,
            ..Catalog::default()
        };
        for item in &file.items {
            match item {
                Item::Values(block) => catalog
                    .hidden
                    .extend(block.bindings.iter().map(|b| b.name.name.clone())),
                Item::Group(group) => {
                    if let Some(alias) = &group.alias {
                        catalog.hidden.insert(alias.name.clone());
                    }
                }
                Item::Match(step) => {
                    if let Some(alias) = &step.alias {
                        catalog.hidden.insert(alias.name.clone());
                    }
                }
                Item::Invoke(inv) => {
                    if let Some(alias) = &inv.alias {
                        catalog.hidden.insert(alias.name.clone());
                    }
                }
            }
        }

        // A signature can refer to a derived layout such as partial[Config].
        self.catalog = Rc::new(catalog);
        for source in records {
            self.declare_record(source);
        }
        let mut local = HashMap::new();
        let mut sources = Vec::new();
        let mut indices = HashMap::new();
        for decl in &file.declarations {
            match decl {
                Decl::Template(t) => {
                    let name = &t.name.name;
                    if local.contains_key(name) {
                        self.error(
                            Code::DuplicateDeclaration,
                            t.name.span,
                            format!("the template {name} is already declared"),
                        );
                        continue;
                    }
                    indices.insert(name.as_str(), sources.len());
                    sources.push(t.as_ref());
                    local.insert(name.clone(), self.signature(t));
                }
                Decl::Import(import) if self.catalog.imports.contains_key(&import.alias.name) => {}
                // A standard package exports operations, which the project
                // loader resolves.
                Decl::Import(import) if crate::project::is_package(import) => {}
                Decl::Import(import) => self.error(
                    Code::NotSupported,
                    import.span,
                    "checking imports needs the project loader",
                ),
                // The scenario checks its sessions after its names.
                Decl::Session(_) | Decl::Sessions(..) | Decl::Secret(_) => {}
                Decl::Record(_) | Decl::Params(_) => {}
                Decl::Resources(_)
                | Decl::Test(_)
                | Decl::Defaults(_)
                | Decl::Handler(_)
                | Decl::Operation(_) => {}
            }
        }
        // The type of a parameter can be one of an operation, which is
        // checked after the templates.
        let operations = file
            .declarations
            .iter()
            .any(|decl| matches!(decl, Decl::Operation(_)));
        let mut params = if operations {
            Vec::new()
        } else {
            self.parameter_sources(file)
        };
        let catalog = Rc::get_mut(&mut self.catalog).expect("declarations have no readers yet");
        catalog.local = Rc::new(local);
        // An embed of a type parameter gains its field names only when the
        // parameter block supplies the concrete argument.
        catalog
            .hidden
            .extend(params.iter().map(|p| p.name.name.clone()));

        catalog.resolving_inputs = true;
        // Every template result is known before any default is checked.
        // Resolve omitted parameter types before checking calls, including
        // calls in earlier templates and imports of this module.
        let untyped: Vec<_> = sources
            .iter()
            .filter(|t| {
                t.parts
                    .iter()
                    .any(|part| matches!(part, TemplatePart::Param(p) if p.ty.is_none()))
            })
            .collect();
        for t in &untyped {
            self.infer_signature(parsed, t);
        }

        // A template of data without a declared type returns the type of
        // its data. Its data and the defaults of parameters can render
        // other such templates, in any order of the source, so check them
        // again as long as a pass gives another result.
        let mut inferred: Vec<_> = sources
            .iter()
            .filter(|t| t.body.key.name == "data" && t.result.is_none())
            .collect();
        loop {
            let before = inferred.len();
            inferred.retain(|t| !self.infer_result(parsed, t));
            if inferred.len() == before {
                break;
            }
            for t in &untyped {
                self.infer_signature(parsed, t);
            }
        }

        Rc::get_mut(&mut self.catalog)
            .expect("signature pass is over")
            .resolving_inputs = false;

        let mut templates = Vec::new();
        let mut reads = Vec::new();
        for (index, t) in sources.iter().enumerate() {
            let mut checker = self.isolated(parsed);
            checker.scope = index + 1;
            let signature = &self.catalog.local[&t.name.name];
            let at = checker.pos(t.name.span);
            if let Some((params, bindings, body)) =
                checker.template(t, signature, external.get(&t.name.name))
            {
                if let Some(file) = external.get(&t.name.name) {
                    let of_file = |at: &&rcl_plan::Pos| at.file.as_ref() == file.source.name();
                    let plain = &checker.inserted.plain;
                    if let Some(first) = plain.iter().find(of_file).or_else(|| plain.first()) {
                        let plain = crate::PlainInsertions {
                            first: first.clone(),
                            count: plain.len(),
                        };
                        let path = t.body.value.span().start;
                        self.notes.plain.insert(path, plain);
                    }
                }
                templates.push(Template {
                    id: signature.id.clone(),
                    at,
                    variables: checker.vars,
                    params,
                    bindings,
                    body,
                });
            }
            reads.push(
                checker
                    .calls
                    .iter()
                    .filter(|id| id.file == self.file)
                    .filter_map(|id| indices.get(id.name.as_str()).copied())
                    .collect(),
            );
            for (alias, names) in checker.template_refs {
                self.template_refs.entry(alias).or_default().extend(names);
            }
            self.record_origins.extend(checker.record_origins);
            self.failed_instances.extend(checker.failed_instances);
            self.records.extend(checker.records);
            self.diags.extend(checker.diags);
        }
        let schedule = order(&reads);
        self.template_keys(&schedule.ready, &sources, &templates);
        for i in schedule.cycles {
            let name = &sources[i].name;
            self.error(
                Code::DependencyCycle,
                name.span,
                format!("the template {} depends on itself", name.name),
            );
        }

        let mut tests = Vec::new();
        let mut names = HashSet::new();
        let mut checker = self.isolated(parsed);
        checker.scope = sources.len() + 1;
        for decl in &file.declarations {
            if let Decl::Test(test) = decl {
                let Some(name) = test.name.literal() else {
                    checker.error(
                        Code::NotStatic,
                        test.name.span,
                        "a test needs a literal name",
                    );
                    continue;
                };
                if !names.insert(name.clone()) {
                    checker.error(
                        Code::DuplicateDeclaration,
                        test.name.span,
                        format!("the test {name:?} is already declared"),
                    );
                }
                if let Some(checked) = checker.test(test, name) {
                    tests.push(checked);
                }
            }
        }
        self.record_origins.extend(checker.record_origins);
        self.failed_instances.extend(checker.failed_instances);
        self.records.extend(checker.records);
        self.diags.extend(checker.diags);
        if operations {
            self.check_operations(file);
            params = self.parameter_sources(file);
        }
        (templates, tests, params)
    }

    fn signature(&mut self, t: &ast::Template) -> Signature {
        let mut params = Vec::new();
        for part in &t.parts {
            if let TemplatePart::Param(p) = part {
                params.push(Parameter {
                    name: p.name.name.clone(),
                    ty: p.ty.as_ref().and_then(|ty| self.type_name(ty)),
                    required: p.default.is_none(),
                });
            }
        }
        let declared = t.result.as_ref().map(|ty| (ty.span, self.type_name(ty)));
        let result = match declared {
            // Without a declared type the data gives it later.
            _ if t.body.key.name == "data" => declared.and_then(|(_, ty)| ty),
            Some((span, Some(ty))) if ty != Type::String => {
                self.error(Code::TypeMismatch, span, "a text template returns a string");
                Some(Type::String)
            }
            _ => Some(Type::String),
        };
        Signature {
            id: TemplateId {
                file: self.file.clone(),
                name: t.name.name.clone(),
            },
            params,
            result,
            keys: keys::Keys::default(),
        }
    }

    /// Finds the keys of maps that the templates build from their
    /// parameters. `ready` has the indexes of the templates of the file in
    /// the order of their calls, the callee first.
    fn template_keys(
        &mut self,
        ready: &[usize],
        sources: &[&ast::Template],
        templates: &[Template],
    ) {
        let plans: HashMap<&str, &Template> =
            templates.iter().map(|t| (t.id.name.as_str(), t)).collect();
        for &i in ready {
            let name = &sources[i].name.name;
            // A template with an error has no plan.
            let Some(template) = plans.get(name.as_str()) else {
                continue;
            };
            let catalog = &self.catalog;
            let exports = [&catalog.local].into_iter().chain(catalog.imports.values());
            let signatures: Vec<_> = exports.collect();
            let keys = keys::Keys::new(template, &|id| {
                let mut found = signatures.iter().filter_map(|e| e.get(&id.name));
                found.find(|sig| sig.id == *id).map(|sig| &sig.keys)
            });
            let catalog = Rc::get_mut(&mut self.catalog).expect("no reader between two checks");
            let local = Rc::get_mut(&mut catalog.local).expect("no exports during declaration");
            local.get_mut(name).expect("a declared template").keys = keys;
        }
    }

    fn infer_signature(&mut self, parsed: &'a Parsed, t: &ast::Template) {
        let mut checker = self.isolated(parsed);
        let sig = &self.catalog.local[&t.name.name];
        let (params, slots, reads) = checker.template_inputs(t, sig);
        for i in order(&reads).ready {
            let param = params[i];
            if param.ty.is_none()
                && let (Some(var), Some(default)) = (slots[i], &param.default)
                && let Some(value) = checker.infer_default(&param.name, default)
            {
                checker.set_type(var, value.ty);
            }
        }
        // The full check below reports diagnostics in the template's
        // own scope, including references to local values and sections.
        let types: Vec<_> = slots
            .into_iter()
            .map(|slot| slot.and_then(|id| checker.var_types[id as usize].take()))
            .collect();
        self.record_origins.extend(checker.record_origins.drain());
        self.records.append(&mut checker.records);
        drop(checker);
        let catalog = Rc::get_mut(&mut self.catalog).expect("no reader during declaration");
        let local = Rc::get_mut(&mut catalog.local).expect("no exports during declaration");
        let signature = local.get_mut(&t.name.name).expect("declared template");
        for (param, ty) in signature.params.iter_mut().zip(types) {
            param.ty = ty;
        }
    }

    /// Check a template of data without a declared type, and record the
    /// type of its data as its result. Tell whether it has one now.
    fn infer_result(&mut self, parsed: &'a Parsed, t: &ast::Template) -> bool {
        let mut checker = self.isolated(parsed);
        let sig = &self.catalog.local[&t.name.name];
        let result = checker.template(t, sig, None).map(|(.., body)| body.ty);
        let known = result.is_some();
        self.record_origins.extend(checker.record_origins.drain());
        self.records.append(&mut checker.records);
        drop(checker);
        let catalog = Rc::get_mut(&mut self.catalog).expect("no reader during declaration");
        let local = Rc::get_mut(&mut catalog.local).expect("no exports during declaration");
        local
            .get_mut(&t.name.name)
            .expect("declared template")
            .result = result;
        known
    }

    /// The parameters of a template, their variables, and the parameters
    /// that each default reads.
    fn template_inputs<'t>(
        &mut self,
        t: &'t ast::Template,
        sig: &Signature,
    ) -> (
        Vec<&'t ast::Param>,
        Vec<Option<rcl_plan::VarId>>,
        Vec<Vec<usize>>,
    ) {
        let params: Vec<_> = t
            .parts
            .iter()
            .filter_map(|part| match part {
                TemplatePart::Param(p) => Some(p.as_ref()),
                _ => None,
            })
            .collect();
        let mut slots = Vec::new();
        let mut indices = HashMap::new();
        for (i, p) in params.iter().enumerate() {
            let slot = self.declare(&p.name, VarKind::Param, 0, false);
            if let Some(var) = slot {
                if let Some(ty) = &sig.params[i].ty {
                    self.set_type(var, ty.clone());
                }
                indices.insert(p.name.name.as_str(), i);
            }
            slots.push(slot);
        }
        let reads: Vec<_> = params
            .iter()
            .map(|p| {
                p.default
                    .as_ref()
                    .map(|e| expr::dependencies(self, e, &indices))
                    .unwrap_or_default()
            })
            .collect();
        (params, slots, reads)
    }

    fn template(
        &mut self,
        t: &ast::Template,
        sig: &Signature,
        external: Option<&'a rcl_syntax::TemplateFile>,
    ) -> Option<(Vec<Param>, Vec<Entry>, Expr)> {
        let (params, slots, reads) = self.template_inputs(t, sig);
        let schedule = order(&reads);
        // Values and sections can depend on one another in either
        // direction. Declare all names before checking a default.
        let mut locals = Vec::new();
        for part in &t.parts {
            match part {
                TemplatePart::Param(_) => {}
                TemplatePart::Values(block) => {
                    for binding in &block.bindings {
                        let var = self.declare(&binding.name, VarKind::Value, 0, false);
                        locals.push((Local::Value(binding), var));
                    }
                }
                TemplatePart::Section(section) => {
                    let var = self.declare(&section.name, VarKind::Value, 0, false);
                    if let Some(var) = var {
                        self.set_type(var, Type::list(Type::String));
                        // The separator is evaluated after the texts, in a
                        // slot of its own that a direct insertion reads.
                        if let Some(key) = section.parts.iter().find_map(|part| match part {
                            SectionPart::Separator(key, _) => Some(*key),
                            _ => None,
                        }) {
                            let at = self.pos(key);
                            let slot = self.new_var(
                                &section.name.name,
                                VarKind::Value,
                                Some(Type::String),
                                at,
                            );
                            self.separators.insert(var, slot);
                        }
                    }
                    locals.push((Local::Section(section), var));
                }
            }
        }

        for i in schedule.cycles {
            let name = &params[i].name;
            self.error(
                Code::DependencyCycle,
                name.span,
                format!("the default of {} depends on itself", name.name),
            );
        }
        // Check the defaults in the order of evaluation, and keep them in
        // the order of their declarations (language.md, section 22.7).
        let mut defaults = vec![None; params.len()];
        for i in schedule.ready {
            let (Some(_), Some(default)) = (slots[i], &params[i].default) else {
                continue;
            };
            let value = if params[i].ty.is_none() && sig.params[i].ty.is_none() {
                self.infer_default(&params[i].name, default)
            } else {
                self.value(default, Place::Default, sig.params[i].ty.as_ref())
            };
            if let Some(mut value) = value {
                self.constant(&mut value);
                defaults[i] = Some(value);
            }
        }
        // A parameter without a variable has an error, and no plan.
        let inputs = slots
            .iter()
            .zip(defaults)
            .zip(reads)
            .filter_map(|((var, default), reads)| {
                let reads: BTreeSet<_> = reads.into_iter().map(|i| i as u32).collect();
                Some(Param {
                    var: (*var)?,
                    default,
                    reads: reads.into_iter().collect(),
                })
            })
            .collect();
        let bindings = self.locals(&locals).unwrap_or_default();
        if t.body.key.name == "source" {
            let Some(external) = external else {
                self.error(
                    Code::NotSupported,
                    t.body.key.span,
                    "checking an external template needs a project loader",
                );
                return None;
            };
            let body = external.body.as_ref()?;
            self.source = &external.source;
            self.file = external.source.name().into();
            let body = ast::Expr::Str(Box::new(body.clone()));
            let mut body = self.template_text(&body, Place::End)?;
            self.constant(&mut body);
            return Some((inputs, bindings, body));
        }
        let body = match (t.body.key.name.as_str(), &t.result, &sig.result) {
            // The data has the result that its first check found, so that a
            // render and the body agree on synthetic layouts.
            ("data", None, None) => self.own_data(&t.body.value)?,
            ("data", _, Some(result)) => self.template_value(&t.body.value, result)?,
            ("data", Some(_), None) => return None,
            _ => match &t.body.value {
                ArgValue::Expr(text) => {
                    let mut text = self.template_text(text, Place::End)?;
                    self.constant(&mut text);
                    text
                }
                fields @ ArgValue::Fields(_) => self.template_value(fields, &Type::String)?,
            },
        };
        Some((inputs, bindings, body))
    }

    /// Data without a declared type: it must have a type of its own and
    /// be present (language.md, section 22.5).
    fn own_data(&mut self, value: &ArgValue) -> Option<Expr> {
        let mut data = match value {
            ArgValue::Fields(fields) => self.fields(fields, Place::End, None)?,
            ArgValue::Expr(expr) => {
                let data = self.expr(expr, Place::End, None)?;
                if let Some(at) = crate::parameter::untyped_null(&data.ty, expr) {
                    self.error(
                        Code::CannotInferType,
                        at.span(),
                        "null needs a type. Declare the type of the template after returns",
                    );
                    return None;
                }
                data
            }
        };
        self.constant(&mut data);
        Some(data)
    }

    /// The values and the sections of a template, each after those that it
    /// reads.
    fn locals(&mut self, locals: &[(Local<'_>, Option<VarId>)]) -> Option<Vec<Entry>> {
        let indices: HashMap<_, _> = locals
            .iter()
            .enumerate()
            .filter(|(_, (_, var))| var.is_some())
            .map(|(i, (local, _))| (local.name().name.as_str(), i))
            .collect();
        let reads: Vec<_> = locals
            .iter()
            .map(|(local, _)| match local {
                Local::Value(binding) => expr::dependencies(self, &binding.value, &indices),
                Local::Section(section) => self.section_reads(section, &indices),
            })
            .collect();
        let schedule = order(&reads);
        for &i in &schedule.cycles {
            let name = locals[i].0.name();
            self.error(
                Code::DependencyCycle,
                name.span,
                format!("{} depends on itself", name.name),
            );
        }
        let place = Place::Item(0);
        let mut entries = Vec::new();
        let mut failed = schedule.ready.len() != locals.len();
        for i in schedule.ready {
            match &locals[i] {
                (Local::Value(binding), var) => {
                    match (var, self.optional(&binding.value, place, None)) {
                        (Some(var), Some(mut value)) => {
                            self.set_type(*var, value.ty.clone());
                            self.vars[*var as usize].presence = self.presence(&value);
                            self.inserted.local(*var, &value);
                            self.constant(&mut value);
                            entries.push(Entry { var: *var, value });
                        }
                        _ => failed = true,
                    }
                }
                (Local::Section(section), var) => match (var, self.section(section)) {
                    (Some(var), Some((value, separator))) => {
                        entries.push(Entry { var: *var, value });
                        if let (Some(value), Some(&slot)) = (separator, self.separators.get(var)) {
                            entries.push(Entry { var: slot, value });
                        }
                    }
                    _ => failed = true,
                },
            }
        }
        (!failed).then_some(entries)
    }

    fn section_reads(
        &mut self,
        section: &ast::Section,
        indices: &HashMap<&str, usize>,
    ) -> Vec<usize> {
        let names: &[ast::Ident] = section
            .parts
            .iter()
            .find_map(|part| match part {
                SectionPart::Each(each) => Some(each.names.as_slice()),
                _ => None,
            })
            .unwrap_or_default();
        let mut reads = Vec::new();
        for part in &section.parts {
            match part {
                SectionPart::Each(each) => {
                    reads.extend(expr::dependencies(self, &each.items, indices));
                }
                SectionPart::When(_, when) => {
                    reads.extend(expr::dependencies_within(self, when, indices, names));
                }
                SectionPart::Separator(_, separator) => {
                    reads.extend(expr::dependencies(self, separator, indices));
                }
            }
        }
        if let ArgValue::Expr(text) = &section.text.value {
            reads.extend(expr::dependencies_within(self, text, indices, names));
        }
        reads
    }

    /// The texts of a section as a list, and its separator (language.md,
    /// sections 22.3 and 22.4).
    fn section(&mut self, section: &ast::Section) -> Option<(Expr, Option<Expr>)> {
        let place = Place::Item(0);
        let (mut each, mut when, mut separator) = (None, None, None);
        for part in &section.parts {
            match part {
                SectionPart::Each(e) => each = Some(e),
                SectionPart::When(_, e) => when = Some(e),
                SectionPart::Separator(_, e) => separator = Some(e),
            }
        }
        let at = self.pos(section.header);
        let strings = Type::list(Type::String);
        let node = |kind| Expr {
            ty: strings.clone(),
            at: at.clone(),
            level: Level::Public,
            kind,
        };
        let texts = match each {
            Some(each) => self.with_each(each, place, VarKind::Collect, |checker, each| {
                let (when, text) = checker.section_text(section, when, place)?;
                Some(node(ExprKind::Collect {
                    source: Box::new(each.source),
                    first: each.first,
                    element: each.element,
                    when: when.map(Box::new),
                    key: None,
                    item: Box::new(text),
                }))
            }),
            None => {
                let mark = self.facts.len();
                let checked = self.section_text(section, when, place);
                self.facts.truncate(mark);
                checked.map(|(when, text)| {
                    let one = node(ExprKind::List { items: vec![text] });
                    match when {
                        Some(condition) => node(ExprKind::Conditional {
                            condition: Box::new(condition),
                            value: Box::new(one),
                            fallback: Box::new(node(ExprKind::List { items: Vec::new() })),
                        }),
                        None => one,
                    }
                })
            }
        };
        // The separator cannot read the names of each.
        let separator = match separator {
            Some(expr) => {
                let mut value = self.value(expr, place, Some(&Type::String))?;
                self.constant(&mut value);
                Some(value)
            }
            None => None,
        };
        let mut texts = texts?;
        self.constant(&mut texts);
        Some((texts, separator))
    }

    /// The condition of a section, which narrows for its text as a guard
    /// does, and the text.
    fn section_text(
        &mut self,
        section: &ast::Section,
        when: Option<&ast::Expr>,
        place: Place,
    ) -> Option<(Option<Expr>, Expr)> {
        let when = match when {
            Some(expr) => {
                let test = self.value(expr, place, Some(&Type::Bool))?;
                self.assume(&test, true);
                Some(test)
            }
            None => None,
        };
        let ArgValue::Expr(text) = &section.text.value else {
            self.error(
                Code::TypeMismatch,
                section.text.value.span(),
                "the text of a section is a string",
            );
            return None;
        };
        let text = self.template_text(text, place)?;
        Some((when, text))
    }

    fn template_value(&mut self, value: &ArgValue, expected: &Type) -> Option<Expr> {
        let mut result = match value {
            ArgValue::Expr(expr) => self.value(expr, Place::End, Some(expected))?,
            ArgValue::Fields(fields) => {
                let value = self.fields(fields, Place::End, Some(expr::required(expected)))?;
                self.fits(fields.span, value, Some(expected))?
            }
        };
        self.constant(&mut result);
        Some(result)
    }
}
