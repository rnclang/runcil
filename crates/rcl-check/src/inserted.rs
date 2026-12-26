//! The strings that the text of a template inserts as they are, for the lint
//! rule about files of JSON and YAML (language.md, section 40.7).

use std::collections::HashSet;

use rcl_plan::{BinaryOp, Expr, ExprKind, Pos, Type, VarId};
use rcl_syntax::ast;

use crate::{Checker, Place};

/// The insertions of one template.
#[derive(Clone, Default)]
pub(crate) struct Inserted {
    /// The places of the strings that no function encodes.
    pub plain: Vec<Pos>,
    /// The values of the template that are text of the author or encoded.
    encoded: HashSet<VarId>,
}

impl Inserted {
    /// Adds the insertions of a text.
    pub fn text(&mut self, text: &Expr) {
        let mut out = std::mem::take(&mut self.plain);
        self.part(text, &mut out);
        self.plain = out;
    }

    /// Adds a value of the template. An insertion of its name is one of its
    /// expression.
    pub fn local(&mut self, var: VarId, value: &Expr) {
        let mut out = Vec::new();
        self.part(value, &mut out);
        if out.is_empty() {
            self.encoded.insert(var);
        }
    }

    fn part(&self, expr: &Expr, out: &mut Vec<Pos>) {
        match &expr.kind {
            ExprKind::Text { parts } | ExprKind::Block { parts, .. } => {
                parts.iter().for_each(|part| self.part(part, out));
            }
            ExprKind::Conditional {
                value, fallback, ..
            } => self.one_of([&**value, &**fallback], out),
            ExprKind::Match { arms, .. } => {
                self.one_of(arms.iter().map(|arm| &arm.value), out);
            }
            ExprKind::Narrow { value, .. } | ExprKind::Widen { value } => self.part(value, out),
            ExprKind::Binary {
                op: BinaryOp::Concat,
                left,
                right,
            } => {
                self.part(left, out);
                self.part(right, out);
            }
            ExprKind::Binary {
                op: BinaryOp::Default | BinaryOp::Coalesce,
                left,
                right,
            } => self.one_of([&**left, &**right], out),
            ExprKind::Call { function, args, .. } => match (function.as_str(), args.as_slice()) {
                ("json" | "yaml", _) => {}
                // It takes only white space from the ends.
                ("trim", [text]) => self.part(text, out),
                ("join", [list, separator]) => {
                    self.items(list, out);
                    self.part(separator, out);
                }
                _ => self.plain(expr, out),
            },
            ExprKind::Var { var } if self.encoded.contains(var) => {}
            // The text of another template is text of its author.
            ExprKind::String { .. } | ExprKind::Render { .. } => {}
            _ => self.plain(expr, out),
        }
    }

    /// The insertion of one of several values counts once.
    fn one_of<'e>(&self, values: impl IntoIterator<Item = &'e Expr>, out: &mut Vec<Pos>) {
        let mut found = Vec::new();
        for value in values {
            self.part(value, &mut found);
        }
        out.extend(found.into_iter().next());
    }

    /// The elements of a list that is written in the template.
    fn items(&self, list: &Expr, out: &mut Vec<Pos>) {
        match &list.kind {
            ExprKind::List { items } => items.iter().for_each(|item| self.part(item, out)),
            ExprKind::Collect { item, .. } => self.part(item, out),
            _ => out.push(list.at.clone()),
        }
    }

    fn plain(&self, expr: &Expr, out: &mut Vec<Pos>) {
        let text = match &expr.ty {
            Type::Nullable(ty) => **ty == Type::String,
            ty => *ty == Type::String,
        };
        if text {
            out.push(expr.at.clone());
        }
    }
}

impl Checker<'_> {
    /// The text of a template or of a section.
    pub(crate) fn template_text(&mut self, text: &ast::Expr, place: Place) -> Option<Expr> {
        let value = self.value(text, place, Some(&Type::String));
        if let Some(value) = &value {
            self.inserted.text(value);
        }
        value
    }
}
