//! The handlers of a play with those of its roles. A notification reaches all
//! of them in Ansible, and a module sees only its own.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::args::Arg;
use crate::flush::Known;
use crate::play::{Inherit, Input, Play, Reason, evaluated_once, notified_names, tags_of};
use crate::roles::{
    Module, Role, RoleCall, dirs_of, includes, key, role_names, roles_of, run_roles, shape,
};
use crate::typed::Typed;
use crate::yaml::Node;

/// A handler that a notification can reach.
#[derive(Debug)]
pub(crate) struct Listener {
    /// The directory of its role, or `None` for a handler of the play.
    role: Option<PathBuf>,
    /// The role, the play or the file that has it, for a message.
    owner: String,
    /// A handler of a file that `handlers` imports: no scenario has it.
    imported: bool,
    name: String,
    listen: Vec<String>,
    /// Its keywords, by which two handlers are the same.
    shape: String,
}

impl Listener {
    /// A declaration is local only when the exact role owns the action.
    pub(crate) fn matches_owner(&self, dir: &Path, handler: &Node) -> bool {
        !self.imported
            && self.listen.is_empty()
            && self.role.as_ref() == Some(&key(dir))
            && handler.get("name").and_then(Node::text) == Some(self.name.as_str())
            && self.shape == shape(handler)
    }
}

/// A name in `notify` of a task.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Call {
    /// The role of the task.
    pub role: Option<PathBuf>,
    pub name: String,
    /// The failure already written into this module, if any.
    pub reported: Option<Reason>,
    /// The literal action copied from a role that drained its own queue.
    pub copied: Option<String>,
}

/// A static role registers its handlers even when its tasks will be
/// skipped. Ansible checks the last declaration when it drains the queue.
#[derive(Clone, Debug, PartialEq)]
struct Declaration {
    role: PathBuf,
    name: String,
    guarded: bool,
}

/// The declarations a caller inherits and the role notifications an
/// import could still replace. Keep each play and its modules separate.
#[derive(Clone, Debug, Default)]
pub(crate) struct RoleHandlers {
    declarations: Vec<Declaration>,
    notified: Vec<(PathBuf, Option<String>)>,
}

impl RoleHandlers {
    /// Whether a task of the role in `dir` has notified a handler.
    pub(crate) fn notifies(&self, dir: &Path) -> bool {
        self.notified.iter().any(|(role, _)| role == dir)
    }

