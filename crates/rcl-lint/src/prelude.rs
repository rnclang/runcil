//! `RCL7019`: a declaration of the file hides a name that the prelude gives
//! (language.md, sections 28.8 and 40.7).

use std::collections::HashSet;

use rcl_contract::manifest;
use rcl_diag::Code;
use rcl_syntax::ast::{Decl, GroupPart, Ident, ParamEntry, Property, Session};

use crate::Finding;
use crate::tree::{Node, Tree, properties};

/// The record types that every file names without an import.
const TYPES: [&str; 4] = ["Host", "Inventory", "HostFacts", "OsRelease"];

/// The session types of the prelude whose names a declaration can hide.
/// `local` is a name of the language.
const SESSIONS: [&str; 2] = ["sudo", "ssh"];

/// What the prelude gives, and the findings so far.
struct Names<'t, 'a, 'o> {
    tree: &'t Tree<'a>,
    /// The first names of the operations.
    operations: HashSet<String>,
    out: &'o mut Vec<Finding>,
}

impl Names<'_, '_, '_> {
    fn report(&mut self, name: &Ident, owner: Option<u32>, message: String) {
        self.out.push(self.tree.finding(
            Code::HidesPreludeName,
            name.span.start,
            message,
            owner,
            None,
        ));
    }

    /// A record type or a type parameter. The annotation of both stands before
    /// the record type, which starts at `owner`.
    fn record(&mut self, name: &Ident, owner: u32) {
        if TYPES.contains(&name.name.as_str()) {
            let message = format!(
                "{0} hides the record type {0} of the prelude in this file: \
                 after import \"std/prelude\" as p, that type is p.{0}",
                name.name
            );
            self.report(name, Some(owner), message);
        }
    }

    /// An alias, a declared operation or a session, which hides operations
    /// and sessions.
    fn head(&mut self, name: &Ident, owner: Option<u32>) {
        if self.operations.contains(&name.name) {
            let message = format!(
                "{0} hides the operations of the prelude that start with {0} in this file: \
                 after import \"std/prelude\" as p, they start with p.{0}",
                name.name
            );
            self.report(name, owner, message);
        } else {
            self.value(name, owner);
        }
    }

    fn sessions(&mut self, sessions: &[Session]) {
        for session in sessions {
            self.head(&session.name, Some(session.header.start));
        }
    }

    /// A name of the value name space, which hides `sudo` and `ssh`.
    fn value(&mut self, name: &Ident, owner: Option<u32>) {
        if SESSIONS.contains(&name.name.as_str()) {
            let message = format!(
                "{0} hides the name {0} of the prelude in this file: \
                 a declared session of the type {0} reaches it",
                name.name
            );
            self.report(name, owner, message);
        }
    }

    /// The names of `each` of a step or of a group.
    fn each<'p>(&mut self, props: impl Iterator<Item = &'p Property>, owner: u32) {
        for property in props {
            if let Property::Each(each) = property {
                for name in &each.names {
                    self.value(name, Some(owner));
                }
            }
        }
    }
}

/// Reports every declaration that hides a record type, the first name of an
/// operation, or `sudo` or `ssh`. A template sees no session, and neither
/// does an expression, so their variables hide nothing.
pub(crate) fn hides_prelude_name(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    let first = |name: &str| name.split('.').next().unwrap_or(name).to_owned();
    let contracted = tree.contracts.iter().flat_map(|c| &c.operations);
    let mut names = Names {
        tree,
        operations: contracted
            .map(|op| first(&op.name))
            .chain(
                manifest::prelude()
                    .operations
                    .iter()
                    .map(|op| first(&op.name)),
            )
            .collect(),
        out,
    };
    for decl in &tree.file.declarations {
        match decl {
            Decl::Import(import) => names.head(&import.alias, Some(import.span.start)),
            Decl::Operation(operation) => {
                names.head(&operation.name, Some(operation.header.start));
            }
            Decl::Record(record) => {
                let owner = record.header.start;
                names.record(&record.name, owner);
                for formal in &record.formals {
                    names.record(formal, owner);
                }
            }
            Decl::Params(params) => {
                for entry in &params.entries {
                    if let ParamEntry::Named(param) = entry {
                        names.value(&param.name, Some(param.span.start));
                    }
                }
            }
            Decl::Secret(secret) => names.value(&secret.name, Some(secret.span.start)),
            Decl::Session(session) => {
                names.head(&session.name, Some(session.header.start));
            }
            Decl::Sessions(_, sessions) => names.sessions(sessions),
            _ => {}
        }
    }
    let mut nodes = Vec::new();
    tree.walk(&mut |node, _| nodes.push(node));
    for node in nodes {
        match node {
            Node::Binding(binding) => {
                names.value(&binding.name, Some(binding.name.span.start));
            }
            Node::Invoke(invoke) => {
                let owner = invoke.head[0].span.start;
                names.each(properties(invoke), owner);
                if let Some(alias) = &invoke.alias {
                    names.value(alias, Some(owner));
                }
            }
            Node::Group(group) => {
                let owner = group.header.start;
                let parts = group.parts.iter().filter_map(|part| match part {
                    GroupPart::Property(property) => Some(property.as_ref()),
                    _ => None,
                });
                let prefixes = group.prefixes.iter().map(|p| &p.property);
                names.each(prefixes.chain(parts), owner);
                if let Some(alias) = &group.alias {
                    names.value(alias, Some(owner));
                }
                for part in &group.parts {
                    if let GroupPart::Sessions(_, sessions) = part {
                        names.sessions(sessions);
                    }
                }
            }
            Node::Match(step) => {
                if let Some(alias) = &step.alias {
                    names.value(alias, None);
                }
            }
            Node::Handler(_) => {}
        }
    }
}
