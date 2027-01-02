//! `{% set %}` in a template. A template of Runcil has no variables, so the
//! value takes the place of the name wherever the template reads it. A name
//! reaches as far as in Jinja2: one that an `if` sets is known after it, and
//! one that a `for` sets is known only in the same pass.

use std::collections::HashMap;

use crate::jinja::{self, Args, Expr};
use crate::play::Reason;

/// The methods of Python that change their list or mapping. A value with one
/// cannot be put where it is read.
const CHANGES: [&str; 12] = [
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
    "sort",
    "update",
];

/// The operations of a value. A name that holds itself several times, again and
/// again, doubles it each time.
const LARGEST: usize = 400;

/// The filters that can give an undefined value.
const OPEN: [&str; 6] = ["attr", "first", "last", "max", "min", "random"];

#[derive(Debug, Clone)]
enum Held {
    Value(Expr),
    /// The value reads this name, and a loop has given it another meaning.
    Hidden(String),
    /// The value is not converted.
    Unknown,
    /// A parameter of a macro that the call leaves out.
    Missing,
}

/// What the names of `set` stand for at a place of the template.
#[derive(Debug, Clone, Default)]
pub struct Names {
    held: HashMap<String, Held>,
    /// No other name can be read: the file is imported without the variables
    /// of the playbook.
    closed: bool,
}

impl Names {
    /// The names of a file that an `import` without context reads.
    pub fn closed() -> Names {
        Names {
            held: HashMap::new(),
            closed: true,
        }
    }

    /// Gives a parameter of a macro its value.
    pub fn bind(&mut self, name: &str, value: Expr) {
        self.held.insert(name.to_owned(), Held::Value(value));
    }

    /// Leaves out a parameter of a macro.
    pub fn leave_out(&mut self, name: &str) {
        self.held.insert(name.to_owned(), Held::Missing);
    }

    /// Makes an error of each use of the name.
    pub fn forget(&mut self, name: &str) {
        self.held.insert(name.to_owned(), Held::Unknown);
    }

    /// The names for a macro that a loop with the names `loops` calls. The
    /// macro does not see these, and its text stands inside of the loop.
    pub fn hiding(&self, loops: &[String]) -> Names {
        let mut out = self.in_loop(loops);
        for name in loops {
            let held = self.held.get(name).cloned();
            let held = held.filter(|h| !matches!(h, Held::Value(e) if reads(e, &|n| loops.iter().any(|l| l == n)).is_some()));
            match held {
                Some(held) => out.held.insert(name.clone(), held),
                None if self.closed => out.held.remove(name),
                None => out.held.insert(name.clone(), Held::Hidden(name.clone())),
            };
        }
        out
    }

    /// Reads `name = value`, which stands behind the word `set` at `line`.
    pub fn set(&mut self, tag: &str, line: usize) -> Result<(), Reason> {
        let held = self.value(tag, line);
        let names = tag.split('=').next().unwrap_or_default();
        match held {
            Ok(value) => {
                self.bind(names.trim(), value);
                Ok(())
            }
            Err(reason) => {
                for name in names.split(',') {
                    self.forget(name.trim_matches(['(', ')', ' ']));
                }
                Err(reason)
            }
        }
    }

