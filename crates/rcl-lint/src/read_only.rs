//! `RCL7017`: a process that is declared read-only runs a known action that
//! changes a machine (language.md, section 40.7). The rule reads the tree:
//! the words of the command, and where `readOnly` comes from.

use rcl_diag::Code;
use rcl_syntax::ast::{Expr, Invoke};

use crate::Finding;
use crate::tree::{Node, Tree, argument, properties, value};
use crate::words::{self, Word};

/// The actions that change a machine, by program. An empty list stands for
/// every action, also none.
const ACTIONS: &[(&[&str], &[&str])] = &[
    (
        &["git"],
        &[
            "add",
            "am",
            "apply",
            "checkout",
            "cherry-pick",
            "clean",
            "clone",
            "commit",
            "fetch",
            "init",
            "merge",
            "mv",
            "pull",
            "push",
            "rebase",
            "reset",
            "restore",
            "revert",
            "rm",
            "switch",
        ],
    ),
    (
        &["systemctl"],
        &[
            "daemon-reload",
            "disable",
            "enable",
            "isolate",
            "kill",
            "mask",
            "poweroff",
            "reboot",
            "reenable",
            "reload",
            "reload-or-restart",
            "restart",
            "set-property",
            "start",
            "stop",
            "try-restart",
            "unmask",
        ],
    ),
    (
        &["apt", "apt-get"],
        &[
            "autoremove",
            "dist-upgrade",
            "full-upgrade",
            "install",
            "purge",
            "reinstall",
            "remove",
            "update",
            "upgrade",
        ],
    ),
    (
        &["dnf", "yum"],
        &[
            "autoremove",
            "downgrade",
            "erase",
            "install",
            "reinstall",
            "remove",
            "update",
            "upgrade",
        ],
    ),
    (&["apk"], &["add", "del", "fix", "update", "upgrade"]),
    (
        &["kubectl"],
        &[
            "annotate", "apply", "cordon", "create", "delete", "drain", "edit", "label", "patch",
            "replace", "scale", "taint", "uncordon",
        ],
    ),
    (
        &["docker"],
        &[
            "build", "create", "kill", "pull", "push", "restart", "rm", "rmi", "run", "start",
            "stop", "tag",
        ],
    ),
    (
        &[
            "chgrp", "chmod", "chown", "cp", "groupadd", "groupdel", "kill", "ln", "mkdir", "mv",
            "reboot", "rm", "rmdir", "shutdown", "touch", "useradd", "userdel", "usermod",
        ],
        &[],
    ),
];

/// What changes a machine in a command, as the advice names it: the
/// program, and the action if the table lists it. The words of the
/// command are never part of it, beyond those of the table.
fn change(command: &[Word]) -> Option<String> {
    let (Some(Some(first)), rest) = (command.first(), command.get(1..).unwrap_or_default()) else {
        return None;
    };
    let known = || rest.iter().flatten();
    let dry_run =
        known().any(|w| w == "--dry-run" || w == "--simulate" || w.starts_with("--dry-run="));
    if dry_run {
        return None;
    }
    let program = words::program(first);
    // The first word that is no option. A word with an insertion can be
    // anything.
    let action = rest
        .iter()
        .find(|word| !word.as_deref().is_some_and(|w| w.starts_with('-')));
    match program {
        "sed" if known().any(|w| w.starts_with("-i") || w == "--in-place") => {
            return Some(program.to_owned());
        }
        "curl" => {
            let writes = known().any(|w| {
                matches!(
                    w.as_str(),
                    "-o" | "-O" | "--output" | "-T" | "--upload-file"
                )
            });
            let sends = rest.windows(2).any(|pair| {
                matches!(
                    (pair[0].as_deref(), pair[1].as_deref()),
                    (
                        Some("-X" | "--request"),
                        Some("POST" | "PUT" | "PATCH" | "DELETE")
                    )
                )
            });
            return (writes || sends).then(|| program.to_owned());
        }
        _ => {}
    }
    let (_, actions) = ACTIONS
        .iter()
        .find(|(programs, _)| programs.contains(&program))?;
    if actions.is_empty() {
        return Some(program.to_owned());
    }
    let action = action?.as_deref()?;
    actions
        .contains(&action)
        .then(|| format!("{program} {action}"))
}

/// Where an invocation declares a process read-only: the start of the
/// value of `readOnly`, or of the word `read` of `exec.read`, with the path
/// of the property; `None` for `probe` and for `readOnly` from `defaults`,
/// whose advice is about the invocation. Returns nothing if the process is
/// not declared read-only.
fn declared(
    tree: &Tree<'_>,
    invoke: &Invoke,
    scope: &[&rcl_syntax::ast::Defaults],
) -> Option<Option<(u32, &'static str)>> {
    match tree.operation(invoke).as_str() {
        "exec.read" => {
            let read = invoke.operation_head().last();
            Some(read.map(|read| (read.span.start, "readOnly")))
        }
        "probe" => Some(None),
        "exec" => match value(properties(invoke), "readOnly") {
            Some(Expr::Bool(true, span)) => {
                let path = match value(properties(invoke), "args.readOnly") {
                    Some(_) => "args.readOnly",
                    None => "readOnly",
                };
                Some(Some((span.start, path)))
            }
            Some(_) => None,
            None => match tree.defaulted(invoke, scope, "readOnly") {
                Some(Expr::Bool(true, _)) => Some(None),
                _ => None,
            },
        },
        _ => None,
    }
}

/// `RCL7017`: a process declared read-only runs an action that changes a
/// machine.
pub(crate) fn suspicious_read_only(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    tree.walk(&mut |node, scope| {
        let Node::Invoke(invoke) = node else { return };
        let Some(at) = declared(tree, invoke, scope) else {
            return;
        };
        let Some(command) = argument(invoke, "cmd", true).and_then(words::command) else {
            return;
        };
        let Some(change) = change(&command) else {
            return;
        };
        let head = invoke.head[0].span.start;
        out.push(tree.finding(
            Code::SuspiciousReadOnly,
            at.map_or(head, |(start, _)| start),
            format!("the process is declared read-only, and {change} changes a machine"),
            Some(head),
            at.map(|(_, path)| path),
        ));
    });
}
