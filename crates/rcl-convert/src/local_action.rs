//! A literal local action uses the same arguments and session as a task
//! with an explicit delegation. Expand it before reading uses and roles.

use crate::by_system::scalar;
use crate::modules::builtin_name;
use crate::play::is_keyword;
use crate::yaml::{Kind, Node};

/// Visit only lists of tasks. A variable or module argument named
/// `local_action` is data, even when it contains a module name.
pub(crate) fn expand(node: &mut Node, notes: &mut Vec<(usize, String)>) {
    let Kind::Seq(items) = &mut node.kind else {
        return;
    };
    for item in items {
        let play = item.get("hosts").is_some();
        let Kind::Map(entries) = &mut item.kind else {
            continue;
        };
        if !play && delegate(entries).is_some() {
            notes.push((item.line, "local_action runs on the machine that runs the scenario, through the local session".into()));
            continue;
        }
        for (key, value) in entries {
            let list = if play {
                matches!(
                    key.text(),
                    Some("pre_tasks" | "tasks" | "post_tasks" | "handlers")
                )
            } else {
                matches!(key.text(), Some("block" | "rescue" | "always"))
            };
            if list {
                expand(value, notes);
            }
        }
    }
}

/// Leave an unsupported or ambiguous task intact for the usual diagnostic.
fn delegate(entries: &mut Vec<(Node, Node)>) -> Option<()> {
    let i = entries
        .iter()
        .position(|(k, _)| k.text() == Some("local_action"))?;
    for (key, _) in entries.iter() {
        let name = key.text()?;
        if matches!(name, "action" | "delegate_to") || !is_keyword(name) {
            return None;
        }
    }
    let (key, value) = &mut entries[i];
    let supported = |module: &str| matches!(builtin_name(module), "wait_for" | "file" | "copy");
    match &mut value.kind {
        Kind::Scalar(s) if s.tag.is_none() && !s.quiet => {
            let text = s.text.trim();
            let (module, tail) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
            if !supported(module) {
                return None;
            }
            *key = scalar(key, module);
            // A word in the argument string is not a YAML null.
            s.text = tail.trim_start().to_owned();
            s.plain = false;
        }
        Kind::Map(options) => {
            let i = options
                .iter()
                .position(|(k, _)| k.text() == Some("module"))?;
            let name = options[i].1.scalar()?;
            if name.tag.is_some() || name.quiet || !supported(&name.text) {
                return None;
            }
            *key = scalar(key, &name.text);
            options.remove(i);
        }
        _ => return None,
    }
    let local = (scalar(key, "delegate_to"), scalar(key, "localhost"));
    entries.push(local);
    Some(())
}
