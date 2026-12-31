//! Plain variable files, resolved in play order before inferring types.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::args::Arg;
use crate::disk;
use crate::yaml::{self, Kind, Node};

/// File contents do not occupy lines of the playbook. Attach diagnostics
/// to the corresponding file in vars_files. Refuse encrypted values before
/// any part of the file can enter the generated source or its report.
fn locate(node: &mut Node, line: usize) -> Option<()> {
    node.line = line;
    match &mut node.kind {
        Kind::Map(pairs) => {
            for (k, v) in pairs {
                locate(k, line)?;
                locate(v, line)?;
            }
        }
        Kind::Seq(items) => {
            for n in items {
                locate(n, line)?;
            }
        }
        Kind::Scalar(s) if protected(s) => return None,
        _ => {}
    }
    Some(())
}

fn protected(s: &yaml::Scalar) -> bool {
    matches!(s.tag.as_deref(), Some("!vault" | "!vault-encrypted"))
        || s.text.contains("$ANSIBLE_VAULT;")
        || s.text.contains("ENC[")
}

/// Validate the options of a static playbook import for both readers.
/// Imported variables are play variables. Ansible treats a variable named
/// tags as an instruction on this particular directive.
pub(crate) fn import_options(node: &Node, name: &str) -> Result<(), String> {
    for (key, _) in node.entries().unwrap_or_default() {
        let key = key.text().unwrap_or_default();
        if !matches!(key, "import_playbook" | "name" | "vars") {
            return Err(format!(
                "{key} on import_playbook is not converted: write it into the playbook {name}"
            ));
        }
    }
    let Some(vars) = node.get("vars") else {
        return Ok(());
    };
    if !import_values(vars) {
        return Err("vars on import_playbook needs a mapping of ordinary variable names to literal text, integers or booleans".into());
    }
    Ok(())
}

fn import_values(vars: &Node) -> bool {
    use crate::value::{self, Scalar};
    vars.entries().is_some_and(|pairs| {
        pairs.iter().all(|(key, value)| {
            matches!(value::scalar(key), Some(Scalar::Str(k)) if value::is_name(&k)
                && k != "tags" && !crate::play::magic(&k))
                && matches!(
                    value::scalar(value),
                    Some(Scalar::Str(_) | Scalar::Int(_) | Scalar::Bool(_))
                )
                && value.scalar().is_some_and(|s| !protected(s))
        })
    })
}

/// Apply the outer import after the variables of the inner one or the
/// play itself, but before vars_files. Do this on a fresh playbook for
/// each occurrence so variables cannot reach a sibling import.
pub(crate) fn inherit(play: &mut Node, vars: &Node) -> Result<(), &'static str> {
    let line = play.line;
    let directive = crate::imports(play);
    let Kind::Map(entries) = &mut play.kind else {
        return Err("a play is a mapping");
    };
    let mut incoming = vars.clone();
    locate(&mut incoming, line).ok_or("cannot import protected play variables")?;
    let Some((_, own)) = entries.iter_mut().find(|(k, _)| k.text() == Some("vars")) else {
        entries.push((crate::by_system::scalar(&incoming, "vars"), incoming));
        return Ok(());
    };
    // Leave invalid options intact for import_options to report, even
    // when an outer import would replace every offending value.
    if directive && !import_values(own) {
        return Ok(());
    }
    if !directive && own.is_null() {
        *own = incoming;
        return Ok(());
    }
    let (Kind::Map(own), Kind::Map(values)) = (&mut own.kind, incoming.kind) else {
        return Err("vars of a play with import variables must be a mapping");
    };
    // Place new bindings before local expressions that may read them.
    let mut values = values;
    let names = values
        .iter()
        .filter_map(|(k, _)| k.text())
        .collect::<HashSet<_>>();
    own.retain(|(k, _)| !k.text().is_some_and(|key| names.contains(key)));
    values.append(own);
    *own = values;
    Ok(())
}

fn files(play: &Node, dir: &Path) -> Option<Node> {
    let list = play.get("vars_files")?;
    let files = list.items().unwrap_or_else(|| std::slice::from_ref(list));
    let mut values = match play.get("vars") {
        None => Vec::new(),
        Some(v) => v.entries()?.to_vec(),
    };
    let mut positions = HashMap::new();
    for (i, (k, _)) in values.iter().enumerate() {
        positions.insert(k.text()?.to_owned(), i);
    }
    for file in files {
        let arg = Arg::of(file);
        let (path, fixed) = match crate::sources::anchored(&arg) {
            Some(("playbook_dir", rest)) => (Path::new(rest), true),
            _ => (Path::new(arg.literal_text()?), false),
        };
        // Ansible looks into vars/ first, unless the name starts with it.
        let nested = Path::new("vars").join(path);
        let first = !fixed && !path.starts_with("vars") && !path.is_absolute();
        let nested = Some(nested).filter(|nested| {
            let found = disk::local_candidate(dir, nested);
            first && !found.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        });
        let source = disk::configuration(dir, nested.as_deref().unwrap_or(path))?;
        let mut doc = yaml::parse(&source).ok()?;
        if doc.get("sops").is_some() {
            return None;
        }
        locate(&mut doc, file.line)?;
        let Kind::Map(entries) = doc.kind else {
            return None;
        };
        for (key, value) in entries {
            let name = key.text()?;
            if !crate::value::is_name(name) {
                return None;
            }
            if let Some(&i) = positions.get(name) {
                values[i] = (key, value);
            } else {
                positions.insert(name.to_owned(), values.len());
                values.push((key, value));
            }
        }
    }
    Some(Node {
        kind: Kind::Map(values),
        line: list.line,
        column: list.column,
    })
}

/// Do not expose a partial merge. On any failure leave the original key
/// for the normal diagnostic and the explicit failure step.
pub(crate) fn resolve(play: &mut Node, dir: &Path) {
    let Some(merged) = files(play, dir) else {
        return;
    };
    let Kind::Map(entries) = &mut play.kind else {
        return;
    };
    entries.retain(|(k, _)| k.text() != Some("vars"));
    for (key, value) in entries {
        if key.text() == Some("vars_files")
            && let Kind::Scalar(name) = &mut key.kind
        {
            name.text = "vars".to_owned();
            *value = merged;
            return;
        }
    }
}
