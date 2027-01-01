//! The owners of advice and the lint annotations that suppress it
//! (language.md, section 40.6).
//!
//! Each piece of advice is about one owner, as a whole or about one of its
//! properties. [`owners`] models the owners of a selected file with the
//! canonical paths of the properties that their source gives, whatever the
//! layout: `@[policy.timeout]`, `policy.timeout` on the line or in the
//! block, and `timeout` in a block `policy:` all have the path
//! `policy.timeout`. [`validate`] checks every `@nolint` of the owners
//! against the registered rules, and [`suppress`] matches advice to the
//! entries of the annotations and reports the entries that matched nothing.

use std::collections::HashSet;

use rcl_diag::{Code, Diagnostic, Source, Span};
use rcl_syntax::ast::{
    Annotation, AnnotationKind, ArgValue, Decl, Expr, Fields, GroupPart, Invoke, Item, Key, Output,
    ParamEntry, Property, Session, TemplatePart, Values,
};

use crate::tree::Tree;
use crate::visit::{Part, each, elements, roots};
use crate::{Finding, Registry, UNUSED, Unit};

/// What an owner is. Only an invocation and a group have properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An import.
    Import,
    /// A parameter, also of a `params` block.
    Param,
    /// A secret, a record type, a template, a session or an operation that
    /// the file declares.
    Declaration,
    /// A binding of a `values` block.
    Binding,
    /// An invocation of an operation or a module.
    Invoke,
    /// A group.
    Group,
    /// The output of a file or of a case.
    Output,
    /// An element of a list block. No advice is about an element, but an
    /// entry of its annotations matches the advice from its start to `end`.
    Element {
        /// The end of its value.
        end: u32,
    },
}

/// An owner of advice and of lint annotations.
#[derive(Debug, Clone)]
pub struct Owner {
    /// What it is.
    pub kind: Kind,
    /// Its first token after its annotations and prefix properties. For an
    /// element, that is the first token after the dash.
    pub start: u32,
    /// The canonical path of each property that the source gives, with
    /// the first token of its value. A block gives its own path too.
    pub properties: Vec<(String, u32)>,
    /// Its `@nolint` annotations.
    pub annotations: Vec<Annotation>,
}

impl Owner {
    fn new(kind: Kind, start: u32, annotations: &[Annotation]) -> Self {
        Self {
            kind,
            start,
            properties: Vec::new(),
            annotations: annotations
                .iter()
                .filter(|d| d.kind == AnnotationKind::NoLint)
                .cloned()
                .collect(),
        }
    }
}

/// The owners of a selected file, at any depth: a step of a group, of a
/// hook, of a handler or of a case is an owner of its own. The elements of
/// list blocks come last, and only those with a `@nolint`.
pub fn owners(unit: &Unit<'_>) -> Vec<Owner> {
    let tree = Tree::new(unit);
    let mut owners: Vec<Owner> = tree.all().flat_map(owners_of).collect();
    for tree in tree.all() {
        elements_of(tree, &mut owners);
    }
    owners
}

/// The owners of a file or of the block of an operation, without the
/// elements of list blocks.
fn owners_of(tree: &Tree<'_>) -> Vec<Owner> {
    let file = tree.file;
    let mut walk = Walk {
        tree,
        owners: Vec::new(),
    };
    for decl in &file.declarations {
        match decl {
            Decl::Import(import) => walk.owners.push(Owner::new(
                Kind::Import,
                import.span.start,
                &import.annotations,
            )),
            Decl::Params(params) => {
                for entry in &params.entries {
                    if let ParamEntry::Named(param) = entry {
                        walk.owners.push(Owner::new(
                            Kind::Param,
                            param.span.start,
                            &param.annotations,
                        ));
                    }
                }
            }
            Decl::Secret(secret) => {
                walk.declaration(secret.span, &secret.annotations);
            }
            Decl::Record(record) => walk.declaration(record.header, &record.annotations),
            Decl::Session(session) => walk.declaration(session.header, &session.annotations),
            Decl::Operation(operation) => {
                walk.declaration(operation.header, &operation.annotations);
            }
            Decl::Sessions(_, sessions) => walk.sessions(sessions),
            Decl::Handler(handler) => walk.items(&handler.body.items),
            Decl::Template(template) => {
                walk.declaration(template.header, &template.annotations);
                for part in &template.parts {
                    if let TemplatePart::Values(values) = part {
                        walk.values(values);
                    }
                }
            }
            _ => {}
        }
    }
    walk.items(&file.items);
    walk.output(file.output.as_ref());
    walk.owners
}

