//! How the expressions of a play read its variables: the defaults that they
//! give, the tests for `defined`, and the types that the places need. A
//! variable that nothing in the input defines becomes a parameter, and this
//! decides what the parameter looks like.

use std::collections::HashMap;

use crate::jinja::{self, Args, Expr, Op, Piece};
use crate::typed::Ty;
use crate::yaml::{Kind, Node};

/// How the play reads one variable.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Uses {
    /// The different defaults of the filter `default`.
    pub defaults: Vec<Expr>,
    /// An expression tests whether the variable is defined.
    pub tested: bool,
    /// The type that a use needs.
    pub ty: Option<Ty>,
}

/// The keywords whose strings are expressions without marks.
const CONDITIONS: [&str; 4] = ["when", "until", "failed_when", "changed_when"];

/// Collects the uses of variables below a node of the playbook. `file` gives
/// the text of a template by the value of its `src`.
pub fn collect(
    node: &Node,
    file: &dyn Fn(&str) -> Option<String>,
    out: &mut HashMap<String, Uses>,
) {
    match &node.kind {
        Kind::Scalar(s) if s.quiet || s.tag.is_some() => {}
        Kind::Scalar(s) => text(&s.text, None, out),
        Kind::Seq(items) => items.iter().for_each(|n| collect(n, file, out)),
        Kind::Map(entries) => {
            for (k, v) in entries {
                let key = k.text().unwrap_or_default();
                let short = key.strip_prefix("ansible.builtin.").unwrap_or(key);
                if CONDITIONS.contains(&key) {
                    conditions(v, out);
                } else if matches!(key, "loop" | "with_items" | "with_list") {
                    match v.text() {
                        Some(t) => text(t, Some(&Ty::strings()), out),
                        None => collect(v, file, out),
                    }
                } else {
                    collect(v, file, out);
                }
                if short == "template"
                    && let Some(src) = v.get("src").and_then(Node::text)
                    && let Some(template) = file(src)
                {
                    text(&template, None, out);
                }
            }
        }
    }
}

fn conditions(node: &Node, out: &mut HashMap<String, Uses>) {
    if let Some(items) = node.items() {
        items.iter().for_each(|n| conditions(n, out));
    } else if let Some(t) = node.text() {
        if t.contains("{{") {
            text(t, Some(&Ty::Bool), out);
        } else if let Ok(e) = jinja::parse(t) {
            walk(&e, Some(&Ty::Bool), out);
        }
    }
}

/// The uses in a template or a string.
pub fn text(text: &str, want: Option<&Ty>, out: &mut HashMap<String, Uses>) {
    let Ok(pieces) = jinja::pieces(text) else {
        return;
    };
    let alone = pieces.len() == 1;
    for piece in &pieces {
        match piece {
            Piece::Text(_) => {}
            Piece::Insert(e) => walk(e, want.filter(|_| alone), out),
            Piece::Tag(tag, _) => {
                let tag = tag.trim();
                if let Some(test) = tag.strip_prefix("if ").or(tag.strip_prefix("elif ")) {
                    if let Ok(e) = jinja::parse(test) {
                        walk(&e, Some(&Ty::Bool), out);
                    }
                } else if let Some((_, list)) =
                    tag.strip_prefix("for ").and_then(|t| t.split_once(" in "))
                    && let Ok(e) = jinja::parse(list)
                {
                    walk(&e, Some(&Ty::strings()), out);
                }
            }
        }
    }
}

fn name(e: &Expr) -> Option<&str> {
    match e {
        Expr::Name(n) => Some(n),
        _ => None,
    }
}

/// The type of a literal.
fn literal(e: &Expr) -> Option<Ty> {
    Some(match e {
        Expr::Str(_) => Ty::Str,
        Expr::Int(_) => Ty::Int,
        Expr::Float(_) => Ty::Float,
        Expr::Bool(_) => Ty::Bool,
        Expr::List(items) => match items.first().and_then(literal) {
            Some(t) => Ty::List(Box::new(t)),
            None => Ty::strings(),
        },
        _ => return None,
    })
}

