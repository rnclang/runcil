//! Modules: what a module gives the files that import it (language.md,
//! section 13.13), the types that a qualified name or a generated name
//! stands for, and the module that the head of an invocation names
//! (sections 13.3 and 13.10).

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use rcl_contract::{Argument, Change, Literal, Operation as Contracted, Sink};
use rcl_diag::{Code, Span};
use rcl_plan::{Level, ModuleId, Scenario, Type};
use rcl_syntax::{
    Parsed,
    ast::{self, MarkerKind},
};

use crate::operation::{Found, Operations};
use crate::parameter::Computed;
use crate::{Checker, parameter};

/// The declaration of a field of a record type, or of a parameter for the
/// types `Args` and `Params` of its module. A parameter block that embeds
/// the type takes its documentation and its default from here.
#[derive(Clone)]
pub(crate) struct Origin<'a> {
    /// The file of the declaration.
    pub file: &'a Parsed,
    /// Where the documentation of the declaration is looked up.
    pub doc_at: Span,
    /// The default, as written.
    pub default: Option<&'a ast::Expr>,
    /// The default of a parameter of a module.
    pub computed: Option<Rc<Computed>>,
}

/// The names that the types of a file can use: its own record types and the
/// modules that it imports. A generic type of a module is expanded in the
/// scope of its own file.
#[derive(Clone)]
pub(crate) struct Scope<'a> {
    pub parsed: &'a Parsed,
    /// The index of the module.
    pub module: usize,
    /// The record types that the file declares, by their names in the plan.
    pub records: HashMap<String, String>,
    pub generics: HashMap<String, &'a ast::Record>,
    /// The types of the parameters, by their names.
    pub param_types: Rc<HashMap<String, Type>>,
    pub imports: HashMap<String, Rc<Interface<'a>>>,
    /// The aliases of the prelude.
    pub prelude: std::collections::HashSet<String>,
    /// The operations that the file declares.
    pub operations: Operations<'a>,
}

/// What a module exports through the alias of an import.
pub(crate) struct Interface<'a> {
    /// The declared types.
    pub scope: Scope<'a>,
    /// Whether the module has an error of the check. It then has no
    /// contract, and a use of it gives no second diagnostic (values.md,
    /// section 18).
    pub failed: bool,
    /// The record types `Args` and `Params`, by their names in the plan.
    pub args: String,
    pub params: String,
    /// The type `Output`, if the module declares an output.
    pub output: Option<Type>,
    /// Whether the output is sensitive: the caller gets it without a mark
    /// (secrets.md, section 6).
    pub sensitive_output: bool,
    /// The secrets, which the caller binds with `using`, by their names in
    /// the order of their declarations. A secret without a type has an
    /// error in the module.
    pub secrets: Vec<(String, Option<Type>)>,
    /// The required sessions, which the caller binds with `using`: their
    /// names and their types or interfaces, in the order of their
    /// declarations.
    pub sessions: Vec<(String, String)>,
    /// The operations that the module declares, by their names (language.md,
    /// section 13.17), without one that has an error.
    pub operations: HashMap<String, Option<Rc<Interface<'a>>>>,
    /// The scenario, if the module has one: its parameters as the
    /// arguments of a contract, and its identifier in the plan.
    pub scenario: Option<(Contracted, ModuleId)>,
}

/// An operation of the prelude that is a module (language.md, section
/// 13.16), with the keys of its manifest.
#[derive(Clone)]
pub(crate) struct PreludeOperation<'a> {
    pub interface: Rc<Interface<'a>>,
    /// The key `timeout`, such as `30m`.
    pub timeout: Option<String>,
    /// `once: session`.
    pub once: bool,
    /// The key `manages`.
    pub manages: Option<rcl_contract::manifest::Manages>,
    /// Whether the operation is one of the prelude, which a profile lists,
    /// rather than one of a standard package.
    pub prelude: bool,
}

/// The members of the packages in this file, by import alias.
pub(crate) type Packages<'a> = HashMap<String, PackageExports<'a>>;

#[derive(Clone)]
pub(crate) struct PackageExports<'a> {
    /// An operation without a value has no loaded module.
    pub operations: HashMap<String, Option<PreludeOperation<'a>>>,
    /// Values kept at the import, even if no operation is invoked.
    pub constants: BTreeMap<String, String>,
}

