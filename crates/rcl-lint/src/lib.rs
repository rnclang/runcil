//! Advice on Runcil source: the owners of advice and the lint directives
//! that suppress it (language.md, sections 40.6 and 40.7).
//!
//! Each piece of advice is about one owner, as a whole or about one of its
//! properties. [`owners`] models the owners of a selected file with the
//! canonical paths of the properties that their source gives, whatever the
//! layout: `@[policy.timeout]`, `policy.timeout` on the line or in the
//! block, and `timeout` in a block `policy:` all have the path
//! `policy.timeout`. [`validate`] checks every `@nolint` of the owners
//! against the registered rules, and [`suppress`] matches advice to the
//! entries of the directives and reports the entries that matched nothing.
//!
//! The rules themselves are not here yet: a caller, such as the lint stage
//! of the conformance harness, supplies the findings of its rules.

use std::collections::HashSet;

use rcl_contract::Contract;
use rcl_diag::{Code, Diagnostic, Position, Source, Span};
use rcl_syntax::ast::{
    ArgValue, Decl, Directive, DirectiveKind, Expr, Fields, File, GroupPart, Invoke, Item, Key,
    ParamEntry, Property, Values,
};

/// The rule of unused entries, which no directive can name.
pub const UNUSED: &str = "unused-nolint";

/// The names of the rules that a directive can name.
#[derive(Debug, Clone)]
pub struct Registry {
    names: HashSet<String>,
}

impl Registry {
    /// The rules of diagnostics.yaml: each advice code with a `rule`.
    pub fn standard() -> Self {
        Self {
            names: Code::ALL
                .iter()
                .filter_map(|code| code.rule())
                .map(str::to_owned)
                .collect(),
        }
    }

    /// The standard rules and `more`, such as the rules of a lint case.
    pub fn with(more: impl IntoIterator<Item = String>) -> Self {
        let mut registry = Self::standard();
        registry.names.extend(more);
        registry
    }

    /// Whether a directive can name `rule`.
    pub fn names(&self, rule: &str) -> bool {
        rule != UNUSED && self.names.contains(rule)
    }
}

/// What an owner is. An import, a parameter and a binding have no
/// properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An import.
    Import,
    /// A parameter, also of a `params` block.
    Param,
    /// A binding of a `values` block.
    Binding,
    /// An invocation of an operation or a module.
    Invoke,
    /// A group.
    Group,
}

/// An owner of advice and of lint directives.
#[derive(Debug, Clone)]
pub struct Owner {
    /// What it is.
    pub kind: Kind,
    /// Its first token after its directives and prefix properties.
    pub start: u32,
    /// The canonical path of each property that the source gives, with
    /// the first token of its value. A block gives its own path too.
    pub properties: Vec<(String, u32)>,
    /// Its `@nolint` directives.
    pub directives: Vec<Directive>,
}

impl Owner {
    fn new(kind: Kind, start: u32, directives: &[Directive]) -> Self {
        Self {
            kind,
            start,
            properties: Vec::new(),
            directives: directives
                .iter()
                .filter(|d| d.kind == DirectiveKind::NoLint)
                .cloned()
                .collect(),
        }
    }
}

/// The owners of a selected file, at any depth: a step of a group, of a
/// hook, of a handler or of a case is an owner of its own.
pub fn owners(file: &File, contracts: &[Contract]) -> Vec<Owner> {
    let mut walk = Walk {
        contracts,
        owners: Vec::new(),
    };
    for decl in &file.declarations {
        match decl {
            Decl::Import(import) => walk.owners.push(Owner::new(
                Kind::Import,
                import.span.start,
                &import.directives,
            )),
            Decl::Params(params) => {
                for entry in &params.entries {
                    if let ParamEntry::Named(param) = entry {
                        walk.owners.push(Owner::new(
                            Kind::Param,
                            param.span.start,
                            &param.directives,
                        ));
                    }
                }
            }
            Decl::Handler(handler) => walk.items(&handler.body.items),
            _ => {}
        }
    }
    walk.items(&file.items);
    walk.owners
}

struct Walk<'c> {
    contracts: &'c [Contract],
    owners: Vec<Owner>,
}

