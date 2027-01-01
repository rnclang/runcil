//! The files of variables that `include_vars` reads. The name of the file is
//! literal, or holds the family or the distribution of the system: then each
//! variable becomes a `match` over the fact. With a condition, or where the
//! version of the system or a list of names decides, it becomes an `if`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::args::{Arg, Args};
use crate::by_system::{self, Names, Rule, guard};
use crate::disk;
use crate::expr::{DISTRIBUTIONS, FAMILIES, replaced};
use crate::jinja::{self, Expr, Piece};
use crate::modules;
use crate::play::{
    Binding, Found, Inherit, Input, Play, Reason, WAIT, names_read, names_set, not_read,
    source_file,
};
use crate::plays::{Changes, Facts};
use crate::roles::Give;
use crate::source::{self, Item, Value};
use crate::typed::{Absent, Given, Ty, Typed, level};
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

pub(crate) const FACT_IS_SET: &str = "a variable of the playbook has the name of a fact of the system, so the name does not depend on the system: write it out";

/// How the system chooses one of the files.
enum Choice {
    /// There is one file for every system.
    One,
    /// A `match` over the fact.
    Match(String),
    /// The first file whose condition is true.
    Rules {
        /// The conditions of the files.
        rules: Vec<Rule>,
        /// The last file is the one for every other system.
        whole: bool,
        /// What has a value where the condition of the task is false.
        outside: Vec<String>,
        /// The condition of the task.
        when: Box<Typed>,
        /// The condition has the same answer in the whole run.
        steady: bool,
    },
}

/// Whether a condition reads only facts of the system.
fn only_facts(when: &Node) -> bool {
    let mut texts = Vec::new();
    crate::play::condition_texts(&Arg::of(when), &mut texts);
    texts
        .iter()
        .all(|text| crate::jinja::parse(text).is_ok_and(|e| reads_facts(&e)))
}