fn walk(e: &Expr, want: Option<&Ty>, out: &mut HashMap<String, Uses>) {
    match e {
        Expr::Name(n) => {
            let uses = out.entry(n.clone()).or_default();
            if uses.ty.is_none() {
                uses.ty = want.cloned();
            }
        }
        Expr::Str(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::None => {}
        Expr::List(items) => items.iter().for_each(|i| walk(i, None, out)),
        Expr::Dict(entries) => entries.iter().for_each(|(_, v)| walk(v, None, out)),
        Expr::Attr(a, _) | Expr::Neg(a) => walk(a, None, out),
        Expr::Index(a, b) => {
            walk(a, None, out);
            walk(b, None, out);
        }
        Expr::Not(a) => walk(a, Some(&Ty::Bool), out),
        Expr::And(a, b) | Expr::Or(a, b) => {
            walk(a, Some(&Ty::Bool), out);
            walk(b, Some(&Ty::Bool), out);
        }
        Expr::If(a, test, b) => {
            walk(a, want, out);
            walk(test, Some(&Ty::Bool), out);
            if let Some(b) = b {
                walk(b, want, out);
            }
        }
        Expr::Op(op, a, b) => {
            let other = |e: &Expr| match op {
                // A name in a list of literals is one of them.
                Op::In | Op::NotIn => match literal(e) {
                    Some(Ty::List(t)) => Some(*t),
                    _ => None,
                },
                Op::Concat => Some(Ty::Str),
                Op::Div | Op::Mul | Op::Sub => Some(literal(e).unwrap_or(Ty::Int)),
                _ => literal(e),
            };
            walk(a, other(b).as_ref(), out);
            let right = match op {
                Op::In | Op::NotIn => literal(a).map(|t| Ty::List(Box::new(t))),
                _ => other(a),
            };
            walk(b, right.as_ref(), out);
        }
        Expr::Filter(a, filter, args) => {
            let want = filter_type(filter, args, want);
            if matches!(filter.as_str(), "default" | "d")
                && let Some(n) = name(a)
            {
                let default = args
                    .list
                    .first()
                    .cloned()
                    .unwrap_or(Expr::Str(String::new()));
                let uses = out.entry(n.to_owned()).or_default();
                // The type of the default wins over that of another use.
                if let Some(ty) = literal(&default)
                    && uses.defaults.is_empty()
                {
                    let known = matches!(&default, Expr::List(items) if items.is_empty());
                    if !known || uses.ty.is_none() {
                        uses.ty = Some(ty);
                    }
                }
                let omit = matches!(&default, Expr::Name(n) if n == "omit");
                if !omit && !uses.defaults.contains(&default) {
                    uses.defaults.push(default);
                }
            } else {
                walk(a, want.as_ref(), out);
            }
            for arg in args.list.iter().chain(args.named.iter().map(|(_, v)| v)) {
                if *arg != Expr::Name("omit".into()) {
                    walk(arg, None, out);
                }
            }
        }
        Expr::Test(a, test, _) => match (name(a), test.as_str()) {
            (Some(n), "defined" | "undefined" | "none") => {
                out.entry(n.to_owned()).or_default().tested = true;
            }
            _ => walk(a, None, out),
        },
        Expr::Call(f, args) => {
            walk(f, None, out);
            args.list.iter().for_each(|a| walk(a, None, out));
        }
    }
}

/// The type that a filter needs before it.
fn filter_type(filter: &str, _args: &Args, want: Option<&Ty>) -> Option<Ty> {
    match filter {
        "int" => Some(Ty::Int),
        "bool" => Some(Ty::Bool),
        "join" | "unique" | "sort" | "first" | "last" => Some(Ty::strings()),
        "default" | "d" => want.cloned(),
        "to_json" | "to_yaml" | "length" | "count" => None,
        _ => Some(Ty::Str),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_use_says_what_a_variable_is() {
        let mut out = HashMap::new();
        let template = "{{ a | default(80) }} {{ b }} {{ c | int + 1 }}{% if d %}x{% endif %}\
            {% for x in e %}{{ x }}{% endfor %}{{ f | default('x') }}{{ f | default('y') }}\
            {{ 'z' if g is defined and h == 'q' else i }}{{ j | default([]) }}";
        text(template, None, &mut out);
        let uses = |defaults: Vec<Expr>, tested, ty| Uses {
            defaults,
            tested,
            ty,
        };
        let rows = [
            ("a", uses(vec![Expr::Int(80)], false, Some(Ty::Int))),
            ("b", uses(vec![], false, None)),
            ("c", uses(vec![], false, Some(Ty::Int))),
            ("d", uses(vec![], false, Some(Ty::Bool))),
            ("e", uses(vec![], false, Some(Ty::strings()))),
            (
                "f",
                uses(
                    vec![Expr::Str("x".into()), Expr::Str("y".into())],
                    false,
                    Some(Ty::Str),
                ),
            ),
            ("g", uses(vec![], true, None)),
            ("h", uses(vec![], false, Some(Ty::Str))),
            (
                "j",
                uses(vec![Expr::List(vec![])], false, Some(Ty::strings())),
            ),
        ];
        for (name, want) in rows {
            assert_eq!(out.get(name), Some(&want), "{name}");
        }
    }
}
