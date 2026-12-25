//! `{% set %}` in a template. A template of Runcil has no variables, so the
//! value takes the place of the name wherever the template reads it. A name
//! reaches as far as in Jinja2: one that an `if` sets is known after it, and
//! one that a `for` sets is known only in the same pass.

use std::collections::HashMap;

use crate::jinja::{self, Args, Expr};
use crate::play::Reason;

/// The methods of Python that change their list or mapping. A value with one
/// cannot be put where it is read.
const CHANGES: [&str; 11] = [
    "add",
    "append",
    "clear",
    "extend",
    "insert",
    "pop",
    "popitem",
    "remove",
    "reverse",
    "setdefault",
    "update",
];

/// The operations of a value. A name that holds itself several times, again and
/// again, doubles it each time.
const LARGEST: usize = 400;

#[derive(Debug, Clone)]
enum Held {
    Value(Expr),
    /// The value reads this name, and a loop has given it another meaning.
    Hidden(String),
}

/// What the names of `set` stand for at a place of the template.
#[derive(Debug, Clone, Default)]
pub struct Names(HashMap<String, Held>);

impl Names {
    /// Reads `name = value`, which stands behind the word `set` at `line`.
    pub fn set(&mut self, tag: &str, line: usize) -> Result<(), Reason> {
        let of = |what: &str| format!("the set at line {line} of the template {what}");
        let (name, value) = tag
            .split_once('=')
            .ok_or_else(|| of("with a block is not converted"))?;
        let name = name.trim();
        if !crate::value::is_name(name) {
            return Err(of(if name.contains(',') {
                "with several names is not converted"
            } else if name.contains('.') {
                "for a field of a namespace is not converted"
            } else {
                "is not converted"
            }));
        }
        let value = jinja::parse(value).map_err(|e| of(&format!("is not converted: {e}")))?;
        if let Some(method) = change(&value) {
            return Err(of(&format!(
                "calls {method}, which changes a value, and that is not converted"
            )));
        }
        let value = self.fill(&value)?;
        if size(&value) > LARGEST {
            return Err(of("gives a value that is too long for one expression"));
        }
        self.0.insert(name.to_owned(), Held::Value(value));
        Ok(())
    }

