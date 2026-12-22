//! Template declarations and tests. A signature is available throughout
//! the file, including in the body of an earlier template.

mod render;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rcl_diag::Code;
use rcl_plan::{Entry, Expr, Template, TemplateId, TemplateTest, Type, VarKind};
use rcl_syntax::{
    Parsed,
    ast::{self, ArgValue, Decl, Item, TemplatePart},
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
    result: Type,
}

struct Parameter {
    name: String,
    ty: Option<Type>,
    required: bool,
}

impl<'a> Checker<'a> {
    fn isolated(&self, parsed: &'a Parsed) -> Self {
        let mut checker = Self::new(parsed, self.contracts, self.profile, self.folding);
        checker.catalog = Rc::clone(&self.catalog);
        checker.isolated = true;
        checker.record_names.clone_from(&self.record_names);
        checker.record_origins.clone_from(&self.record_origins);
        checker.generics.clone_from(&self.generics);
        checker.failed_instances.clone_from(&self.failed_instances);
        for name in self.record_origins.keys() {
            if let Some(record) = self.records.get(name) {
                checker.records.insert(name.clone(), record.clone());
            }
        }
        // Inferred signature types can contain synthetic common records.
        // Bring in their complete layouts before checking defaults or bodies.
        let mut pending: Vec<_> = self
            .catalog
            .local
            .values()
            .flat_map(|sig| sig.params.iter().filter_map(|p| p.ty.as_ref()))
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
                Decl::Import(import) => self.error(
                    Code::NotSupported,
                    import.span,
                    "checking imports needs the project loader",
                ),
                Decl::Handler(handler) => self.error(
                    Code::NotSupported,
                    handler.body.header,
                    "handlers are not supported yet",
                ),
                Decl::Session(s) => self.error(
                    Code::NotSupported,
                    s.header,
                    "required sessions are not supported yet",
                ),
                Decl::Sessions(head, _) => self.error(
                    Code::NotSupported,
                    *head,
                    "configured sessions are not supported yet",
                ),
                Decl::Record(_) | Decl::Params(_) => {}
                Decl::Resources(_) | Decl::Test(_) | Decl::Defaults(_) => {}
            }
        }
        let params = self.parameter_sources(file);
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
        for t in &sources {
            if t.parts
                .iter()
                .any(|part| matches!(part, TemplatePart::Param(p) if p.ty.is_none()))
            {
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
            if let Some((bindings, body)) =
                checker.template(t, signature, external.get(&t.name.name))
            {
                templates.push(Template {
                    id: signature.id.clone(),
                    at,
                    variables: checker.vars,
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
        for i in order(&reads).cycles {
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
        let result = t
            .result
            .as_ref()
            .and_then(|ty| self.type_name(ty))
            .unwrap_or(Type::String);
        if matches!(t.body.key.name.as_str(), "text" | "source")
            && result != Type::String
            && let Some(ty) = &t.result
        {
            self.error(
                Code::TypeMismatch,
                ty.span,
                "a text template returns a string",
            );
        }
        Signature {
            id: TemplateId {
                file: self.file.clone(),
                name: t.name.name.clone(),
            },
            params,
            result,
        }
    }

    fn infer_signature(&mut self, parsed: &'a Parsed, t: &ast::Template) {
        let mut checker = self.isolated(parsed);
        let sig = &self.catalog.local[&t.name.name];
        let (params, slots, schedule) = checker.template_inputs(t, sig);
        for i in schedule.ready {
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

    fn template_inputs<'t>(
        &mut self,
        t: &'t ast::Template,
        sig: &Signature,
    ) -> (
        Vec<&'t ast::Param>,
        Vec<Option<rcl_plan::VarId>>,
        crate::order::Order,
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
        (params, slots, order(&reads))
    }

    fn template(
        &mut self,
        t: &ast::Template,
        sig: &Signature,
        external: Option<&'a rcl_syntax::TemplateFile>,
    ) -> Option<(Vec<Entry>, Expr)> {
        let (params, slots, schedule) = self.template_inputs(t, sig);
        // Values in separate blocks can depend on one another in either
        // direction. Declare all names before checking a default.
        let mut locals = Vec::new();
        let mut vars = Vec::new();
        for part in &t.parts {
            match part {
                TemplatePart::Param(_) => {}
                TemplatePart::Values(block) => {
                    for binding in &block.bindings {
                        vars.push(self.declare(&binding.name, VarKind::Value, 0, false));
                        locals.push(binding);
                    }
                }
                TemplatePart::Section(section) => {
                    self.declare(&section.name, VarKind::Value, 0, false);
                    self.error(
                        Code::NotSupported,
                        section.header,
                        "checking sections is still in development",
                    );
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
        let mut bindings = Vec::new();
        for i in schedule.ready {
            let (Some(var), Some(default)) = (slots[i], &params[i].default) else {
                continue;
            };
            let value = if params[i].ty.is_none() && sig.params[i].ty.is_none() {
                self.infer_default(&params[i].name, default)
            } else {
                self.value(default, Place::Default, sig.params[i].ty.as_ref())
            };
            if let Some(mut value) = value {
                self.constant(&mut value);
                bindings.push(Entry { var, value });
            }
        }
        if let Some(values) = self.values(&locals, t.header, 0, &vars) {
            bindings.extend(values.entries);
        }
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
            let mut body = self.value(
                &ast::Expr::Str(Box::new(body.clone())),
                Place::End,
                Some(&Type::String),
            )?;
            self.constant(&mut body);
            return Some((bindings, body));
        }
        if t.body.key.name != "text" {
            self.error(
                Code::NotSupported,
                t.body.key.span,
                "checking this template body is still in development",
            );
            return None;
        }
        let body = self.template_value(&t.body.value, &Type::String)?;
        Some((bindings, body))
    }

    fn template_value(&mut self, value: &ArgValue, expected: &Type) -> Option<Expr> {
        let ArgValue::Expr(expr) = value else {
            self.error(
                Code::TypeMismatch,
                value.span(),
                format!("expected {expected}"),
            );
            return None;
        };
        let mut result = self.value(expr, Place::End, Some(expected))?;
        self.constant(&mut result);
        Some(result)
    }
}