/// Adds the elements of list blocks that have an annotation.
fn elements_of(tree: &Tree<'_>, owners: &mut Vec<Owner>) {
    roots(tree, &mut |root, _| {
        let Part::Expr(root) = root else { return };
        each(root, &mut |part| {
            let Part::Expr(expr) = part else { return };
            for element in elements(expr).iter().flat_map(|e| &e.items) {
                if !element.annotations.is_empty() {
                    let span = element.value.span();
                    let kind = Kind::Element { end: span.end };
                    owners.push(Owner::new(kind, span.start, &element.annotations));
                }
            }
        });
    });
}

struct Walk<'t, 'a> {
    tree: &'t Tree<'a>,
    owners: Vec<Owner>,
}

impl Walk<'_, '_> {
    fn declaration(&mut self, span: Span, annotations: &[Annotation]) {
        self.owners
            .push(Owner::new(Kind::Declaration, span.start, annotations));
    }

    fn sessions(&mut self, sessions: &[Session]) {
        for session in sessions {
            self.declaration(session.header, &session.annotations);
        }
    }

    fn items(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::Values(values) => self.values(values),
                Item::Invoke(invoke) => self.invoke(invoke),
                Item::Group(group) => {
                    let mut owner = Owner::new(Kind::Group, group.header.start, &group.annotations);
                    // S1: the title in the head of a group is title.
                    if let Some(title) = &group.title {
                        owner.properties.push(("title".into(), title.span().start));
                    }
                    let props = group.prefixes.iter().map(|p| &p.property).chain(
                        group.parts.iter().filter_map(|part| match part {
                            GroupPart::Property(property) => Some(property.as_ref()),
                            _ => None,
                        }),
                    );
                    for property in props {
                        property_paths(property, &mut owner.properties);
                    }
                    self.owners.push(owner);
                    for prefix in &group.prefixes {
                        self.hook(&prefix.property);
                    }
                    for part in &group.parts {
                        match part {
                            GroupPart::Property(property) => self.hook(property),
                            GroupPart::Values(values) => self.values(values),
                            GroupPart::Handler(handler) => self.items(&handler.body.items),
                            GroupPart::Steps(steps) => self.items(&steps.items),
                            GroupPart::Sessions(_, sessions) => self.sessions(sessions),
                            GroupPart::Defaults(_) | GroupPart::On(_) => {}
                        }
                    }
                }
                Item::Match(step) => {
                    for case in &step.cases {
                        self.items(&case.items);
                        self.output(case.output.as_ref());
                    }
                }
            }
        }
    }

    fn values(&mut self, values: &Values) {
        for binding in &values.bindings {
            self.owners.push(Owner::new(
                Kind::Binding,
                binding.name.span.start,
                &binding.annotations,
            ));
        }
    }

    fn output(&mut self, output: Option<&Output>) {
        if let Some(output) = output {
            self.owners.push(Owner::new(
                Kind::Output,
                output.span.start,
                &output.annotations,
            ));
        }
    }

    fn invoke(&mut self, invoke: &Invoke) {
        let mut owner = Owner::new(Kind::Invoke, invoke.head[0].span.start, &invoke.annotations);
        // S12: exec.read gives readOnly, at the word read.
        if self.tree.operation(invoke) == "exec.read"
            && let Some(read) = invoke.operation_head().last()
        {
            owner.properties.push(("readOnly".into(), read.span.start));
        }
        // The primary argument has the name of the parameter that it binds.
        if let (Some(primary), Some(param)) = (&invoke.primary, self.tree.primary(invoke)) {
            let start = primary.span().start;
            owner.properties.push((param.to_owned(), start));
        }
        for property in &invoke.properties() {
            property_paths(property, &mut owner.properties);
        }
        self.owners.push(owner);
        for prefix in &invoke.prefixes {
            self.hook(&prefix.property);
        }
        for property in &invoke.props {
            self.hook(property);
        }
    }

    fn hook(&mut self, property: &Property) {
        if let Property::Hook { body, .. } = property {
            self.items(&body.items);
        }
    }
}

