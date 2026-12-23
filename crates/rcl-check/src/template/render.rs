//! Bind both the implicit call in a test and an explicit render call.

use std::collections::HashSet;
use std::rc::Rc;

use rcl_diag::{Code, Span};
use rcl_plan::{Expr, ExprKind, Level, TemplateArg, TemplateTest, VarId};
use rcl_syntax::ast::{self, ArgValue};

use super::{Catalog, Signature};
use crate::secret::Written;
use crate::{Checker, Place, expr};

/// The variable of the parameter with the index `index`.
fn slot_of(index: usize) -> VarId {
    VarId::try_from(index).expect("fewer than 2^32 parameters")
}

struct Input<'a> {
    label: Option<ast::Ident>,
    value: &'a ast::Expr,
}

impl Checker<'_> {
    pub(crate) fn render(&mut self, call: &ast::Call, place: Place) -> Option<Expr> {
        let at = call.path[0].span;
        if let Some(ty) = call.types.first() {
            self.error(
                Code::InvalidTypeArguments,
                ty.span,
                "render takes no type arguments",
            );
            return None;
        }
        let Some((first, rest)) = call
            .args
            .split_first()
            .filter(|(arg, _)| arg.name.is_none())
        else {
            self.error(
                Code::MissingArgument,
                at,
                "render needs the name of a template",
            );
            return None;
        };
        let path = match &first.value {
            ast::Expr::Name(id) => vec![id.clone()],
            ast::Expr::Field { base, name, .. } if let ast::Expr::Name(alias) = base.as_ref() => {
                vec![alias.clone(), name.clone()]
            }
            other => {
                self.error(
                    Code::UnknownName,
                    other.span(),
                    "expected the name of a template",
                );
                return None;
            }
        };
        let catalog = Rc::clone(&self.catalog);
        let sig = self.lookup(&catalog, &path)?;
        if let [alias, name] = path.as_slice() {
            self.template_refs
                .entry(alias.name.clone())
                .or_default()
                .insert(name.name.clone());
        }
        let args = rest
            .iter()
            .map(|arg| Input {
                label: arg.name.clone(),
                value: &arg.value,
            })
            .collect();
        self.bind(sig, at, args, place)
    }

    fn lookup<'c>(&mut self, catalog: &'c Catalog, path: &[ast::Ident]) -> Option<&'c Signature> {
        let (templates, name) = match path {
            [name] => (&catalog.local, name),
            [alias, name, ..] => {
                let Some(imported) = catalog.imports.get(&alias.name) else {
                    self.error(
                        Code::UnknownName,
                        alias.span,
                        format!("no module named {}", alias.name),
                    );
                    return None;
                };
                (imported, name)
            }
            [] => return None,
        };
        let Some(sig) = templates.get(&name.name) else {
            self.error(
                Code::UnknownName,
                name.span,
                format!("no template named {}", name.name),
            );
            return None;
        };
        if let Some(extra) = path.get(2) {
            self.error(
                Code::UnknownName,
                extra.span,
                "a template name ends after the module and name",
            );
            return None;
        }
        Some(sig)
    }

    pub(super) fn test(&mut self, test: &ast::Test, name: String) -> Option<TemplateTest> {
        let catalog = Rc::clone(&self.catalog);
        let sig = self.lookup(&catalog, &test.target)?;
        let mut args = Vec::new();
        if let Some(input) = &test.input {
            let fields = match &input.value {
                ArgValue::Fields(fields) => fields,
                ArgValue::Expr(ast::Expr::Record(fields)) => fields,
                other => {
                    self.error(
                        Code::TypeMismatch,
                        other.span(),
                        "input needs a block of parameters or braces",
                    );
                    return None;
                }
            };
            for field in &fields.fields {
                let name = ast::Ident {
                    name: self.name_key(&field.key)?,
                    span: field.key.span(),
                };
                args.push(Input {
                    label: Some(name),
                    value: &field.value,
                });
            }
        }
        let at = test.target.first()?.span;
        let mut actual = self.bind(sig, at, args, Place::End);
        if let Some(value) = &mut actual {
            self.constant(value);
        }
        let expect = match &sig.result {
            Some(result) => self.template_value(&test.expect.value, result),
            None => None,
        };
        Some(TemplateTest {
            name,
            at: self.pos(test.header),
            actual: actual?,
            expect: expect?,
        })
    }

    fn bind(
        &mut self,
        sig: &Signature,
        at: Span,
        args: Vec<Input<'_>>,
        place: Place,
    ) -> Option<Expr> {
        self.calls.push(sig.id.clone());
        // The result is unknown after an error in the template, which its
        // own check reports.
        let result = sig.result.clone()?;
        // A signature pass can encounter a later inferred parameter.
        // The declared result suffices here. The full check binds every
        // argument once all signatures are available.
        if self.catalog.resolving_inputs {
            return Some(Expr {
                at: self.pos(at),
                ty: result,
                level: Level::Public,
                kind: ExprKind::Render {
                    target: sig.id.clone(),
                    args: Vec::new(),
                },
            });
        }
        // Check every argument before diagnosing the call itself. An
        // argument that needs the type of its parameter waits for it, and
        // the parameter gives the literals in the others their type
        // (language.md, sections 4.4 and 8.5).
        let mut values = Vec::new();
        let mut failed = false;
        for (i, arg) in args.iter().enumerate() {
            if expr::needs_type(self, arg.value) {
                values.push(None);
                continue;
            }
            let param = match &arg.label {
                Some(label) => sig.params.iter().find(|p| p.name == label.name),
                None => sig.params.get(i),
            };
            let expected = param.and_then(|p| p.ty.as_ref());
            let value = self.first_look(arg.value, place, expected);
            failed |= value.is_none();
            values.push(value.filter(|value| !self.unknown(&value.ty)));
        }
        if failed {
            return None;
        }

        let mut slots = Vec::new();
        let mut supplied = HashSet::new();
        for (i, arg) in args.iter().enumerate() {
            let slot = if let Some(label) = &arg.label {
                let Some(slot) = sig.params.iter().position(|p| p.name == label.name) else {
                    self.error(
                        Code::UnknownArgument,
                        label.span,
                        format!("no parameter named {}", label.name),
                    );
                    return None;
                };
                if supplied.contains(&slot) {
                    self.error(
                        Code::DuplicateBinding,
                        label.span,
                        format!("parameter {} given twice", label.name),
                    );
                    return None;
                }
                slot
            } else if i < sig.params.len() {
                i
            } else {
                self.error(
                    Code::TooManyArguments,
                    arg.value.span(),
                    format!("too many arguments for {}", sig.id.name),
                );
                return None;
            };
            supplied.insert(slot);
            slots.push(slot);
        }
        for (i, param) in sig.params.iter().enumerate() {
            if param.required && !supplied.contains(&i) {
                self.error(
                    Code::MissingArgument,
                    at,
                    format!("{} requires {}", sig.id.name, param.name),
                );
                return None;
            }
        }
        let mut bound = Vec::new();
        let given = slots.iter().map(|&i| slot_of(i)).collect();
        let reached = sig.keys.reached(&given);
        for ((arg, value), index) in args.iter().zip(values).zip(slots) {
            let expected = sig.params[index].ty.as_ref();
            let mut value = match value {
                Some(value) => {
                    let value = self.require_present(value, expr::ungroup(arg.value).span())?;
                    self.fits(arg.value.span(), value, expected)?
                }
                None => self.value(arg.value, place, expected)?,
            };
            let slot = slot_of(index);
            if let Some(key) = reached.get(&slot)
                && !self.public(Written::Expr(arg.value), &mut value, || {
                    format!(
                        "the parameter {} of the template {} reaches the key of a map at {key}, \
                         and a key is public",
                        sig.params[index].name, sig.id.name
                    )
                })
            {
                return None;
            }
            bound.push(TemplateArg { slot, value });
        }
        Some(Expr {
            at: self.pos(at),
            ty: result,
            level: Level::Public,
            kind: ExprKind::Render {
                target: sig.id.clone(),
                args: bound,
            },
        })
    }
}
