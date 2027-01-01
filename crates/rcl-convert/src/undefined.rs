//! A variable that can have no value. Ansible fails the task that reads it,
//! and only if the task runs. A step `fail` in front of the task does the
//! same, so the task itself can put any value in the place of the missing one.

use crate::args::Arg;
use crate::jinja::{self, Expr};
use crate::modules;
use crate::options::joined_and;
use crate::play::{Found, Inherit, LOOPS, Play, Reason, names_in};
use crate::source::{self, Item, Prop, Step};
use crate::typed::{Absent, Ty, Typed, level};
use crate::yaml::Node;

/// What the reason of a missing value says after the name of the variable.
pub(crate) const HINT: &str =
    " can be undefined there: give it a default, or test it in the when of the task";

/// The keywords whose expressions Ansible evaluates after the task, or prints
/// as they are.
const LATER: [&str; 5] = ["name", "vars", "changed_when", "failed_when", "until"];

/// The variable that the reason of a missing value names.
pub(crate) fn missing_name(reason: &str) -> Option<&str> {
    let (before, _) = reason.split_once(HINT)?;
    before
        .rsplit(' ')
        .next()
        .filter(|n| crate::value::is_name(n))
}

/// The expression in the place of a missing value. It is never used.
fn placeholder(ty: &Ty) -> Option<&'static str> {
    Some(match ty {
        Ty::Str => "\"\"",
        Ty::Int => "0",
        Ty::Float => "0.0",
        Ty::Bool => "false",
        Ty::List(_) => "[]",
        _ => return None,
    })
}

/// Whether `text` has `name` as a word.
fn reads(text: &str, name: &str) -> bool {
    let mut words = Vec::new();
    names_in(text, &mut words);
    words.iter().any(|w| w == name)
}

/// Whether Ansible evaluates the variable in `text` in each case.
fn always(text: &str) -> bool {
    let words = ["if", "or", "and", "default", "defined", "undefined", "none"];
    // d is the short name of the filter default, and a part of many paths.
    let dense: String = text.split_whitespace().collect();
    !text.contains("{%") && !dense.contains("|d(") && !words.iter().any(|w| reads(text, w))
}

fn texts<'a>(node: &'a Node, out: &mut Vec<&'a str>) {
    out.extend(node.text());
    for item in node.items().unwrap_or_default() {
        texts(item, out);
    }
    for (_, value) in node.entries().unwrap_or_default() {
        texts(value, out);
    }
}

/// The parts of a condition that Ansible evaluates one after the other.
fn parts(e: Expr, out: &mut Vec<Expr>) {
    match e {
        Expr::And(a, b) => {
            parts(*a, out);
            parts(*b, out);
        }
        e => out.push(e),
    }
}

fn all<'a>(e: &'a Expr, out: &mut Vec<&'a Expr>) {
    out.push(e);
    let arguments = |a: &'a jinja::Args, out: &mut Vec<&'a Expr>| {
        a.list.iter().for_each(|e| all(e, out));
        a.named.iter().for_each(|(_, e)| all(e, out));
    };
    match e {
        Expr::List(items) => items.iter().for_each(|e| all(e, out)),
        Expr::Dict(entries) => entries.iter().for_each(|(k, v)| {
            all(k, out);
            all(v, out);
        }),
        Expr::Attr(a, _) | Expr::Neg(a) | Expr::Not(a) => all(a, out),
        Expr::Index(a, b) | Expr::And(a, b) | Expr::Or(a, b) | Expr::Op(_, a, b) => {
            all(a, out);
            all(b, out);
        }
        Expr::If(a, b, c) => {
            all(a, out);
            all(b, out);
            c.iter().for_each(|c| all(c, out));
        }
        Expr::Filter(a, _, args) | Expr::Test(a, _, args) | Expr::Call(a, args) => {
            all(a, out);
            arguments(args, out);
        }
        _ => {}
    }
}

/// The expressions in `e`, with `e` itself.
fn inside(e: &Expr) -> Vec<&Expr> {
    let mut out = Vec::new();
    all(e, &mut out);
    out
}

/// Whether Ansible can evaluate the expression without a value that it reads.
fn tolerant(e: &Expr) -> bool {
    match e {
        Expr::And(..) | Expr::Or(..) | Expr::If(..) => true,
        Expr::Filter(_, name, _) => matches!(name.as_str(), "default" | "d"),
        Expr::Test(_, name, _) => matches!(name.as_str(), "defined" | "undefined"),
        _ => false,
    }
}

