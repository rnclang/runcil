//! Values that a module gives to its caller.
//!
//! Ansible shares what a role sets with every later task of the host. A
//! module of Runcil keeps its names, and its caller reads only what the module
//! declares as an output. Which names these are depends on files that are
//! converted after the module, so the conversion runs again when a file reads
//! a name that a module before it keeps.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::Error;
use crate::jinja::Expr;
use crate::play::{Binding, Found, Inherit, Play, ident};
use crate::roles::{Module, Project};
use crate::source::Step;
use crate::typed::{Absent, Given, Ty, Typed, level};
use crate::yaml::Node;

/// A variable with the file of the module that sets it.
type Name = (PathBuf, String);

/// The names that modules publish.
pub(crate) type Names = BTreeSet<Name>;

/// An output of a module.
#[derive(Debug, Clone)]
pub(crate) struct Output {
    /// The variable of Ansible.
    name: String,
    /// Its name in the output record.
    pub(crate) field: String,
    /// The expression in the module.
    pub(crate) code: String,
    ty: Ty,
    given: Given,
    /// Every run of the module gives the same value.
    fixed: bool,
}

impl Output {
    /// The variable, if another run of the module can give it another value.
    pub(crate) fn of_a_run(&self) -> Option<&String> {
        (!self.fixed).then_some(&self.name)
    }
}

/// Converts until no file reads a name that a module could still publish. A
/// value that passes through several modules needs an attempt for each. An
/// attempt that fails or converts less than the one before is not used.
pub(crate) fn settle<T>(
    mut attempt: impl FnMut(&Names) -> Result<(T, Names), Error>,
    gaps: impl Fn(&T) -> usize,
) -> Result<(T, Names), Error> {
    let mut names = Names::new();
    let (mut best, mut wanted) = attempt(&names)?;
    loop {
        let more: Names = names.union(&wanted).cloned().collect();
        if more.len() == names.len() {
            return Ok((best, names));
        }
        match attempt(&more) {
            Ok((next, others)) if gaps(&next) <= gaps(&best) => {
                (best, wanted, names) = (next, others, more);
            }
            _ => return Ok((best, names)),
        }
    }
}

/// Whether a module can have an output of this type.
fn simple(ty: &Ty) -> bool {
    match ty {
        Ty::Str | Ty::Int | Ty::Bool | Ty::Float => true,
        Ty::List(element) => simple(element),
        _ => false,
    }
}

