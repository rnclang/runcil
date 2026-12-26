//! Parameter sources shared by declarations, dependency checking and CLI help.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rcl_diag::{Code, Span};
use rcl_plan::{Constant, Expr, ExprKind, Level, Param, Pos, Type, VarId, VarKind, Variable};
use rcl_syntax::ast::{self, Decl, ParamEntry};

use crate::{
    Checker, Place,
    expr::{self, Read},
    order::order,
};

pub(super) struct Source<'a> {
    /// An embedded name is declared at the type after the embed keyword.
    pub name: ast::Ident,
    pub ty: Option<Type>,
    /// An invalid written type must never trigger inference.
    pub infer: bool,
    pub primary: bool,
    /// A marker of the parameter (language.md, section 6.7).
    pub marker: Option<ast::Marker>,
    /// Help is taken from the original field, even for nested embeds.
    pub doc_at: Span,
    /// The file of the declaration, of `doc_at` and of `default`.
    pub file: &'a rcl_syntax::Parsed,
    pub default: Option<&'a ast::Expr>,
    /// An embedded default has already been checked in its own scope.
    pub inherited: Option<Inherited>,
}

/// The default of an embedded field.
pub(super) enum Inherited {
    Constant(Constant),
    Computed(Rc<Computed>),
}

/// A default that reads other parameters of its module. A parameter block
/// that embeds the parameters of the module takes it over. All of them are
/// parameters there too, so each one keeps its meaning by its name
/// (language.md, section 6.2).
pub(crate) struct Computed {
    /// The checked default, with the variables of the module.
    default: Expr,
    /// The names of the parameters whose values the default reads.
    reads: Vec<String>,
    /// The variables that the default names.
    variables: HashMap<VarId, Variable>,
}

impl Computed {
    /// The default of `param`, if it has one. `params` are the parameters of
    /// its scenario and `vars` the variables.
    pub fn new(param: &Param, params: &[Param], vars: &[Variable]) -> Option<Computed> {
        let default = param.default.clone()?;
        let variable = |var: VarId| vars[var as usize].clone();
        let mut variables = HashMap::new();
        let mut pending = vec![&default];
        while let Some(expr) = pending.pop() {
            let (first, second) = named_variables(&expr.kind);
            for var in first.into_iter().chain(second) {
                variables.insert(var, variable(var));
            }
            pending.extend(expr.children());
        }
        let reads = param
            .reads
            .iter()
            .map(|&i| variable(params[i as usize].var).name)
            .collect();
        Some(Computed {
            default,
            reads,
            variables,
        })
    }
}

/// The variables that a node itself reads or binds.
fn named_variables(kind: &ExprKind) -> (Option<VarId>, Option<VarId>) {
    match kind {
        ExprKind::Var { var } => (Some(*var), None),
        ExprKind::Collect { first, element, .. } => (*first, Some(*element)),
        _ => (None, None),
    }
}

impl Source<'_> {
    /// Decide from syntax before any folding. A computed constant or
    /// interpolated string may have the same value as a plain literal.
    pub fn literal_default(&self, source: &rcl_diag::Source) -> bool {
        use ast::Expr;
        let Some(value) = self.default else {
            return false;
        };
        let literal = match value {
            Expr::Str(s) => !s.has_insertion(),
            Expr::Int(_) | Expr::Float(_) | Expr::Duration(_) | Expr::Null(_) | Expr::Bool(..) => {
                true
            }
            Expr::Negative { operand, .. } => matches!(
                operand.as_ref(),
                Expr::Int(_) | Expr::Float(_) | Expr::Duration(_)
            ),
            _ => false,
        };
        let span = value.span();
        literal && !source.text()[span.start as usize..span.end as usize].contains(['\n', '\r'])
    }
}

