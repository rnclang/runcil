//! Parameter sources shared by declarations, dependency checking and CLI help.

use std::collections::HashSet;

use rcl_diag::{Code, Span};
use rcl_plan::{Constant, Type};
use rcl_syntax::ast::{self, Decl, ParamEntry};

use crate::Checker;

pub(super) struct Source<'a> {
    /// An embedded name is declared at the type after the embed keyword.
    pub name: ast::Ident,
    pub ty: Option<Type>,
    pub primary: bool,
    /// Help is taken from the original field, even for nested embeds.
    pub doc_at: Span,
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
            for entry in entries {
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
            for entry in entries {
                let embed = match entry {
                    ParamEntry::Embed(_, embed) => embed,
                    ParamEntry::Named(param) => {
                        sources.push(Source {
                            name: param.name.clone(),
                            ty: self.type_name(&param.ty),
                            primary: param.primary.is_some(),
                            doc_at: param.name.span,
                            default: param.default.as_ref(),
                            inherited: None,
                        });
                        continue;
                    }
                };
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
                for (field, origin) in record.fields.iter().zip(&self.record_origins[&name]) {
                    sources.push(Source {
                        name: ast::Ident {
                            name: field.name.clone(),
                            span,
                        },
                        ty: Some(field.ty.clone()),
                        primary: false,
                        doc_at: origin.name.span,
                        default: origin.default.as_ref(),
                        inherited: field.default.clone(),
                    });
                }
            }
        }
        sources
    }
}
