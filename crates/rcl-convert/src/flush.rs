//! `meta: flush_handlers`, and the end of a section of a play, where Ansible
//! runs the notified handlers before the next task. A group with the handlers
//! does the same: they run when the group ends.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use crate::play::{Binding, Inherit, Input, Play, Reason};
use crate::plays::Setters;
use crate::source::{self, Group, Handler, Item, Prop, Value};
use crate::yaml::Node;

/// A handler of the input.
#[derive(Debug, Clone)]
pub(crate) struct Known {
    /// The name, empty for a handler that has none.
    pub name: String,
    /// The topics of `listen`.
    pub listen: Vec<String>,
    /// The name of the scenario.
    pub ident: String,
    /// The file and the node, and the line where it ends.
    pub input: Input,
    pub node: Node,
    pub end: usize,
    /// Whether a later handler has the same name. Only that one runs for it.
    pub replaced: bool,
    /// The handlers that it notifies in the input and that run before it.
    pub closing: Vec<String>,
}

/// The tasks of a list since the first one that notified a handler which did
/// not run yet.
#[derive(Debug, Clone)]
pub(crate) struct Segment {
    /// How many items stand before them.
    pub at: usize,
    /// How many notifications waited before them.
    pub notified: usize,
    /// The names that the list had before them.
    pub scope: HashMap<String, Binding>,
}

/// Handlers that were notified and did not run yet.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Waiting {
    /// One of this file, by its name in the scenario.
    Own(String),
    /// Those of a role in `roles` or in the dependencies of a role, with the
    /// variables that they read.
    Role(Vec<Late>),
    /// A module that a task invokes, the note to emit if its handlers cannot
    /// follow the play handlers, and the variables that they read.
    Included(String, Option<crate::Line>, Vec<Late>),
}

/// The variables that the waiting handlers of a module read.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Late {
    /// The name of the module that declares the handlers.
    pub(crate) role: String,
    pub(crate) names: BTreeSet<String>,
    /// What the tasks of this module set, without those of a role in it. The
    /// same role can also be called by something else.
    pub(crate) setters: Setters,
}

impl Late {
    /// Whether another call of the module of the handlers sets `name`, and
    /// nothing else in `setters` does. It notifies the same handlers.
    fn sets_again(&self, name: &str, setters: &Setters) -> bool {
        let own = self.setters.get(name);
        let files = setters.get(name);
        own.is_some_and(|own| files.is_some_and(|files| files.is_subset(own)))
    }

    /// Whether the handlers get a wrong value if something else sets `name`.
    pub(crate) fn waits_for(&self, name: &str, setters: &Setters) -> bool {
        self.names.contains(name) && !self.sets_again(name, setters)
    }
}

impl Waiting {
    /// The name of a handler of this file.
    fn own(&self) -> Option<&String> {
        match self {
            Waiting::Own(name) => Some(name),
            Waiting::Role(_) | Waiting::Included(..) => None,
        }
    }

    /// What the handlers of a module read.
    pub(crate) fn late(&self) -> &[Late] {
        match self {
            Waiting::Own(_) => &[],
            Waiting::Role(late) | Waiting::Included(_, _, late) => late,
        }
    }
}

/// A contiguous run of plain tasks that makes every play notification
/// before any included role gives its handlers. A group keeps its bindings.
/// A handler moved into it also loses access to bindings made later.
fn play_notifications(waiting: &[Waiting], steps: &[Item]) -> Option<std::ops::Range<usize>> {
    let mut own = Vec::new();
    let mut included = false;
    for notification in waiting {
        match notification {
            Waiting::Role(_) if own.is_empty() && !included => {}
            Waiting::Own(name) if !included => own.push(name.as_str()),
            Waiting::Included(..) => included = true,
            _ => return None,
        }
    }
    let notifies = |item: &Item| matches!(item, Item::Step(step) if step.get("notify").is_some());
    let start = steps.iter().position(notifies)?;
    let end = start
        + steps[start..]
            .iter()
            .take_while(|item| notifies(item))
            .count();
    let mut actual = Vec::new();
    for step in &steps[start..end] {
        let Item::Step(step) = step else { return None };
        if step.get(DEFER).is_some() {
            return None;
        }
        actual.extend(step.props.iter().flat_map(targets));
    }
    if actual != own
        || steps[start..].iter().any(|item| match item {
            Item::Values(..) => true,
            Item::Step(step) => step.alias.is_some(),
            Item::Group(group) => group.alias.is_some(),
            Item::Comment(_) => false,
        })
    {
        return None;
    }
    Some(start..end)
}

