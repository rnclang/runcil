//! The files of variables that `include_vars` reads. The name of the file is
//! literal, or holds the family or the distribution of the system: then each
//! variable becomes a `match` over the fact.

use std::path::Path;

use crate::args::{Arg, Args};
use crate::expr::{DISTRIBUTIONS, FAMILIES};
use crate::jinja::{self, Expr, Piece};
use crate::modules;
use crate::play::{
    Binding, Found, Inherit, Input, Play, Reason, WAIT, names_read, names_set, not_read,
    source_file,
};
use crate::roles::Give;
use crate::source::{self, Item, Value};
use crate::typed::{Given, Ty, Typed, level};
use crate::value::{self, Scalar};
use crate::yaml::Node;

/// The name of a file of variables.
enum Name {
    /// The same file for every system.
    Literal(String),
    /// A file for each system.
    System {
        /// The text before the name of the system.
        before: String,
        /// The fact.
        fact: Expr,
        /// The names of the systems in Ansible and in Runcil.
        systems: &'static [(&'static str, &'static str)],
        /// The filter `lower` stands after the fact.
        lower: bool,
        /// The text after it.
        after: String,
    },
}

/// The names that a value reads, with what they stand for.
type Reads = Vec<(String, String)>;

/// A file with the system that it is for.
struct Case {
    system: Option<&'static str>,
    input: Input,
    vars: Node,
}

impl Name {
    fn of(name: &Arg) -> Result<Name, Reason> {
        let other = || {
            Err("include_vars is converted only for one file, or for a file by the family or the distribution of the system: write the other variables into vars or give them as parameters".to_owned())
        };
        if let Some(text) = name.literal_text() {
            return Ok(Name::Literal(text.trim().to_owned()));
        }
        let Some(Scalar::Template(text)) = name.scalar() else {
            return other();
        };
        let Ok(pieces) = jinja::pieces(text) else {
            return other();
        };
        let (before, e, after) = match pieces.as_slice() {
            [Piece::Insert(e)] => ("", e, ""),
            [Piece::Text(a), Piece::Insert(e)] => (a.as_str(), e, ""),
            [Piece::Insert(e), Piece::Text(b)] => ("", e, b.as_str()),
            [Piece::Text(a), Piece::Insert(e), Piece::Text(b)] => (a.as_str(), e, b.as_str()),
            _ => return other(),
        };
        let (fact, lower) = match e {
            Expr::Filter(e, filter, _) if filter == "lower" => (e.as_ref(), true),
            e => (e, false),
        };
        let systems: &[_] = match crate::uses::name(fact).as_deref() {
            Some("ansible_os_family" | "ansible_facts.os_family") => &FAMILIES,
            Some("ansible_distribution" | "ansible_facts.distribution") => &DISTRIBUTIONS,
            _ => return other(),
        };
        Ok(Name::System {
            before: before.trim_start().to_owned(),
            fact: fact.clone(),
            systems,
            lower,
            after: after.trim_end().to_owned(),
        })
    }
}

/// The reason of a value with the file of its system.
fn at_case(reason: Reason, case: &Case) -> Reason {
    if reason == WAIT {
        reason
    } else {
        format!("in {}: {reason}", case.input.path)
    }
}

/// The name of the file in the arguments of `include_vars`.
pub fn file_in(args: &mut Args) -> Option<Arg> {
    match args.free.take() {
        Some(text) => Some(Arg::string(&text)),
        None => args.get(&["file"]),
    }
}

/// The names that a file of variables sets.
fn names_of(vars: &Node) -> impl Iterator<Item = &str> {
    let entries = vars.entries().unwrap_or_default().iter();
    entries.filter_map(|(k, _)| k.text())
}