/// The parts of the `when` of a task.
fn conditions(node: &Node) -> Option<Vec<Expr>> {
    let mut out = Vec::new();
    let Some(when) = node.get("when") else {
        return Some(out);
    };
    let one = [when.clone()];
    for item in when.items().unwrap_or(&one) {
        parts(jinja::parse(item.text()?).ok()?, &mut out);
    }
    Some(out)
}

/// Whether the task has a loop that can have no element.
fn can_be_empty(node: &Node) -> bool {
    // The parameters of a lookup can be present even when no record has children.
    if node.get("with_subelements").is_some() {
        return true;
    }
    let lists = LOOPS.iter().filter_map(|k| node.get(k));
    lists
        .map(Node::items)
        .any(|l| l.is_none_or(<[Node]>::is_empty))
}

/// Whether the task `node` always reads the variable `name`, except in its
/// condition, if it runs.
fn needs(node: &Node, name: &str) -> bool {
    let mut found = false;
    let looped = can_be_empty(node);
    for (key, value) in node.entries().unwrap_or_default() {
        let key = key.text().unwrap_or_default();
        let mut all = Vec::new();
        texts(value, &mut all);
        all.retain(|t| reads(t, name));
        if all.is_empty() || key == "when" {
            continue;
        }
        // Nothing reads the other keywords if the loop has no element.
        let late = LATER.contains(&key) || looped && !LOOPS.contains(&key);
        if late || !all.iter().all(|t| always(t)) {
            return false;
        }
        found = true;
    }
    found
}

impl Play<'_> {
    /// The value in the place of a missing one, if a step in front of the task
    /// fails without it.
    pub(crate) fn stand_in(&self, name: &str, ty: &Ty) -> Option<Absent> {
        let required = self.st.required.iter().any(|n| n == name);
        placeholder(ty).filter(|_| required).map(Absent::Null)
    }

    /// A task, with the steps that fail where a variable has no value.
    pub(crate) fn task_or_fail(
        &mut self,
        node: &Node,
        end: usize,
        inh: &Inherit,
    ) -> Result<Vec<Item>, Reason> {
        let before = self.st.clone();
        let mut reason = match self.task(node, end, inh) {
            Ok(items) => return Ok(items),
            Err(reason) => reason,
        };
        let mut names: Vec<String> = Vec::new();
        while let Some(name) = missing_name(&reason).map(str::to_owned) {
            if names.contains(&name) || !can_fail(node, inh) {
                break;
            }
            names.push(name);
            self.st = before.clone();
            self.st.required.clone_from(&names);
            let Some(mut items) = self.failures(node, inh, &names) else {
                break;
            };
            match self.task(node, end, inh) {
                Ok(task) => {
                    self.st.required.clear();
                    items.extend(task);
                    return Ok(items);
                }
                Err(next) => reason = next,
            }
        }
        Err(reason)
    }

    /// The name, its absence test and its presence test. A host field
    /// can be missing, whereas an ordinary binding can be null.
    fn optional_input(&mut self, name: &str, line: usize) -> Option<(String, String, String)> {
        match self.lookup(name) {
            Some(Found::Bound(b)) => {
                let id = b.ident;
                Some((id.clone(), format!("{id} is null"), format!("{id} != null")))
            }
            None if crate::inventory::is_login(name) => {
                let field = self.login_field(line);
                Some((
                    field.clone(),
                    format!("{field} is missing"),
                    format!("{field} is present"),
                ))
            }
            _ => None,
        }
    }

    /// The steps that fail where one of the variables has no value.
    fn failures(&mut self, node: &Node, inh: &Inherit, names: &[String]) -> Option<Vec<Item>> {
        let conditions = conditions(node)?;
        if LOOPS.iter().any(|k| node.get(k).is_some()) {
            // Each element can have another condition.
            let item = node.get("loop_control").and_then(|c| c.get("loop_var"));
            let item = item.and_then(Node::text).unwrap_or("item");
            if conditions
                .iter()
                .any(|c| inside(c).contains(&&Expr::Name(item.to_owned())))
            {
                return None;
            }
        }
        let mut entries = node.entries().unwrap_or_default().iter();
        let facts =
            entries.find(|(k, _)| k.text().and_then(modules::short_name) == Some("set_fact"));
        if let Some((_, values)) = facts {
            self.types_of(values, node.line);
        }
        let mut out: Vec<(usize, Item)> = Vec::new();
        for name in names {
            let (_, absent, present) = self.optional_input(name, node.line)?;
            // Ansible stops at the first part of the condition that is false.
            let variable = Expr::Name(name.clone());
            let at = conditions
                .iter()
                .position(|c| inside(c).contains(&&variable));
            match at {
                Some(at) if inside(&conditions[at]).into_iter().any(tolerant) => return None,
                // Ansible evaluates no condition if the loop has no element.
                Some(_) if can_be_empty(node) => return None,
                Some(_) => {}
                None if !needs(node, name) => return None,
                None => {}
            }
            let at = at.unwrap_or(conditions.len());
            self.st.vars.clone_from(&inh.vars);
            self.st.known.clone_from(&inh.known);
            let mut when = inh.when.clone();
            for condition in &conditions[..at] {
                let test = self.truth(condition, node.line).ok()?;
                self.st.known.extend_from_slice(&test.yes);
                when.push(test);
            }
            when.push(Typed::test(absent, level::TEST, present, level::TEST));
            let text = source::string(&format!("The variable {name} has no value"));
            let mut step = Step::new("fail", Some(text));
            if !inh.hook {
                step.tags = inh.own_tags();
            }
            step.props.push(Prop::expr("when", joined_and(&when).code));
            out.push((at, Item::Step(step)));
        }
        // The variables of the condition come first, as in Ansible.
        out.sort_by_key(|(at, _)| *at);
        Some(out.into_iter().map(|(_, item)| item).collect())
    }

    /// The value of a variable, or null where another variable that it reads
    /// has no value. Ansible evaluates it only where a task uses it.
    pub(crate) fn plain_or_null(
        &mut self,
        name: &str,
        arg: &Arg,
        line: usize,
    ) -> Result<Typed, Reason> {
        let mut before = self.st.clone();
        let mut reason = match self.plain_value(name, arg, line) {
            Ok(t) => return Ok(t),
            Err(reason) => reason,
        };
        let mut names: Vec<String> = Vec::new();
        let mut tests: Vec<(String, String)> = Vec::new();
        while let Some(missing) = missing_name(&reason).map(str::to_owned) {
            let raw = match arg {
                Arg::Scalar { raw, .. } => always(raw),
                _ => true,
            };
            self.st = before.clone();
            if self.lookup(&missing).is_none() {
                // The variable becomes a parameter of the scenario.
                self.expr(&Expr::Name(missing.clone()), None, line)?;
                before = self.st.clone();
            }
            if !raw || names.contains(&missing) {
                break;
            }
            let Some((ident, _, present)) = self.optional_input(&missing, line) else {
                break;
            };
            names.push(missing);
            tests.push((ident, present));
            self.st.known.extend(tests.iter().map(|(id, _)| id.clone()));
            match self.plain_value(name, arg, line) {
                Ok(t) => {
                    self.st.known = before.known;
                    let test: Vec<_> = tests.iter().map(|(_, t)| t.as_str()).collect();
                    let code = format!("{} if {} else null", t.at(level::ELSE), test.join(" and "));
                    return Ok(Typed {
                        absent: Absent::Undefined(name.to_owned()),
                        secret: t.secret,
                        ..Typed::new(code, t.ty, level::IF)
                    });
                }
                Err(next) => reason = next,
            }
        }
        Err(reason)
    }
}

