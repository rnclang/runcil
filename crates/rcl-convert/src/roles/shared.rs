//! A literal handler shared by simple sibling roles needs one play queue.
//! Keep each original task as a step so unrelated changes cannot notify it.

use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;

use super::{Role, dirs_of, find_role, key};
use crate::args::Arg;
use crate::disk;
use crate::listeners::literal_action;
use crate::play::{Inherit, Input, Play, notified_names};
use crate::source::Item;
use crate::yaml::Node;

struct Part {
    name: String,
    dir: std::path::PathBuf,
    input: Input,
    tasks: Node,
}

/// No role-local bindings, invocation options or nested imports can escape
/// into a following role. A task may still have its own guard.
fn plain_task(node: &Node) -> bool {
    node.entries().is_some_and(|pairs| {
        pairs.iter().all(|(k, _)| {
            let Some(name) = k.text() else {
                return false;
            };
            matches!(name, "name" | "when" | "notify" | "no_log")
                || matches!(
                    crate::modules::builtin_name(name),
                    "copy" | "template" | "debug" | "fail"
                )
        })
    })
}

impl Play<'_> {
    /// Inline only a complete list with a single unambiguous owner and
    /// a consumer outside that owner. Validate everything before changing
    /// the handler table or consuming a pending notification.
    pub(super) fn shared_queue(&mut self, entries: &[Node], inh: &Inherit) -> Option<Vec<Item>> {
        if entries.len() < 2
            || !self.handlers.is_empty()
            || self.role.is_some()
            || self.outer.listeners.len() != 1
        {
            return None;
        }
        let mut seen = HashSet::new();
        let mut parts = Vec::new();
        let mut declaration = None;
        let mut requests = Vec::new();
        for entry in entries {
            let name = match entry.entries() {
                Some([(k, v)]) if k.text() == Some("role") => v,
                None => entry,
                _ => return None,
            };
            let arg = Arg::of(name);
            let name = arg.literal_text()?;
            let dir = find_role(
                name,
                &self.role_dirs,
                self.outer.sources.book.as_deref(),
                false,
                "",
            )
            .ok()?;
            if !seen.insert(key(&dir)) {
                return None;
            }
            let role = Role::load(self.project, name, &dir)?;
            if !role.defaults.is_empty()
                || !role.vars.is_empty()
                || role.meta.is_some()
                || ["tasks", "handlers", "defaults", "vars", "meta"]
                    .iter()
                    .any(|part| disk::is_dir(dir.join(part).join("main")))
            {
                return None;
            }
            if let Some((source, list)) = role.handlers {
                let [handler] = list.items()? else {
                    return None;
                };
                if declaration.is_some() || !literal_action(handler) {
                    return None;
                }
                declaration = Some((parts.len(), source, handler.clone()));
            }
            let (input, tasks) = role.tasks?;
            for task in tasks.items()? {
                if !plain_task(task) {
                    return None;
                }
                if let Some(notify) = task.get("notify") {
                    for target in notified_names(notify).ok()? {
                        requests.push((parts.len(), target));
                    }
                }
            }
            parts.push(Part {
                name: role.name,
                dir,
                input,
                tasks,
            });
        }
        let (owner, source, handler) = declaration?;
        let name = handler.get("name")?.text()?;
        if name.is_empty()
            || !self.outer.listeners[0].matches_owner(&parts[owner].dir, &handler)
            || !requests.iter().any(|(i, _)| *i != owner)
            || requests.iter().any(|(_, target)| target != name)
        {
            return None;
        }
        // The tasks move into the play. A collection can have a module of its
        // own for them, and only a role of its own finds it there.
        let book = self.outer.sources.book.as_deref();
        let usual = |dir: &Path, task: &Node| {
            let dirs = dirs_of(dir);
            let mut words = task.entries().unwrap_or_default().iter();
            words.all(|(word, _)| {
                let word = word.text().filter(|word| !word.contains('.'));
                let word = word.filter(|word| !crate::play::is_keyword(word));
                word.is_none_or(|w| matches!(disk::collection_module(w, &dirs, book), Ok(None)))
            })
        };
        let tasks = parts.iter().all(|part| {
            let mut tasks = part.tasks.items().unwrap_or_default().iter();
            tasks.all(|task| usual(&part.dir, task))
        });
        if !tasks || !usual(&parts[owner].dir, &handler) {
            return None;
        }
        // The only listener now lives in the same file as all its callers.
        self.outer.listeners = Rc::default();
        self.reading(&source, |p| {
            p.name_handlers(&[handler], source.lines.len() + 1)
        });
        let mut out = Vec::new();
        let mut segment = None;
        for (i, part) in parts.into_iter().enumerate() {
            let prefix =
                std::mem::replace(&mut self.embedded_dir, format!("role-{}", i + 1).into());
            let dir = std::mem::replace(&mut self.dir, part.dir);
            let tasks = self.tasks_dir.replace(self.dir.join("tasks"));
            let scope = self.outer.sources.in_role(&part.name, &self.dir);
            let caller = std::mem::replace(&mut self.outer.sources, scope);
            out.push(Item::Comment(vec![format!(
                "Tasks of the role {}",
                part.name
            )]));
            out = self.reading(&part.input, |p| {
                p.tasks_after(
                    out,
                    segment,
                    Some(&part.tasks),
                    part.input.lines.len() + 1,
                    inh,
                )
            });
            segment = self.segment.take();
            self.outer.sources = caller;
            self.tasks_dir = tasks;
            self.dir = dir;
            self.embedded_dir = prefix;
        }
        self.segment = segment;
        Some(out)
    }
}