impl Play<'_> {
    /// The outputs of the module that this file becomes, for the names that a
    /// file outside of it reads. The module has a value for each of them in
    /// every run that invokes it.
    pub(crate) fn outputs(&mut self, path: &Path, sets: &[String]) -> Vec<Output> {
        // A run of other tags leaves tasks of the module out.
        if self.st.tagged || self.st.never {
            return Vec::new();
        }
        let facts = self.changes.facts.set.iter();
        let names: BTreeSet<String> = sets.iter().chain(facts).cloned().collect();
        let mut out: Vec<Output> = Vec::new();
        for name in names {
            if !self.project.publishes(path, &name) {
                continue;
            }
            if let Some((ty, given, code)) = self.output(&name) {
                let fixed = self.st.fixed_facts.contains(&code);
                // Two variables, such as x and _x, can give one identifier.
                let base = ident(&name);
                let mut field = base.clone();
                let mut n = 1;
                while out.iter().any(|o| o.field == field) {
                    n += 1;
                    field = format!("{base}_{n}");
                }
                out.push(Output {
                    name,
                    field,
                    code,
                    ty,
                    given,
                    fixed,
                });
            }
        }
        out
    }

    fn output(&mut self, name: &str) -> Option<(Ty, Given, String)> {
        let b = match self.lookup(name)? {
            Found::Bound(b) => b,
            Found::Hidden(reason) => {
                // A module inside this one has the value.
                self.project.ask(&reason, false);
                self.project.ask(&reason, true);
                return None;
            }
            Found::Value(_) => return None,
        };
        // Without `fact` it is a variable of the role and no result of a task.
        if !b.fact
            || b.secret
            || b.partly
            || b.on_request
            || self.st.protected.contains(&b.ident)
            || self.st.private.contains(&b.ident)
            || self.st.unshown.contains(&b.ident)
            || self.st.included.contains(&b.ident)
        {
            return None;
        }
        // Of a result only the decision leaves the module, and no output of
        // a program.
        if matches!(b.ty, Ty::Result(_)) {
            let read = Expr::Attr(Box::new(Expr::Name(name.to_owned())), "changed".into());
            let changed = self.expr(&read, Some(&Ty::Bool), 0).ok()?;
            if changed.secret || changed.absent != Absent::Never {
                return None;
            }
            let code = format!("{{changed: {}}}", changed.code);
            return Some((Ty::Decision, Given::default(), code));
        }
        let value = self.bound(&b);
        if value.absent != Absent::Never || !(simple(&value.ty) || value.ty == Ty::Decision) {
            return None;
        }
        Some((value.ty, value.given, value.code))
    }

    /// Remembers the names whose value is the result of a task at the end of
    /// the file. The results that a module in it keeps are there already.
    pub(crate) fn note_results(&mut self, sets: &[String]) {
        let names: Vec<String> = sets.iter().chain(&self.results).cloned().collect();
        for name in names {
            if let Some(Found::Bound(b)) = self.lookup(&name) {
                if matches!(b.ty, Ty::Result(_) | Ty::Decision) {
                    self.results.insert(name);
                } else {
                    self.results.remove(&name);
                }
            }
        }
    }

    /// Notes that a file reads whether the task behind this result changed
    /// something, if a module before it keeps the result.
    pub(crate) fn wants_decision(&mut self, result: &Expr) {
        let Expr::Name(name) = result else { return };
        let reason = match self.lookup(name) {
            Some(Found::Hidden(reason)) => Some(reason),
            None => self.foreign(name),
            Some(_) => None,
        };
        if let Some(reason) = reason {
            self.project.ask(&reason, true);
        }
    }

    /// Notes all names that the task `node` reads and a module before it
    /// keeps, if it was not converted because of one. The conversion of a text
    /// stops at the first of them, and each new name costs an attempt.
    pub(crate) fn wants_all(&mut self, node: &Node, reason: &str) {
        if !self.project.offered(reason) {
            return;
        }
        let words = self.file_words(node);
        let decides = ["changed", "change"].iter().any(|w| words.contains(*w));
        for name in words {
            let other = match self.lookup(&name) {
                Some(Found::Hidden(other)) => Some(other),
                None => self.foreign(&name),
                Some(_) => None,
            };
            if let Some(other) = other {
                self.project.wants(&other);
                if decides {
                    self.project.ask(&other, true);
                }
            }
        }
    }

    /// Whether every run that reaches the step behind this one has invoked
    /// the module, once.
    pub(crate) fn always_runs(inh: &Inherit, when: &Typed, repeated: bool) -> bool {
        when.constant() == Some(true)
            && !repeated
            && !inh.hook
            && !inh.handler
            && !inh.hidden
            && inh.tags.is_empty()
    }

    /// Binds the outputs of `module` to the names that they have in Ansible.
    /// They win over other variables, as every value that a task sets.
    pub(crate) fn receives(&mut self, module: &Module, step: &mut Step, hidden: bool) {
        if module.outputs.is_empty() {
            return;
        }
        let result = self.free_ident(&format!("{}_result", ident(&module.name)));
        for output in &module.outputs {
            let code = format!("{result}.output.{}", output.field);
            // A sensitive invocation protects every output. Let the usual
            // checks reject a public use where it actually occurs.
            let value = Typed {
                secret: hidden,
                given: output.given.clone(),
                ..Typed::new(code.clone(), output.ty.clone(), level::ATOM)
            };
            if output.fixed {
                self.st.fixed_facts.insert(code.clone());
            }
            self.bind(&output.name, Binding::fact(code, value));
        }
        step.alias = Some(result);
    }
}

impl Project {
    /// Lets the modules publish these names.
    pub(crate) fn publish(&self, names: &Names) {
        self.names.borrow_mut().published.clone_from(names);
    }

    fn publishes(&self, path: &Path, name: &str) -> bool {
        let key = (path.to_owned(), name.to_owned());
        self.names.borrow().published.contains(&key)
    }

    /// Whether some module publishes a variable with this name.
    pub(crate) fn publishes_any(&self, name: &str) -> bool {
        let names = self.names.borrow();
        names.published.iter().any(|(_, n)| n == name)
    }

    /// Whether a module could publish the value that is hidden for this
    /// reason. The text around the name can follow the reason.
    pub(crate) fn offered(&self, reason: &str) -> bool {
        let names = self.names.borrow();
        names.offered.keys().any(|known| reason.starts_with(known))
    }

    /// Remembers that the module `path` could publish `name`, which is hidden
    /// for this reason. The reason goes with the name into other modules. Of
    /// the result of a task it publishes only the decision.
    pub(crate) fn offers(&self, reason: &str, path: &Path, name: &str, result: bool) {
        let mut names = self.names.borrow_mut();
        let entry = names.offered.entry(reason.to_owned()).or_default();
        entry.insert(((path.to_owned(), name.to_owned()), result));
    }

    /// Notes that a file reads a value that is hidden for this reason.
    pub(crate) fn wants(&self, reason: &str) {
        self.ask(reason, false);
    }

    fn ask(&self, reason: &str, decision: bool) {
        let names = &mut *self.names.borrow_mut();
        let offered = names.offered.get(reason).into_iter().flatten();
        let fitting = offered.filter(|(_, result)| *result == decision);
        names.wanted.extend(fitting.map(|(name, _)| name.clone()));
    }

    /// The names of modules that other files read.
    pub(crate) fn wanted(&self) -> Names {
        self.names.borrow().wanted.clone()
    }
}

/// What the files of a project publish and read.
#[derive(Default)]
pub(crate) struct Exchange {
    published: Names,
    /// The names that modules could publish, by the reason that hides them.
    /// The flag stands for the result of a task.
    offered: HashMap<String, BTreeSet<(Name, bool)>>,
    wanted: Names,
}
