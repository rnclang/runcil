//! Evaluate checked constant expressions with the same value functions as
//! the generated program. This crate has no frame and cannot read names.

use rcl_diag::{Code, Diagnostic, Position};
use rcl_plan::{BinaryOp, Expr, ExprKind, MatchPattern, PresenceTest, Type};
use rcl_value::{EvalError, Pos, func, ops, value};

mod budget;
mod materialize;
mod record;

pub use budget::Budget;
use budget::{before, size, text_size};
pub use materialize::{literal_expr, replace};
pub use rcl_value::Value;
pub use rcl_value::value::{parse_duration, parse_float};
pub use record::Records;
use record::View;

/// Check a constant string format with the same parsers used by native calls.
///
/// # Errors
///
/// Invalid patterns use the check-time code. An implementation limit
/// and an invalid version retain the evaluation code.
pub fn check_format(format: &str, value: &Value) -> Result<(), (Code, String)> {
    use func::regex::{Pattern, PatternError};
    let Some(text) = value.as_str() else {
        return Err((Code::InvalidArgument, "expected a string".to_owned()));
    };
    match format {
        "json-pointer" if func::document::valid_pointer(text) => Ok(()),
        "json-pointer" => Err((Code::InvalidArgument, "invalid JSON Pointer".to_owned())),
        "regex" => Pattern::new(text).map(|_| ()).map_err(|error| match error {
            PatternError::Invalid(reason) => (Code::InvalidPattern, reason),
            PatternError::TooLarge(reason) => (Code::LimitExceeded, reason),
        }),
        // Comparing a version to itself validates all of its components.
        "version" => func::version::eq(Pos::NONE, value, value)
            .map(|_| ())
            .map_err(|e| (Code::InvalidArgument, e.message)),
        _ => Err((
            Code::NotSupported,
            format!("unknown argument format {format}"),
        )),
    }
}

/// Preserve the type and value of a folded default through plan serialization.
pub fn literal(value: &Value) -> Option<rcl_plan::Constant> {
    use rcl_plan::Constant;
    Some(if value.is_null() {
        Constant::Null
    } else if let Some(b) = value.as_bool() {
        Constant::Bool(b)
    } else if let Some(i) = value.as_int() {
        Constant::Int(i)
    } else if let Some(s) = value.as_str() {
        Constant::String(s.to_owned())
    } else if let Some(f) = value.as_float() {
        Constant::Float(f.to_bits())
    } else if let Some((secs, nanos)) = value.as_datetime() {
        Constant::Datetime(value::format_datetime(secs, nanos))
    } else if let Some(n) = value.as_duration() {
        Constant::Duration(n)
    } else if let Some(bytes) = value.as_bytes() {
        Constant::Bytes(bytes.to_vec())
    } else if let Some(items) = value.as_list() {
        Constant::List(items.iter().map(literal).collect::<Option<_>>()?)
    } else if let Some(record) = value.as_record() {
        Constant::Record(
            record
                .present()
                .map(|(name, v)| Some((name.to_owned(), literal(v)?)))
                .collect::<Option<_>>()?,
        )
    } else {
        let items = value.as_map()?;
        Constant::Map(
            items
                .iter()
                .map(|(k, v)| Some((k.to_owned(), literal(v)?)))
                .collect::<Option<_>>()?,
        )
    })
}

/// Whether an expression reads no variable.
pub fn is_constant(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Null
        | ExprKind::Missing
        | ExprKind::Bytes { .. }
        | ExprKind::Datetime { .. }
        | ExprKind::String { .. }
        | ExprKind::Int { .. }
        | ExprKind::Float { .. }
        | ExprKind::Duration { .. }
        | ExprKind::Bool { .. } => true,
        ExprKind::Narrow { value, .. }
        | ExprKind::Widen { value }
        | ExprKind::Field { base: value, .. } => is_constant(value),
        ExprKind::Resource { .. }
        | ExprKind::Var { .. }
        | ExprKind::Render { .. }
        | ExprKind::Collect { .. } => false,
        ExprKind::Conditional {
            condition,
            value,
            fallback,
        } => is_constant(condition) && is_constant(value) && is_constant(fallback),
        ExprKind::Match { subject, arms, .. } => {
            is_constant(subject) && arms.iter().all(|a| is_constant(&a.value))
        }
        ExprKind::Call { function, args, .. } => {
            // A target with a record type needs the defaults of its fields.
            // Only fold targets that the standalone evaluator can represent.
            rcl_plan::call_type(function, &expr.ty)
                .is_none_or(|ty| value::Type::parse(&ty.to_string()).is_some())
                && args.iter().all(is_constant)
        }
        ExprKind::Parse { text: operand }
        | ExprKind::Line { text: operand }
        | ExprKind::Test { operand, .. }
        | ExprKind::Not { operand }
        | ExprKind::Neg { operand } => is_constant(operand),
        ExprKind::Binary { left, right, .. } => is_constant(left) && is_constant(right),
        ExprKind::Record { fields: items, .. }
        | ExprKind::List { items }
        | ExprKind::Text { parts: items }
        | ExprKind::Block { parts: items, .. } => items.iter().all(is_constant),
        ExprKind::Map { entries } => entries
            .iter()
            .all(|e| is_constant(&e.key) && is_constant(&e.value)),
        ExprKind::Command { words } => words.iter().all(|w| is_constant(&w.value)),
    }
}

