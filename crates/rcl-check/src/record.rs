//! File-local record types. Resolve dependencies before expanding embeds.

use std::collections::{HashMap, HashSet};

use rcl_diag::{Code, Diagnostic, Span};
use rcl_plan::{Field, RecordType, Type};
use rcl_syntax::ast::{self, Decl, Member, ParamEntry};

use crate::{Checker, Place, module::Origin, order::order};

impl<'a> Checker<'a> {
    /// Register all type names before ordering their field dependencies.
    pub(super) fn record_headers<'s>(
        &mut self,
        file: &'s ast::File,
        module: usize,
    ) -> Vec<&'s ast::Record> {
        let mut sources = Vec::new();
        let mut indices = HashMap::new();
        for decl in &file.declarations {
            let Decl::Record(source) = decl else { continue };
            let name = &source.name.name;
            if reserved(name) || indices.contains_key(name.as_str()) {
                self.error(
                    Code::DuplicateDeclaration,
                    source.name.span,
                    format!("the type {name} is already declared"),
                );
                continue;
            }
            indices.insert(name.as_str(), sources.len());
            sources.push(source);
            // A dependency and the entry file can each declare Server.
            let id = if module == 0 {
                name.clone()
            } else {
                format!("module.{module}.{name}")
            };
            self.record_names.insert(name.clone(), id);
        }

        // A record type and a parameter can contain each other through the
        // types Args and Params of the module (language.md, section
        // 13.13). The nodes stand in the order of the source, so that a
        // cycle is reported at its first declaration.
        let mut nodes: Vec<(u32, Node<'s>)> = sources
            .iter()
            .enumerate()
            .map(|(i, source)| (source.name.span.start, Node::Record(i)))
            .collect();
        for decl in &file.declarations {
            let Decl::Params(block) = decl else { continue };
            for entry in &block.entries {
                match entry {
                    ParamEntry::Named(param) => {
                        if let Some(ty) = &param.ty {
                            let node = Node::Param(param.name.span, &param.name.name, ty);
                            nodes.push((param.name.span.start, node));
                        }
                    }
                    ParamEntry::Embed(_, embed) => {
                        let node = Node::Param(embed.ty.span, &embed.ty.name, &embed.ty);
                        nodes.push((embed.ty.span.start, node));
                    }
                }
            }
        }
        nodes.sort_by_key(|(at, _)| *at);
        let generated = nodes.len();
        let mut names: HashMap<&str, usize> = HashMap::new();
        for (index, (_, node)) in nodes.iter().enumerate() {
            if let Node::Record(i) = node {
                names.insert(sources[*i].name.name.as_str(), index);
            }
        }
        names.insert("Args", generated);
        names.insert("Params", generated + 1);
        let mut reads = Vec::with_capacity(generated + 2);
        for (_, node) in &nodes {
            let mut deps = Vec::new();
            match node {
                Node::Record(i) => {
                    let source = sources[*i];
                    for member in &source.members {
                        let ty = match member {
                            Member::Field(f) => &f.ty,
                            Member::Embed(e) => &e.ty,
                        };
                        dependencies(ty, &source.formals, &names, &mut deps);
                    }
                }
                Node::Param(_, _, ty) => dependencies(ty, &[], &names, &mut deps),
            }
            reads.push(deps);
        }
        let params: Vec<_> = (0..generated)
            .filter(|&i| matches!(nodes[i].1, Node::Param(..)))
            .collect();
        reads.push(params.clone());
        reads.push(params);
        let schedule = order(&reads);
        for &i in &schedule.cycles {
            match &nodes[i].1 {
                Node::Record(r) => {
                    let name = &sources[*r].name;
                    self.error(
                        Code::DependencyCycle,
                        name.span,
                        format!("the record type {} depends on itself", name.name),
                    );
                }
                Node::Param(at, name, _) => self.error(
                    Code::DependencyCycle,
                    *at,
                    format!("the type of the parameter {name} contains itself"),
                ),
            }
            // No record type of the cycle gets a layout.
            let reason = self.diags.last().expect("the error above").clone();
            for (j, (_, node)) in nodes.iter().enumerate() {
                if let Node::Record(r) = node
                    && schedule.component[j] == schedule.component[i]
                {
                    let id = self.record_names[&sources[*r].name.name].clone();
                    self.failed_records.insert(id, reason.clone());
                }
            }
        }
        for (i, (_, node)) in nodes.iter().enumerate() {
            if let Node::Param(at, ..) = node
                && schedule
                    .cycles
                    .iter()
                    .any(|&c| schedule.component[c] == schedule.component[i])
            {
                self.cyclic_params.insert(at.start);
            }
        }
        schedule
            .ready
            .into_iter()
            .filter_map(|i| match nodes.get(i)?.1 {
                Node::Record(r) => Some(sources[r]),
                Node::Param(..) => None,
            })
            .collect()
    }

    fn field_default(&mut self, source: &ast::Expr, ty: &Type) -> Option<rcl_plan::Constant> {
        let mut value = self.value(source, Place::FieldDefault, Some(ty))?;
        if !rcl_fold::is_constant(&value) {
            self.error(
                Code::NotConstant,
                source.span(),
                "a field default must be constant",
            );
            return None;
        }
        let folded = self.constant(&mut value)?;
        let default = rcl_fold::literal(&folded);
        if default.is_none() {
            self.error(
                Code::NotSupported,
                source.span(),
                "this type of field default is not supported yet",
            );
        }
        default
    }

    // An unresolved formal can become a record. A map or a nullable type
    // cannot, even if its own type argument still contains a formal.
    fn record_target(&mut self, id: &ast::TypeRef, code: Code, message: &str) -> Option<String> {
        let start = self.diags.len();
        match self.type_name(id) {
            Some(Type::Record(name)) => return Some(name),
            None if self.diags.len() != start => return None,
            None if !id.nullable
                && (self.type_arguments.contains_key(id.name.as_str())
                    || self.generics.contains_key(&id.name)
                    || id.name == "partial") =>
            {
                return None;
            }
            _ => self.error(code, id.span, message),
        }
        None
    }

    /// The declarations of the fields of `record`. A type of the prelude is
    /// declared in no file: its fields have no documentation, and their
    /// defaults are in the layout.
    pub(super) fn field_origins(&self, record: &str) -> Vec<Origin<'a>> {
        if let Some(origins) = self.record_origins.get(record) {
            return origins.clone();
        }
        let origin = Origin {
            file: self.parsed,
            // Nothing stands above the start of a file.
            doc_at: Span::default(),
            default: None,
            computed: None,
        };
        let fields = self.records.get(record).map_or(0, |r| r.fields.len());
        vec![origin; fields]
    }

    /// Remove defaults and required presence at exactly one level.
    /// The fields still refer to the original nested layouts.
    pub(super) fn partial_record(&mut self, id: &ast::TypeRef) -> Option<Type> {
        let base = self.record_target(
            id,
            Code::InvalidTypeArguments,
            "partial needs a record type",
        )?;
        if base.starts_with("partial[") {
            return Some(Type::Record(base));
        }
        let name = format!("partial[{base}]");
        if !self.records.contains_key(&name) {
            let origins = self.field_origins(&base);
            let fields = self
                .records
                .get(&base)?
                .fields
                .iter()
                .map(|field| Field {
                    optional: true,
                    default: None,
                    ..field.clone()
                })
                .collect();
            self.record_origins.insert(name.clone(), origins);
            self.records.insert(
                name.clone(),
                RecordType {
                    name: name.clone(),
                    fields,
                },
            );
        }
        Some(Type::Record(name))
    }

    /// Check direct fields and flatten embeds in declaration order.
    pub(super) fn declare_record(&mut self, source: &'a ast::Record) {
        if !source.formals.is_empty() {
            let mut seen = HashSet::new();
            let start = self.diags.len();
            for param in &source.formals {
                if !seen.insert(&param.name) {
                    self.error(
                        Code::DuplicateDeclaration,
                        param.span,
                        format!("the type parameter {} is declared twice", param.name),
                    );
                } else if reserved(&param.name) || self.record_names.contains_key(&param.name) {
                    self.error(
                        Code::Shadowing,
                        param.span,
                        format!("the type parameter {} hides a visible type", param.name),
                    );
                }
            }
            if self.diags.len() == start {
                self.generics.insert(source.name.name.clone(), source);
                self.type_arguments = source
                    .formals
                    .iter()
                    .map(|p| (p.name.as_str(), None))
                    .collect();
                // Check names, arities and concrete fields even for an unused
                // generic. Only an instance has a layout in the plan.
                self.resolve_fields(source, None);
                self.type_arguments.clear();
            }
            return;
        }
        let name = self.record_names[&source.name.name].clone();
        let before = self.diags.len();
        self.resolve_fields(source, Some(name.clone()));
        if let Some(reason) = self.diags.get(before) {
            self.failed_records.insert(name, reason.clone());
        }
    }

    /// Build a concrete layout once. Resolve every argument in the caller's
    /// scope before switching to the formals of the type being instantiated.
    pub(super) fn instance(
        &mut self,
        source: &'a ast::Record,
        args: Vec<Type>,
        at: Span,
    ) -> Option<Type> {
        // A limit is reported at the reference outside of the generic types,
        // which does not depend on how far the expansion came.
        if self.expanding.is_empty() {
            self.expanded_at = Some(self.source.position(at.start));
        }
        let base = source.name.name.as_str();
        let mut name = self.record_names[base].clone();
        name.push('(');
        for (i, arg) in args.iter().enumerate() {
            if i != 0 {
                name.push(',');
            }
            name.push_str(&arg.to_string());
            // Repeated substitution can double the expanded name at each
            // level, even when the number of declarations grows linearly.
            if name.len() > 64 * 1024 {
                self.instance_limit("the expanded record type is too large for a check");
                return None;
            }
        }
        name.push(')');
        if self.records.contains_key(&name) {
            return Some(Type::Record(name));
        }
        if let Some(reason) = self.failed_instances.get(&name) {
            // Propagate the original error to enclosing layouts, just as
            // on the first expansion. A failed embed needs no extra error.
            self.diags.push(reason.clone());
            return None;
        }
        if self.expanding.contains(&base) {
            self.error(
                Code::DependencyCycle,
                source.name.span,
                format!("the record type {base} depends on itself"),
            );
            return None;
        }
        // Two instances of a type in the next one double their number with
        // every declaration (values.md, section 18).
        if !self.budget.spend(INSTANCE_BYTES + name.len() as u64) {
            self.instance_limit("the generic types make too many record types for a check");
            return None;
        }
        if self.expanding.len() >= rcl_syntax::parser::MAX_DEPTH {
            self.error(
                Code::TooDeep,
                at,
                "generic record types are nested too deeply",
            );
            return None;
        }
        let bindings = source
            .formals
            .iter()
            .zip(args)
            .map(|(p, ty)| (p.name.as_str(), Some(ty)))
            .collect();
        let previous = std::mem::replace(&mut self.type_arguments, bindings);
        self.expanding.push(base);
        let before = self.diags.len();
        // Argument spans belong to the caller. The body of a generic,
        // including the literal text of its defaults, belongs to its module.
        let caller = std::mem::replace(&mut self.source, self.module_source);
        let file = std::mem::replace(&mut self.file, self.module_source.name().into());
        let lines = std::mem::take(&mut self.lines);
        let operation = self.operation.take();
        let outside = self.outside;
        self.outside |= operation.is_some();
        self.resolve_fields(source, Some(name.clone()));
        self.outside = outside;
        self.operation = operation;
        self.lines = lines;
        self.file = file;
        self.source = caller;
        self.expanding.pop();
        self.type_arguments = previous;
        if let Some(d) = self.diags.get(before) {
            self.failed_instances.insert(name, d.clone());
            return None;
        }
        Some(Type::Record(name))
    }

    /// Reports `RCL4012` for the reference that is being expanded.
    fn instance_limit(&mut self, message: &str) {
        let position = self.expanded_at.clone().expect("an expansion has a start");
        let error = Diagnostic::new(Code::LimitExceeded, position, message);
        // Every type that needs another instance fails with the first error.
        let error = self.failed_limit.get_or_insert(error).clone();
        self.diags.push(error);
    }

    fn resolve_fields(&mut self, source: &'a ast::Record, layout: Option<String>) {
        let before = self.diags.len();
        let mut fields = Vec::new();
        // Keep the original declarations alongside the flattened fields for
        // parameter documentation, including through nested embeds.
        let mut sources = Vec::new();
        let mut seen = HashSet::new();
        for member in &source.members {
            match member {
                Member::Field(f) => {
                    let unique = self.unique_field(&mut seen, &f.name.name, f.name.span);
                    let mark = self.diags.len();
                    let Some(ty) = self.type_name(&f.ty) else {
                        if layout.is_none()
                            && self.diags.len() == mark
                            && let Some(expr) = &f.default
                        {
                            // A default can depend on the instance's expected
                            // type (e.g. an empty list). Names always have to
                            // resolve in the declaration's own scope.
                            let saved = std::mem::take(&mut self.failed_instances);
                            self.optional(expr, Place::FieldDefault, None);
                            self.failed_instances = saved;
                            let errors = self.diags.split_off(mark);
                            self.diags.extend(errors.into_iter().filter(|d| {
                                matches!(
                                    d.code,
                                    Code::UnknownName
                                        | Code::UnknownFunction
                                        | Code::UnknownType
                                        | Code::NotConstant
                                )
                            }));
                        }
                        continue;
                    };
                    let default = f
                        .default
                        .as_ref()
                        .and_then(|expr| self.field_default(expr, &ty));
                    if unique {
                        sources.push(crate::module::Origin {
                            file: self.parsed,
                            doc_at: f.name.span,
                            default: f.default.as_ref(),
                            computed: None,
                        });
                        fields.push(Field {
                            optional: f.optional.is_some(),
                            default,
                            ..Field::new(f.name.name.clone(), ty)
                        });
                    }
                }
                Member::Embed(embed) => {
                    let Some(name) = self.record_target(
                        &embed.ty,
                        Code::TypeMismatch,
                        "embed needs a record type",
                    ) else {
                        continue;
                    };
                    let embedded = if name == self.predeclared_name("args") {
                        self.parameter_fields(true)
                    } else if name == self.predeclared_name("params") {
                        self.parameter_fields(false)
                    } else {
                        self.records.get(&name).map(|declared| {
                            let origins = self.field_origins(&name);
                            // `Args` and `Params` of another module have no
                            // defaults (language.md, section 6.5).
                            let origins = origins.into_iter().map(|origin| Origin {
                                default: origin.default.filter(|_| origin.computed.is_none()),
                                computed: None,
                                ..origin
                            });
                            declared.fields.clone().into_iter().zip(origins).collect()
                        })
                    };
                    let Some(embedded) = embedded else { continue };
                    for (field, origin) in embedded {
                        if self.unique_field(&mut seen, &field.name, embed.ty.span) {
                            sources.push(origin);
                            fields.push(field);
                        }
                    }
                }
            }
        }
        let Some(name) = layout else { return };
        if self.diags.len() != before {
            return;
        }
        self.record_origins.insert(name.clone(), sources);
        self.records
            .insert(name.clone(), RecordType { name, fields });
    }

    /// The fields of `Args` or `Params` of this module for a record type that
    /// embeds it: the parameters with their types and without defaults.
    /// `None` without the type of a parameter, whose error is reported.
    fn parameter_fields(&mut self, args: bool) -> Option<Vec<(Field, Origin<'a>)>> {
        let file: &'a ast::File = &self.parsed.file;
        // An error of a declaration is reported there.
        let sources = self.probe(|checker| checker.parameter_sources(file));
        let mut fields = Vec::new();
        let mut names = HashSet::new();
        for source in sources {
            let name = source.name.name.clone();
            if !names.insert(name.clone()) {
                continue;
            }
            let known = self.param_types.as_ref();
            let ty = source
                .ty
                .or_else(|| known.and_then(|types| types.get(&name).cloned()));
            let Some(ty) = ty else {
                let at = self.module_source.position(source.name.span.start);
                self.diags
                    .push(self.failed_types.clone().unwrap_or_else(|| {
                        Diagnostic::new(
                            Code::CannotInferType,
                            at,
                            format!("the record type needs the type of {name}: write the type"),
                        )
                    }));
                return None;
            };
            let default = source.default.is_some() || source.inherited.is_some();
            let field = Field {
                optional: args && default,
                ..Field::new(name, ty)
            };
            let origin = Origin {
                file: source.file,
                doc_at: source.doc_at,
                default: None,
                computed: None,
            };
            fields.push((field, origin));
        }
        Some(fields)
    }

    fn unique_field(&mut self, seen: &mut HashSet<String>, name: &str, span: Span) -> bool {
        if seen.insert(name.to_owned()) {
            return true;
        }
        self.error(
            Code::DuplicateDeclaration,
            span,
            format!("the field {name} is declared twice"),
        );
        false
    }
}

/// What a record type of a generic type takes in the check, about.
const INSTANCE_BYTES: u64 = 4096;

/// A declaration whose type can name a record type of its file.
enum Node<'s> {
    /// A record type, by its index.
    Record(usize),
    /// A parameter with a written type, or an embed of a parameter block:
    /// its name or embedded type, and the type.
    Param(Span, &'s str, &'s ast::TypeRef),
}

fn dependencies(
    ty: &ast::TypeRef,
    formals: &[ast::Ident],
    indices: &HashMap<&str, usize>,
    deps: &mut Vec<usize>,
) {
    if let Some(i) = indices.get(ty.name.as_str())
        && !formals.iter().any(|name| name.name == ty.name)
    {
        deps.push(*i);
    }
    for arg in &ty.args {
        dependencies(arg, formals, indices, deps);
    }
}

fn reserved(name: &str) -> bool {
    matches!(
        name,
        "string"
            | "bytes"
            | "int"
            | "float"
            | "bool"
            | "duration"
            | "datetime"
            | "any"
            | "list"
            | "map"
            | "partial"
            | "secret"
            | "session"
            | "stream"
            | "Args"
            | "Params"
            | "Output"
    )
}