/// Field defaults and template bodies cannot capture scenario names.
/// Record dependencies precede their users, so a reverse pass can mark
/// every embedded type before its own fields are visited.
pub(super) fn names(file: &ast::File, records: &[&ast::Record]) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut embedded = HashSet::new();
    for decl in &file.declarations {
        if let Decl::Params(entries) = decl {
            for entry in &entries.entries {
                match entry {
                    ParamEntry::Named(p) => {
                        names.insert(p.name.name.clone());
                    }
                    ParamEntry::Embed(_, e) => {
                        embedded.insert(e.ty.name.as_str());
                    }
                }
            }
        }
    }
    for record in records.iter().rev() {
        if embedded.contains(record.name.name.as_str()) {
            for member in &record.members {
                match member {
                    ast::Member::Field(field) => {
                        names.insert(field.name.name.clone());
                    }
                    ast::Member::Embed(e) => {
                        embedded.insert(e.ty.name.as_str());
                    }
                }
            }
        }
    }
    names
}

/// Whether a record type of the file embeds `Args` or `Params` and the type
/// of a parameter is inferred.
pub(super) fn needs_types(file: &ast::File) -> bool {
    let embeds = file.declarations.iter().any(|decl| match decl {
        Decl::Record(record) => record.members.iter().any(|member| match member {
            ast::Member::Embed(e) => matches!(e.ty.name.as_str(), "Args" | "Params"),
            ast::Member::Field(_) => false,
        }),
        _ => false,
    });
    embeds
        && file.declarations.iter().any(|decl| match decl {
            Decl::Params(params) => params.entries.iter().any(|entry| match entry {
                ParamEntry::Named(param) => param.ty.is_none(),
                ParamEntry::Embed(..) => false,
            }),
            _ => false,
        })
}

impl<'a> Checker<'a> {
    /// The types of the parameters that have one, by their names.
    pub(super) fn parameter_types(&self) -> HashMap<String, Type> {
        self.params
            .iter()
            .filter_map(|&var| {
                let ty = self.var_types[var as usize].clone()?;
                Some((self.vars[var as usize].name.clone(), ty))
            })
            .collect()
    }