fn reads_facts(e: &Expr) -> bool {
    let all = |args: &crate::jinja::Args| {
        let named = args.named.iter().map(|(_, e)| e);
        args.list.iter().chain(named).all(reads_facts)
    };
    match e {
        Expr::Name(name) => crate::expr::is_fact(name),
        Expr::Attr(base, _) | Expr::Index(base, _) if matches!(&**base, Expr::Name(name) if name == "ansible_facts") => {
            true
        }
        Expr::Str(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::None => true,
        Expr::List(items) => items.iter().all(reads_facts),
        Expr::Neg(e) | Expr::Not(e) => reads_facts(e),
        Expr::And(a, b) | Expr::Or(a, b) | Expr::Op(_, a, b) => reads_facts(a) && reads_facts(b),
        Expr::Filter(e, _, args) | Expr::Test(e, _, args) => reads_facts(e) && all(args),
        _ => false,
    }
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

/// The first file that has the variable `name`, with the line and the value.
fn place_of<'a>(name: &str, cases: &'a [Case]) -> Option<(Input, usize, &'a Node)> {
    cases.iter().find_map(|case| {
        let mut entries = case.vars.entries()?.iter();
        let (k, v) = entries.find(|(k, _)| k.text() == Some(name))?;
        Some((case.input.clone(), k.line, v))
    })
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

/// The name of a file of variables without `../vars/`, which leads back to the
/// directory where Ansible looks first.
fn from_vars(file: &Arg) -> Arg {
    let raw = match file.scalar() {
        Some(Scalar::Str(s) | Scalar::Template(s)) => s.trim(),
        _ => return file.clone(),
    };
    let name = raw.strip_prefix("../vars/");
    let name = name.or_else(|| raw.strip_prefix("{{ role_path }}/vars/"));
    name.map_or_else(|| file.clone(), Arg::string)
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
                    && let Some(file) = file_in(&mut args)
                {
                    let cases = match Name::of(&file) {
                        Ok(name) => self.cases(&name),
                        Err(_) => self
                            .rules(n, &file)
                            .map_or_else(|_| Vec::new(), |(_, rules, _)| self.files_of(&rules)),
                    };
                    out.extend(cases.into_iter().map(|c| (c.input, c.vars)));
                }
                todo.push(v);
            }
        }
        out
    }

    /// The names that the tasks below `node` set with `register` and
    /// `set_fact`, and those that they set with `include_vars`.
    pub(crate) fn names_below(&self, node: &Node) -> (Vec<String>, Vec<String>) {
        let mut set = Vec::new();
        names_set(node, &mut set);
        let mut included = Vec::new();
        for (_, vars) in self.included_vars(node) {
            included.extend(names_of(&vars).map(str::to_owned));
        }
        (set, included)
    }

    /// Adds the names that the tasks below `node` set to `out`, and notes them
    /// for the later plays.
    pub(crate) fn sets(&self, node: &Node, out: &mut Vec<String>) {
        let (set, included) = self.names_below(node);
        self.project.sets(&Facts {
            set: set.iter().cloned().collect(),
            included: included.iter().cloned().collect(),
        });
        out.extend(set);
        out.extend(included);
    }

    /// Notes what the task or the block `node` changes: the names that it
    /// sets, and those that have another value only inside of it. The tasks
    /// of a block note their own.
    pub(crate) fn note_changes(&mut self, node: &Node) {
        if node.get("block").is_none() {
            let (set, included) = self.names_below(node);
            let file = BTreeSet::from([self.input.path.to_string()]);
            let setters = set.iter().chain(&included);
            let setters = setters.map(|name| (name.clone(), file.clone())).collect();
            self.sets_since(&setters);
            self.changes.add(&Changes {
                setters,
                ..Changes::default()
            });
            self.changes.facts.set.extend(set);
            self.changes.facts.included.extend(included);
        }
        let mut names: Vec<String> = node
            .get("vars")
            .map_or_else(Vec::new, |vars| names_of(vars).map(str::to_owned).collect());
        // The variables of include_role and include_tasks win over set_fact.
        if !crate::play::evaluated_once(node) {
            self.changes.weak.extend(names.iter().cloned());
        } else if crate::play::include_of(node) == Some("include_role") {
            self.changes.within.extend(names.iter().cloned());
        }
        let mut keys = node.entries().unwrap_or_default().iter();
        let looped = keys.any(|(key, _)| {
            let key = key.text().unwrap_or_default();
            key == "loop" || key.starts_with("with_")
        });
        if looped {
            let name = node.get("loop_control").and_then(|c| c.get("loop_var"));
            let name = name.and_then(Node::text).unwrap_or("item");
            names.push(name.to_owned());
        }
        if !names.is_empty() {
            let words = self.file_words(node);
            for name in names {
                self.changes.hides(&name, &words);
            }
        }
    }

    /// `include_vars`: the variables of the files as a `values` block.
    pub(crate) fn include_vars(
        &mut self,
        node: &Node,
        file: &Arg,
        inh: &Inherit,
        when: &Typed,
        looped: bool,
    ) -> Result<Vec<Item>, Reason> {
        let selected = self.settable(node, inh, looped, "include_vars")?;
        if inh.ignore_errors.is_some() {
            return Err("include_vars with ignore_errors is not converted: a scenario ends where a system has no variables".into());
        }
        if when.constant() != Some(true) || Name::of(&from_vars(file)).is_err() {
            return self.chosen_vars(node, file, inh, when, selected);
        }
        let name = Name::of(&from_vars(file))?;
        let cases = self.cases(&name);
        let choice = match &name {
            Name::Literal(file) if cases.is_empty() => {
                return Err(format!("include_vars names {file}, which is not in vars/"));
            }
            Name::System { .. } if cases.is_empty() => {
                return Err(
                    "include_vars finds no file in vars/ for a system that the converter knows"
                        .into(),
                );
            }
            Name::Literal(_) => Choice::One,
            Name::System { fact, .. } => {
                let t = self.expr(fact, None, node.line)?;
                if !matches!(t.ty, Ty::Family | Ty::Distribution) {
                    return Err(FACT_IS_SET.into());
                }
                Choice::Match(t.code)
            }
        };
        let literal = match &name {
            Name::Literal(file) => Some(file.as_str()),
            Name::System { .. } => None,
        };
        self.of_this_role(&cases, literal)?;
        self.unused(&name, &cases, node.line);
        self.block_of(node, inh, &cases, &choice, selected)
    }

    /// An error if a role that calls this one has a file of variables too,
    /// which Ansible takes before one beside the tasks.
    fn of_this_role(&mut self, cases: &[Case], literal: Option<&str>) -> Result<(), Reason> {
        let dirs = self.vars_dirs();
        for case in cases {
            let path = PathBuf::from(&*case.input.path);
            // A fact can choose a directory too. The nearest place counts.
            let below = dirs.iter().filter_map(|dir| path.strip_prefix(dir).ok());
            let below = below.min_by_key(|name| name.components().count());
            let name = below.unwrap_or(&path).to_string_lossy();
            let name = literal.map_or_else(|| name.into_owned(), str::to_owned);
            crate::sources::not_of_a_caller(self, "vars", &name, &path)?;
        }
        Ok(())
    }

    /// Whether the task includes variables from the first file that exists.
    pub(crate) fn chooses_vars(&self, node: &Node) -> bool {
        let entries = node.entries().unwrap_or_default().iter();
        let mut vars =
            entries.filter(|(k, _)| k.text().and_then(modules::short_name) == Some("include_vars"));
        vars.any(|(_, v)| by_system::loops(node, &Arg::of(v.get("file").unwrap_or(v))))
    }

    /// The directories where Ansible looks for files of variables.
    fn vars_dirs(&self) -> Vec<PathBuf> {
        let dirs = self.search();
        let both = dirs.iter().flat_map(|d| [d.join("vars"), d.clone()]);
        both.collect()
    }

    /// The files that the task `node` chooses from.
    fn rules(&self, node: &Node, file: &Arg) -> Result<(bool, Vec<Rule>, Vec<String>), Reason> {
        if let Some(name) = file.literal_text() {
            let rule = Rule::always(name.trim());
            return Ok((false, vec![rule], Vec::new()));
        }
        let file = &from_vars(file);
        let names = Names::of(node, file).ok_or("include_vars is converted only for files that facts of the system choose: write the other variables into vars or give them as parameters")??;
        let dirs = self.vars_dirs();
        let (rules, unknown) = names.rules(&dirs, node.get("when"))?;
        Ok((names.skip, rules, unknown))
    }

    fn files_of(&self, rules: &[Rule]) -> Vec<Case> {
        let load = |rule: &Rule| {
            let path = source_file(&self.search(), "vars", &rule.file)?;
            let (input, vars) = self.project.load(&path)?;
            Some(Case {
                system: None,
                input,
                vars,
            })
        };
        rules.iter().filter_map(load).collect()
    }

    /// `include_vars` with a condition, or with a file that more than one
    /// fact chooses.
    fn chosen_vars(
        &mut self,
        node: &Node,
        file: &Arg,
        inh: &Inherit,
        when: &Typed,
        selected: bool,
    ) -> Result<Vec<Item>, Reason> {
        if by_system::FACTS.iter().any(|f| self.lookup(f).is_some()) {
            return Err(FACT_IS_SET.into());
        }
        let (skip, rules, unknown) = self.rules(node, file)?;
        let cases = self.files_of(&rules);
        if let Some(Ok(names)) = Names::of(node, &from_vars(file)) {
            crate::sources::not_only_of_a_caller(self, "vars", &names, &rules, node)?;
        }
        if rules.is_empty() && skip {
            if !unknown.is_empty() {
                self.unknown_files(node.line, &unknown);
            }
            return Ok(Vec::new());
        }
        if cases.is_empty() || cases.len() != rules.len() {
            return Err(
                "include_vars finds no file in vars/ for a system that the converter knows".into(),
            );
        }
        if let Some(Ok(names)) = Names::of(node, file)
            && by_system::looks_first(node, file, &names, &self.vars_dirs())
        {
            self.note(node.line, by_system::LOOKS_FIRST.to_owned());
        }
        self.of_this_role(&cases, file.literal_text().map(str::trim))?;
        let mut out = Vec::new();
        let guard = guard(node, &rules, "include_vars").filter(|_| !skip);
        let whole = guard.is_some() || rules.last().is_some_and(Rule::whole);
        if let Some(guard) = guard {
            let (known, vars) = (self.st.known.clone(), self.st.vars.clone());
            out = self.task(&guard, node.line + 1, inh)?;
            self.st.known = known;
            self.st.vars = vars;
        }
        if !unknown.is_empty() {
            self.unknown_files(node.line, &unknown);
        }
        let steady = inh.when.is_empty() && node.get("when").is_some_and(only_facts);
        let choice = Choice::Rules {
            steady,
            rules,
            whole,
            outside: [inh.known.as_slice(), when.no.as_slice()].concat(),
            when: Box::new(when.clone()),
        };
        out.extend(self.block_of(node, inh, &cases, &choice, selected)?);
        Ok(out)
    }

    /// The `values` block with the variables of the files.
    fn block_of(
        &mut self,
        node: &Node,
        inh: &Inherit,
        cases: &[Case],
        choice: &Choice,
        selected: bool,
    ) -> Result<Vec<Item>, Reason> {
        let mut waiting = self.included_names(cases)?;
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
        // Where the condition of that task was false, the file wins.
        let partly = |name: &&String| matches!(self.lookup(name), Some(Found::Bound(b)) if b.partly && !self.st.included.contains(&b.ident));
        if let Some(name) = waiting.iter().find(partly) {
            return Err(format!(
                "include_vars sets {name}, which a task before it sets under a condition: give one of them another name"
            ));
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
        if waiting.is_empty() && matches!(choice, Choice::Match(_)) {
            return Err("a task set every variable of include_vars before, and those values win: what is left is the error on a system without a file, so write fail with a condition for it".into());
        }
        let names = waiting.clone();
        let taken = self.st.takes.len();
        let out = self.included_values(waiting, cases, choice);
        // The role sets them itself, whatever its caller has, unless the task
        // has a condition.
        let always = match choice {
            Choice::Rules { when, .. } => when.constant() == Some(true),
            _ => true,
        };
        for take in self.st.takes[taken..].iter_mut().filter(|_| always) {
            if names.contains(&take.name) && take.give == Give::Value {
                take.give = Give::Nothing;
            }
        }
        if out.is_empty() {
            return Ok(Vec::new());
        }
        self.untagged(node.line, &out, selected, inh);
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
        mut waiting: Vec<String>,
        cases: &[Case],
        choice: &Choice,
    ) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        self.st.pending = waiting.iter().cloned().collect();
        while !waiting.is_empty() {
            let count = waiting.len();
            let mut rest = Vec::new();
            for name in waiting {
                let before = self.st.clone();
                match self.included_value(&name, cases, choice) {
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
                        let ident = match place_of(&name, cases) {
                            Some((input, line, _)) => {
                                self.reading(&input, |p| p.fresh(&name, line, "variable"))
                            }
                            None => self.free_ident(&name),
                        };
                        let absent = t.absent.clone();
                        let mut binding = Binding::fact(ident.clone(), t);
                        binding.absent = absent;
                        binding.partly = matches!(choice, Choice::Rules { when, .. } if when.constant() != Some(true));
                        self.bind(&name, binding);
                        self.st.included.insert(ident.clone());
                        if matches!(choice, Choice::Rules { steady: true, .. }) {
                            self.st.steady.insert(ident.clone());
                        }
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
        let Some((input, line, value)) = place_of(name, cases) else {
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
        choice: &Choice,
    ) -> Result<(Value, Typed, Reads), Reason> {
        let mut reads = Vec::new();
        let subject = match choice {
            Choice::One => {
                let case = &cases[0];
                let node = case.vars.get(name).ok_or("the file does not have it")?;
                let arg = Arg::of(node);
                let (value, t) = self.reading(&case.input, |p| p.value(name, &arg, node.line))?;
                self.fixed_reads(&arg, &mut reads)?;
                return Ok((value, t, reads));
            }
            Choice::Match(subject) => subject,
            Choice::Rules { .. } => {
                let t = self.first_value(name, cases, choice, &mut reads)?;
                return Ok((t.to_value(), t, reads));
            }
        };
        let mut values: Vec<(&'static str, Typed)> = Vec::new();
        for case in cases {
            let t = match case.vars.get(name) {
                Some(node) => {
                    let arg = Arg::of(node);
                    let t = self
                        .reading(&case.input, |p| p.plain_or_null(name, &arg, node.line))
                        .map_err(|r| at_case(r, case))?;
                    self.fixed_reads(&arg, &mut reads)?;
                    t
                }
                // The system without the variable keeps the value from before.
                None => match self.lookup(name) {
                    Some(Found::Bound(b)) => {
                        reads.extend(self.reads_of(&b.ident));
                        self.bound(&b)
                    }
                    // Ansible fails only a task that reads it.
                    _ => Typed::nothing(name),
                },
            };
            values.push((case.system.unwrap_or_default(), t));
        }
        let mut types = values.iter().filter(|(_, t)| !t.is_nothing());
        let first = types.next().map_or(Ty::Empty, |(_, t)| t.ty.clone());
        let ty = types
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
        let undefined = |t: &Typed| matches!(t.absent, Absent::Undefined(_));
        let absent = if values.iter().any(|(_, t)| undefined(t)) {
            Absent::Undefined(name.to_owned())
        } else {
            Absent::Never
        };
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
            absent,
            secret,
            given,
            ..Typed::new("", ty, level::ATOM)
        };
        Ok((Value::Match(subject.to_owned(), groups), t, reads))
    }

    /// The value of one variable from the first file whose condition is true.
    fn first_value(
        &mut self,
        name: &str,
        cases: &[Case],
        choice: &Choice,
        reads: &mut Reads,
    ) -> Result<Typed, Reason> {
        let Choice::Rules {
            rules,
            whole,
            outside,
            when,
            ..
        } = choice
        else {
            return Err("the file does not have it".into());
        };
        let line = cases[0].vars.line;
        // The value from before, where the condition of the task is true, and
        // where it is false. The condition can say that there is one.
        let (before, elsewhere) = match self.lookup(name) {
            Some(Found::Bound(b)) => {
                reads.extend(self.reads_of(&b.ident));
                let inside = std::mem::replace(&mut self.st.known, outside.clone());
                let elsewhere = self.bound(&b);
                self.st.known = inside;
                (self.bound(&b), elsewhere)
            }
            Some(Found::Value(_)) => {
                return Err("it has another value in other tasks".into());
            }
            Some(Found::Hidden(reason)) => return Err(reason),
            // The caller of the module or the inventory has one where the
            // condition is false.
            None if when.constant() != Some(true)
                && (self.hint(name).is_some() || self.project.in_inventory(name)) =>
            {
                let inside = std::mem::replace(&mut self.st.known, outside.clone());
                let elsewhere = self.expr(&crate::jinja::Expr::Name(name.to_owned()), None, line);
                self.st.known = inside;
                let elsewhere = elsewhere?;
                (elsewhere.clone(), elsewhere)
            }
            None => (Typed::nothing(name), Typed::nothing(name)),
        };
        // Files with the same value share a condition. Those from one place of
        // the list can move in front of each other, because a system has only
        // one of them.
        let mut groups: Vec<(Vec<&Rule>, Typed)> = Vec::new();
        for (case, rule) in cases.iter().zip(rules) {
            let t = match case.vars.get(name) {
                Some(node) => {
                    let arg = Arg::of(node);
                    let t = self
                        .reading(&case.input, |p| p.plain_or_null(name, &arg, node.line))
                        .map_err(|r| at_case(r, case))?;
                    self.fixed_reads(&arg, reads)?;
                    t
                }
                None => before.clone(),
            };
            let last = groups.len().saturating_sub(1);
            let same = |(at, (all, v)): &(usize, &mut (Vec<&Rule>, Typed))| {
                v.code == t.code && (*at == last || all.iter().any(|r| r.place == rule.place))
            };
            match groups.iter_mut().enumerate().find(same) {
                Some((_, (all, _))) => all.push(rule),
                None => groups.push((vec![rule], t)),
            }
        }
        let differ = "its values have different types in the files of the systems";
        let last = if *whole { groups.pop() } else { None };
        let mut out = last.map_or_else(|| before.clone(), |(_, t)| t);
        for (rules, t) in groups.into_iter().rev() {
            if t.code != out.code {
                let test = self.cond(&Arg::string(&by_system::condition(&rules)), line)?;
                out = chosen(&test, t, out).ok_or(differ)?;
            }
        }
        if when.constant() != Some(true) {
            out = if out.code == elsewhere.code {
                elsewhere
            } else {
                chosen(when, out, elsewhere).ok_or(differ)?
            };
        }
        match &out.ty {
            Ty::Empty => Err("an empty list is not converted: its elements have no type".into()),
            Ty::List(t) if t.is_scalar() => Ok(out),
            t if t.is_scalar() => Ok(out),
            _ => Err(
                "only texts, numbers, Booleans and lists of them can differ by the system".into(),
            ),
        }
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
        let (
            Name::System {
                before,
                after,
                lower,
                ..
            },
            Some(first),
        ) = (name, cases.first())
        else {
            return;
        };
        let start = before.rsplit('/').next().unwrap_or_default();
        let dir = Path::new(&*first.input.path).parent();
        let entries = dir.and_then(|d| disk::read_dir(d).ok());
        let mut names: Vec<String> = entries
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.starts_with(start) && n.ends_with(after.as_str()))
            .filter(|n| !matches!(n.as_str(), "main.yml" | "main.yaml"))
            // The names of Ansible start with a capital letter, mostly.
            .filter(|n| *lower || n[start.len()..].starts_with(char::is_uppercase))
            // Another task can have the file of a system that is known.
            .filter(|n| !by_system::known_system(&n[start.len()..]))
            .filter(|n| {
                cases
                    .iter()
                    .all(|c| Path::new(&*c.input.path).file_name() != Some(n.as_ref()))
            })
            .collect();
        names.sort();
        if !names.is_empty() {
            self.unknown_files(line, &names);
        }
    }

    fn unknown_files(&mut self, line: usize, names: &[String]) {
        self.note(line, by_system::left_out(names));
    }
}

/// `then` where `test` is true, and else `other`. Both can be a variable that
/// no file gives a value.
pub(crate) fn chosen(test: &Typed, then: Typed, other: Typed) -> Option<Typed> {
    if matches!(then.absent, Absent::Undefined(_)) {
        // The value stands behind the `if`, which can be null.
        let opposite = test.negated();
        if matches!(other.absent, Absent::Undefined(_)) {
            let ty = if then.code == "null" {
                other.ty.clone()
            } else {
                then.ty.same(&other.ty)?
            };
            let code = format!(
                "{} if {} else {}",
                then.at(level::ELSE),
                test.at(level::ELSE),
                other.at(level::IF)
            );
            return Some(Typed {
                absent: then.absent,
                secret: test.secret || then.secret || other.secret,
                ..Typed::new(code, ty, level::IF)
            });
        }
        return replaced(&opposite, other, then);
    }
    replaced(test, then, other)
}