    fn value(&self, tag: &str, line: usize) -> Result<Expr, Reason> {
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
            return Err(of(TOO_LONG));
        }
        Ok(value)
    }

    /// Whether the expression is a name without a value: a parameter that the
    /// call of a macro leaves out, or a name that the file does not see.
    fn leaves_out(&self, e: &Expr) -> bool {
        matches!(e, Expr::Name(n) if match self.held.get(n) {
            None => self.closed,
            held => matches!(held, Some(Held::Missing)),
        })
    }

    /// Whether the expression is a name that the template sets.
    fn sets(&self, e: &Expr) -> bool {
        matches!(e, Expr::Name(n) if self.held.contains_key(n))
    }

    /// The expression with the values in place of their names.
    pub fn fill(&self, e: &Expr) -> Result<Expr, Reason> {
        if self.held.is_empty() && !self.closed {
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
            Expr::Name(n) => match self.held.get(n) {
                None if self.closed => {
                    return Err(format!(
                        "{n} is no name of the imported file, which sees no variables without with context"
                    ));
                }
                None => e.clone(),
                Some(Held::Missing) => {
                    return Err(format!("the parameter {n} of a macro has no value"));
                }
                Some(Held::Value(value)) => value.clone(),
                Some(Held::Hidden(other)) => {
                    return Err(format!(
                        "the value of {n} reads {other}, which is the name of a loop there, so it is not converted"
                    ));
                }
                Some(Held::Unknown) => {
                    return Err(format!("the value of {n} is not converted"));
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
            Expr::Not(a) => match self.fill(a)? {
                Expr::Bool(b) => Expr::Bool(!b),
                a => Expr::Not(Box::new(a)),
            },
            // A part that is never read can be a parameter without a value.
            Expr::And(a, b) => match self.fill(a)? {
                Expr::Bool(false) => Expr::Bool(false),
                Expr::Bool(true) => self.fill(b)?,
                a => Expr::And(Box::new(a), one(b)?),
            },
            Expr::Or(a, b) => match self.fill(a)? {
                Expr::Bool(true) => Expr::Bool(true),
                Expr::Bool(false) => self.fill(b)?,
                a => Expr::Or(Box::new(a), one(b)?),
            },
            Expr::Op(op, a, b) => Expr::Op(*op, one(a)?, one(b)?),
            Expr::If(a, test, b) => match (self.fill(test)?, b) {
                (Expr::Bool(true), _) => self.fill(a)?,
                (Expr::Bool(false), Some(b)) => self.fill(b)?,
                // The value is never read, so it can be a name without one.
                (Expr::Bool(false), None) => Expr::If(
                    Box::new(Expr::Str(String::new())),
                    Box::new(Expr::Bool(false)),
                    None,
                ),
                (test, b) => Expr::If(
                    one(a)?,
                    Box::new(test),
                    b.as_ref().map(|b| one(b)).transpose()?,
                ),
            },
            Expr::Filter(a, n, more)
                if self.leaves_out(a) && matches!(n.as_str(), "default" | "d") =>
            {
                match default_args(more)?.0 {
                    Some(default) => self.fill(default)?,
                    None => Expr::Str(String::new()),
                }
            }
            Expr::Test(a, n, _) if self.leaves_out(a) && n == "defined" => Expr::Bool(false),
            Expr::Test(a, n, _) if self.leaves_out(a) && n == "undefined" => Expr::Bool(true),
            Expr::Filter(a, n, more) if self.sets(a) && matches!(n.as_str(), "default" | "d") => {
                default_args(more)?;
                or_default(&self.fill(a)?, n, &args(more)?)
            }
            Expr::Filter(a, n, more) => Expr::Filter(one(a)?, n.clone(), args(more)?),
            Expr::Test(a, n, _) if self.sets(a) && matches!(n.as_str(), "defined" | "none") => {
                tested(&self.fill(a)?, n)
            }
            Expr::Test(a, n, _) if self.sets(a) && n == "undefined" => {
                match tested(&self.fill(a)?, "defined") {
                    Expr::Bool(b) => Expr::Bool(!b),
                    a => Expr::Not(Box::new(a)),
                }
            }
            Expr::Test(a, n, more) => Expr::Test(one(a)?, n.clone(), args(more)?),
            // The name of a function is no variable.
            Expr::Call(f, more) => match f.as_ref() {
                Expr::Name(_) => Expr::Call(f.clone(), args(more)?),
                f => Expr::Call(one(f)?, args(more)?),
            },
        })
    }

    /// The names in the body of a loop with the variables `own`.
    pub fn in_loop(&self, own: &[String]) -> Names {
        let hides = |n: &str| own.iter().any(|o| o == n) || n == "loop";
        let mut out = self.clone();
        out.held.retain(|name, _| !hides(name));
        for held in out.held.values_mut() {
            if let Held::Value(value) = held
                && let Some(name) = reads(value, &hides)
            {
                *held = Held::Hidden(name);
            }
        }
        if self.closed {
            for name in own {
                out.bind(name, Expr::Name(name.clone()));
            }
        }
        out
    }

    /// The names after an `if`. `self` are those before it. Each branch has its
    /// condition, or none for `else`, and the names at its end.
    pub fn after(self, branches: Vec<(Option<Expr>, Names)>, line: usize) -> Result<Names, Reason> {
        let mut changed: Vec<String> = branches
            .iter()
            .flat_map(|(_, names)| names.held.keys().cloned())
            .collect();
        changed.sort();
        changed.dedup();
        let mut out = self.clone();
        for name in changed {
            // Where no branch sets the name, it is what it was.
            let before = |names: &Names| match names.held.get(&name) {
                Some(held) => held.clone(),
                None if names.closed => Held::Missing,
                None => Held::Value(Expr::Name(name.clone())),
            };
            let same = |held: &Held| match (held, before(&self)) {
                (Held::Value(a), Held::Value(b)) => *a == b,
                (Held::Hidden(a), Held::Hidden(b)) => *a == b,
                (Held::Unknown, Held::Unknown) | (Held::Missing, Held::Missing) => true,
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
                        (Some(_), Held::Unknown | Held::Missing, _)
                        | (Some(_), _, Held::Unknown | Held::Missing) => Held::Unknown,
                        (Some(_), Held::Hidden(n), _) | (Some(_), _, Held::Hidden(n)) => {
                            Held::Hidden(n)
                        }
                        (Some(test), Held::Value(own), Held::Value(other)) => Held::Value(
                            Expr::If(Box::new(own), Box::new(test.clone()), Some(Box::new(other))),
                        ),
                    };
                if matches!(&value, Held::Value(value) if size(value) > LARGEST) {
                    return Err(format!("the if at line {line} of the template {TOO_LONG}"));
                }
            }
            out.held.insert(name, value);
        }
        Ok(out)
    }
}