    /// Include the handlers of a role or task file. An outer guard on a
    /// static import applies to its handlers too. A dynamic include loads
    /// the file only if it runs.
    pub(crate) fn include(
        &mut self,
        module: &Module,
        dir: Option<&Path>,
        node: &Node,
        inh: &Inherit,
        when: &Typed,
    ) -> Result<(), Reason> {
        if module.handlers.is_empty()
            && module.role_handlers.declarations.is_empty()
            && module.calls.is_empty()
        {
            return Ok(());
        }
        let dynamic = evaluated_once(node);
        let constant = when.constant();
        let never = constant == Some(false);
        if dynamic && never {
            return Ok(());
        }
        let guarded = !dynamic && (inh.conditional || constant != Some(true));
        let own = dir
            .filter(|_| !dynamic && !module.handlers.is_empty())
            .map(|dir| Declaration {
                role: key(dir),
                name: module.name.clone(),
                guarded: false,
            });
        let inner = module.role_handlers.declarations.iter().cloned();
        for mut handler in inner.chain(own) {
            // Compare guards only when both expressions belong to this
            // caller. A name inside another module can mean another value.
            if (guarded || handler.guarded)
                && self.notified.iter().any(|(role, guard)| {
                    *role == handler.role
                        && (handler.guarded
                            || inh.conditional
                            || guard.as_ref() != Some(&when.code))
                })
            {
                return Err(format!(
                    "the condition on the role {} can replace a handler notified by an earlier call: give the calls the same condition or put the handler in the play",
                    handler.name
                ));
            }
            handler.guarded |= guarded;
            if (!dynamic || handler.guarded) && !self.declarations.contains(&handler) {
                self.declarations.push(handler);
            }
        }
        if !never {
            for call in module.calls.iter().filter(|call| call.copied.is_none()) {
                if let Some(role) = &call.role {
                    let guard = (!inh.conditional).then(|| when.code.clone());
                    let source = (role.clone(), guard);
                    if !self.notified.contains(&source) {
                        self.notified.push(source);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Only a literal action has the same meaning outside its declaring role.
/// Do not transfer a variable, condition, listener, chained notification,
/// alternate user or other task keyword to a different scope.
pub(crate) fn portable(handler: &Known) -> bool {
    !handler.name.is_empty() && !handler.replaced && literal_action(&handler.node)
}

/// A command or a service change that does not read the scope of its role.
pub(crate) fn literal_action(task: &Node) -> bool {
    let literal = |node: &Node| Arg::of(node).literal_text().is_some();
    if !task.get("name").is_some_and(literal)
        || !task.entries().is_some_and(|entries| entries.len() == 2)
    {
        return false;
    }
    if let Some(command) = task
        .get("command")
        .or_else(|| task.get("ansible.builtin.command"))
    {
        return literal(command);
    }
    let Some(service) = task
        .get("service")
        .or_else(|| task.get("ansible.builtin.service"))
    else {
        return false;
    };
    service.entries().is_some_and(|entries| entries.len() == 2)
        && service.get("name").is_some_and(literal)
        && matches!(
            service.get("state").and_then(Node::text),
            Some("restarted" | "reloaded")
        )
}

/// A single declaration in the previous role has no outstanding notification.
/// Another role can run that action in a new queue. A shared topic or a second
/// declaration still needs a handler in the scope of the whole play.
pub(crate) fn drained(all: &[Listener], previous: &[Known], name: &str) -> Option<String> {
    let h = previous.iter().find(|h| h.name == name)?;
    let mut matching = all
        .iter()
        .filter(|l| l.name == name || l.listen.iter().any(|t| t == name));
    let one = matching.next()?;
    if matching.next().is_some()
        || one.imported
        || one.role.is_none()
        || one.name != name
        || !one.listen.is_empty()
        || one.shape != shape(&h.node)
    {
        return None;
    }
    Some(one.shape.clone())
}

impl Play<'_> {
    /// Add just the names needed by the next role, before its own handlers
    /// so that a flush runs them in the play's declaration order.
    pub(crate) fn previous_handlers(&mut self, tasks: &Node) {
        if self.outer.previous.is_empty() {
            return;
        }
        let mut requested = HashSet::new();
        let mut stack = vec![tasks];
        while let Some(list) = stack.pop() {
            for task in list.items().unwrap_or_default() {
                if let Some(notify) = task.get("notify") {
                    requested.extend(notified_names(notify).unwrap_or_default());
                }
                for part in ["block", "rescue", "always"] {
                    stack.extend(task.get(part));
                }
            }
        }
        let previous = Rc::clone(&self.outer.previous);
        for h in previous.iter() {
            if requested.contains(&h.name)
                && drained(&self.outer.listeners, &previous, &h.name).is_some()
            {
                self.reading(&h.input, |p| {
                    p.name_handlers(std::slice::from_ref(&h.node), h.end)
                });
            }
        }
    }
}

/// The topics that a handler listens to.
pub(crate) fn topics(handler: &Node) -> Vec<String> {
    let listen = handler.get("listen").map(tags_of).unwrap_or_default();
    listen.into_iter().filter_map(Result::ok).collect()
}

/// Why a scenario does not run every handler that a task of `role` reaches
/// with `name`.
pub(crate) fn lost(all: &[Listener], role: Option<&Path>, name: &str) -> Option<Reason> {
    let own = |l: &Listener| !l.imported && l.role.as_deref() == role;
    // Of several handlers with one name, the last one counts.
    let named = all.iter().rfind(|l| own(l) && l.name == name);
    let other = all.iter().filter(|l| !own(l)).find(|l| {
        l.listen.iter().any(|t| t == name)
            || l.name == name && named.is_none_or(|n| n.shape != l.shape)
    })?;
    let label = if other.name.is_empty() {
        String::new()
    } else {
        format!(" {:?}", other.name)
    };
    let (place, file) = match role {
        Some(_) => ("role", "the module of the role"),
        None => ("play", "the scenario of the play"),
    };
    Some(format!(
        "{name:?} notifies the handler{label} of {}, which a task of this {place} does not reach here: write a copy of that handler into {file}",
        other.owner
    ))
}

impl Play<'_> {
    /// The handlers of the play or the role, and of every role that `roles`
    /// names or that a task of `files` runs.
    pub(crate) fn listeners(
        &self,
        handlers: Vec<Listener>,
        roles: Vec<RoleCall>,
        files: &[(Input, Node)],
    ) -> Rc<[Listener]> {
        // The report keeps the order in which the files are converted.
        self.project
            .ahead(|| self.reached_listeners(handlers, roles, files))
    }

    fn reached_listeners(
        &self,
        handlers: Vec<Listener>,
        roles: Vec<RoleCall>,
        files: &[(Input, Node)],
    ) -> Rc<[Listener]> {
        let mut out = handlers;
        let named = files.iter().flat_map(|(_, node)| run_roles(node));
        let mut todo: Vec<(RoleCall, Vec<PathBuf>)> = roles
            .into_iter()
            .chain(named)
            .map(|n| (n, self.role_dirs.clone()))
            .collect();
        let mut seen = HashSet::new();
        let mut handlers_seen = HashSet::new();
        while let Some((call, dirs)) = todo.pop() {
            let Some(role) = call.follow(self, &dirs, &mut seen) else {
                continue;
            };
            if handlers_seen.insert(key(&role.dir)) {
                out.extend(self.listeners_of(&role));
            }
            let dirs = dirs_of(&role.dir);
            let more = roles_of(self.project, &role);
            todo.extend(more.into_iter().map(|n| (n, dirs.clone())));
        }
        out.into()
    }

    /// The handlers of the play `node` and of every role that it runs.
    pub(crate) fn listeners_of_play(&mut self, node: &Node) -> Rc<[Listener]> {
        let input = self.input.clone();
        let own = node.get("handlers");
        let own = own.map(|list| self.listening(None, "the play", &input, list));
        let roles = node.get("roles").and_then(Node::items).unwrap_or_default();
        let files = self.with_includes(&input, node);
        let calls = role_names(roles).into_iter().map(RoleCall::main).collect();
        self.listeners(own.unwrap_or_default(), calls, &files)
    }

    /// The handlers of a role.
    pub(crate) fn listeners_of(&self, role: &Role) -> Vec<Listener> {
        let Some((input, list)) = &role.handlers else {
            return Vec::new();
        };
        let owner = format!("the role {}", role.name);
        self.listening(Some(&key(&role.dir)), &owner, input, list)
    }

    /// The handlers of `list` in the file `input`, and those of the files that
    /// it imports.
    pub(crate) fn listening(
        &self,
        role: Option<&Path>,
        owner: &str,
        input: &Input,
        list: &Node,
    ) -> Vec<Listener> {
        let project = self.project;
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut todo = vec![(input.clone(), list.clone(), false)];
        while let Some((input, list, imported)) = todo.pop() {
            for handler in list.items().unwrap_or_default() {
                let name = handler.get("name").and_then(Node::text);
                out.push(Listener {
                    role: role.map(Path::to_owned),
                    owner: if imported {
                        format!("the file {}", input.path)
                    } else {
                        owner.to_owned()
                    },
                    imported,
                    name: name.unwrap_or_default().to_owned(),
                    listen: topics(handler),
                    shape: shape(handler),
                });
            }
            let dir = Path::new(&*input.path).parent().unwrap_or(Path::new(""));
            for file in includes(&list) {
                let path = dir.join(file);
                if seen.insert(path.clone())
                    && let Some((input, list)) = project.ahead(|| project.load(&path))
                {
                    todo.push((input, list, true));
                }
            }
        }
        out
    }
}