/// A module with `flush_handlers`, before which handlers of this file or of
/// other roles wait.
#[derive(Debug, Clone)]
pub(crate) struct Flushing {
    pub name: String,
    pub line: usize,
}

/// Lets the groups give on the handlers that a module inside gives to the
/// scope around it. Gives whether the list has such a step.
pub(crate) fn pass_on(list: &mut [Item]) -> bool {
    let mut gives = false;
    for item in list {
        match item {
            Item::Step(step) => gives |= step.props.iter().any(|p| p.key == DEFER),
            Item::Group(group) => {
                let inside = pass_on(&mut group.steps);
                // A hook is a scope of its own.
                pass_on(&mut group.on_failure);
                pass_on(&mut group.always);
                if inside && !group.runs {
                    group.props.push(Prop::expr(DEFER, "true"));
                    gives = true;
                }
            }
            Item::Values(..) | Item::Comment(_) => {}
        }
    }
    gives
}

/// The property with which the scope around a step runs its handlers.
pub(crate) const DEFER: &str = "deferHandlers";

/// Adds the handler `at` to `order`, behind those that notify it.
fn behind(
    at: usize,
    list: &[Known],
    notified: &[Vec<String>],
    open: &mut [bool],
    order: &mut Vec<usize>,
) {
    if std::mem::replace(&mut open[at], true) {
        return;
    }
    for (other, names) in notified.iter().enumerate() {
        if names.contains(&list[at].ident) {
            behind(other, list, notified, open, order);
        }
    }
    order.push(at);
}

/// The value of `meta`, if the task is one.
pub(crate) fn meta_of(node: &Node) -> Option<&str> {
    let entries = node.entries()?.iter();
    let mut found =
        entries.filter(|(k, _)| k.text().map(crate::modules::builtin_name) == Some("meta"));
    Some(found.next()?.1.text().unwrap_or_default().trim())
}

/// Whether the value of a key `meta` is `flush_handlers`.
pub(crate) fn flushes(value: &Node) -> bool {
    value.text().is_some_and(|t| t.trim() == "flush_handlers")
}

/// The handlers that the steps notify themselves.
fn targets(prop: &Prop) -> Vec<&str> {
    match &prop.value {
        Value::Expr(list) if prop.key == "notify" => {
            let list = list.trim_matches(['[', ']']);
            list.split(", ").collect()
        }
        _ => Vec::new(),
    }
}

/// Gives the handlers in `names` their new names below `list`. A group that
/// declares a handler with the same name means its own.
fn rename(list: &mut [Item], names: &HashMap<String, String>) {
    for item in list {
        match item {
            Item::Step(step) => {
                for prop in &mut step.props {
                    let new: Vec<&str> = targets(prop)
                        .into_iter()
                        .map(|n| names.get(n).map_or(n, String::as_str))
                        .collect();
                    if new.len() > 1 {
                        prop.value = Value::Expr(format!("[{}]", new.join(", ")));
                    } else if let [name] = new[..] {
                        prop.value = Value::Expr(name.to_owned());
                    }
                }
            }
            Item::Group(group) => {
                let mut names = names.clone();
                names.retain(|name, _| group.handlers.iter().all(|h| h.name != *name));
                for list in [&mut group.steps, &mut group.on_failure, &mut group.always] {
                    rename(list, &names);
                }
                for handler in &mut group.handlers {
                    rename(&mut handler.steps, &names);
                }
            }
            Item::Values(..) | Item::Comment(_) => {}
        }
    }
}

/// Gives a handler of a group another name if a scope around the group has a
/// handler with the same one: a name cannot hide another.
pub(crate) fn distinct(list: &mut [Item], outer: &HashSet<String>) {
    for item in list {
        let Item::Group(group) = item else {
            continue;
        };
        let mut inner = outer.clone();
        inner.extend(group.handlers.iter().map(|h| h.name.clone()));
        let mut names = HashMap::new();
        for handler in group
            .handlers
            .iter_mut()
            .filter(|h| outer.contains(&h.name))
        {
            let free = (2..).map(|n| format!("{}_{n}", handler.name));
            let new = free
                .into_iter()
                .find(|n| !inner.contains(n))
                .expect("a number");
            inner.insert(new.clone());
            names.insert(std::mem::replace(&mut handler.name, new.clone()), new);
        }
        for list in [&mut group.steps, &mut group.on_failure, &mut group.always] {
            rename(list, &names);
            distinct(list, &inner);
        }
        for handler in &mut group.handlers {
            rename(&mut handler.steps, &names);
        }
    }
}

