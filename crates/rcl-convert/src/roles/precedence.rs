//! Which of several values of a variable wins, where a role or a file of tasks
//! gets one of them, and which defaults a role gives to the whole play.

use super::*;
use crate::plays::Facts;

/// A variable of a role that the play gets too.
#[derive(Debug, Clone)]
pub(crate) struct Shared {
    role: String,
    /// It stands in the `vars` of the role, and wins over the play. A default
    /// loses against every other value.
    vars: bool,
    /// The shape of the value, if it reads no other variable.
    shape: Option<String>,
    /// The play gets it only when a task runs, and not from its start.
    late: bool,
}

/// The variables that the play gets from a module.
pub(crate) type Published = BTreeMap<String, Shared>;

/// Whether the variables `all` of a role have a default for `name`.
pub(super) fn has_default(all: &Published, name: &str) -> bool {
    all.get(name).is_some_and(|shared| !shared.vars)
}

/// Whether `all` have another value for `name` than the constant `shape`.
pub(super) fn differs(all: &Published, name: &str, shape: Option<&str>) -> bool {
    all.get(name)
        .is_some_and(|shared| shape.is_none() || shared.shape.as_deref() != shape)
}

/// Adds `more`, which Ansible reads later. Defaults lose against `vars`.
fn share_more(all: &mut Published, more: Published) {
    for (name, one) in more {
        if one.vars || all.get(&name).is_none_or(|before| !before.vars) {
            all.insert(name, one);
        }
    }
}

/// The variables that win over the `vars` of every task inside of the call:
/// the parameters of a role, and the `vars` of a dynamic include.
fn strong_names(node: &Node, names: &[String]) -> Vec<String> {
    if crate::play::evaluated_once(node) {
        return names.iter().cloned().chain(loop_name(node)).collect();
    }
    if crate::play::include_of(node).is_some() {
        return Vec::new();
    }
    let weak = own_names(node);
    let names = names.iter().filter(|name| !weak.contains(name));
    names.cloned().collect()
}

