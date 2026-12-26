//! The operations of the prelude that are modules (language.md, section
//! 13.16). Their manifest and modules are the files of `std/prelude/` of the
//! pinned specification, which `rcl-contract` embeds. A project gets the
//! module of such an operation only if one of its files can invoke it, so a
//! program has no code of the others.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rcl_contract::Contract;
use rcl_contract::manifest::{self, Manifest};
use rcl_syntax::ast::{self, Decl, GroupPart, Item, Property};

use crate::project::Module;

/// The prefix of the source names of the modules of the prelude.
pub(crate) const DIR: &str = "std/prelude/";

/// The modules of the prelude that the files of a project can invoke.
pub(crate) struct Loaded {
    /// The modules, which follow the modules of the project.
    pub modules: Vec<Module>,
    /// For each operation of the prelude that a file can invoke, the index
    /// of its module among the modules of the project followed by these.
    pub index: BTreeMap<String, usize>,
    /// For each module of the project followed by these, the operations of
    /// the prelude that it can invoke.
    pub invoked: Vec<BTreeSet<String>>,
    pub manifest: Manifest,
}

/// Loads the modules of the prelude that `modules`, or a module that they
/// load, can invoke. `modules` has `count` entries.
pub(crate) fn load<'m>(
    modules: impl Iterator<Item = &'m Module>,
    count: usize,
    contracts: &[Contract],
) -> Loaded {
    let manifest = manifest::prelude();
    // The names that can stand for a session before the head: the session
    // types of the contracts and the names of the language.
    let session_words: BTreeSet<&str> = contracts
        .iter()
        .flat_map(|c| &c.sessions)
        .map(|s| s.name.as_str())
        .chain(crate::session::RESERVED)
        .collect();
    let mut invoked: Vec<BTreeSet<String>> = modules
        .map(|m| invocations(&m.parsed.file, &manifest, &session_words))
        .collect();
    let mut loaded = Vec::new();
    let mut index = BTreeMap::new();
    let mut by_module: HashMap<String, usize> = HashMap::new();
    let mut queue: Vec<String> = invoked.iter().flatten().cloned().collect();
    while let Some(name) = queue.pop() {
        if index.contains_key(&name) {
            continue;
        }
        let op = manifest
            .operation(&name)
            .expect("only operations of the manifest are invoked");
        let at = match by_module.get(&op.module) {
            Some(&at) => at,
            None => {
                let text = manifest::prelude_file(&op.module)
                    .unwrap_or_else(|| panic!("{DIR}{}: the module is missing", op.module));
                let parsed = rcl_syntax::parse(&format!("{DIR}{}", op.module), text.as_bytes());
                let calls = invocations(&parsed.file, &manifest, &session_words);
                queue.extend(calls.iter().cloned());
                invoked.push(calls);
                loaded.push(Module {
                    parsed,
                    imports: Vec::new(),
                    embeds: crate::embed::Embeds::new(),
                    resources: Vec::new(),
                    external: HashMap::new(),
                    packages: Vec::new(),
                    standard: true,
                });
                let at = count + loaded.len() - 1;
                by_module.insert(op.module.clone(), at);
                at
            }
        };
        index.insert(name, at);
    }
    Loaded {
        modules: loaded,
        index,
        invoked,
        manifest,
    }
}

/// The heads of the invocations of the steps of `file`, also of those in
/// hooks, groups, cases, handlers and declared operations, and the operations
/// that its
/// `defaults` blocks name, as written.
pub fn invocation_heads(file: &ast::File) -> Vec<&[ast::Ident]> {
    let mut heads = Vec::new();
    items(&file.items, &mut heads);
    for decl in &file.declarations {
        match decl {
            Decl::Handler(handler) => items(&handler.body.items, &mut heads),
            Decl::Defaults(defaults) => heads.extend(defaults.operations.iter().map(Vec::as_slice)),
            Decl::Operation(operation) => heads.extend(invocation_heads(&operation.body)),
            _ => {}
        }
    }
    heads
}