    /// Expand parameter embeds after resolving their record layouts.
    pub(super) fn parameter_sources(&mut self, file: &'a ast::File) -> Vec<Source<'a>> {
        let mut sources = Vec::new();
        for decl in &file.declarations {
            let Decl::Params(entries) = decl else {
                continue;
            };
            for entry in &entries.entries {
                let embed = match entry {
                    ParamEntry::Embed(_, embed) => embed,
                    ParamEntry::Named(param) => {
                        // A type that contains itself has its diagnostic.
                        let cyclic = self.cyclic_params.contains(&param.name.span.start);
                        sources.push(Source {
                            name: param.name.clone(),
                            ty: param
                                .ty
                                .as_ref()
                                .filter(|_| !cyclic)
                                .and_then(|ty| self.type_name(ty)),
                            infer: param.ty.is_none(),
                            primary: param.primary.is_some(),
                            marker: param.marker,
                            // The documentation stands before the annotations.
                            doc_at: param
                                .annotations
                                .first()
                                .map_or(param.name.span, |d| d.span),
                            file: self.parsed,
                            default: param.default.as_ref(),
                            inherited: None,
                        });
                        continue;
                    }
                };
                if self.cyclic_params.contains(&embed.ty.span.start) {
                    continue;
                }
                let Some(ty) = self.type_name(&embed.ty) else {
                    continue;
                };
                let span = embed.ty.span;
                let Type::Record(name) = ty else {
                    self.error(
                        Code::TypeMismatch,
                        span,
                        "a parameter block can only embed a record type",
                    );
                    continue;
                };
                let Some(record) = self.records.get(&name) else {
                    continue;
                };
                if let Some(field) = record.fields.iter().find(|f| f.optional) {
                    self.error(
                        Code::TypeMismatch,
                        span,
                        format!(
                            "the optional field {:?} cannot become a parameter",
                            field.name
                        ),
                    );
                    continue;
                }
                let origins = self.field_origins(&name);
                for (field, origin) in record.fields.iter().zip(origins) {
                    sources.push(Source {
                        name: ast::Ident {
                            name: field.name.clone(),
                            span,
                        },
                        ty: Some(field.ty.clone()),
                        infer: false,
                        primary: false,
                        // embed takes no marker over (language.md, section 6.7).
                        marker: None,
                        doc_at: origin.doc_at,
                        file: origin.file,
                        default: origin.default,
                        inherited: match (&field.default, origin.computed) {
                            (Some(value), _) => Some(Inherited::Constant(value.clone())),
                            (None, computed) => computed.map(Inherited::Computed),
                        },
                    });
                }
            }
        }
        sources
    }
}

impl Checker<'_> {
    /// Keep CLI slots in declaration order. Binding a value needs its
    /// dependencies' values. Inferring a type also needs the types of
    /// supplied arguments, even though their defaults may never run.
    pub(super) fn parameters(&mut self, sources: &[Source], vars: &[Option<VarId>]) -> Vec<Param> {
        let mut indices = HashMap::new();
        for (i, source) in sources.iter().enumerate() {
            if let Some(var) = vars[i] {
                indices.insert(source.name.name.as_str(), i);
                if let Some(ty) = &source.ty {
                    self.set_type(var, ty.clone());
                }
            }
        }
        let mut values = vec![Vec::new(); sources.len()];
        let mut types = vec![Vec::new(); sources.len()];
        for (i, source) in sources.iter().enumerate() {
            if let Some(Inherited::Computed(computed)) = &source.inherited {
                let reads = computed.reads.iter();
                values[i].extend(reads.filter_map(|name| indices.get(name.as_str()).copied()));
            }
            let Some(default) = source.default.filter(|_| source.inherited.is_none()) else {
                continue;
            };
            let mut reads = Vec::new();
            expr::names(self, default, &mut reads);
            for read in reads {
                let (input, dependency) = match read {
                    // Both records contain the parameter being declared.
                    Read::Name("params") => (false, Some(i)),
                    Read::Name("args") => (true, Some(i)),
                    Read::Name(name) => (false, indices.get(name).copied()),
                    Read::Field(root, field) => (root == "args", indices.get(field).copied()),
                    Read::Index(root, key) => {
                        // Fold with the same rules as a field read. The
                        // ordinary check below reports an invalid key once.
                        let field = self.probe(|c| c.record_key(key, Place::Default));
                        (
                            root == "args",
                            field.and_then(|id| indices.get(id.name.as_str()).copied()),
                        )
                    }
                };
                let Some(j) = dependency else { continue };
                if !input {
                    values[i].push(j);
                }
                if source.infer && sources[j].infer {
                    types[i].push(j);
                }
            }
        }
        let binding = order(&values);
        let mut ready = vec![false; sources.len()];
        for &i in &binding.ready {
            ready[i] = true;
        }
        for i in binding.cycles {
            let name = &sources[i].name;
            self.error(
                Code::DependencyCycle,
                name.span,
                format!("the default of {} depends on itself", name.name),
            );
        }
        // A value cycle already has a diagnostic, even if it also
        // prevents inference. A type cycle alone needs an annotation.
        let mut inferred = vec![None; sources.len()];
        if sources.iter().any(|source| source.infer) {
            for (i, deps) in types.iter_mut().enumerate() {
                if !ready[i] {
                    deps.clear();
                }
            }
            let schedule = order(&types);
            for i in schedule.cycles {
                let name = &sources[i].name;
                self.error(
                    Code::CannotInferType,
                    name.span,
                    format!(
                        "the type of {} depends on itself. Add a type annotation after {}",
                        name.name, name.name
                    ),
                );
            }
            for i in schedule.ready {
                let source = &sources[i];
                if source.infer
                    && ready[i]
                    && let (Some(var), Some(default)) = (vars[i], source.default)
                    && let Some(value) = self.infer_default(&source.name, default)
                {
                    self.set_type(var, value.ty.clone());
                    inferred[i] = Some(value);
                }
            }
            // An early args.field read needed only that field. Publish
            // the complete layout now that every type is available.
            if self.args_var.is_some() {
                self.record_var("args");
            }
        }
        for (source, inferred) in sources.iter().zip(&inferred) {
            let ty = source.ty.as_ref().or(inferred.as_ref().map(|e| &e.ty));
            if let (Some(marker), Some(ty)) = (source.marker, ty) {
                self.marker(marker, ty);
            }
        }
        // Check the defaults in the order of evaluation, then keep the
        // parameters in the order of their declarations with the
        // parameters that each default reads (language.md, section 13.14).
        let mut checked = vec![None; sources.len()];
        for i in binding.ready {
            let source = &sources[i];
            let mut default = match (&source.inherited, &source.ty) {
                _ if source.infer => inferred[i].take(),
                (Some(Inherited::Constant(value)), Some(ty)) => {
                    let at = self.pos(source.name.span);
                    Some(expr::default_expr(value, ty, &at, &self.records))
                }
                (Some(Inherited::Computed(computed)), _) => {
                    let own = |name: &str| indices.get(name).and_then(|&i| vars[i]);
                    self.embedded_default(computed, own)
                }
                _ => source
                    .default
                    .and_then(|d| self.value(d, Place::Default, source.ty.as_ref())),
            };
            if let Some(default) = &mut default {
                self.constant(default);
            }
            if let Some(var) = vars[i] {
                checked[i] = Some((var, default));
            }
        }
        let mut index = vec![None; sources.len()];
        let mut next = 0u32;
        for (i, entry) in checked.iter().enumerate() {
            if entry.is_some() {
                index[i] = Some(next);
                next += 1;
            }
        }
        let mut params = Vec::new();
        for (i, entry) in checked.into_iter().enumerate() {
            let Some((var, default)) = entry else {
                continue;
            };
            let mut reads: Vec<u32> = if default.is_some() {
                values[i].iter().filter_map(|&j| index[j]).collect()
            } else {
                Vec::new()
            };
            reads.sort_unstable();
            reads.dedup();
            params.push(Param {
                var,
                default,
                reads,
            });
        }
        params
    }