/// The canonical paths of `property` and of its nested keys.
fn property_paths(property: &Property, out: &mut Vec<(String, u32)>) {
    match property {
        Property::When { value, .. } => out.push(("when".into(), value.span().start)),
        Property::Title { value, .. } => out.push(("title".into(), value.span().start)),
        Property::Sensitive { value, .. } => out.push(("sensitive".into(), value.span().start)),
        Property::Output(output) => out.push(("output".into(), output.value.span().start)),
        Property::Limit { name, value } => out.push((name.name.clone(), value.span().start)),
        Property::Arg { name, value } => match value {
            ArgValue::Expr(expr) => nested(&name.name, expr, out),
            ArgValue::Fields(fields) => block(&name.name, fields, out),
        },
        Property::Fields { name, fields, .. } => block(&name.name, fields, out),
        Property::Each(each) => out.push(("each".into(), each.items.span().start)),
        Property::Notify { names, .. } => {
            let first = names.first().expect("notify names a handler");
            out.push(("notify".into(), first.span.start));
        }
        Property::DeferHandlers { at, .. } => out.push(("deferHandlers".into(), at.start)),
        Property::Hook { .. } | Property::Forward(_) => {}
    }
}

fn nested(path: &str, value: &Expr, out: &mut Vec<(String, u32)>) {
    match value {
        Expr::Fields(fields) => block(path, fields, out),
        other => out.push((path.to_owned(), other.span().start)),
    }
}

fn block(path: &str, fields: &Fields, out: &mut Vec<(String, u32)>) {
    out.push((path.to_owned(), fields.span.start));
    for field in &fields.fields {
        let key = match &field.key {
            Key::Name(id) => id.name.clone(),
            Key::Str(s) => match s.literal() {
                Some(text) => text,
                None => continue,
            },
        };
        nested(&format!("{path}.{key}"), &field.value, out);
    }
}

/// The errors of the lint annotations of `owners` (language.md, section
/// 40.6): `RCL2010` for a symbol that names no registered rule, and for a
/// selector that names a property that the owner does not have. Returns the
/// diagnostics, and for each owner the indexes of its annotations with an
/// error, which suppress nothing.
pub fn validate(
    owners: &[Owner],
    registry: &Registry,
    source: &Source,
) -> (Vec<Diagnostic>, Vec<HashSet<usize>>) {
    let mut diagnostics = Vec::new();
    let mut failed = Vec::new();
    for owner in owners {
        let mut bad = HashSet::new();
        for (index, annotation) in owner.annotations.iter().enumerate() {
            let mut error = |span: Span, message: String| {
                diagnostics.push(Diagnostic::new(
                    Code::InvalidSuppression,
                    source.position(span.start),
                    message,
                ));
                bad.insert(index);
            };
            for symbol in annotation.args.iter().flat_map(|a| &a.symbols) {
                if !registry.names(&symbol.name) {
                    error(
                        symbol.span,
                        format!("{} is not the name of a lint rule", symbol.name),
                    );
                }
            }
            if let Some(selector) = &annotation.selector {
                let mut path = String::new();
                for part in &selector.parts {
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(&part.name);
                    let given = owner.properties.iter().any(|(p, _)| {
                        p == &path
                            || p.starts_with(path.as_str()) && p[path.len()..].starts_with('.')
                    });
                    if !given {
                        error(
                            part.span,
                            format!("the owner of the annotation has no property {path}"),
                        );
                        break;
                    }
                }
            }
        }
        failed.push(bad);
    }
    (diagnostics, failed)
}

/// What advice at `line` and `column` of `source` is about, by the rule of
/// the conformance suite for the rules of a case: the owner that starts
/// there as a whole, or the property of an owner whose value starts there.
/// Returns the first token of the owner and the path of the property. No
/// advice is about an element.
pub fn locate(
    owners: &[Owner],
    source: &Source,
    line: u32,
    column: u32,
) -> (Option<u32>, Option<String>) {
    let same = |offset: u32| {
        let p = source.position(offset);
        p.line == line && p.column == column
    };
    owners
        .iter()
        .filter(|owner| !matches!(owner.kind, Kind::Element { .. }))
        .find_map(|owner| {
            if same(owner.start) {
                return Some((Some(owner.start), None));
            }
            owner
                .properties
                .iter()
                .find(|(_, start)| same(*start))
                .map(|(path, _)| (Some(owner.start), Some(path.clone())))
        })
        .unwrap_or((None, None))
}

