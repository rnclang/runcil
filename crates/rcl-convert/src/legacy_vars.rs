//! Older Ansible controllers accepted a sequence of mappings as the
//! variables of a play, task or block. Resolve it before looking for
//! reads and imports so every pass sees the same scope.

use std::collections::HashMap;

use crate::play::include_of;
use crate::value::{self, Scalar};
use crate::yaml::{Kind, Node};

type Problem = (usize, &'static str);

/// Walk the sections containing plays and tasks. A field named `vars`
/// in a module argument, variable value or inventory is ordinary data.
pub(crate) fn expand(node: &mut Node, notes: &mut Vec<(usize, String)>) -> Result<(), Problem> {
    let Kind::Seq(items) = &mut node.kind else {
        return Ok(());
    };
    for item in items {
        if crate::imports(item) {
            continue;
        }
        let play = item.get("hosts").is_some();
        let static_role = include_of(item) == Some("import_role");
        let Kind::Map(entries) = &mut item.kind else {
            continue;
        };
        for (key, value) in entries {
            match key.text() {
                Some("vars") => variables(value, static_role, notes)?,
                Some("roles") if play => {
                    for role in value.items().unwrap_or_default() {
                        if let Some(vars) = role.get("vars").filter(|v| v.items().is_some()) {
                            return Err((vars.line, STATIC_ROLE));
                        }
                    }
                }
                Some("pre_tasks" | "tasks" | "post_tasks" | "handlers") if play => {
                    expand(value, notes)?;
                }
                Some("block" | "rescue" | "always") if !play => expand(value, notes)?,
                _ => {}
            }
        }
    }
    Ok(())
}

const STATIC_ROLE: &str = "a list of vars on a static role can leave variables visible outside the role on some Ansible versions: check their scope and write a mapping";

fn variables(
    node: &mut Node,
    static_role: bool,
    notes: &mut Vec<(usize, String)>,
) -> Result<(), Problem> {
    let Some(parts) = node.items() else {
        return Ok(());
    };
    if static_role {
        return Err((node.line, STATIC_ROLE));
    }
    let mut result: Vec<(Node, Node)> = Vec::new();
    let mut positions = HashMap::new();
    for part in parts {
        for (key, value) in part
            .entries()
            .ok_or((part.line, "each entry in a list of vars must be a mapping"))?
        {
            // Validate even names that a later entry replaces. Never print
            // the key or value in a diagnostic, including under no_log.
            let name = match value::scalar(key) {
                Some(Scalar::Str(name)) if value::is_name(&name) && !keyword(&name) => name,
                _ => {
                    return Err((
                        key.line,
                        "a key in a list of vars must be a valid variable name",
                    ));
                }
            };
            let index = *positions.entry(name).or_insert(result.len());
            if let Some(old) = result.get_mut(index) {
                if old.1.entries().is_some() && value.entries().is_some() {
                    return Err((
                        key.line,
                        "a list of vars repeats a mapping: write the intended value explicitly because hash_behaviour can change the result",
                    ));
                }
                *old = (key.clone(), value.clone());
            } else {
                result.push((key.clone(), value.clone()));
            }
        }
    }
    node.kind = Kind::Map(result);
    notes.push((node.line, "vars is a list of mappings as accepted by ansible-core before 2.18. Later entries replace earlier values".into()));
    Ok(())
}

// The historical controllers use Python's isidentifier and iskeyword.
fn keyword(name: &str) -> bool {
    matches!(
        name,
        "False"
            | "None"
            | "True"
            | "and"
            | "as"
            | "assert"
            | "async"
            | "await"
            | "break"
            | "class"
            | "continue"
            | "def"
            | "del"
            | "elif"
            | "else"
            | "except"
            | "finally"
            | "for"
            | "from"
            | "global"
            | "if"
            | "import"
            | "in"
            | "is"
            | "lambda"
            | "nonlocal"
            | "not"
            | "or"
            | "pass"
            | "raise"
            | "return"
            | "try"
            | "while"
            | "with"
            | "yield"
    )
}
