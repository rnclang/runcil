//! Parameter sources shared by declarations, dependency checking and CLI help.

use std::collections::{HashMap, HashSet};

use rcl_diag::{Code, Span};
use rcl_plan::{Constant, Expr, Param, Type, VarId};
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
    /// Field defaults have already been checked in the record's scope.
    pub inherited: Option<Constant>,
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

impl<'a> Checker<'a> {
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
                            // The documentation stands before the directives.
                            doc_at: param.directives.first().map_or(param.name.span, |d| d.span),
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
                let origins = self.record_origins.get(&name).cloned().unwrap_or_default();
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
                        inherited: field.default.clone(),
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
            let mut default = if source.infer {
                inferred[i].take()
            } else if let (Some(value), Some(ty)) = (&source.inherited, &source.ty) {
                Some(expr::default_expr(value, ty, &self.pos(source.name.span)))
            } else {
                source
                    .default
                    .and_then(|d| self.value(d, Place::Default, source.ty.as_ref()))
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
        for d in &mut self.diags[before..] {
            if d.code == Code::CannotInferType {
                d.message
                    .push_str(&format!(". Add a type annotation after {}", name.name));
            }
        }
        None
    }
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