const TOO_LONG: &str = "gives a value that is too long for one expression";

/// Check both arguments before a template, expression or source path
/// chooses a branch of the filter. A missing fallback means empty text.
pub(crate) fn default_args(args: &Args) -> Result<(Option<&Expr>, bool), Reason> {
    const INVALID: &str = "default with these arguments is not converted";
    if args.list.len() > 2 {
        return Err(INVALID.into());
    }
    let mut value = args.list.first();
    let mut flag = args.list.get(1);
    for (name, arg) in &args.named {
        match name.as_str() {
            "default_value" if value.is_none() => value = Some(arg),
            "boolean" if flag.is_none() => flag = Some(arg),
            _ => return Err(INVALID.into()),
        }
    }
    let also_false = match flag {
        None => false,
        Some(Expr::Bool(b)) => *b,
        _ => return Err(INVALID.into()),
    };
    Ok((value, also_false))
}

/// The fallback used to infer types before conversion checks the arguments.
pub(crate) fn fallback(args: &Args) -> Option<&Expr> {
    default_args(args).ok()?.0
}

/// Whether an expression has a value wherever Ansible does not fail.
fn has_value(e: &Expr) -> bool {
    match e {
        Expr::Name(_)
        | Expr::Attr(..)
        | Expr::Index(..)
        | Expr::And(..)
        | Expr::Or(..)
        | Expr::If(..) => false,
        Expr::Filter(_, n, more) if matches!(n.as_str(), "default" | "d") => {
            fallback(more).is_none_or(has_value)
        }
        Expr::Filter(_, n, _) => !OPEN.contains(&n.as_str()),
        _ => true,
    }
}

/// The test `defined` or `none` for the value of a `set`. The value of a name
/// that has no value has none either.
fn tested(e: &Expr, test: &str) -> Expr {
    let Expr::If(yes, when, Some(no)) = e else {
        return match (test, e) {
            ("none", Expr::None) => Expr::Bool(true),
            ("none", e) if is_literal(e) => Expr::Bool(false),
            ("defined", e) if has_value(e) => Expr::Bool(true),
            _ => Expr::Test(Box::new(e.clone()), test.to_owned(), Args::default()),
        };
    };
    let not = |e: Expr| Box::new(Expr::Not(Box::new(e)));
    // Twice `not` makes a Boolean of any value.
    let (isnt, is) = (
        not(when.as_ref().clone()),
        not(Expr::Not(Box::new(when.as_ref().clone()))),
    );
    match (tested(yes, test), tested(no, test)) {
        (yes, no) if yes == no => yes,
        (Expr::Bool(true), Expr::Bool(false)) => *is,
        (Expr::Bool(false), Expr::Bool(true)) => *isnt,
        (Expr::Bool(true), no) => Expr::Or(is, Box::new(no)),
        (Expr::Bool(false), no) => Expr::And(isnt, Box::new(no)),
        (yes, Expr::Bool(true)) => Expr::Or(isnt, Box::new(yes)),
        (yes, Expr::Bool(false)) => Expr::And(is, Box::new(yes)),
        (yes, no) => Expr::If(Box::new(yes), when.clone(), Some(Box::new(no))),
    }
}

/// Whether the expression is a value and not the way to one.
fn is_literal(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Str(_)
            | Expr::Int(_)
            | Expr::Float(_)
            | Expr::Bool(_)
            | Expr::None
            | Expr::List(_)
            | Expr::Dict(_)
    )
}

/// The filter `default` for the value of a `set`: it stands for the values that
/// can be missing.
fn or_default(e: &Expr, filter: &str, args: &Args) -> Expr {
    let only_missing = args.named.is_empty() && args.list.len() < 2;
    match e {
        Expr::If(yes, test, Some(no)) => Expr::If(
            Box::new(or_default(yes, filter, args)),
            test.clone(),
            Some(Box::new(or_default(no, filter, args))),
        ),
        e if only_missing && has_value(e) => e.clone(),
        e => Expr::Filter(Box::new(e.clone()), filter.to_owned(), args.clone()),
    }
}

/// The expressions below an expression.
pub(crate) fn parts(e: &Expr) -> Vec<&Expr> {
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
pub(crate) fn reads(e: &Expr, test: &dyn Fn(&str) -> bool) -> Option<String> {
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
