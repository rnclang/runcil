//! Public names of a static SOPS input. No payload, metadata or decryption
//! command is copied to the output. The caller supplies the protected values.

use std::collections::BTreeMap;
use std::path::{Component, Path};

use crate::args::Arg;
use crate::disk;
use crate::jinja::{self, Expr, Piece};
use crate::roles::Project;
use crate::value::is_name;
use crate::yaml::{self, Kind, Node, Scalar};

type Fields = BTreeMap<String, String>;

#[derive(Default)]
pub(crate) struct Inputs {
    /// Secret name to the public path of the field.
    pub(crate) sources: Fields,
    /// The records in source order. The keys may be used in public paths.
    groups: BTreeMap<String, Vec<(String, Fields)>>,
    pub(crate) line: usize,
}

/// Maps the secret names of a converted scenario to the public field paths
/// of one encrypted document. The same parser accepts a document during
/// conversion and before a run. Comments are never part of a binding.
pub fn sops_bindings(text: &str) -> Option<BTreeMap<String, Vec<String>>> {
    let inputs = Inputs::parse("", text)?;
    let mut paths = BTreeMap::new();
    for (group, rows) in inputs.groups {
        for (key, fields) in rows {
            for (field, name) in fields {
                paths.insert(name, vec![group.clone(), key.clone(), field]);
            }
        }
    }
    for name in inputs.sources.into_keys() {
        paths.entry(name.clone()).or_insert_with(|| vec![name]);
    }
    Some(paths)
}

fn encrypted(node: &Node) -> bool {
    node.scalar().is_some_and(|s| {
        s.tag.is_none()
            && !s.quiet
            && s.text.starts_with("ENC[AES256_GCM,data:")
            && s.text.ends_with(",type:str]")
            && s.text.contains(",iv:")
            && s.text.contains(",tag:")
    })
}

fn word(node: &Node) -> Option<&str> {
    let name = node.text()?;
    (is_name(name) && name.len() <= 128).then_some(name)
}

fn load(task: &Node) -> Option<&str> {
    let args = task.get("community.sops.load_vars")?;
    if task
        .entries()?
        .iter()
        .any(|(k, _)| !matches!(k.text(), Some("name" | "community.sops.load_vars")))
        || args.entries()?.len() != 1
    {
        return None;
    }
    let file = args.get("file")?;
    let arg = Arg::of(file);
    let path = Path::new(arg.literal_text()?);
    if !matches!(path.extension()?.to_str()?, "yml" | "yaml")
        || !path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        || path.to_str()?.chars().any(char::is_control)
    {
        return None;
    }
    file.text()
}

/// A name under vars/ would change which source file Ansible selects.
/// Decline unreadable paths and links without following them.
fn unambiguous(dir: &Path, file: &Path) -> bool {
    let Ok(mut path) = disk::canonicalize(&dir.join(".")) else {
        return false;
    };
    for part in Path::new("vars").join(file).components() {
        path.push(part);
        match path.symlink_metadata() {
            Ok(m) if m.is_symlink() => return false,
            Ok(_) => {}
            Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
        }
    }
    false
}

impl Inputs {
    pub(crate) fn group(&self, name: &str) -> bool {
        self.groups.contains_key(name)
    }

    fn insert(&mut self, name: String, path: String, value: &Node) -> Option<()> {
        if !encrypted(value) || self.sources.insert(name, path).is_some() {
            return None;
        }
        Some(())
    }

    fn read(path: &str, dir: &Path) -> Option<Self> {
        let file = Path::new(path);
        if !unambiguous(dir, file) {
            return None;
        }
        Inputs::parse(path, &disk::configuration(dir, file)?)
    }

    fn parse(path: &str, text: &str) -> Option<Self> {
        let doc = yaml::strict(text).ok()?;
        if !encrypted(doc.get("sops")?.get("mac")?) {
            return None;
        }
        let mut data = Self::default();
        for (root, value) in doc.entries()? {
            let name = word(root)?;
            if name == "sops" {
                continue;
            }
            if value.scalar().is_some() {
                data.insert(name.into(), format!("{path} [{name}]"), value)?;
                continue;
            }
            let mut rows = Vec::new();
            for (record, fields) in value.entries()? {
                let key = record.text()?;
                if key.is_empty()
                    || key.len() > 128
                    || matches!(key, "." | "..")
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
                {
                    return None;
                }
                let id = key.replace('.', "_dot_").replace('-', "_dash_");
                let mut row = Fields::new();
                for (field, leaf) in fields.entries()? {
                    let field = word(field)?;
                    let hidden = format!("sops_{name}_{id}_{field}");
                    data.insert(
                        hidden.clone(),
                        format!("{path} [{name}][{key}][{field}]"),
                        leaf,
                    )?;
                    row.insert(field.into(), hidden);
                }
                if row.is_empty() {
                    return None;
                }
                rows.push((key.into(), row));
            }
            if rows.is_empty() || data.groups.insert(name.into(), rows).is_some() {
                return None;
            }
        }
        if data.sources.is_empty() || data.groups.keys().any(|k| data.sources.contains_key(k)) {
            return None;
        }
        Some(data)
    }

