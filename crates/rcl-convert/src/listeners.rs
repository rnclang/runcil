//! The handlers of a play with those of its roles. A notification reaches all
//! of them in Ansible, and a module sees only its own.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::play::{Input, Play, Reason, tags_of};
use crate::roles::{
    Role, dirs_of, find_role, includes, key, role_names, roles_of, run_roles, shape,
};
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

/// A name in `notify` of a task.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Call {
    /// The role of the task.
    pub role: Option<PathBuf>,
    pub name: String,
    /// The task is reported.
    pub told: bool,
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
        roles: Vec<String>,
        files: &[(Input, Node)],
    ) -> Rc<[Listener]> {
        // The report keeps the order in which the files are converted.
        self.project
            .ahead(|| self.reached_listeners(handlers, roles, files))
    }

    fn reached_listeners(
        &self,
        handlers: Vec<Listener>,
        roles: Vec<String>,
        files: &[(Input, Node)],
    ) -> Rc<[Listener]> {
        let mut out = handlers;
        let named = files.iter().flat_map(|(_, node)| run_roles(node));
        let mut todo: Vec<(String, Vec<PathBuf>)> = roles
            .into_iter()
            .chain(named)
            .map(|n| (n, self.role_dirs.clone()))
            .collect();
        let mut seen = HashSet::new();
        while let Some((name, dirs)) = todo.pop() {
            let Ok(dir) = find_role(&name, &dirs, "") else {
                continue;
            };
            if !seen.insert(key(&dir)) {
                continue;
            }
            let Some(role) = Role::load(self.project, &name, &dir) else {
                continue;
            };
            out.extend(self.listeners_of(&role));
            let dirs = dirs_of(&dir);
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
        self.listeners(own.unwrap_or_default(), role_names(roles), &files)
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