impl Play<'_> {
    /// Converts a task `meta` at the end of `out`.
    pub(crate) fn meta(
        &mut self,
        node: &Node,
        action: &str,
        inh: &Inherit,
        outside: &[Waiting],
        segment: &mut Option<Segment>,
        out: &mut Vec<Item>,
    ) -> Result<(), Reason> {
        match action {
            "noop" => return Ok(()),
            "flush_handlers" => {}
            "end_host" | "end_play" | "end_batch" | "end_role" => {
                return Err(format!(
                    "meta: {action} is not converted: no step ends a scenario with success, so put the tasks after it into a group with the opposite condition"
                ));
            }
            "reset_connection" => {
                return Err("meta: reset_connection is not converted: a scenario keeps its session, so put the tasks after it into a scenario of its own".into());
            }
            _ => return Err(format!("meta: {action} is not converted")),
        }
        for (k, _) in node.entries().unwrap_or_default() {
            let key = k.text().unwrap_or_default();
            if !matches!(crate::modules::builtin_name(key), "name" | "tags" | "meta") {
                return Err(format!(
                    "flush_handlers with {key} is not converted: a group runs its handlers in every run"
                ));
            }
        }
        // The condition of a block around it needs no care: the tasks that
        // notify the handlers of the group have the same one.
        if inh.handler {
            return Err("flush_handlers in a handler is not converted".into());
        }
        if inh.on_request() {
            return Err("flush_handlers with the tag never is not converted: a group runs its handlers in every run".into());
        }
        self.st.flushes = true;
        // The handlers of the file run there anyway.
        if inh.last {
            self.st.flushed_last = !inh.conditional;
            if inh.conditional && self.tasks_dir.is_some() && !self.st.notified.is_empty() {
                self.note(
                    node.line,
                    "flush_handlers has a condition: the handlers run with those of the play, also where the condition is true".into(),
                );
            }
            return Ok(());
        }
        if outside.iter().any(|w| w.own().is_some()) {
            return Err("flush_handlers is not converted there: a task before the block or the file notified a handler, and the group for flush_handlers has to hold that task too".into());
        }
        if !outside.is_empty() {
            self.note(
                node.line,
                "a role before the block or the file notified handlers, which run at the end of their own scope, and flush_handlers runs them in Ansible".into(),
            );
        }
        let title = node.get("name").and_then(Node::text);
        let comment = title.map(|t| vec![t.to_owned()]).unwrap_or_default();
        let Some(segment) = segment.take() else {
            if !outside.is_empty() {
                return Ok(());
            }
            self.note(
                node.line,
                "no converted task before flush_handlers notifies a handler, so it is left out"
                    .into(),
            );
            return Ok(());
        };
        if !self.st.tags.is_empty() && !inh.tags.iter().any(|t| t == "always") {
            self.note(
                node.line,
                "the handlers run at the end of the group in every run, also in one with --tags that leaves flush_handlers out in Ansible".into(),
            );
        }
        let kept = format!("flush_handlers at line {}", node.line);
        self.run_handlers(
            "Run the handlers after these steps",
            comment,
            &kept,
            segment,
            out,
        );
        Ok(())
    }

    /// Puts the steps of the segment into a group with the handlers that they
    /// notify. `place` names where the group ends.
    pub(crate) fn run_handlers(
        &mut self,
        title: &str,
        comments: Vec<String>,
        place: &str,
        segment: Segment,
        out: &mut Vec<Item>,
    ) {
        self.waits.clear();
        let notified = self.st.notified.split_off(segment.notified);
        let names = self.reached_handlers(&notified);
        let mut handlers = self.handlers_named(&names);
        self.st.grouped.extend(names);
        let mut steps = out.split_off(segment.at);
        self.place_handlers(&notified, &mut steps, &mut handlers);
        let mut group = match steps.as_mut_slice() {
            // A group whose end is the same place gets the handlers itself.
            [Item::Group(g)]
                if g.on_failure.is_empty() && g.always.is_empty() && g.handlers.is_empty() =>
            {
                std::mem::take(g)
            }
            _ => Group {
                title: source::string(title),
                steps,
                ..Group::default()
            },
        };
        group.comments.splice(0..0, comments);
        group.handlers = handlers;
        group.runs = true;
        out.push(Item::Group(group));
        // A group keeps the names of its steps.
        let scope = self.st.scopes.last_mut().expect("a scope");
        let new: Vec<String> = scope
            .iter()
            .filter(|(name, b)| {
                b.fact
                    && segment
                        .scope
                        .get(*name)
                        .is_none_or(|old| old.ident != b.ident)
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in new {
            match segment.scope.get(&name) {
                Some(old) => scope.insert(name.clone(), old.clone()),
                None => scope.remove(&name),
            };
            let reason = format!(
                "{name} is set before {place}, whose steps are a group, and a group keeps its names"
            );
            self.st.hidden.insert(name, reason);
        }
    }

    /// Converts a step with `convert`. If it has `flush_handlers` in a module
    /// while handlers of the segment wait, Ansible runs them there too, and a
    /// module cannot. So the steps of the segment become a group, which runs
    /// them before the step, and the step is converted again. It stays as it
    /// was, with a note, if it reads a name that the group keeps. Gives the
    /// segment that starts at the step.
    pub(crate) fn step_after(
        &mut self,
        segment: &mut Option<Segment>,
        out: &mut Vec<Item>,
        convert: impl Fn(&mut Self) -> Result<Vec<Item>, Reason>,
    ) -> (Segment, Result<Vec<Item>, Reason>) {
        let before = self.st.clone();
        let start = self.segment_at(out);
        let done = convert(self);
        if done.is_err() || self.st.flushing.len() <= before.flushing.len() {
            return (start, done);
        }
        let (Some(waiting), Some(module)) = (segment.clone(), self.st.flushing.last().cloned())
        else {
            return (start, done);
        };
        let first = (out.clone(), std::mem::replace(&mut self.st, before));
        self.note(
            module.line,
            format!(
                "{} has flush_handlers, which in Ansible also runs the handlers that wait before it: here they run before it starts",
                module.name
            ),
        );
        let title = format!("Run the handlers before {}", module.name);
        self.run_handlers(&title, Vec::new(), &module.name, waiting, out);
        let grouped = self.segment_at(out);
        match convert(self) {
            Ok(items) => {
                *segment = None;
                (grouped, Ok(items))
            }
            Err(_) => {
                (*out, self.st) = first;
                (start, done)
            }
        }
    }

    /// Notes the modules with `flush_handlers` for which that was not possible.
    pub(crate) fn flushing_notes(&mut self) {
        for module in std::mem::take(&mut self.st.flushing) {
            self.note(
                module.line,
                format!(
                    "{} has flush_handlers, which runs the handlers of the tasks before it too in Ansible: here they run at the end of their own scope",
                    module.name
                ),
            );
        }
    }

    /// The place of a handler in the order of the input.
    pub(crate) fn handler_place(&self, ident: &str) -> Option<usize> {
        self.handlers.iter().position(|h| h.ident == ident)
    }

    /// Puts each handler behind those that notify it. A scenario runs them in
    /// the order of their declarations and each of them once, so a handler
    /// notifies only later ones. The others keep the order of the input, in
    /// which Ansible runs them.
    pub(crate) fn order_handlers(&mut self) {
        let mut list = self.handlers.clone();
        let notified: Vec<Vec<String>> = list.iter().map(|h| self.notified_by(&h.node)).collect();
        let mut order = Vec::new();
        let mut open = vec![false; list.len()];
        for at in 0..list.len() {
            behind(at, &list, &notified, &mut open, &mut order);
        }
        let place = |ident: &String| order.iter().position(|&i| list[i].ident == *ident);
        let mut closing = vec![Vec::new(); list.len()];
        for (at, &from) in order.iter().enumerate() {
            let own = &list[from].ident;
            let line = list[from].node.line;
            for to in &notified[from] {
                let later = place(to).is_some_and(|p| p > at);
                if !later {
                    closing[from].push(to.clone());
                    self.report(
                        line,
                        format!(
                            "the handler {own} notifies {to}, which has run by then, because they notify each other: put them into one handler. The notification is left out"
                        ),
                    );
                } else if let Some(first) = list[..from].iter().position(|h| h.ident == *to) {
                    let between = match from - first {
                        1 => "",
                        _ => ". The handlers between them run after both",
                    };
                    self.note(
                        line,
                        format!(
                            "the handler {to} stands behind {own}, which notifies it, and runs once: Ansible runs it before {own} too if a task notifies it{between}"
                        ),
                    );
                }
            }
        }
        for (handler, closing) in list.iter_mut().zip(closing) {
            handler.closing.extend(closing);
        }
        self.handlers = order.into_iter().map(|i| list[i].clone()).collect();
    }

    /// Remember the first shared notification site, including the redaction
    /// in force there. Only the complete section determines the order.
    pub(crate) fn order_note(&mut self, line: usize) {
        let waiting = &self.st.notified;
        let Some(own) = waiting.iter().find_map(Waiting::own) else {
            return;
        };
        let Some(at) = waiting
            .iter()
            .position(|w| matches!(w, Waiting::Included(..)))
        else {
            return;
        };
        let Waiting::Included(role, None, _) = &waiting[at] else {
            return;
        };
        let note = crate::Line {
            file: self.input.path.to_string(),
            line,
            kind: crate::Kind::Note,
            text: self.discreet(format!(
                "Ansible runs the handler {own} before those of {role}, which a task includes: the scenario runs those of {role} first"
            )),
        };
        if let Waiting::Included(_, pending, _) = &mut self.st.notified[at] {
            *pending = Some(note);
        }
    }

    /// Handlers from roles in `roles:` come first. A group can give the
    /// play handlers to the enclosing scope after those roles but before
    /// the first role included by a task. They still run at the section end.
    pub(crate) fn place_handlers(
        &mut self,
        waiting: &[Waiting],
        steps: &mut Vec<Item>,
        handlers: &mut Vec<Handler>,
    ) {
        let Some((role, note)) = waiting.iter().find_map(|w| match w {
            Waiting::Included(role, Some(note), _) => Some((role, note)),
            _ => None,
        }) else {
            return;
        };
        if self.tasks_dir.is_none()
            && !handlers.is_empty()
            && let Some(range) = play_notifications(waiting, steps)
        {
            let at = range.start;
            let group = Group {
                title: source::string("Defer the handlers of the play"),
                props: vec![Prop::expr(DEFER, "true")],
                handlers: std::mem::take(handlers),
                steps: steps.drain(range).collect(),
                ..Group::default()
            };
            steps.insert(at, Item::Group(group));
        } else if self.st.mixed.insert(role.clone()) {
            self.st.lines.push(note.clone());
        }
    }

    /// `names` and the handlers that these handlers notify, in the order of
    /// the input.
    fn reached_handlers(&mut self, waiting: &[Waiting]) -> Vec<String> {
        let mut found: HashSet<String> = HashSet::new();
        let mut todo: Vec<String> = waiting.iter().filter_map(Waiting::own).cloned().collect();
        while let Some(name) = todo.pop() {
            let node = self.handlers.iter().find(|h| h.ident == name);
            let Some(node) = node.map(|h| h.node.clone()) else {
                continue;
            };
            if found.insert(name) {
                todo.extend(self.notified_by(&node));
            }
        }
        let all = self.handlers.iter().map(|h| h.ident.clone());
        all.filter(|i| found.contains(i)).collect()
    }

    /// The handlers that the task, or the tasks of a block or of a file that it
    /// includes, name in `notify`.
    pub(crate) fn notified_by(&self, node: &Node) -> Vec<String> {
        let mut out = Vec::new();
        self.add_notified(node, &mut Vec::new(), &mut out);
        out
    }

    /// `files` has the files that were read, so an include of itself ends.
    fn add_notified(&self, node: &Node, files: &mut Vec<PathBuf>, out: &mut Vec<String>) {
        if let Some(tasks) = node.items() {
            tasks.iter().for_each(|t| self.add_notified(t, files, out));
            return;
        }
        let own = node.get("notify").and_then(|n| self.handlers_for(n).ok());
        out.extend(own.unwrap_or_default());
        for part in ["block", "rescue", "always"] {
            if let Some(tasks) = node.get(part) {
                self.add_notified(tasks, files, out);
            }
        }
        for name in crate::roles::includes(node) {
            let path = self.find_tasks(&name).filter(|p| !files.contains(p));
            let Some(path) = path else { continue };
            files.push(path.clone());
            if let Some((_, tasks)) = self.load_tasks(&path) {
                self.add_notified(&tasks, files, out);
            }
        }
    }

    /// Converts the handlers with these names of the scenario.
    fn handlers_named(&mut self, names: &[String]) -> Vec<Handler> {
        let nodes: Vec<Known> = self
            .handlers
            .iter()
            .filter(|h| names.contains(&h.ident))
            .cloned()
            .collect();
        let inh = self.handler_inherit.clone();
        let before = self.st.notified.clone();
        let out = nodes
            .iter()
            .map(|h| self.reading(&h.input, |p| p.handler_body(h, &inh)))
            .collect();
        self.st.notified = before;
        out
    }

    /// The handlers of the file: all of them, except those that only the
    /// steps of groups with their own handlers notify.
    pub(crate) fn file_handlers(&mut self) -> Vec<Handler> {
        let own = self.handlers.iter().map(|h| h.ident.clone());
        let own = own.filter(|i| !self.st.grouped.contains(i));
        let mut start = self.st.notified.clone();
        start.extend(own.map(Waiting::Own));
        let names = self.reached_handlers(&start);
        self.handlers_named(&names)
    }
}
