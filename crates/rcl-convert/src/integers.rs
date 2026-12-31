//! Conversions that consume a range of literal integers. The range itself is
//! not a storable task value. Keep a membership test independent of its size.

use crate::jinja::Expr;
use crate::play::{Play, Reason};
use crate::typed::{Ty, Typed, level};

pub(crate) struct Integers {
    start: i64,
    stop: i64,
    step: i64,
}

impl Play<'_> {
    /// Recognize the built-in only where a variable does not hide it.
    pub(crate) fn integers(&self, e: &Expr) -> Result<Option<Integers>, Reason> {
        let Expr::Call(f, args) = e else {
            return Ok(None);
        };
        if !matches!(f.as_ref(), Expr::Name(name) if name == "range") {
            return Ok(None);
        }
        if self.lookup("range").is_some() || self.project.in_inventory("range") {
            return Err("a variable hides the function range".into());
        }
        if !args.named.is_empty() {
            return Err("range with named arguments is not converted".into());
        }
        let (start, stop, step) = match args.list.as_slice() {
            [Expr::Int(end)] => (0, *end, 1),
            [Expr::Int(begin), Expr::Int(end)] => (*begin, *end, 1),
            [Expr::Int(begin), Expr::Int(end), Expr::Int(by)] => (*begin, *end, *by),
            _ => return Err("range needs one to three literal integers".into()),
        };
        if step == 0 {
            return Err("range needs a nonzero step".into());
        }
        Ok(Some(Integers { start, stop, step }))
    }
}

impl Integers {
    /// Bound the generated source even for a very short input such as
    /// range(999999999). Overflow past an i64 endpoint also ends iteration.
    pub(crate) fn list(&self) -> Result<Typed, Reason> {
        let mut items = Vec::new();
        let numbers = std::iter::successors(Some(self.start), |n| n.checked_add(self.step));
        for n in numbers.take_while(|n| {
            if self.step > 0 {
                *n < self.stop
            } else {
                *n > self.stop
            }
        }) {
            if items.len() == 1024 {
                return Err("range would generate more than 1024 integers".into());
            }
            items.push(n.to_string());
        }
        let code = if items.is_empty() {
            // An empty list needs its element type even inside len or each.
            "([] if true else [0])".into()
        } else {
            format!("[{}]", items.join(", "))
        };
        Ok(Typed::new(code, Ty::List(Box::new(Ty::Int)), level::ATOM))
    }

    /// The stop bound is exclusive in either direction.
    pub(crate) fn contains(&self, item: Typed) -> Result<Typed, Reason> {
        if item.ty != Ty::Int {
            return Err("membership in a range needs an integer".into());
        }
        let (a, b) = (self.start, self.stop);
        let x = item.at(level::SUM);
        let (yes, no) = match self.step {
            1 => (
                format!("{x} >= {a} and {x} < {b}"),
                format!("{x} < {a} or {x} >= {b}"),
            ),
            -1 => (
                format!("{x} <= {a} and {x} > {b}"),
                format!("{x} > {a} or {x} <= {b}"),
            ),
            _ => return Err("membership in a range needs a step of 1 or -1".into()),
        };
        Ok(Typed::test(yes, level::AND, no, level::OR))
    }
}