/// Evaluate a constant. An expression with a variable needs generated code.
/// `records` has the layout of every record type in the expression, and
/// `budget` what the check can still compute.
///
/// # Errors
///
/// Report the first failing operation at its original source position.
pub fn eval(expr: &Expr, records: &Records, budget: &Budget) -> Result<Option<Value>, Diagnostic> {
    if is_constant(expr) {
        evaluate(expr, records, budget).map(Some)
    } else {
        Ok(None)
    }
}

fn diagnostic(expr: &Expr, error: EvalError) -> Diagnostic {
    Diagnostic::new(
        Code::from_number(error.code.0).expect("a value error belongs to the pinned specification"),
        Position {
            file: expr.at.file.clone(),
            line: expr.at.line,
            column: expr.at.column,
            offset: 0,
        },
        error.message,
    )
}

// Every descendant is constant. Do not visit the unused branch of a
// short-circuiting operator, even for the purpose of checking its errors.
fn evaluate(expr: &Expr, records: &Records, budget: &Budget) -> Result<Value, Diagnostic> {
    let report = |e| diagnostic(expr, e);
    let evaluate = |expr: &Expr| evaluate(expr, records, budget);
    Ok(match &expr.kind {
        ExprKind::Null => Value::NULL,
        ExprKind::Missing => Value::MISSING,
        ExprKind::Bytes { value } => Value::bytes(value.clone()),
        ExprKind::Datetime { seconds, nanos } => {
            Value::datetime(*seconds, *nanos).expect("a validated datetime literal")
        }
        ExprKind::Narrow { value, .. } | ExprKind::Widen { value } => {
            let item = evaluate(value)?;
            // The same rule as in the generated program: a record gets the
            // layout of its new type, and is a map under `any`.
            let same = match expr.kind {
                ExprKind::Widen { .. } => value.ty.widens_to(&expr.ty),
                _ => value.ty == expr.ty || !expr.ty.contains_record(),
            };
            if same {
                item
            } else {
                ops::narrow(&item, View::new(&expr.ty, records)).unwrap_or(Value::MISSING)
            }
        }
        ExprKind::Record {
            fields,
            field_indices,
            ..
        } => {
            let layout = record::layout(&expr.ty, records).expect("a checked record type");
            let mut values = vec![Value::MISSING; layout.len()];
            for (i, field) in fields.iter().enumerate() {
                let index = field_indices.get(i).map_or(i, |&j| j as usize);
                values[index] = evaluate(field)?;
            }
            Value::record(layout, values)
        }
        ExprKind::Field { base, index, .. } => ops::field(&evaluate(base)?, *index as usize),
        ExprKind::String { value } => Value::str(value),
        ExprKind::Int { value } => Value::int(*value),
        ExprKind::Float { bits } => Value::float(f64::from_bits(*bits)).ok_or_else(|| {
            Diagnostic::new(
                Code::ConstantOutOfRange,
                Position {
                    file: expr.at.file.clone(),
                    line: expr.at.line,
                    column: expr.at.column,
                    offset: 0,
                },
                "the literal is outside the range of float",
            )
        })?,
        ExprKind::Duration { nanos } => Value::duration(*nanos),
        ExprKind::Bool { value } => Value::bool(*value),
        ExprKind::Resource { .. }
        | ExprKind::Var { .. }
        | ExprKind::Render { .. }
        | ExprKind::Collect { .. } => {
            unreachable!("a name or render is not constant")
        }
        ExprKind::Conditional {
            condition,
            value,
            fallback,
        } => {
            let yes = evaluate(condition)?.as_bool().expect("a checked condition");
            evaluate(if yes { value } else { fallback })?
        }
        ExprKind::Match {
            subject,
            label,
            arms,
        } => {
            let value = evaluate(subject)?;
            let matches = |pattern: &MatchPattern| match pattern {
                MatchPattern::String(s) => value.as_str() == Some(s.as_str()),
                MatchPattern::Int(n) => value.as_int() == Some(*n),
                MatchPattern::Bool(b) => value.as_bool() == Some(*b),
            };
            let arm = arms
                .iter()
                .find(|arm| arm.patterns.is_empty() || arm.patterns.iter().any(matches))
                .ok_or_else(|| report(ops::no_matching_case(Pos::NONE, label, &value)))?;
            evaluate(&arm.value)?
        }
        // `expose` changes no value (language.md, section 24.4).
        ExprKind::Call { function, args, .. } if function == "expose" && args.len() == 1 => {
            evaluate(&args[0])?
        }
        ExprKind::Call {
            function,
            args,
            argument_indices,
        } => {
            let mut values = vec![Value::MISSING; args.len()];
            for (i, arg) in args.iter().enumerate() {
                let index = argument_indices.get(i).map_or(i, |&j| j as usize);
                values[index] = evaluate(arg)?;
            }
            let call = func::checked::lookup(function).expect("a checked standard function");
            before(budget, function, &values).map_err(report)?;
            let target = rcl_plan::call_type(function, &expr.ty)
                .and_then(|ty| value::Type::parse(&ty.to_string()));
            let result = call(Pos::NONE, &values, target.as_ref()).map_err(report)?;
            budget.take(size(&result)).map_err(report)?;
            result
        }
        ExprKind::Parse { text } => {
            let input = evaluate(text)?;
            let target = match expr.ty {
                Type::Int => value::Type::Int,
                Type::Bool => value::Type::Bool,
                Type::String => value::Type::String,
                Type::Duration => value::Type::Duration,
                Type::Datetime => value::Type::Datetime,
                Type::Float => value::Type::Float,
                _ => unreachable!("parse requires a scalar type"),
            };
            func::conversion::parse(
                Pos::NONE,
                input.as_str().expect("a checked string"),
                &target,
            )
            .map_err(report)?
        }
        ExprKind::Line { text } => {
            let value = evaluate(text)?;
            match value.as_str() {
                Some(_) => ops::one_line(Pos::NONE, &value).map_err(report)?,
                // An absent value goes to the operator that waits for it.
                None => value,
            }
        }
        ExprKind::Neg { operand } => {
            let value = evaluate(operand)?;
            match operand.ty {
                Type::Float => ops::float_neg(&value),
                Type::Duration => ops::duration_neg(Pos::NONE, &value).map_err(report)?,
                _ => ops::int_neg(Pos::NONE, &value).map_err(report)?,
            }
        }
        ExprKind::Test { operand, test } => {
            let item = evaluate(operand)?;
            Value::bool(match test {
                PresenceTest::Missing => item.is_missing(),
                PresenceTest::Present => !item.is_missing(),
                PresenceTest::Null => item.is_null(),
                PresenceTest::HasValue => !item.is_missing() && !item.is_null(),
                PresenceTest::Is(ty) => ops::is_type(&item, View::new(ty, records)),
            })
        }
        ExprKind::Not { operand } => ops::not(&evaluate(operand)?),
        ExprKind::Binary { op, left, right } => {
            let a = evaluate(left)?;
            match op {
                BinaryOp::Default | BinaryOp::Coalesce => {
                    if a.is_missing() || (*op == BinaryOp::Coalesce && a.is_null()) {
                        evaluate(right)?
                    } else {
                        a
                    }
                }
                BinaryOp::And if a.as_bool() == Some(false) => a,
                BinaryOp::Or if a.as_bool() == Some(true) => a,
                BinaryOp::And | BinaryOp::Or => evaluate(right)?,
                BinaryOp::AnyField => {
                    ops::any_field(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::AnyIndex => {
                    ops::any_index(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::MapIndex => ops::map_index(&a, &evaluate(right)?),
                BinaryOp::ListIndex => {
                    ops::list_index(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::InList => ops::in_list(&a, &evaluate(right)?),
                BinaryOp::InMap => ops::in_map(&a, &evaluate(right)?),
                BinaryOp::Eq => ops::eq(&a, &evaluate(right)?),
                BinaryOp::Ne => ops::ne(&a, &evaluate(right)?),
                BinaryOp::Lt => ops::lt(&a, &evaluate(right)?),
                BinaryOp::Le => ops::le(&a, &evaluate(right)?),
                BinaryOp::Gt => ops::gt(&a, &evaluate(right)?),
                BinaryOp::Ge => ops::ge(&a, &evaluate(right)?),
                BinaryOp::Sub => ops::int_sub(Pos::NONE, &a, &evaluate(right)?).map_err(report)?,
                BinaryOp::Div => ops::int_div(Pos::NONE, &a, &evaluate(right)?).map_err(report)?,
                BinaryOp::Rem => ops::int_rem(Pos::NONE, &a, &evaluate(right)?).map_err(report)?,
                BinaryOp::Add => ops::int_add(Pos::NONE, &a, &evaluate(right)?).map_err(report)?,
                BinaryOp::Mul => ops::int_mul(Pos::NONE, &a, &evaluate(right)?).map_err(report)?,
                BinaryOp::FloatAdd => {
                    ops::float_add(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::FloatSub => {
                    ops::float_sub(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::FloatMul => {
                    ops::float_mul(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::FloatDiv => {
                    ops::float_div(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::DurationAdd => {
                    ops::duration_add(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::DurationSub => {
                    ops::duration_sub(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::DurationMul => {
                    ops::duration_mul(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::ScaleDuration => {
                    ops::duration_mul(Pos::NONE, &evaluate(right)?, &a).map_err(report)?
                }
                BinaryOp::DurationDiv => {
                    ops::duration_div(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::DurationRatio => {
                    ops::duration_ratio(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::DatetimeAdd => {
                    ops::datetime_add(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::ShiftDatetime => {
                    ops::datetime_add(Pos::NONE, &evaluate(right)?, &a).map_err(report)?
                }
                BinaryOp::DatetimeSub => {
                    ops::datetime_sub(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::DatetimeDiff => {
                    ops::datetime_diff(Pos::NONE, &a, &evaluate(right)?).map_err(report)?
                }
                BinaryOp::Concat => {
                    let b = evaluate(right)?;
                    budget.take(size(&a) + size(&b)).map_err(report)?;
                    ops::str_concat(&a, &b)
                }
            }
        }
        ExprKind::List { items } => {
            Value::list(items.iter().map(evaluate).collect::<Result<_, _>>()?)
        }
        ExprKind::Block { parts, fragments } => {
            let mut out = rcl_value::text::Block::default();
            let take = |bytes| budget.take(bytes).map_err(report);
            let mut rows = fragments.iter().peekable();
            let mut parts = parts.iter().enumerate();
            while let Some((i, part)) = parts.next() {
                let item = evaluate(part)?;
                if let Some(row) = rows.next_if(|row| row.index as usize == i) {
                    let separator = if row.separator {
                        Some(evaluate(parts.next().expect("a separator part").1)?)
                    } else {
                        None
                    };
                    take(fragment_size(&row.indent, &item, separator.as_ref()))?;
                    out.fragments(&row.indent, &item, separator.as_ref(), row.line_feed);
                } else {
                    take(text_size(&item))?;
                    out.scalar(&item);
                }
            }
            out.finish()
        }
        ExprKind::Text { parts } => {
            let mut values = Vec::with_capacity(parts.len());
            for part in parts {
                let value = evaluate(part)?;
                budget.take(text_size(&value)).map_err(report)?;
                values.push(value);
            }
            ops::str_build(&values)
        }
        ExprKind::Map { entries } => {
            let mut items = Vec::with_capacity(entries.len());
            for entry in entries {
                items.push((evaluate(&entry.key)?, evaluate(&entry.value)?));
            }
            Value::map(items).expect("the checker rejected duplicate constant keys")
        }
        ExprKind::Command { words } => {
            let mut out = Vec::new();
            for word in words {
                let item = evaluate(&word.value)?;
                if word.spread {
                    out.extend_from_slice(item.as_list().expect("a checked spread"));
                } else {
                    out.push(item);
                }
            }
            Value::list(out)
        }
    })
}

/// An upper bound for the text of the elements of `items` in a block, each
/// line after `indent`.
fn fragment_size(indent: &str, items: &Value, separator: Option<&Value>) -> u64 {
    let between = separator.map_or(1, text_size) + indent.len() as u64;
    let items = items.as_list().unwrap_or_default().iter();
    items.fold(0u64, |total, item| {
        let lines = item.as_str().map_or(0, |text| text.matches('\n').count()) + 1;
        let indents = (lines as u64).saturating_mul(indent.len() as u64);
        total
            .saturating_add(text_size(item))
            .saturating_add(indents)
            .saturating_add(between)
    })
}