    /// The expression with the values in place of their names.
    pub fn fill(&self, e: &Expr) -> Result<Expr, Reason> {
        if self.0.is_empty() {
            return Ok(e.clone());
        }
        let one = |e: &Expr| self.fill(e).map(Box::new);
        let all = |l: &[Expr]| l.iter().map(|e| self.fill(e)).collect::<Result<_, _>>();
        let args = |a: &Args| {
            let named = a.named.iter();
            Ok::<_, Reason>(Args {
                list: all(&a.list)?,
                named: named
                    .map(|(n, e)| Ok((n.clone(), self.fill(e)?)))
                    .collect::<Result<_, Reason>>()?,
            })
        };
        Ok(match e {
            Expr::Name(n) => match self.0.get(n) {
                None => e.clone(),
                Some(Held::Value(value)) => value.clone(),
                Some(Held::Hidden(other)) => {
                    return Err(format!(
                        "the value of {n} reads {other}, which is the name of a loop there, so it is not converted"
                    ));
                }
            },
            Expr::Str(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::None => e.clone(),
            Expr::List(l) => Expr::List(all(l)?),
            Expr::Dict(d) => Expr::Dict(
                d.iter()
                    .map(|(k, v)| Ok((self.fill(k)?, self.fill(v)?)))
                    .collect::<Result<_, Reason>>()?,
            ),
            Expr::Attr(a, n) => Expr::Attr(one(a)?, n.clone()),
            Expr::Index(a, i) => Expr::Index(one(a)?, one(i)?),
            Expr::Neg(a) => Expr::Neg(one(a)?),
            Expr::Not(a) => Expr::Not(one(a)?),
            Expr::And(a, b) => Expr::And(one(a)?, one(b)?),
            Expr::Or(a, b) => Expr::Or(one(a)?, one(b)?),
            Expr::Op(op, a, b) => Expr::Op(*op, one(a)?, one(b)?),
            Expr::If(a, b, c) => {
                Expr::If(one(a)?, one(b)?, c.as_ref().map(|c| one(c)).transpose()?)
            }
            Expr::Filter(a, n, more) => Expr::Filter(one(a)?, n.clone(), args(more)?),
            Expr::Test(a, n, more) => Expr::Test(one(a)?, n.clone(), args(more)?),
            // The name of a function is no variable.
            Expr::Call(f, more) => match f.as_ref() {
                Expr::Name(_) => Expr::Call(f.clone(), args(more)?),
                f => Expr::Call(one(f)?, args(more)?),
            },
        })
    }

    /// The names in the body of a loop with the variables `own`.
    pub fn in_loop(&self, own: &[&str]) -> Names {
        let hides = |n: &str| own.contains(&n) || n == "loop";
        let mut out = self.clone();
        out.0.retain(|name, _| !hides(name));
        for held in out.0.values_mut() {
            if let Held::Value(value) = held
                && let Some(name) = reads(value, &hides)
            {
                *held = Held::Hidden(name);
            }
        }
        out
    }

    /// The names after an `if`. `self` are those before it. Each branch has its
    /// condition, or none for `else`, and the names at its end.
    pub fn after(self, branches: Vec<(Option<Expr>, Names)>) -> Names {
        let mut changed: Vec<String> = branches
            .iter()
            .flat_map(|(_, names)| names.0.keys().cloned())
            .collect();
        changed.sort();
        changed.dedup();
        let mut out = self.clone();
        for name in changed {
            // Where no branch sets the name, it is what it was.
            let before = |names: &Names| match names.0.get(&name) {
                Some(held) => held.clone(),
                None => Held::Value(Expr::Name(name.clone())),
            };
            let same = |held: &Held| match (held, before(&self)) {
                (Held::Value(a), Held::Value(b)) => *a == b,
                (Held::Hidden(a), Held::Hidden(b)) => *a == b,
                _ => false,
            };
            if branches.iter().all(|(_, names)| same(&before(names))) {
                continue;
            }
            let mut value = before(&self);
            for (test, names) in branches.iter().rev() {
                value =
                    match (test, before(names), value) {
                        (None, own, _) => own,
                        (Some(_), Held::Hidden(n), _) | (Some(_), _, Held::Hidden(n)) => {
                            Held::Hidden(n)
                        }
                        (Some(test), Held::Value(own), Held::Value(other)) => Held::Value(
                            Expr::If(Box::new(own), Box::new(test.clone()), Some(Box::new(other))),
                        ),
                    };
            }
            out.0.insert(name, value);
        }
        out
    }
}

/// The expressions below an expression.
fn parts(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::Name(_)
        | Expr::Str(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::Bool(_)
        | Expr::None => Vec::new(),
        Expr::List(l) => l.iter().collect(),
        Expr::Dict(d) => d.iter().flat_map(|(k, v)| [k, v]).collect(),
        Expr::Attr(a, _) | Expr::Neg(a) | Expr::Not(a) => vec![a],
        Expr::Index(a, b) | Expr::And(a, b) | Expr::Or(a, b) | Expr::Op(_, a, b) => vec![a, b],
        Expr::If(a, b, c) => [a.as_ref(), b.as_ref()]
            .into_iter()
            .chain(c.as_deref())
            .collect(),
        Expr::Filter(a, _, more) | Expr::Test(a, _, more) | Expr::Call(a, more) => [a.as_ref()]
            .into_iter()
            .chain(&more.list)
            .chain(more.named.iter().map(|(_, e)| e))
            .collect(),
    }
}

fn size(e: &Expr) -> usize {
    1 + parts(e).into_iter().map(size).sum::<usize>()
}

/// The first name in the expression for which `test` holds.
fn reads(e: &Expr, test: &dyn Fn(&str) -> bool) -> Option<String> {
    match e {
        Expr::Name(n) if test(n) => Some(n.clone()),
        _ => parts(e).into_iter().find_map(|e| reads(e, test)),
    }
}

/// The method in the expression that changes a value.
fn change(e: &Expr) -> Option<&str> {
    if let Expr::Call(f, _) = e
        && let Expr::Attr(_, method) = f.as_ref()
        && CHANGES.contains(&method.as_str())
    {
        return Some(method);
    }
    parts(e).into_iter().find_map(change)
}
