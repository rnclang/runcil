//! Check maximal constant expressions and attach diagnostics to their source.

use rcl_diag::Diagnostic;
use rcl_fold::{Value, eval, is_constant};
use rcl_plan::{Expr, ExprKind};

use crate::Checker;

impl Checker<'_> {
    /// Evaluates every constant expression of `expr` that is not part of a
    /// larger one, and reports the first error of each. It gives the value
    /// of `expr` if it is constant.
    pub(crate) fn constant(&mut self, expr: &mut Expr) -> Option<Value> {
        if is_constant(expr) {
            return match eval(expr) {
                Ok(value) => {
                    if self.folding == crate::Folding::On
                        && let Some(data) = &value
                        && let Some(literal) = rcl_fold::literal_expr(data, &expr.ty, &expr.at)
                    {
                        *expr = literal;
                    }
                    value
                }
                Err(mut diag) => {
                    // The offset orders diagnostics; find it from the line
                    // and the column.
                    diag.position = self.position(&expr_at(&diag));
                    self.diags.push(diag);
                    None
                }
            };
        }
        match &mut expr.kind {
            ExprKind::Narrow { value: operand, .. }
            | ExprKind::Widen { value: operand }
            | ExprKind::Parse { text: operand }
            | ExprKind::Neg { operand }
            | ExprKind::Test { operand, .. }
            | ExprKind::Not { operand } => {
                self.constant(operand);
            }
            ExprKind::Binary { left, right, .. } => {
                self.constant(left);
                self.constant(right);
            }
            ExprKind::Conditional {
                condition,
                value,
                fallback,
            } => {
                self.constant(condition);
                self.constant(value);
                self.constant(fallback);
            }
            ExprKind::Match { subject, arms, .. } => {
                self.constant(subject);
                for arm in arms {
                    self.constant(&mut arm.value);
                }
            }
            ExprKind::Render { args, .. } => {
                for arg in args {
                    self.constant(&mut arg.value);
                }
            }
            ExprKind::Field { base, .. } => {
                self.constant(base);
            }
            ExprKind::Record { fields: items, .. }
            | ExprKind::Call { args: items, .. }
            | ExprKind::List { items }
            | ExprKind::Text { parts: items }
            | ExprKind::Block { parts: items, .. } => {
                for item in items {
                    self.constant(item);
                }
            }
            ExprKind::Map { entries } => {
                for entry in entries {
                    self.constant(&mut entry.key);
                    self.constant(&mut entry.value);
                }
            }
            ExprKind::Collect {
                source,
                when,
                key,
                item,
                ..
            } => {
                self.constant(source);
                if let Some(when) = when {
                    self.constant(when);
                }
                if let Some(key) = key {
                    self.constant(key);
                }
                self.constant(item);
            }
            ExprKind::Command { words } => {
                for word in words {
                    self.constant(&mut word.value);
                }
            }
            ExprKind::Resource { .. }
            | ExprKind::String { .. }
            | ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Duration { .. }
            | ExprKind::Missing
            | ExprKind::Datetime { .. }
            | ExprKind::Bytes { .. }
            | ExprKind::Null
            | ExprKind::Bool { .. }
            | ExprKind::Var { .. } => {}
        }
        None
    }

    /// The position of the source at a line and a column of the plan.
    fn position(&self, at: &rcl_plan::Pos) -> rcl_diag::Position {
        let text = self.source.text();
        let mut offset = 0usize;
        for _ in 1..at.line {
            offset += text[offset..]
                .find('\n')
                .map_or(text.len() - offset, |i| i + 1);
        }
        let column = (at.column as usize).saturating_sub(1);
        let byte = text[offset..]
            .char_indices()
            .nth(column)
            .map_or(text.len(), |(i, _)| offset + i);
        self.source
            .position(u32::try_from(byte).expect("a source has less than 4 GiB"))
    }
}

fn expr_at(diag: &Diagnostic) -> rcl_plan::Pos {
    rcl_plan::Pos::from(&diag.position)
}