    /// A default of a module as a default of this scenario. `own` gives the
    /// variable of this scenario for the name of a parameter. `None` if the
    /// block declares one of the parameters twice, which has its diagnostic.
    fn embedded_default(
        &mut self,
        computed: &Computed,
        own: impl Fn(&str) -> Option<VarId>,
    ) -> Option<Expr> {
        let mut vars = HashMap::new();
        let mut args = None;
        // The order of the identifiers makes the plan reproducible.
        let mut variables: Vec<_> = computed.variables.iter().collect();
        variables.sort_by_key(|(id, _)| **id);
        for (&id, variable) in variables {
            match variable.kind {
                VarKind::Args => args = Some(id),
                VarKind::Param => {
                    vars.insert(id, own(&variable.name)?);
                }
                _ => {
                    let ty = Some(variable.ty.clone());
                    let own = self.new_var(&variable.name, variable.kind, ty, variable.at.clone());
                    self.vars[own as usize].presence = variable.presence;
                    vars.insert(id, own);
                }
            }
        }
        let mut default = computed.default.clone();
        self.embed_variables(&mut default, &vars, args)?;
        Some(default)
    }

    /// Replaces the variables of a module in `expr`. `args` is its record
    /// `args`: here it is a record of the fields that the module has.
    fn embed_variables(
        &mut self,
        expr: &mut Expr,
        vars: &HashMap<VarId, VarId>,
        args: Option<VarId>,
    ) -> Option<()> {
        match &mut expr.kind {
            ExprKind::Field { base, name, .. } if args.is_some_and(|a| is_variable(base, a)) => {
                *expr = self.argument_field(name, &expr.at)?;
                return Some(());
            }
            ExprKind::Var { var } if Some(*var) == args => {
                let layout = self.records.get(expr.ty.record()?)?;
                let names: Vec<String> = layout.fields.iter().map(|f| f.name.clone()).collect();
                let fields = names
                    .iter()
                    .map(|name| self.argument_field(name, &expr.at))
                    .collect::<Option<_>>()?;
                expr.kind = ExprKind::Record {
                    fields,
                    field_indices: Vec::new(),
                    apart: false,
                };
                return Some(());
            }
            ExprKind::Var { var } => *var = vars[var],
            ExprKind::Collect { first, element, .. } => {
                *element = vars[element];
                if let Some(first) = first {
                    *first = vars[first];
                }
            }
            _ => {}
        }
        for child in expr.children_mut() {
            self.embed_variables(child, vars, args)?;
        }
        Some(())
    }

