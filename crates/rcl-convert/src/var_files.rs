//! Plain variable files, resolved in play order before inferring types.

use std::collections::HashMap;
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
        Kind::Scalar(s)
            if s.tag.as_deref() == Some("!vault")
                || s.text.contains("$ANSIBLE_VAULT;")
                || s.text.contains("ENC[") =>
        {
            return None;
        }
        _ => {}
    }
    Some(())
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
        let path = arg.literal_text()?;
        let source = disk::configuration(dir, Path::new(path))?;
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