impl Walk<'_> {
    fn items(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::Values(values) => self.values(values),
                Item::Invoke(invoke) => self.invoke(invoke),
                Item::Group(group) => {
                    let mut owner = Owner::new(Kind::Group, group.header.start, &group.directives);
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
                    for part in &group.parts {
                        match part {
                            GroupPart::Property(property) => self.hook(property),
                            GroupPart::Values(values) => self.values(values),
                            GroupPart::Handler(handler) => self.items(&handler.body.items),
                            GroupPart::Steps(steps) => self.items(&steps.items),
                            GroupPart::Defaults(_) => {}
                        }
                    }
                }
                Item::Match(step) => {
                    for case in &step.cases {
                        self.items(&case.items);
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
                &binding.directives,
            ));
        }
    }

    fn invoke(&mut self, invoke: &Invoke) {
        let mut owner = Owner::new(Kind::Invoke, invoke.head[0].span.start, &invoke.directives);
        let head = invoke.operation_head();
        let name: Vec<&str> = head.iter().map(|id| id.name.as_str()).collect();
        let name = name.join(".");
        let mut operation = self.contracts.iter().find_map(|c| c.operation(&name));
        // S12: exec.read gives readOnly, at the word read.
        if operation.is_none()
            && name == "exec.read"
            && let Some(read) = head.last()
        {
            owner.properties.push(("readOnly".into(), read.span.start));
            operation = self.contracts.iter().find_map(|c| c.operation("exec"));
        }
        // The primary argument has the name of the parameter that it binds.
        if let (Some(primary), Some(param)) = (
            &invoke.primary,
            operation.and_then(|op| op.primary.as_ref()),
        ) {
            owner.properties.push((param.clone(), primary.span().start));
        }
        for property in &invoke.properties() {
            property_paths(property, &mut owner.properties);
        }
        self.owners.push(owner);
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
        Property::Fields { name, fields } => block(&name.name, fields, out),
        Property::Each(each) => out.push(("each".into(), each.items.span().start)),
        Property::Hook { .. } | Property::Notify { .. } => {}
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

/// The errors of the lint directives of `owners` (language.md, section
/// 40.6): `RCL2010` for a symbol that names no registered rule, and for a
/// selector that names a property that the owner does not have. Returns the
/// diagnostics, and for each owner the indexes of its directives with an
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
        for (index, directive) in owner.directives.iter().enumerate() {
            let mut error = |span: Span, message: String| {
                diagnostics.push(Diagnostic::new(
                    Code::InvalidSuppression,
                    source.position(span.start),
                    message,
                ));
                bad.insert(index);
            };
            for symbol in directive.args.iter().flat_map(|a| &a.symbols) {
                if !registry.names(&symbol.name) {
                    error(
                        symbol.span,
                        format!("{} is not the name of a lint rule", symbol.name),
                    );
                }
            }
            if let Some(selector) = &directive.selector {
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
                            format!("the owner of the directive has no property {path}"),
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

/// A finding of a rule, before suppression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The name of the rule.
    pub rule: String,
    /// Where the rule found it: the first token of an owner, or of the
    /// value of one of its properties.
    pub at: Position,
}

/// Matches `findings` to the entries of the directives of `owners`, and
/// returns the advice that is reported, in the order of positions: the
/// findings that no entry matches, and an advice of [`UNUSED`] at the
/// symbol of each entry that matched nothing although its rule ran on its
/// owner. `ran` says whether a rule ran, and `failed` comes from
/// [`validate`].
pub fn suppress(
    owners: &[Owner],
    failed: &[HashSet<usize>],
    findings: &[Finding],
    ran: impl Fn(&str) -> bool,
    source: &Source,
) -> Vec<Finding> {
    // Whether each entry, a symbol of a directive of an owner, matched.
    let mut used: Vec<Vec<Vec<bool>>> = owners
        .iter()
        .map(|o| {
            o.directives
                .iter()
                .map(|d| vec![false; d.args.as_ref().map_or(0, |a| a.symbols.len())])
                .collect()
        })
        .collect();
    let same = |offset: u32, at: &Position| {
        let p = source.position(offset);
        p.line == at.line && p.column == at.column
    };
    let mut advice = Vec::new();
    for finding in findings {
        let about = owners.iter().enumerate().find_map(|(i, owner)| {
            if same(owner.start, &finding.at) {
                return Some((i, None));
            }
            owner
                .properties
                .iter()
                .find(|(_, start)| same(*start, &finding.at))
                .map(|(path, _)| (i, Some(path.as_str())))
        });
        let matched = about.and_then(|(i, path)| {
            // An entry with the selector of the property matches before
            // an entry without a selector.
            let entries = owners[i]
                .directives
                .iter()
                .enumerate()
                .filter(|(d, _)| !failed[i].contains(d))
                .flat_map(|(d, directive)| {
                    directive
                        .args
                        .iter()
                        .flat_map(|a| a.symbols.iter().enumerate())
                        .filter(|(_, symbol)| symbol.name == finding.rule)
                        .map(move |(s, _)| (d, s, directive.selector.as_ref().map(|x| x.path())))
                })
                .collect::<Vec<_>>();
            entries
                .iter()
                .find(|(_, _, selector)| path.is_some() && selector.as_deref() == path)
                .or_else(|| entries.iter().find(|(_, _, selector)| selector.is_none()))
                .map(|(d, s, _)| (i, *d, *s))
        });
        match matched {
            Some((i, d, s)) => used[i][d][s] = true,
            None => advice.push(finding.clone()),
        }
    }
    if ran(UNUSED) {
        for (i, owner) in owners.iter().enumerate() {
            for (d, directive) in owner.directives.iter().enumerate() {
                if failed[i].contains(&d) {
                    continue;
                }
                for (s, symbol) in directive.args.iter().flat_map(|a| &a.symbols).enumerate() {
                    if !used[i][d][s] && ran(&symbol.name) {
                        advice.push(Finding {
                            rule: UNUSED.into(),
                            at: source.position(symbol.span.start),
                        });
                    }
                }
            }
        }
    }
    advice.sort_by_key(|f| (f.at.line, f.at.column));
    advice
}