/// The module that the head of an invocation names.
pub(crate) enum Head<'a, 'h> {
    /// An operation of a contract, by its name without an alias.
    Operation(&'h [ast::Ident]),
    /// The scenario of an imported module.
    Module(Rc<Interface<'a>>),
    /// An operation of the prelude that is a module, by its name.
    Prelude(String, PreludeOperation<'a>),
}

/// The name of an operation in the parts of a head.
pub(crate) fn joined(head: &[ast::Ident]) -> String {
    let parts: Vec<&str> = head.iter().map(|id| id.name.as_str()).collect();
    parts.join(".")
}

/// Whether a file has a scenario: a step or an output (language.md, section
/// 13.1).
pub(crate) fn has_scenario(file: &ast::File) -> bool {
    file.output.is_some()
        || file
            .items
            .iter()
            .any(|item| !matches!(item, ast::Item::Values(_)))
}

impl<'a> Checker<'a> {
    /// What this module exports, after its check. `id` is its identifier
    /// in the plan if it has a scenario.
    pub(crate) fn interface(
        &mut self,
        file: &ast::File,
        sources: &[parameter::Source<'a>],
        scenario: &Scenario,
        id: Option<ModuleId>,
    ) -> Interface<'a> {
        let failed = !self.diags.is_empty();
        let args = self.predeclared_layout("args");
        let params = self.predeclared_layout("params");
        // The types have no defaults. A parameter block that embeds `Params`
        // takes them from the declarations of the fields (language.md,
        // sections 6.2 and 6.5).
        let mut origins = Vec::new();
        let mut arguments = Vec::new();
        let mut primary = None;
        for (index, (&var, source)) in self.params.iter().zip(sources).enumerate() {
            let param = scenario.params.iter().find(|p| p.var == var);
            let computed = param.and_then(|p| Computed::new(p, &scenario.params, &self.vars));
            origins.push(Origin {
                file: source.file,
                doc_at: source.doc_at,
                default: source.default,
                computed: computed.map(Rc::new),
            });
            if source.primary {
                primary = Some(source.name.name.clone());
            }
            let marker = source.marker.map(|m| m.kind);
            arguments.push(Argument {
                name: source.name.name.clone(),
                ty: self.vars[var as usize].ty.to_string(),
                required: !self.defaults[index],
                one_of: Vec::new(),
                minimum: None,
                maximum: None,
                min_items: None,
                single: marker == Some(MarkerKind::Single),
                literal: (marker == Some(MarkerKind::Command)).then_some(Literal::Command),
                utf8: marker == Some(MarkerKind::Utf8),
                deprecated: false,
                std: false,
                // The module evaluates its own defaults.
                default: None,
                // A parameter of a module is a public sink, also with a
                // marker (secrets.md, section 6).
                sensitive: Sink::Reject,
            });
        }
        self.record_origins.insert(args.clone(), origins.clone());
        self.record_origins.insert(params.clone(), origins);
        let contract = id.filter(|_| has_scenario(file)).map(|id| {
            let operation = Contracted {
                contract: String::new(),
                name: self.file.to_string(),
                interface: None,
                receiver: None,
                form_of: None,
                changed: Change::Computed,
                timeout: None,
                primary,
                args: arguments,
                result: Vec::new(),
                deprecated: false,
            };
            (operation, id)
        });
        Interface {
            scope: Scope {
                parsed: self.parsed,
                module: self.module,
                records: self.record_names.clone(),
                generics: self.generics.clone(),
                param_types: Rc::new(self.parameter_types()),
                imports: self.imports.clone(),
                prelude: self.prelude_aliases.clone(),
                operations: self.operations.clone(),
            },
            failed,
            args,
            params,
            output: scenario.output.as_ref().map(|value| value.ty.clone()),
            sensitive_output: scenario
                .output
                .as_ref()
                .is_some_and(|value| value.level != Level::Public),
            secrets: self
                .secrets
                .iter()
                .map(|&rcl_plan::Secret { var, .. }| {
                    (
                        self.vars[var as usize].name.clone(),
                        self.var_types[var as usize].clone(),
                    )
                })
                .collect(),
            sessions: file
                .declarations
                .iter()
                .filter_map(|d| match d {
                    ast::Decl::Session(s) => Some((s.name.name.clone(), s.ty.name.clone())),
                    _ => None,
                })
                .collect(),
            operations: match self.operation {
                None => self.operations.exports(),
                // An operation declares no other one.
                Some(_) => HashMap::new(),
            },
            scenario: contract,
        }
    }

    /// What the head without its session names: an alias of the file comes
    /// before the operations of the prelude (language.md, section 13.10).
    /// A part after the alias of a module names an operation that the module
    /// declares (section 13.17); another one is `RCL2004` (section 12.9).
    /// `None` after an error, also after one in the module itself, which
    /// needs no second diagnostic.
    pub(crate) fn module_head<'h>(&mut self, head: &'h [ast::Ident]) -> Option<Head<'a, 'h>> {
        // An operation that this file declares (section 13.17).
        if let Some(found) = self.declared_operation(&head[0].name) {
            if let Some(part) = head.get(1) {
                let mut message = format!(
                    "{} is an operation of this file and has no operation {}",
                    head[0].name, part.name
                );
                if let Some(note) = self.hides(&head[0].name, head) {
                    message.push_str(&note);
                }
                self.error(Code::UnknownCommand, part.span, message);
                return None;
            }
            return match found {
                Found::Checked(interface) => Some(Head::Module(interface)),
                Found::Failed | Found::Early => None,
            };
        }
        // Package operation names can have multiple components.
        if let Some(package) = self.packages.get(&head[0].name) {
            let Some(part) = head.get(1) else {
                self.error(
                    Code::UnknownCommand,
                    head[0].span,
                    format!(
                        "the package {} needs the name of an operation",
                        head[0].name
                    ),
                );
                return None;
            };
            let name = head[1..]
                .iter()
                .map(|part| part.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            let found = package.operations.get(&name).cloned();
            return match found {
                None => {
                    self.error(
                        Code::UnknownCommand,
                        part.span,
                        format!("the package {} has no operation {}", head[0].name, name),
                    );
                    None
                }
                Some(Some(op)) if !op.interface.failed => {
                    Some(Head::Prelude(format!("{}.{}", head[0].name, name), op))
                }
                // The module has an error of its own, or the loader did not
                // load it.
                Some(_) => {
                    self.silenced = true;
                    None
                }
            };
        }
        // The alias of the prelude, and the name of one of its operations
        // (section 28.8).
        if self.prelude_aliases.contains(&head[0].name) {
            if head.len() == 1 {
                self.error(
                    Code::NoEntryPoint,
                    head[0].span,
                    format!(
                        "{} is the alias of the prelude, which has no scenario",
                        head[0].name
                    ),
                );
                return None;
            }
            return self.prelude_head(&head[1..]);
        }
        let Some(module) = self.imports.get(&head[0].name).cloned() else {
            return self.prelude_head(head);
        };
        if let Some(part) = head.get(1) {
            if let Some(operation) = module.operations.get(&part.name)
                && head.len() == 2
            {
                if operation.is_none() {
                    self.silenced = true;
                }
                return operation.clone().map(Head::Module);
            }
            // The part after an operation of the module names nothing.
            let known = module.operations.contains_key(&part.name);
            let part = if known { &head[2] } else { part };
            let mut message = format!(
                "the module {} exports no operation {}",
                head[0].name, part.name
            );
            if let Some(note) = self.hides(&head[0].name, head) {
                message.push_str(&note);
            }
            self.error(Code::UnknownCommand, part.span, message);
            return None;
        }
        if module.failed {
            self.silenced = true;
            return None;
        }
        if module.scenario.is_none() {
            self.error(
                Code::NoEntryPoint,
                head[0].span,
                format!(
                    "the module {} has no scenario: it has no step and no output",
                    head[0].name
                ),
            );
            return None;
        }
        Some(Head::Module(module))
    }

    /// An operation of the prelude, by its plain name.
    fn prelude_head<'h>(&mut self, head: &'h [ast::Ident]) -> Option<Head<'a, 'h>> {
        let name = joined(head);
        match self.prelude.get(&name) {
            Some(op) if op.interface.failed => {
                self.silenced = true;
                None
            }
            Some(op) => Some(Head::Prelude(name, op.clone())),
            None => Some(Head::Operation(head)),
        }
    }

    /// The part of a message that says that the alias or the session `name`
    /// of the file hides the operations of the prelude that start with it,
    /// and how the operation `head` is written.
    pub(crate) fn hides(&self, name: &str, head: &[ast::Ident]) -> Option<String> {
        let start = format!("{name}.");
        let starts = |op: &str| op == name || op.starts_with(&start);
        let operation = self
            .contracts
            .iter()
            .flat_map(|c| &c.operations)
            .any(|op| starts(&op.name))
            || rcl_contract::manifest::prelude()
                .operations
                .iter()
                .any(|op| starts(&op.name));
        operation.then(|| {
            let (import, alias) = match self.prelude_aliases.iter().min() {
                Some(alias) => (String::new(), alias.as_str()),
                None => ("after import \"std/prelude\" as p, ".to_owned(), "p"),
            };
            format!(
                ". {name} is declared in this file and hides the operations of the prelude \
                 that start with {name}: {import}write {alias}.{}",
                joined(head)
            )
        })
    }

    /// A record type `Args` or `Params` of this module, named by `base`
    /// (language.md, section 13.13). Before the parameters have their
    /// types, as in a field of a record type, the name stands for the
    /// record type that they give later.
    pub(crate) fn generated_type(&mut self, base: &str) -> Type {
        let name = base.to_lowercase();
        if self.module != self.catalog.module || self.outside {
            // A generic type of another module names its own parameters, and
            // one of the file those of the file, also in an operation.
            return Type::Record(self.predeclared_name(&name));
        }
        if self.params_declared {
            return Type::Record(self.predeclared_layout(&name));
        }
        self.generated_later = true;
        Type::Record(self.predeclared_name(&name))
    }

    /// After the parameters: the record types `Args` and `Params` that a
    /// record type named before, and the declarations of their fields.
    pub(crate) fn declare_generated(&mut self, sources: &[parameter::Source<'a>]) {
        self.params_declared = true;
        if self.generated_later {
            self.predeclared_layout("args");
            self.predeclared_layout("params");
        }
        let origins: Vec<_> = sources
            .iter()
            .map(|source| Origin {
                file: source.file,
                doc_at: source.doc_at,
                default: source.default,
                computed: None,
            })
            .collect();
        for name in ["args", "params"] {
            let layout = self.predeclared_name(name);
            self.record_origins.insert(layout, origins.clone());
        }
    }

    /// A type that a module exports, written as `alias.Name`, with type
    /// arguments for a generic type (language.md, section 13.13).
    pub(crate) fn imported_type(&mut self, id: &ast::TypeRef) -> Option<Type> {
        let parts = self.type_parts(id);
        let (alias, _) = &parts[0];
        if self.prelude_aliases.contains(alias) {
            let (name, at) = &parts[1];
            if parts.len() > 2 || !self.prelude_record(name) {
                self.error(
                    Code::UnknownType,
                    *at,
                    format!("the prelude has no record type {name}"),
                );
                return None;
            }
            return self.prelude_type(id, name);
        }
        // The types of an operation of this file, such as `unpack.Args`.
        let (alias_name, alias_at) = (alias.clone(), parts[0].1);
        if let Some(found) = self.declared_operation(&alias_name) {
            return match found {
                Found::Checked(interface) => {
                    self.operation_type(id, &alias_name, &interface, &parts[1..])
                }
                Found::Failed => None,
                Found::Early => {
                    self.error(
                        Code::NotVisible,
                        alias_at,
                        format!(
                            "a record type, a template and a test cannot name a type of the \
                             operation {alias_name}"
                        ),
                    );
                    None
                }
            };
        }
        let Some(module) = self.imports.get(alias).cloned() else {
            self.error(
                Code::UnknownType,
                id.name_span,
                format!("no type has the name {}", id.name),
            );
            return None;
        };
        let (name, at) = &parts[1];
        if let Some(operation) = module.operations.get(name)
            && parts.len() > 2
        {
            let Some(interface) = operation else {
                self.silenced = true;
                return None;
            };
            return self.operation_type(id, name, interface, &parts[2..]);
        }
        if module.failed {
            self.silenced = true;
            return None;
        }
        if parts.len() > 2 {
            self.error(
                Code::UnknownType,
                *at,
                format!("the module {alias} exports no operation {name}"),
            );
            return None;
        }
        let generic = module.scope.generics.get(name).copied();
        let ty = match name.as_str() {
            "Args" => Some(Type::Record(module.args.clone())),
            "Params" => Some(Type::Record(module.params.clone())),
            "Output" => module.output.clone(),
            _ if generic.is_some() => None,
            _ => module.scope.records.get(name).cloned().map(Type::Record),
        };
        if ty.is_none() && generic.is_none() {
            self.error(
                Code::UnknownType,
                *at,
                format!("the module {alias} exports no type {name}"),
            );
            return None;
        }
        let expected = generic.map_or(0, |g| g.formals.len());
        if let Some(arg) = id.args.get(expected) {
            self.error(
                Code::InvalidTypeArguments,
                arg.span,
                format!("too many type arguments for {}", id.name),
            );
            return None;
        }
        if id.args.len() < expected {
            self.error(
                Code::InvalidTypeArguments,
                id.name_span,
                format!("the type {} needs {expected} type arguments", id.name),
            );
            return None;
        }
        let ty = match (ty, generic) {
            (Some(ty), _) => ty,
            (None, Some(record)) => {
                // The arguments belong to this file, the body of the type
                // to its module.
                let args: Vec<_> = id.args.iter().map(|arg| self.type_name(arg)).collect();
                let args = args.into_iter().collect::<Option<Vec<_>>>()?;
                self.in_scope(&module.scope, |checker| {
                    checker.instance(record, args, id.name_span)
                })?
            }
            (None, None) => return None,
        };
        Some(if id.nullable && !matches!(ty, Type::Nullable(_)) {
            Type::nullable(ty)
        } else {
            ty
        })
    }

    /// The type `Args`, `Params` or `Output` of an operation that a file
    /// declares (language.md, section 13.17). `parts` stand after its name.
    fn operation_type(
        &mut self,
        id: &ast::TypeRef,
        operation: &str,
        interface: &Interface<'a>,
        parts: &[(String, Span)],
    ) -> Option<Type> {
        let (name, at) = &parts[0];
        let ty = match name.as_str() {
            _ if parts.len() > 1 => None,
            "Args" => Some(Type::Record(interface.args.clone())),
            "Params" => Some(Type::Record(interface.params.clone())),
            "Output" => interface.output.clone(),
            _ => None,
        };
        let Some(ty) = ty else {
            self.error(
                Code::UnknownType,
                *at,
                format!("the operation {operation} has no type {name}"),
            );
            return None;
        };
        if let Some(arg) = id.args.first() {
            self.error(
                Code::InvalidTypeArguments,
                arg.span,
                format!("too many type arguments for {}", id.name),
            );
            return None;
        }
        Some(if id.nullable && !matches!(ty, Type::Nullable(_)) {
            Type::nullable(ty)
        } else {
            ty
        })
    }

    /// Whether a contract of the prelude has the record type.
    fn prelude_record(&self, name: &str) -> bool {
        self.contracts
            .iter()
            .any(|c| c.types.iter().any(|ty| ty.name == name))
    }

    /// The record type `name` of the prelude, which `id` names with its
    /// plain name or after the alias of the prelude.
    pub(crate) fn prelude_type(&mut self, id: &ast::TypeRef, name: &str) -> Option<Type> {
        if let Some(arg) = id.args.first() {
            self.error(
                Code::InvalidTypeArguments,
                arg.span,
                format!("too many type arguments for {}", id.name),
            );
            return None;
        }
        let ty = self.contract_type(name)?;
        Some(if id.nullable { Type::nullable(ty) } else { ty })
    }

    /// Runs `check` with the names of the types of another file.
    fn in_scope<T>(&mut self, scope: &Scope<'a>, check: impl FnOnce(&mut Self) -> T) -> T {
        let records = std::mem::replace(&mut self.record_names, scope.records.clone());
        let generics = std::mem::replace(&mut self.generics, scope.generics.clone());
        let imports = std::mem::replace(&mut self.imports, scope.imports.clone());
        let prelude = std::mem::replace(&mut self.prelude_aliases, scope.prelude.clone());
        let source = std::mem::replace(&mut self.module_source, &scope.parsed.source);
        let parsed = std::mem::replace(&mut self.parsed, scope.parsed);
        let module = std::mem::replace(&mut self.module, scope.module);
        let operations = std::mem::replace(&mut self.operations, scope.operations.clone());
        let operation = self.operation.take();
        let param_types = self.param_types.replace(Rc::clone(&scope.param_types));
        let out = check(self);
        self.record_names = records;
        self.generics = generics;
        self.imports = imports;
        self.prelude_aliases = prelude;
        self.module_source = source;
        self.parsed = parsed;
        self.module = module;
        self.operations = operations;
        self.operation = operation;
        self.param_types = param_types;
        out
    }

    /// The parts of a qualified type name with their positions. Spaces can
    /// stand around the dots.
    fn type_parts(&self, id: &ast::TypeRef) -> Vec<(String, Span)> {
        let text = self.source.text();
        let span = id.name_span;
        let mut parts = Vec::new();
        let mut start = None;
        let end = (span.end as usize).min(text.len());
        for (i, c) in text[span.start as usize..end].char_indices() {
            let at = span.start + u32::try_from(i).unwrap_or(0);
            if c.is_alphanumeric() || c == '_' {
                start.get_or_insert(at);
            } else if let Some(first) = start.take() {
                parts.push(Span::new(first, at));
            }
        }
        if let Some(first) = start {
            parts.push(Span::new(first, span.end));
        }
        let names: Vec<_> = id.name.split('.').collect();
        if parts.len() != names.len() {
            return names
                .into_iter()
                .map(|name| (name.to_owned(), span))
                .collect();
        }
        names.into_iter().map(str::to_owned).zip(parts).collect()
    }
}
