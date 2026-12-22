//! Resources live in the module that declares them, including in its
//! parameter defaults and in its templates.

use std::collections::HashMap;

use rcl_diag::{Code, Span};
use rcl_plan::{Expr, ExprKind, Field, Level, RecordType, Resource, Type};
use rcl_syntax::ast::{Decl, File, Ident};

use crate::Checker;

#[derive(Default)]
pub(super) struct Resources {
    name: String,
    fields: Vec<(Field, String)>,
    by_name: HashMap<String, usize>,
}

impl Checker<'_> {
    pub(super) fn resources(
        &mut self,
        file: &File,
        module: usize,
        resolved: &[Resource],
    ) -> Resources {
        let mut result = Resources {
            name: if module == 0 {
                "resources".to_owned()
            } else {
                format!("resources.{module}")
            },
            ..Resources::default()
        };
        let mut files = resolved.iter();
        for decl in &file.declarations {
            let Decl::Resources(block) = decl else {
                continue;
            };
            for asset in &block.assets {
                let name = &asset.name.name;
                let Some(resource) = files.next() else {
                    self.error(
                        Code::ModuleNotFound,
                        asset.path.span,
                        "the resource needs a file",
                    );
                    continue;
                };
                if result.by_name.contains_key(name) {
                    self.error(
                        Code::DuplicateDeclaration,
                        asset.name.span,
                        format!("the resource {name} is already declared"),
                    );
                    continue;
                }
                let ty = if asset.kind.name == "text" {
                    Type::String
                } else {
                    Type::Bytes
                };
                let field = Field {
                    name: name.clone(),
                    ty,
                    optional: false,
                    default: None,
                };
                result.by_name.insert(name.clone(), result.fields.len());
                result.fields.push((field, resource.path.clone()));
            }
        }
        result
    }

    /// Reading one field cannot retain the other files in a program.
    pub(super) fn resource(&mut self, span: Span, field: &Ident) -> Option<Expr> {
        let resources = &self.catalog.resources;
        let Some(&index) = resources.by_name.get(&field.name) else {
            self.error(
                Code::UnknownField,
                field.span,
                format!("no resource named {}", field.name),
            );
            return None;
        };
        let (def, path) = &resources.fields[index];
        Some(Expr {
            at: self.pos(span),
            ty: def.ty.clone(),
            level: Level::Public,
            kind: ExprKind::Resource { path: path.clone() },
        })
    }

    /// The whole record preserves declaration order for a later field read.
    pub(super) fn all_resources(&mut self, span: Span) -> Expr {
        let resources = &self.catalog.resources;
        self.records
            .entry(resources.name.clone())
            .or_insert_with(|| RecordType {
                name: resources.name.clone(),
                fields: resources
                    .fields
                    .iter()
                    .map(|(field, _)| field.clone())
                    .collect(),
            });
        let at = self.pos(span);
        let fields = resources
            .fields
            .iter()
            .map(|(field, path)| Expr {
                at: at.clone(),
                ty: field.ty.clone(),
                level: Level::Public,
                kind: ExprKind::Resource { path: path.clone() },
            })
            .collect();
        Expr {
            at,
            ty: Type::Record(resources.name.clone()),
            level: Level::Public,
            kind: ExprKind::Record {
                fields,
                field_indices: Vec::new(),
            },
        }
    }
}
