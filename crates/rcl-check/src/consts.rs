//! Constant expressions (language.md, section 8.10): the checker evaluates
//! every constant expression that is not part of a larger one and reports
//! the error of the evaluation. The plan keeps the expression; folding it
//! into a literal is a later part of the checker.

use rcl_diag::{Code, Diagnostic};
use rcl_plan::{BinaryOp, Expr, ExprKind};

use crate::Checker;

/// The value of a constant expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value {
    Int(i64),
    Str(String),
    Bool(bool),
    List(Vec<Value>),
}

impl Value {
    /// The text form of a value that is inserted (values.md, section 9).
    fn text(&self) -> String {
        match self {
            Value::Int(n) => n.to_string(),
            Value::Str(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::List(_) => String::new(),
        }
    }
}

/// Whether an expression reads no variable.
pub(crate) fn is_constant(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::String { .. } | ExprKind::Int { .. } | ExprKind::Bool { .. } => true,
        ExprKind::Var { .. } | ExprKind::Field { .. } => false,
        ExprKind::Not { operand } => is_constant(operand),
        ExprKind::Binary { left, right, .. } => is_constant(left) && is_constant(right),
        ExprKind::List { items } | ExprKind::Text { parts: items } => items.iter().all(is_constant),
        ExprKind::Map { entries } => entries
            .iter()
            .all(|e| is_constant(&e.key) && is_constant(&e.value)),
        ExprKind::Command { words } => words.iter().all(|w| is_constant(&w.value)),
    }
}

/// Evaluates a constant expression. A map has no value here: no limit of
/// this part applies to one. Its keys and values are evaluated for their
/// errors.
pub(crate) fn eval(expr: &Expr) -> Result<Option<Value>, Diagnostic> {
    Ok(Some(match &expr.kind {
        ExprKind::String { value } => Value::Str(value.clone()),
        ExprKind::Int { value } => Value::Int(*value),
        ExprKind::Bool { value } => Value::Bool(*value),
        ExprKind::Var { .. } | ExprKind::Field { .. } => return Ok(None),
        ExprKind::Map { entries } => {
            for entry in entries {
                eval(&entry.key)?;
                eval(&entry.value)?;
            }
            return Ok(None);
        }
        ExprKind::Not { operand } => match eval(operand)? {
            Some(Value::Bool(b)) => Value::Bool(!b),
            _ => return Ok(None),
        },
        ExprKind::Binary { op, left, right } => {
            let Some(l) = eval(left)? else {
                return Ok(None);
            };
            // `and` and `or` evaluate the right operand only if needed.
            match (op, &l) {
                (BinaryOp::And, Value::Bool(false)) => return Ok(Some(Value::Bool(false))),
                (BinaryOp::Or, Value::Bool(true)) => return Ok(Some(Value::Bool(true))),
                _ => {}
            }
            let Some(r) = eval(right)? else {
                return Ok(None);
            };
            match (op, l, r) {
                (BinaryOp::And | BinaryOp::Or, _, r) => r,
                (BinaryOp::Eq, l, r) => Value::Bool(l == r),
                (BinaryOp::Ne, l, r) => Value::Bool(l != r),
                (BinaryOp::Add, Value::Int(a), Value::Int(b)) => match a.checked_add(b) {
                    Some(sum) => Value::Int(sum),
                    None => {
                        let position = rcl_diag::Position {
                            file: expr.at.file.clone(),
                            line: expr.at.line,
                            column: expr.at.column,
                            offset: 0,
                        };
                        return Err(Diagnostic::new(
                            Code::IntegerOverflow,
                            position,
                            "the sum is outside the range of int",
                        ));
                    }
                },
                (BinaryOp::Concat, Value::Str(a), Value::Str(b)) => Value::Str(a + &b),
                _ => return Ok(None),
            }
        }
        ExprKind::List { items } => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(v) = eval(item)? else {
                    return Ok(None);
                };
                out.push(v);
            }
            Value::List(out)
        }
        ExprKind::Text { parts } => {
            let mut text = String::new();
            for part in parts {
                let Some(v) = eval(part)? else {
                    return Ok(None);
                };
                text.push_str(&v.text());
            }
            Value::Str(text)
        }
        ExprKind::Command { words } => {
            let mut out = Vec::new();
            for word in words {
                match eval(&word.value)? {
                    Some(Value::List(items)) if word.spread => out.extend(items),
                    Some(v) => out.push(v),
                    None => return Ok(None),
                }
            }
            Value::List(out)
        }
    }))
}

impl Checker<'_> {
    /// Evaluates every constant expression of `expr` that is not part of a
    /// larger one, and reports the first error of each. It gives the value
    /// of `expr` if it is constant.
    pub(crate) fn constant(&mut self, expr: &Expr) -> Option<Value> {
        if is_constant(expr) {
            return match eval(expr) {
                Ok(value) => value,
                Err(mut diag) => {
                    // The offset orders diagnostics; find it from the line
                    // and the column.
                    diag.position = self.position(&expr_at(&diag));
                    self.diags.push(diag);
                    None
                }
            };
        }
        match &expr.kind {
            ExprKind::Not { operand } => {
                self.constant(operand);
            }
            ExprKind::Binary { left, right, .. } => {
                self.constant(left);
                self.constant(right);
            }
            ExprKind::Field { base, .. } => {
                self.constant(base);
            }
            ExprKind::List { items } | ExprKind::Text { parts: items } => {
                for item in items {
                    self.constant(item);
                }
            }
            ExprKind::Map { entries } => {
                for entry in entries {
                    self.constant(&entry.key);
                    self.constant(&entry.value);
                }
            }
            ExprKind::Command { words } => {
                for word in words {
                    self.constant(&word.value);
                }
            }
            ExprKind::String { .. }
            | ExprKind::Int { .. }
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