/// The entry of `owner` that matches `finding`, as the indexes of the
/// annotation and of its symbol. An entry with the selector of the property
/// matches before an entry without a selector.
fn entry(owner: &Owner, failed: &HashSet<usize>, finding: &Finding) -> Option<(usize, usize)> {
    let entries = || {
        owner
            .annotations
            .iter()
            .enumerate()
            .filter(|(d, _)| !failed.contains(d))
            .flat_map(|(d, annotation)| {
                let symbols = annotation.args.iter().flat_map(|a| &a.symbols);
                symbols
                    .enumerate()
                    .filter(|(_, symbol)| symbol.name == finding.rule)
                    .map(move |(s, _)| (d, s, annotation.selector.as_ref()))
            })
    };
    finding
        .property
        .as_ref()
        .and_then(|path| {
            entries().find(|(_, _, selector)| selector.is_some_and(|x| x.path() == *path))
        })
        .or_else(|| entries().find(|(_, _, selector)| selector.is_none()))
        .map(|(d, s, _)| (d, s))
}

/// The owners whose entries can match `finding`, in the order in which
/// they are asked: the elements around its position from the inside out,
/// then the owner that it is about.
fn candidates(owners: &[Owner], finding: &Finding, source: &Source) -> Vec<usize> {
    let at = (finding.at.line, finding.at.column);
    let position = |offset: u32| {
        let p = source.position(offset);
        (p.line, p.column)
    };
    let mut found: Vec<usize> = (0..owners.len())
        .filter(|&i| match owners[i].kind {
            Kind::Element { end } => (position(owners[i].start)..position(end)).contains(&at),
            _ => false,
        })
        .collect();
    found.sort_by_key(|&i| std::cmp::Reverse(owners[i].start));
    found.extend(finding.owner.and_then(|start| {
        owners
            .iter()
            .position(|o| o.start == start && !matches!(o.kind, Kind::Element { .. }))
    }));
    found
}

/// Matches `findings` to the entries of the annotations of `owners`, and
/// returns the advice that is reported, in the order of positions: the
/// findings that no entry matches, and an advice of [`UNUSED`] at the
/// symbol of each entry that matched nothing although its rule ran on its
/// owner. `runs` says whether a rule ran, and `failed` comes from
/// [`validate`].
pub fn suppress(
    owners: &[Owner],
    failed: &[HashSet<usize>],
    findings: &[Finding],
    runs: impl Fn(&str) -> bool,
    source: &Source,
) -> Vec<Finding> {
    // Whether each entry, a symbol of an annotation of an owner, matched.
    let mut used: Vec<Vec<Vec<bool>>> = owners
        .iter()
        .map(|o| {
            o.annotations
                .iter()
                .map(|d| vec![false; d.args.as_ref().map_or(0, |a| a.symbols.len())])
                .collect()
        })
        .collect();
    let mut advice = Vec::new();
    for finding in findings {
        let matched = candidates(owners, finding, source)
            .into_iter()
            .find_map(|i| entry(&owners[i], &failed[i], finding).map(|(d, s)| (i, d, s)));
        match matched {
            Some((i, d, s)) => used[i][d][s] = true,
            None => advice.push(finding.clone()),
        }
    }
    if runs(UNUSED) {
        for (i, owner) in owners.iter().enumerate() {
            for (d, annotation) in owner.annotations.iter().enumerate() {
                if failed[i].contains(&d) {
                    continue;
                }
                for (s, symbol) in annotation.args.iter().flat_map(|a| &a.symbols).enumerate() {
                    if !used[i][d][s] && runs(&symbol.name) {
                        advice.push(Finding {
                            rule: UNUSED.into(),
                            at: source.position(symbol.span.start),
                            message: format!(
                                "the entry {} of @nolint matches no advice of its rule",
                                symbol.name
                            ),
                            owner: None,
                            property: None,
                            fix: None,
                        });
                    }
                }
            }
        }
    }
    advice.sort_by_key(|f| (f.at.line, f.at.column));
    advice
}
