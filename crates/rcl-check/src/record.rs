//! File-local record types. Resolve dependencies before expanding embeds.

use std::collections::{HashMap, HashSet};

use rcl_diag::{Code, Span};
use rcl_plan::{Field, RecordType, Type};
use rcl_syntax::ast::{self, Decl, Member};

use crate::{Checker, Place, order::order};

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

        let mut reads = Vec::with_capacity(sources.len());
        for source in &sources {
            let mut deps = Vec::new();
            for member in &source.members {
                let ty = match member {
                    Member::Field(f) => &f.ty,
                    Member::Embed(e) => &e.ty,
                };
                dependencies(ty, &indices, &mut deps);
            }
            reads.push(deps);
        }
        let schedule = order(&reads);
        for i in schedule.cycles {
            let name = &sources[i].name;
            self.error(
                Code::DependencyCycle,
                name.span,
                format!("the record type {} depends on itself", name.name),
            );
        }
        schedule.ready.into_iter().map(|i| sources[i]).collect()
    }

    fn field_default(&mut self, source: &ast::Expr, ty: &Type) -> Option<rcl_plan::Constant> {
        let value = self.value(source, Place::FieldDefault, Some(ty))?;
        if !rcl_fold::is_constant(&value) {
            self.error(
                Code::NotConstant,
                source.span(),
                "a field default must be constant",
            );
            return None;
        }
        let folded = self.constant(&value)?;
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

    /// Remove defaults and required presence at exactly one level.
    /// The fields still refer to the original nested layouts.
    pub(super) fn partial_record(&mut self, ty: Type, at: Span) -> Option<Type> {
        let Type::Record(base) = ty else {
            self.error(
                Code::InvalidTypeArguments,
                at,
                "partial needs a record type",
            );
            return None;
        };
        if base.starts_with("partial[") {
            return Some(Type::Record(base));
        }
        let name = format!("partial[{base}]");
        if !self.records.contains_key(&name) {
            let origins = self.record_origins.get(&base)?.clone();
            let fields = self
                .records
                .get(&base)?
                .fields
                .iter()
                .map(|field| Field {
                    name: field.name.clone(),
                    ty: field.ty.clone(),
                    optional: true,
                    default: None,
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
                self.error(
                    Code::NotSupported,
                    source.name.span,
                    "generic record types are not supported yet",
                );
            }
            return;
        }
        let mut fields = Vec::new();
        // Keep the original declarations alongside the flattened fields for
        // parameter documentation, including through nested embeds.
        let mut sources = Vec::new();
        let mut seen = HashSet::new();
        for member in &source.members {
            match member {
                Member::Field(f) => {
                    let Some(ty) = self.type_name(&f.ty) else {
                        continue;
                    };
                    let default = f
                        .default
                        .as_ref()
                        .and_then(|expr| self.field_default(expr, &ty));
                    if self.unique_field(&mut seen, &f.name.name, f.name.span) {
                        sources.push(f.as_ref());
                        fields.push(Field {
                            name: f.name.name.clone(),
                            ty,
                            optional: f.optional.is_some(),
                            default,
                        });
                    }
                }
                Member::Embed(embed) => {
                    let Some(ty) = self.type_name(&embed.ty) else {
                        continue;
                    };
                    let Type::Record(name) = ty else {
                        self.error(
                            Code::TypeMismatch,
                            embed.ty.span,
                            "embed needs a record type",
                        );
                        continue;
                    };
                    let Some(declared) = self.records.get(&name) else {
                        continue;
                    };
                    let origins = self.record_origins[&name].clone();
                    for (field, origin) in declared.fields.clone().into_iter().zip(origins) {
                        if self.unique_field(&mut seen, &field.name, embed.ty.span) {
                            sources.push(origin);
                            fields.push(field);
                        }
                    }
                }
            }
        }
        let name = self.record_names[&source.name.name].clone();
        self.record_origins.insert(name.clone(), sources);
        self.records
            .insert(name.clone(), RecordType { name, fields });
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

fn dependencies(ty: &ast::TypeRef, indices: &HashMap<&str, usize>, deps: &mut Vec<usize>) {
    if let Some(i) = indices.get(ty.name.as_str()) {
        deps.push(*i);
    }
    for arg in &ty.args {
        dependencies(arg, indices, deps);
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