impl Play<'_> {
    /// The `vars` of the task, the block or the import `node`, without those
    /// that lose against the variables of an include around it.
    pub(crate) fn winning(&self, node: &Node, mut vars: Vec<(String, Arg)>) -> Vec<(String, Arg)> {
        if !crate::play::evaluated_once(node) {
            vars.retain(|(name, _)| !self.placed.contains(name));
        }
        vars
    }

    /// An error if a variable that the call gives to `module` has another
    /// value in the `vars` of a task inside. Ansible takes the given one, and
    /// the module that of the task.
    pub(super) fn keeps_strong(
        &self,
        module: &Module,
        names: &[String],
        node: &Node,
    ) -> Result<(), Reason> {
        let own = strong_names(node, names);
        let entry = crate::play::include_of(node).is_none();
        let dynamic = crate::play::evaluated_once(node);
        let changes = &module.changes;
        let lost = |name: &&String| {
            changes.yields(name)
                || entry && changes.within.contains(*name)
                || dynamic && changes.params.contains(*name)
        };
        let around = self.placed.iter().filter(|name| !names.contains(name));
        let around = around.filter(|name| changes.yields(name) || changes.params.contains(*name));
        match own.iter().find(lost).or(around.min()) {
            Some(name) => Err(format!(
                "{name} is given to {}, and a task inside has another value for it in vars or from include_vars: Ansible takes the given one there. Give one of them another name",
                module.name
            )),
            None => Ok(()),
        }
    }

    /// What the tasks set before this place, in earlier plays and modules and
    /// in this file.
    pub(super) fn set_before(&self) -> Facts {
        let mut before = self.project.facts();
        before.add(&self.changes.facts);
        before
    }

    /// Notes that the handlers of a role wait for several calls: Ansible runs
    /// them once, with the variables of the last call.
    pub(super) fn note_last_call(
        &mut self,
        module: &Module,
        names: &[String],
        looped: bool,
        line: usize,
    ) {
        let late = module.late.iter().filter(|late| late.role == module.name);
        let read: HashSet<&String> = late.flat_map(|late| &late.names).collect();
        let before = self.called.insert(module.key.clone(), HashSet::new());
        let again = before.is_some() || looped;
        let given = before.into_iter().flatten().chain(names.iter().cloned());
        let given: HashSet<String> = given.collect();
        let name = read.into_iter().filter(|name| given.contains(*name)).min();
        if let Some(name) = name.filter(|_| module.gives && module.role && again) {
            let text = format!(
                "a handler of the role {} reads {name}, which each call gives: it runs here for each call that notifies it, with the value of this call, and in Ansible once, with that of the last call",
                module.name
            );
            self.repeated_handlers.insert(module.key.clone());
            self.note(line, text);
        }
        self.called.insert(module.key.clone(), given);
        for (role, name) in &module.waits {
            let again = self.waits.insert(role.clone(), name.clone()).is_some() || looped;
            if again && self.repeated_handlers.insert(role.clone()) {
                let text = format!(
                    "the role {name} runs more than once: its handlers run here for each call that notifies them, and in Ansible once at the end"
                );
                self.note(line, text);
            }
        }
    }

    /// An error if the `vars` of a block or an import around the call have
    /// another value of a variable than the `vars` of a role in `module`. Those
    /// of the block win in Ansible, and the module does not know them.
    pub(super) fn keeps_around(
        &self,
        module: &Module,
        names: &[String],
        inh: &Inherit,
    ) -> Result<(), Reason> {
        let mut around = inh.vars.iter().map(|(name, _)| name);
        match around.find(|name| !names.contains(name) && module.changes.vars.contains(*name)) {
            Some(name) => Err(format!(
                "{name} stands in the vars of a block or an import around {}, and in the vars of a role there: Ansible takes the one from outside. Give one of them another name",
                module.name
            )),
            None => Ok(()),
        }
    }

    /// The call has its own events. A protected task inside the module cannot
    /// hide arguments there. Check forwarded parameters and defaults too.
    pub(super) fn protect_call(&mut self, module: &Module, inh: &Inherit, line: usize) -> bool {
        // A task can give a parameter a literal or bind it to a variable
        // with a different name. Only the inputs of that local binding
        // belong to the enclosing scope.
        let inputs_of = |names| {
            let mut read = self.reached(names);
            read.retain(|name| {
                !self.st.vars.iter().any(|(local, _)| local == name)
                    || !matches!(self.lookup(name), Some(Found::Value(_)))
            });
            read
        };
        let protected = |take: &&Take| {
            take.give != Give::Secret
                && (module.protects.contains(&take.name)
                    || !self.protects.is_empty()
                        && inputs_of(vec![take.name.clone()])
                            .iter()
                            .any(|name| self.protects.contains(name)))
        };
        let mut names: Vec<_> = module
            .takes
            .iter()
            .filter(protected)
            .map(|t| t.name.as_str())
            .collect();
        let inputs = inputs_of(module.protects.iter().cloned().collect());
        self.protects.extend(inputs);
        if inh.hidden || names.is_empty() {
            return inh.hidden;
        }
        names.dedup();
        self.note(line, format!(
            "a task with no_log reads or sets these arguments of {}: {}. Adding sensitive: true hides all arguments and the result of this call",
            module.name,
            names.join(", ")
        ));
        true
    }

    /// An error if `module`, which was converted for this call, reads a
    /// variable that only this file knows to have another value.
    pub(super) fn knows_the_same(&self, module: &Module) -> Result<(), Reason> {
        let mut asked = module.asked.iter();
        match asked.find(|(name, out)| self.cannot_give(name) != *out) {
            Some((name, _)) => Err(self.foreign(name).unwrap_or_else(|| {
                format!(
                    "{name} can have another value in the module {} than here: write it into the vars of the play",
                    module.name
                )
            })),
            None => Ok(()),
        }
    }

    /// Notes the variables that the whole play has after the call `node` of
    /// `module`. The first defaults become parameters of this file. `runs`
    /// says that the call stands in every run.
    pub(super) fn publishes(&mut self, module: &Module, node: &Node, runs: bool) {
        let mut all = module.published.clone();
        let open = match crate::play::evaluated_once(node) {
            true => exposes(node),
            // The play has those of its own imports from the start. A role
            // on which another one depends is as private as that one.
            false => {
                let import = crate::play::include_of(node).is_some();
                self.role.is_some() && module.role && import && !hides(node)
            }
        };
        if open {
            share_more(&mut all, module.exports.clone());
        }
        // What the call itself gives ends with it.
        let given = std::mem::take(&mut self.st.vars);
        let item = self.st.item.take();
        let dynamic = crate::play::evaluated_once(node);
        all.values_mut().for_each(|shared| shared.late |= dynamic);
        for (
            name,
            Shared {
                role, shape, vars, ..
            },
        ) in all.iter().filter(|(_, s)| s.late)
        {
            let what = if *vars {
                "stands in the vars"
            } else {
                "is a default"
            };
            let reason = format!(
                "{name} {what} of the role {role}, which the play gets when the role runs: write it into the vars of the play"
            );
            if *vars {
                if !self.role_vars.contains(name) {
                    self.over.entry(name.clone()).or_insert(reason);
                }
                continue;
            }
            if self.project.in_inventory(name) {
                continue;
            }
            match self.lookup(name) {
                Some(Found::Bound(b)) => {
                    let take = self.st.takes.iter().find(|take| take.ident == b.ident);
                    let taken = take.filter(|take| take.default.is_some() || take.nullable);
                    // This call can make it a default of the whole file.
                    let same = |from: &DefaultOf| from.shape.is_some() && from.shape == *shape;
                    let here = open && runs && !self.can_miss(&b.ident);
                    let known = |take: &Take| here && take.origin.as_ref().is_none_or(same);
                    if taken.is_some_and(|take| !known(take)) {
                        self.unsure.entry(b.ident).or_insert(reason);
                    }
                }
                Some(_) => {}
                None if self.outer.hints.contains_key(name) => {}
                None => {
                    self.under.entry(name.clone()).or_insert(reason);
                }
            }
        }
        self.st.vars = given;
        self.st.item = item;
        share_more(&mut self.published, all);
    }

    /// The variables of the role that this file is, over those of the roles on
    /// which it depends.
    pub(super) fn exports(&self, role: &Role) -> Published {
        let book = self.outer.sources.book.as_deref();
        let mut out = Published::new();
        for name in dependencies(role) {
            let dir = find_role(&name, &self.role_dirs, book, true, "");
            let module = dir.ok().and_then(|dir| self.st.took.get(&key(&dir)));
            if let Some(module) = module {
                share_more(&mut out, module.exports.clone());
            }
        }
        for (file, vars) in [(&role.defaults, false), (&role.vars, true)] {
            let own = file.as_ref().and_then(|(_, node)| node.entries());
            let own = own.unwrap_or_default().iter().map(|(name, value)| {
                let shared = Shared {
                    role: role.name.clone(),
                    vars,
                    shape: constant_shape(value),
                    late: false,
                };
                (name.text().unwrap_or_default().to_owned(), shared)
            });
            share_more(&mut out, own.collect());
        }
        out
    }

    /// The roles that the imports of a play bring with them, below its own
    /// roles and imports. Ansible gives their `vars` to the whole play.
    pub(crate) fn share_inner(&mut self, node: &Node) -> Vec<(String, Reason)> {
        let project = self.project;
        let mut out = Vec::new();
        for role in project.aside(|| self.imported_inside(node)) {
            let vars = role.vars.as_ref().and_then(|(_, vars)| vars.entries());
            for name in vars
                .unwrap_or_default()
                .iter()
                .filter_map(|(k, _)| k.text())
            {
                let reason = format!(
                    "{name} is set in the vars of the role {}, which Ansible gives to the whole play: write it into the vars of the play",
                    role.name
                );
                let foreign = self.outer.foreign.entry(name.to_owned());
                foreign.or_insert_with(|| reason.clone());
                out.push((name.to_owned(), reason));
            }
        }
        out
    }
}