/// Whether a step in front of the task can fail in its place.
fn can_fail(node: &Node, inh: &Inherit) -> bool {
    let module = |(k, _): &(Node, Node)| {
        let short = k.text().and_then(modules::short_name);
        short.is_some_and(|m| modules::is_include(m) || m == "include_vars")
    };
    let entries = node.entries().unwrap_or_default();
    let shows = entries.iter().any(|(k, v)| {
        k.text().and_then(modules::short_name) == Some("debug") && v.get("var").is_some()
    });
    !shows
        && inh.ignore_errors.is_none()
        && node.get("ignore_errors").is_none()
        && node.get("block").is_none()
        && !entries.iter().any(module)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reason_names_the_variable() {
        let reason = Typed::nothing("port").present().expect_err("no value");
        assert_eq!(missing_name(&reason), Some("port"));
        let inside =
            format!("the value of a is not converted (in b.yml: {reason}, in {{{{ port }}}})");
        assert_eq!(missing_name(&inside), Some("port"));
        assert_eq!(missing_name(&format!("the key a.b{HINT}")), None);
        assert_eq!(
            missing_name("the module git is not in the basic subset"),
            None
        );
    }

    #[test]
    fn some_expressions_can_do_without_the_variable() {
        for text in ["{{ a }}/conf.d", "{{ a | upper }}", "{{ a + b }}"] {
            assert!(always(text), "{text}");
        }
        for text in [
            "{{ a | d('x') }}",
            "{{ a |default(1) }}",
            "{{ b if c else a }}",
            "{{ b or a }}",
            "{% if b %}{{ a }}{% endif %}",
        ] {
            assert!(!always(text), "{text}");
        }
    }
}
