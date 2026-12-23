//! What a check can compute (values.md, section 18). A check runs nothing,
//! so tools use it on sources of others. A source of some hundred bytes can
//! name a value of many gigabytes, and the evaluation stops before it takes
//! the memory for one.

use std::cell::Cell;

use rcl_value::{EvalError, Pos, Value, diag::Code, func};

/// The size of all values that one check computes. The specification
/// promises 16 MiB. The estimates below can be larger than the values.
const LIMIT: u64 = 64 << 20;

/// The size of an element of a list, a map or a record without its content.
const ELEMENT: u64 = 32;

/// The largest value that a check writes into the plan as literals. A program
/// is smaller with the calculation of a larger one.
pub(crate) const LITERAL: u64 = 64 << 10;

/// What is left for the values that a check still computes.
#[derive(Clone, Debug)]
pub struct Budget(Cell<u64>);

impl Default for Budget {
    fn default() -> Self {
        Self(Cell::new(LIMIT))
    }
}

impl Budget {
    /// Takes `bytes` from what is left. If they do not fit, it takes nothing
    /// and gives false.
    pub fn spend(&self, bytes: u64) -> bool {
        let left = self.0.get().checked_sub(bytes);
        self.0.set(left.unwrap_or(self.0.get()));
        left.is_some()
    }

    /// [`Budget::spend`] with the error of an evaluation.
    pub(crate) fn take(&self, bytes: u64) -> Result<(), EvalError> {
        self.spend(bytes).then_some(()).ok_or_else(exceeded)
    }

    /// Whether a value of `bytes` can still fit, before it takes memory.
    pub(crate) fn expect(&self, bytes: u64) -> Result<(), EvalError> {
        (bytes <= self.0.get()).then_some(()).ok_or_else(exceeded)
    }
}

fn exceeded() -> EvalError {
    let message = "the constants of the scenario make values that are too large for a check";
    EvalError::new(Code::LIMIT_EXCEEDED, Pos::NONE, message)
}

fn len(text: &str) -> u64 {
    text.len() as u64
}

/// The size of a value with its elements.
pub(crate) fn size(value: &Value) -> u64 {
    let mut total = 0;
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        if let Some(text) = value.as_str() {
            total += len(text);
        } else if let Some(bytes) = value.as_bytes() {
            total += bytes.len() as u64;
        } else if let Some(items) = value.as_list() {
            total += ELEMENT * items.len() as u64;
            pending.extend(items);
        } else if let Some(map) = value.as_map() {
            for (key, item) in map.iter() {
                total += ELEMENT + len(key);
                pending.push(item);
            }
        } else if let Some(record) = value.as_record() {
            total += ELEMENT * record.fields().len() as u64;
            pending.extend(record.fields());
        }
    }
    total
}

/// An upper bound for the text of a value of the type that an insertion
/// takes. A number, a duration and a time have less than 64 bytes.
pub(crate) fn text_size(value: &Value) -> u64 {
    value.as_str().map_or(64, len)
}

/// Checks before a call that its result can fit. Only the functions whose
/// result can be many times as large as their arguments need it.
pub(crate) fn before(budget: &Budget, function: &str, args: &[Value]) -> Result<(), EvalError> {
    let text = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or_default();
    let found = |part: &str| {
        let found = text(0).matches(part).count() as u64;
        if part.is_empty() { 0 } else { found }
    };
    let expected = match function {
        "replace" => {
            let (old, new) = (text(1), text(2));
            len(text(0)) + found(old).saturating_mul(len(new).saturating_sub(len(old)))
        }
        "split" => ELEMENT * (found(text(1)) + 1),
        "lines" => ELEMENT * (found("\n") + 1),
        "join" => {
            let items = args.first().and_then(Value::as_list).unwrap_or_default();
            let texts: u64 = items.iter().map(text_size).sum();
            texts.saturating_add(len(text(1)).saturating_mul(items.len() as u64))
        }
        "regex.replace" => {
            // Each `$` can copy a part of the match.
            let copies = text(2).matches('$').count() as u64;
            matched(budget, args, copies + 1, len(text(2)))?
        }
        "regex.split" => matched(budget, args, 1, ELEMENT)?,
        "regex.findAll" => {
            // A match is a list with its text and that of each group. An
            // invalid pattern has its error in the call.
            let groups = func::regex::Pattern::new(text(1)).map_or(0, |p| p.groups()) as u64;
            matched(budget, args, groups + 1, ELEMENT * (groups + 2))?
        }
        // An alias copies the text of its anchor (rnclang/runtime#273).
        "yaml.decode" if text(0).contains('&') => {
            len(text(0)).saturating_mul(text(0).matches('*').count() as u64)
        }
        "json" => {
            let indent = args.get(1).and_then(Value::as_int).unwrap_or(0);
            json_size(&args[0], u64::try_from(indent).unwrap_or(0).min(16))
        }
        _ => 0,
    };
    budget.expect(expected)
}

/// An upper bound for the result of a function that searches the text of its
/// first argument with the pattern of the second: `copies` of the text, and
/// `each` for every match.
fn matched(budget: &Budget, args: &[Value], copies: u64, each: u64) -> Result<u64, EvalError> {
    let text = size(&args[0]);
    let bound = |matches: u64| {
        text.saturating_mul(copies)
            .saturating_add(each.saturating_mul(matches + 1))
    };
    if budget.expect(bound(text + 1)).is_ok() {
        return Ok(bound(text + 1));
    }
    // A character in the place of each match counts them without a list.
    let length = |new: &str| {
        func::regex::replace(Pos::NONE, &args[0], &args[1], &Value::str(new)).map(|v| size(&v))
    };
    Ok(bound(length("x")? - length("")?))
}

/// An upper bound for the JSON text of a value.
fn json_size(value: &Value, indent: u64) -> u64 {
    let mut total = 0u64;
    let mut pending = vec![(value, 1)];
    let text = |text: &str| 2 + 6 * len(text);
    while let Some((value, depth)) = pending.pop() {
        // A comma, a colon, two spaces, the line feed and the indentation.
        total = total.saturating_add(8 + indent * depth);
        if let Some(items) = value.as_list() {
            pending.extend(items.iter().map(|item| (item, depth + 1)));
        } else if let Some(map) = value.as_map() {
            for (key, item) in map.iter() {
                total = total.saturating_add(text(key));
                pending.push((item, depth + 1));
            }
        } else if let Some(record) = value.as_record() {
            for (key, item) in record.present() {
                total = total.saturating_add(text(key));
                pending.push((item, depth + 1));
            }
        } else if let Some(bytes) = value.as_bytes() {
            total = total.saturating_add(2 * bytes.len() as u64);
        } else {
            total = total.saturating_add(value.as_str().map_or(64, text));
        }
    }
    total
}