    /// The field `name` of the record `args` of this scenario.
    fn argument_field(&mut self, name: &str, at: &Pos) -> Option<Expr> {
        let (layout, args) = self.record_var("args");
        let fields = &self.records[&layout].fields;
        let index = fields.iter().position(|f| f.name == name)?;
        Some(Expr {
            ty: fields[index].ty.clone(),
            at: at.clone(),
            level: Level::Public,
            kind: ExprKind::Field {
                base: Box::new(Expr {
                    ty: Type::Record(layout),
                    at: at.clone(),
                    level: Level::Public,
                    kind: ExprKind::Var { var: args },
                }),
                name: name.to_owned(),
                index: u32::try_from(index).expect("fewer than 2^32 fields"),
            },
        })
    }

    /// `RCL2301` at a marker before a parameter of a type that it does not
    /// fit, or the nullable form of one (language.md, section 6.7).
    fn marker(&mut self, marker: ast::Marker, ty: &Type) {
        let base = match ty {
            Type::Nullable(inner) => inner.as_ref(),
            other => other,
        };
        let (fits, needs) = match marker.kind {
            ast::MarkerKind::Single => (matches!(base, Type::List(_)), "a list"),
            ast::MarkerKind::Command => (
                matches!(base, Type::List(item) if **item == Type::String),
                "list[string]",
            ),
            ast::MarkerKind::Utf8 => (*base == Type::Bytes, "bytes"),
        };
        if !fits {
            self.error(
                Code::TypeMismatch,
                marker.span,
                format!(
                    "the marker {} needs a parameter of the type {needs}, not {ty}",
                    marker.kind.word()
                ),
            );
        }
    }

    /// Keep nullable types. A bare null, including one nested in a
    /// collection of nulls, has no type a parameter can declare.
    pub(super) fn infer_default(&mut self, name: &ast::Ident, default: &ast::Expr) -> Option<Expr> {
        let before = self.diags.len();
        let value = self.expr(default, Place::Default, None);
        if let Some(value) = value {
            let Some(at) = untyped_null(&value.ty, default) else {
                return Some(value);
            };
            self.error(Code::CannotInferType, at.span(), "null needs a type");
        }
        // The error of a record type stands at another place and is
        // reported there too.
        let span = default.span();
        let inside = |offset: u32| (span.start..span.end).contains(&offset);
        for d in &mut self.diags[before..] {
            if d.code == Code::CannotInferType && inside(d.position.offset) {
                d.message
                    .push_str(&format!(". Add a type annotation after {}", name.name));
            }
        }
        None
    }
}

/// Whether `expr` is the variable `id`.
fn is_variable(expr: &Expr, id: VarId) -> bool {
    matches!(expr.kind, ExprKind::Var { var } if var == id)
}

/// The expression that leaves a type unknown when the type of a value is
/// null at its innermost level: the null itself, or the first element of
/// each list around it (language.md, section 6.1).
pub(super) fn untyped_null<'e>(ty: &Type, source: &'e ast::Expr) -> Option<&'e ast::Expr> {
    let mut ty = ty;
    let mut at = source;
    while let Type::List(item) | Type::Map(item) | Type::Nullable(item) = ty {
        ty = item;
        if let ast::Expr::List { items, .. } = at
            && let Some(first) = items.first()
        {
            at = first;
        }
    }
    (*ty == Type::Null).then_some(at)
}