/// The operations of `manifest` that the steps of `file` can invoke: every
/// head of an invocation that names one, also after a name that can be a
/// session: one that the file declares or one of `session_words`. An alias
/// of the file comes before an operation, and the alias of the prelude
/// before a hidden one (language.md, section 13.10).
fn invocations(
    file: &ast::File,
    manifest: &Manifest,
    session_words: &BTreeSet<&str>,
) -> BTreeSet<String> {
    let heads = invocation_heads(file);
    let mut sessions: HashSet<String> = session_words.iter().map(|w| (*w).to_owned()).collect();
    let mut aliases = HashSet::new();
    let mut prelude = HashSet::new();
    crate::session::group_sessions(&file.items, &mut sessions);
    // The names of the sessions of an operation count for the whole file: a
    // module that is loaded too much costs little.
    let operations = file.declarations.iter().filter_map(|decl| match decl {
        Decl::Operation(operation) => Some(operation),
        _ => None,
    });
    for operation in operations {
        crate::session::group_sessions(&operation.body.items, &mut sessions);
        aliases.insert(operation.name.name.as_str());
    }
    let inner = file.declarations.iter().flat_map(|decl| match decl {
        Decl::Operation(operation) => operation.body.declarations.as_slice(),
        _ => &[],
    });
    for decl in file.declarations.iter().chain(inner) {
        match decl {
            Decl::Handler(handler) => {
                crate::session::group_sessions(&handler.body.items, &mut sessions);
            }
            Decl::Session(session) => {
                sessions.insert(session.name.name.clone());
            }
            Decl::Sessions(_, list) => {
                sessions.extend(list.iter().map(|s| s.name.name.clone()));
            }
            Decl::Import(import) if crate::project::is_prelude(import) => {
                prelude.insert(import.alias.name.as_str());
            }
            Decl::Import(import) => {
                aliases.insert(import.alias.name.as_str());
            }
            _ => {}
        }
    }
    let mut names = BTreeSet::new();
    let mut add = |head: &[ast::Ident]| {
        let head = match head {
            [first, rest @ ..] if prelude.contains(first.name.as_str()) => rest,
            [first, ..] if aliases.contains(first.name.as_str()) => return,
            _ => head,
        };
        let name = crate::module::joined(head);
        if manifest.operation(&name).is_some() {
            names.insert(name);
        }
    };
    for head in heads {
        // The session of a group is no name outside of it, so its name can
        // also start an operation.
        add(head);
        if let [first, rest @ ..] = head
            && !rest.is_empty()
            && sessions.contains(first.name.as_str())
        {
            add(rest);
        }
    }
    names
}

fn items<'a>(items: &'a [Item], heads: &mut Vec<&'a [ast::Ident]>) {
    for item in items {
        match item {
            Item::Values(_) => {}
            Item::Invoke(invoke) => {
                heads.push(invoke.operation_head());
                for property in invoke
                    .prefixes
                    .iter()
                    .map(|p| &p.property)
                    .chain(&invoke.props)
                {
                    hook(property, heads);
                }
            }
            Item::Group(group) => {
                for prefix in &group.prefixes {
                    hook(&prefix.property, heads);
                }
                for part in &group.parts {
                    match part {
                        GroupPart::Property(property) => hook(property, heads),
                        GroupPart::Handler(handler) => self::items(&handler.body.items, heads),
                        GroupPart::Steps(steps) => self::items(&steps.items, heads),
                        GroupPart::Defaults(defaults) => {
                            heads.extend(defaults.operations.iter().map(Vec::as_slice));
                        }
                        GroupPart::Values(_) | GroupPart::Sessions(..) | GroupPart::On(_) => {}
                    }
                }
            }
            Item::Match(step) => {
                for case in &step.cases {
                    self::items(&case.items, heads);
                }
            }
        }
    }
}

fn hook<'a>(property: &'a Property, heads: &mut Vec<&'a [ast::Ident]>) {
    if let Property::Hook { body, .. } = property {
        items(&body.items, heads);
    }
}