    /// Keep a single loop and notification. Only its public names form
    /// the iteration list. The file contents select a protected value.
    fn contents(&self, task: &Node) -> Option<(Vec<Node>, String)> {
        let arg = task.get("loop")?;
        let Expr::Filter(input, filter, args) = expression(arg)? else {
            return None;
        };
        let Expr::Name(group) = *input else {
            return None;
        };
        if filter != "dict2items" || !args.list.is_empty() || !args.named.is_empty() {
            return None;
        }
        let rows = self.groups.get(&group)?;
        let copy = task
            .get("copy")
            .or_else(|| task.get("ansible.builtin.copy"))?;
        let Expr::Attr(record, field) = expression(copy.get("content")?)? else {
            return None;
        };
        let Expr::Attr(item, member) = *record else {
            return None;
        };
        if !matches!(*item, Expr::Name(ref n) if n=="item") || member != "value" {
            return None;
        }
        if let Some(control) = task.get("loop_control")
            && (control.entries()?.len() != 1 || control.get("label").is_none())
        {
            return None;
        }
        if task.get("register").is_some() || task.get("vars").is_some() || rows.len() > 32 {
            return None;
        }
        let mut names = Vec::new();
        let mut result = String::new();
        for (i, (key, fields)) in rows.iter().enumerate() {
            let text = |s: &str| Node {
                kind: Kind::Scalar(Scalar {
                    text: s.into(),
                    plain: false,
                    tag: None,
                    quiet: false,
                }),
                line: arg.line,
                column: arg.column,
            };
            names.push(Node {
                kind: Kind::Map(vec![(text("key"), text(key))]),
                line: arg.line,
                column: arg.column,
            });
            result.push_str(fields.get(&field)?);
            if i + 1 < rows.len() {
                result.push_str(&format!(" if item.key == '{key}' else "));
            }
        }
        Some((names, format!("{{{{ {result} }}}}")))
    }

    pub(crate) fn expand(&self, list: &mut Node) {
        let Kind::Seq(tasks) = &mut list.kind else {
            return;
        };
        for task in tasks {
            if let Some((names, select)) = self.contents(task) {
                let module = if task.get("copy").is_some() {
                    "copy"
                } else {
                    "ansible.builtin.copy"
                };
                if let Some(copy) = child(task, module) {
                    set_content(copy, select);
                }
                if let Some(node) = child(task, "loop") {
                    node.kind = Kind::Seq(names);
                }
            }
        }
    }
}

fn expression(node: &Node) -> Option<Expr> {
    let s = node.scalar()?;
    if s.quiet || s.tag.is_some() {
        return None;
    }
    match jinja::pieces(&s.text).ok()?.as_slice() {
        [Piece::Insert(e)] => Some(e.clone()),
        _ => None,
    }
}

fn child<'a>(node: &'a mut Node, key: &str) -> Option<&'a mut Node> {
    let Kind::Map(pairs) = &mut node.kind else {
        return None;
    };
    pairs
        .iter_mut()
        .find(|(k, _)| k.text() == Some(key))
        .map(|(_, v)| v)
}

fn set_content(module: &mut Node, select: String) {
    if let Some(node) = child(module, "content")
        && let Kind::Scalar(s) = &mut node.kind
    {
        s.text = select;
    }
}

/// Only a single standalone play can own these bindings. A failure keeps
/// the original task, so normal conversion emits a guarded failure.
pub(crate) fn prepare(project: &Project, play: &mut Node, dir: &Path) -> Option<()> {
    let task = play.get("pre_tasks")?.items()?.first()?;
    let path = load(task)?;
    if play.get("vars_files").is_some() {
        return None;
    }
    let mut inputs = Inputs::read(path, dir)?;
    inputs.line = task.line;
    if inputs
        .sources
        .keys()
        .chain(inputs.groups.keys())
        .any(|name| {
            play.get("vars").and_then(|v| v.get(name)).is_some()
                || project.is_vaulted(name)
                || project.inventory_type(name).is_some()
        })
    {
        return None;
    }
    let Kind::Seq(tasks) = &mut child(play, "pre_tasks")?.kind else {
        return None;
    };
    tasks.remove(0);
    for name in inputs.sources.keys() {
        project.set_by_vault(name, None);
    }
    for name in inputs.groups.keys() {
        project.set_by_vault(
            name,
            Some("an encrypted dictionary needs a copy loop over its public keys".into()),
        );
    }
    for key in ["pre_tasks", "tasks", "post_tasks"] {
        if let Some(list) = child(play, key) {
            inputs.expand(list);
        }
    }
    *project.sops.borrow_mut() = Some(inputs);
    Some(())
}