impl Play<'_> {
    /// The files that fit the name, in the order of the systems.
    fn cases(&self, name: &Name) -> Vec<Case> {
        let load = |system: Option<&'static str>, file: &str| {
            let path = source_file(&self.search(), "vars", file)?;
            let (input, vars) = self.project.load(&path)?;
            Some(Case {
                system,
                input,
                vars,
            })
        };
        match name {
            Name::Literal(file) => load(None, file).into_iter().collect(),
            Name::System {
                before,
                systems,
                lower,
                after,
                ..
            } => systems
                .iter()
                .filter_map(|(ansible, runcil)| {
                    let system = if *lower {
                        ansible.to_ascii_lowercase()
                    } else {
                        (*ansible).to_owned()
                    };
                    load(Some(runcil), &format!("{before}{system}{after}"))
                })
                .collect(),
        }
    }

    /// The files of variables that the tasks below `node` can read.
    pub(crate) fn included_vars(&self, node: &Node) -> Vec<(Input, Node)> {
        let mut out = Vec::new();
        let mut todo = vec![node];
        while let Some(n) = todo.pop() {
            todo.extend(n.items().unwrap_or_default());
            for (k, v) in n.entries().unwrap_or_default() {
                let module = k.text().and_then(modules::short_name);
                if module == Some("include_vars")
                    && let Ok(mut args) = Args::of("include_vars", v, modules::form("include_vars"))
                    && n.get("args").is_none_or(|a| args.extend(a).is_ok())
                    && let Some(Ok(name)) = file_in(&mut args).map(|a| Name::of(&a))
                {
                    out.extend(self.cases(&name).into_iter().map(|c| (c.input, c.vars)));
                }
                todo.push(v);
            }
        }
        out
    }

    /// The names that the tasks below `node` set: with `register`, with
    /// `set_fact`, and with `include_vars`.
    pub(crate) fn sets(&self, node: &Node, out: &mut Vec<String>) {
        names_set(node, out);
        for (_, vars) in self.included_vars(node) {
            out.extend(names_of(&vars).map(str::to_owned));
        }
    }

    /// `include_vars`: the variables of the files as a `values` block.
    pub(crate) fn include_vars(
        &mut self,
        node: &Node,
        file: &Arg,
        inh: &Inherit,
        looped: bool,
    ) -> Result<Vec<Item>, Reason> {
        if node.get("when").is_some() || !inh.when.is_empty() {
            return Err("include_vars with a condition is not converted: write each value as an expression with if and else".into());
        }
        let selected = self.settable(node, inh, looped, "include_vars")?;
        if inh.ignore_errors {
            return Err("include_vars with ignore_errors is not converted: a scenario ends where a system has no variables".into());
        }
        let name = Name::of(file)?;
        let cases = self.cases(&name);
        let subject = match &name {
            Name::Literal(file) if cases.is_empty() => {
                return Err(format!("include_vars names {file}, which is not in vars/"));
            }
            Name::System { .. } if cases.is_empty() => {
                return Err(
                    "include_vars finds no file in vars/ for a system that the converter knows"
                        .into(),
                );
            }
            Name::Literal(_) => None,
            Name::System { fact, .. } => {
                let t = self.expr(fact, None, node.line)?;
                if !matches!(t.ty, Ty::Family | Ty::Distribution) {
                    return Err("a variable of the playbook has the name of the fact in include_vars, so the file does not depend on the system: write its name".into());
                }
                Some(t.code)
            }
        };
        self.unused(&name, &cases, node.line);
        let mut waiting = self.included_names(&cases)?;
        if waiting.is_empty() {
            return Err("the files of include_vars have no variables".into());
        }
        for name in &waiting {
            not_read("include_vars sets", name, &inh.reads)?;
            let before = match self.lookup(name) {
                Some(Found::Hidden(reason)) => Some(reason),
                Some(_) => selected.then(|| {
                    format!("the task has a tag and sets {name} again, and values has no tags")
                }),
                None => self.foreign(name),
            };
            if let Some(reason) = before {
                return Err(format!("include_vars sets {name}: {reason}"));
            }
        }
        // What a task set before wins over the file.
        waiting.retain(|name| {
            let fact = |b: &Binding| b.fact && !self.st.included.contains(&b.ident);
            let wins = matches!(self.lookup(name), Some(Found::Bound(b)) if fact(&b));
            if wins {
                self.note(
                    node.line,
                    format!("a task set {name} before, and that value wins: the one of include_vars is left out"),
                );
            }
            !wins
        });
        if waiting.is_empty() && subject.is_some() {
            return Err("a task set every variable of include_vars before, and those values win: what is left is the error on a system without a file, so write fail with a condition for it".into());
        }
        let names = waiting.clone();
        let taken = self.st.takes.len();
        let out = self.included_values(node, waiting, &cases, subject.as_deref());
        // The role sets them itself, whatever its caller has.
        for take in &mut self.st.takes[taken..] {
            if names.contains(&take.name) && take.give == Give::Value {
                take.give = Give::Nothing;
            }
        }
        if out.is_empty() {
            return Ok(Vec::new());
        }
        if selected {
            self.untagged(node.line, &out);
        }
        let title = node.get("name").and_then(Node::text);
        let comments = title.map(|n| vec![n.to_owned()]).unwrap_or_default();
        Ok(vec![Item::Values(comments, out)])
    }

    /// The names that the files set, in the order of the files.
    fn included_names(&self, cases: &[Case]) -> Result<Vec<String>, Reason> {
        let mut out: Vec<String> = Vec::new();
        for case in cases.iter().filter(|c| !c.vars.is_null()) {
            if case.vars.entries().is_none() {
                return Err(format!(
                    "the variables of {} are not a mapping",
                    case.input.path
                ));
            }
            for name in names_of(&case.vars) {
                if !value::is_name(name) {
                    return Err(format!("{name:?} is not a name of a variable"));
                }
                if out.iter().all(|n| n != name) {
                    out.push(name.to_owned());
                }
            }
        }
        Ok(out)
    }

    /// Converts the variables `waiting`. As in the vars of a play, a value
    /// waits for another one that it reads.
    fn included_values(
        &mut self,
        node: &Node,
        mut waiting: Vec<String>,
        cases: &[Case],
        subject: Option<&str>,
    ) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        self.st.pending = waiting.iter().cloned().collect();
        while !waiting.is_empty() {
            let count = waiting.len();
            let mut rest = Vec::new();
            for name in waiting {
                let before = self.st.clone();
                match self.included_value(&name, cases, subject) {
                    // The names that still wait read each other in a cycle.
                    Err(reason) if reason == WAIT && !self.st.pending.is_empty() => {
                        self.st = before;
                        rest.push(name);
                    }
                    Err(reason) => {
                        self.st = before;
                        self.st.pending.remove(&name);
                        self.unread_included(&name, cases, &reason);
                    }
                    Ok((value, t, reads)) => {
                        self.st.pending.remove(&name);
                        let ident = self.fresh(&name, node.line, "variable");
                        self.bind(&name, Binding::fact(ident.clone(), t));
                        self.st.included.insert(ident.clone());
                        self.reads_later(&ident, reads);
                        out.push((ident, value));
                    }
                }
            }
            if rest.len() == count {
                self.st.pending.clear();
            }
            waiting = rest;
        }
        self.st.pending.clear();
        // One value for every system needs no choice where another variable of
        // the block has one, which ends a run on any other system.
        let chooses = |v: &Value| matches!(v, Value::Match(_, cases) if cases.len() > 1);
        if out.iter().any(|(_, v)| chooses(v)) {
            for (_, value) in &mut out {
                if let Value::Match(_, cases) = value
                    && let [(_, only)] = cases.as_slice()
                {
                    *value = only.clone();
                }
            }
        }
        out
    }

    /// Reports a variable at its place in the first file that has it.
    fn unread_included(&mut self, name: &str, cases: &[Case], reason: &str) {
        let place = cases.iter().find_map(|case| {
            let mut entries = case.vars.entries()?.iter();
            let (k, v) = entries.find(|(k, _)| k.text() == Some(name))?;
            Some((case.input.clone(), k.line, v))
        });
        let Some((input, line, value)) = place else {
            return;
        };
        self.reading(&input, |p| {
            if Arg::of(value).scalar() == Some(&Scalar::Vault) {
                let b = p.vault(name, line);
                p.bind(name, b);
            } else {
                p.unread_value(line, name, Ty::Str, reason);
            }
        });
    }

    /// The value of one variable, from the only file or as a `match`, and
    /// what it reads.
    fn included_value(
        &mut self,
        name: &str,
        cases: &[Case],
        subject: Option<&str>,
    ) -> Result<(Value, Typed, Reads), Reason> {
        let mut reads = Vec::new();
        let Some(subject) = subject else {
            let case = &cases[0];
            let node = case.vars.get(name).ok_or("the file does not have it")?;
            let arg = Arg::of(node);
            let (value, t) = self.reading(&case.input, |p| p.value(name, &arg, node.line))?;
            self.fixed_reads(&arg, &mut reads)?;
            return Ok((value, t, reads));
        };
        let mut values: Vec<(&'static str, Typed)> = Vec::new();
        for case in cases {
            let t = match case.vars.get(name) {
                Some(node) => {
                    let arg = Arg::of(node);
                    let t = self
                        .reading(&case.input, |p| p.plain_value(name, &arg, node.line))
                        .map_err(|r| at_case(r, case))?;
                    self.fixed_reads(&arg, &mut reads)?;
                    t
                }
                // The system without the variable keeps the value from before.
                None => match self.lookup(name) {
                    Some(Found::Bound(b)) => {
                        reads.extend(self.reads_of(&b.ident));
                        self.bound(&b).present()?
                    }
                    _ => return Err(format!("{} does not have it", case.input.path)),
                },
            };
            values.push((case.system.unwrap_or_default(), t));
        }
        let first = values[0].1.ty.clone();
        let ty = values
            .iter()
            .try_fold(first, |ty, (_, t)| ty.common(&t.ty))
            .ok_or("its values have different types in the files of the systems")?;
        match &ty {
            Ty::Empty => {
                return Err("an empty list is not converted: its elements have no type".into());
            }
            Ty::List(t) if t.is_scalar() => {}
            t if t.is_scalar() => {}
            _ => {
                return Err(
                    "only texts, numbers, Booleans and lists of them can differ by the system"
                        .into(),
                );
            }
        }
        let secret = values.iter().any(|(_, t)| t.secret);
        let given = values.iter().map(|(_, t)| t.given.clone());
        let given = given.reduce(Given::or).unwrap_or_default();
        let mut groups: Vec<(Vec<String>, Value)> = Vec::new();
        for (system, t) in values {
            let value = t.to_value();
            let pattern = source::string(system);
            match groups.iter_mut().find(|(_, v)| *v == value) {
                Some((patterns, _)) => patterns.push(pattern),
                None => groups.push((vec![pattern], value)),
            }
        }
        let groups = groups
            .into_iter()
            .map(|(patterns, value)| (patterns.join(", "), value))
            .collect();
        let t = Typed {
            secret,
            given,
            ..Typed::new("", ty, level::ATOM)
        };
        Ok((Value::Match(subject.to_owned(), groups), t, reads))
    }

    /// Adds what the value reads. Ansible evaluates it where it is used, so
    /// it cannot read what only this task has.
    fn fixed_reads(&self, arg: &Arg, reads: &mut Reads) -> Result<(), Reason> {
        for name in names_read(arg) {
            match self.lookup(&name) {
                Some(Found::Value(_)) => {
                    return Err(format!(
                        "it reads {name}, which has another value in other tasks"
                    ));
                }
                Some(Found::Bound(b)) => reads.push((name, b.ident)),
                Some(Found::Hidden(_)) | None => {}
            }
        }
        Ok(())
    }

    /// Notes the files beside the used ones that no system of Runcil reads.
    fn unused(&mut self, name: &Name, cases: &[Case], line: usize) {
        let (Name::System { before, after, .. }, Some(first)) = (name, cases.first()) else {
            return;
        };
        let start = before.rsplit('/').next().unwrap_or_default();
        let dir = Path::new(&*first.input.path).parent();
        let entries = dir.and_then(|d| std::fs::read_dir(d).ok());
        let mut names: Vec<String> = entries
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.starts_with(start) && n.ends_with(after.as_str()))
            .filter(|n| !matches!(n.as_str(), "main.yml" | "main.yaml"))
            .filter(|n| {
                cases
                    .iter()
                    .all(|c| Path::new(&*c.input.path).file_name() != Some(n.as_ref()))
            })
            .collect();
        names.sort();
        if !names.is_empty() {
            self.note(
                line,
                format!(
                    "these files are for no system that the converter knows, and are left out: {}",
                    names.join(", ")
                ),
            );
        }
    }
}
