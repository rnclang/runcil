//! A walk over the expressions of a selected file, each with the owner of
//! annotations and the property whose value holds it, and the names that
//! the file uses.

use std::collections::HashSet;

use rcl_syntax::ast::{
    ArgValue, Body, Decl, Elements, Expr, Fields, GroupPart, Ident, Item, Key, Member, ParamEntry,
    Piece, Predicate, Property, SectionPart, Session, Str, TemplatePart, TypeRef,
};

use crate::tree::Tree;

/// Where an expression stands: the first token of the owner of annotations
/// that holds it, and the canonical path of the property whose value holds
/// it. Both are `None` outside an owner, and the path is `None` for the
/// value of a binding or the default of a parameter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Place {
    pub owner: Option<u32>,
    pub property: Option<String>,
}

impl Place {
    fn owner(owner: u32) -> Self {
        Self {
            owner: Some(owner),
            property: None,
        }
    }

    fn at(&self, path: &str) -> Self {
        Self {
            owner: self.owner,
            property: Some(path.to_owned()),
        }
    }
}

/// A part of the file that a rule can read: an expression, or the name
/// of an insertion `$name` of a string.
#[derive(Clone, Copy)]
pub(crate) enum Part<'a> {
    Expr(&'a Expr),
    Name(&'a Ident),
    /// The block of a property. Its values are parts of their own.
    Block(&'a Fields),
}

/// The elements of a list block, also of a typed one.
pub(crate) fn elements(expr: &Expr) -> Option<&Elements> {
    match expr {
        Expr::Elements(block) => Some(block),
        Expr::Construct(construct) => match &construct.body {
            Body::Elements(block) => Some(block),
            Body::Braces(_) | Body::Fields(_) => None,
        },
        _ => None,
    }
}

/// Calls `f` with the insertions of a string: `$name`, and the
/// expressions of `$(...)` and `$[...]`.
fn insertions<'a>(s: &'a Str, f: &mut dyn FnMut(Part<'a>)) {
    for piece in &s.pieces {
        match piece {
            Piece::Name(id) => f(Part::Name(id)),
            Piece::Insert { expr, .. } | Piece::Fragments { expr, .. } => f(Part::Expr(expr)),
            Piece::Text { .. } | Piece::Escape { .. } => {}
        }
    }
}

/// Calls `f` with every expression of the file that is not a part of
/// another one, such as the value of a property, with its place. The
/// insertions of a key of a block of fields are parts of their own.
pub(crate) fn roots<'a>(tree: &Tree<'a>, f: &mut dyn FnMut(Part<'a>, &Place)) {
    let none = Place::default();
    for decl in &tree.file.declarations {
        match decl {
            Decl::Params(params) => {
                for entry in &params.entries {
                    if let ParamEntry::Named(param) = entry
                        && let Some(default) = &param.default
                    {
                        f(Part::Expr(default), &Place::owner(param.span.start));
                    }
                }
            }
            Decl::Record(record) => {
                for member in &record.members {
                    if let Member::Field(field) = member
                        && let Some(default) = &field.default
                    {
                        f(Part::Expr(default), &none);
                    }
                }
            }
            Decl::Defaults(defaults) => {
                for entry in &defaults.entries {
                    property(tree, entry, &none, f);
                }
            }
            Decl::Template(template) => {
                for part in &template.parts {
                    match part {
                        TemplatePart::Param(param) => {
                            if let Some(default) = &param.default {
                                f(Part::Expr(default), &none);
                            }
                        }
                        TemplatePart::Values(values) => {
                            for binding in &values.bindings {
                                let place = Place::owner(binding.name.span.start);
                                f(Part::Expr(&binding.value), &place);
                            }
                        }
                        TemplatePart::Section(section) => {
                            for part in &section.parts {
                                match part {
                                    SectionPart::Each(each) => f(Part::Expr(&each.items), &none),
                                    SectionPart::When(_, expr)
                                    | SectionPart::Separator(_, expr) => {
                                        f(Part::Expr(expr), &none);
                                    }
                                }
                            }
                            arg_value(&section.text.value, &none, f);
                        }
                    }
                }
                arg_value(&template.body.value, &none, f);
            }
            Decl::Test(test) => {
                if let Some(input) = &test.input {
                    arg_value(&input.value, &none, f);
                }
                arg_value(&test.expect.value, &none, f);
            }
            Decl::Session(session) => {
                if let Some(settings) = &session.settings {
                    fields(settings, &none, f);
                }
            }
            Decl::Sessions(_, sessions) => settings(sessions, f),
            Decl::Handler(handler) => items(tree, &handler.body.items, f),
            // The block of an operation is a tree of its own.
            Decl::Import(_) | Decl::Secret(_) | Decl::Operation(_) => {}
        }
    }
    items(tree, &tree.file.items, f);
    if let Some(output) = &tree.file.output {
        f(Part::Expr(&output.value), &Place::owner(output.span.start));
    }
}

/// The settings of the entries of a sessions block.
fn settings<'a>(sessions: &'a [Session], f: &mut dyn FnMut(Part<'a>, &Place)) {
    for settings in sessions.iter().filter_map(|s| s.settings.as_ref()) {
        fields(settings, &Place::default(), f);
    }
}

fn items<'a>(tree: &Tree<'a>, list: &'a [Item], f: &mut dyn FnMut(Part<'a>, &Place)) {
    for item in list {
        match item {
            Item::Values(values) => {
                for binding in &values.bindings {
                    f(
                        Part::Expr(&binding.value),
                        &Place::owner(binding.name.span.start),
                    );
                }
            }
            Item::Invoke(invoke) => {
                let place = Place::owner(invoke.head[0].span.start);
                if let Some(primary) = &invoke.primary {
                    let path = tree.contracted(invoke).and_then(|op| op.primary.as_deref());
                    match path {
                        Some(path) => f(Part::Expr(primary), &place.at(path)),
                        None => f(Part::Expr(primary), &place),
                    }
                }
                for prefix in &invoke.prefixes {
                    property(tree, &prefix.property, &place, f);
                }
                for p in &invoke.props {
                    property(tree, p, &place, f);
                }
            }
            Item::Group(group) => {
                let place = Place::owner(group.header.start);
                if let Some(title) = &group.title {
                    f(Part::Expr(title), &place.at("title"));
                }
                for prefix in &group.prefixes {
                    property(tree, &prefix.property, &place, f);
                }
                for part in &group.parts {
                    match part {
                        GroupPart::Property(p) => property(tree, p, &place, f),
                        GroupPart::Defaults(defaults) => {
                            for entry in &defaults.entries {
                                property(tree, entry, &Place::default(), f);
                            }
                        }
                        GroupPart::Values(values) => {
                            for binding in &values.bindings {
                                f(
                                    Part::Expr(&binding.value),
                                    &Place::owner(binding.name.span.start),
                                );
                            }
                        }
                        GroupPart::Handler(handler) => items(tree, &handler.body.items, f),
                        GroupPart::Sessions(_, sessions) => settings(sessions, f),
                        GroupPart::On(on) => f(Part::Expr(&on.value), &place.at("on")),
                        GroupPart::Steps(steps) => items(tree, &steps.items, f),
                    }
                }
            }
            Item::Match(step) => {
                f(Part::Expr(&step.subject), &Place::default());
                for case in &step.cases {
                    items(tree, &case.items, f);
                    if let Some(output) = &case.output {
                        f(Part::Expr(&output.value), &Place::owner(output.span.start));
                    }
                }
            }
        }
    }
}

/// The values of a property and of its nested keys, each with its
/// canonical path. The steps of a hook are owners of their own.
fn property<'a>(
    tree: &Tree<'a>,
    p: &'a Property,
    place: &Place,
    f: &mut dyn FnMut(Part<'a>, &Place),
) {
    match p {
        Property::When { value, .. } => f(Part::Expr(value), &place.at("when")),
        Property::Title { value, .. } => f(Part::Expr(value), &place.at("title")),
        Property::Sensitive { value, .. } => f(Part::Expr(value), &place.at("sensitive")),
        Property::Output(output) => f(Part::Expr(&output.value), &place.at("output")),
        Property::Limit { name, value } => f(Part::Expr(value), &place.at(&name.name)),
        Property::Each(each) => f(Part::Expr(&each.items), &place.at("each")),
        Property::Arg { name, value } => arg_value(value, &place.at(&name.name), f),
        Property::Fields {
            name,
            fields: block,
            ..
        } => fields(block, &place.at(&name.name), f),
        Property::Hook { body, .. } => items(tree, &body.items, f),
        Property::Notify { .. } | Property::DeferHandlers { .. } => {}
        Property::Forward(forward) => f(Part::Expr(&forward.source), place),
    }
}

fn arg_value<'a>(value: &'a ArgValue, place: &Place, f: &mut dyn FnMut(Part<'a>, &Place)) {
    match value {
        ArgValue::Expr(Expr::Fields(block)) => fields(block, place, f),
        ArgValue::Expr(expr) => f(Part::Expr(expr), place),
        ArgValue::Fields(block) => fields(block, place, f),
    }
}

/// The values of a block of fields, with the path of each key below the
/// path of `place`.
fn fields<'a>(block: &'a Fields, place: &Place, f: &mut dyn FnMut(Part<'a>, &Place)) {
    f(Part::Block(block), place);
    if let Some(forward) = &block.forward {
        f(Part::Expr(&forward.source), place);
    }
    for field in &block.fields {
        if let Key::Str(s) = &field.key {
            insertions(s, &mut |part| f(part, place));
        }
        let key = match &field.key {
            Key::Name(id) => Some(id.name.clone()),
            Key::Str(s) => s.literal(),
        };
        let inner = match (&place.property, key) {
            (Some(path), Some(key)) => place.at(&format!("{path}.{key}")),
            _ => place.clone(),
        };
        match &field.value {
            Expr::Fields(nested) => fields(nested, &inner, f),
            value => f(Part::Expr(value), &inner),
        }
    }
}

/// Calls `f` with `expr` and then with every part in it, also the
/// insertions of its strings and of the keys of its blocks of fields.
pub(crate) fn each<'a>(expr: &'a Expr, f: &mut dyn FnMut(Part<'a>)) {
    f(Part::Expr(expr));
    match expr {
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Duration(_)
        | Expr::Bool(..)
        | Expr::Null(_)
        | Expr::Name(_)
        | Expr::Embed(_) => {}
        Expr::Str(s) => insertions(s, &mut |part| match part {
            Part::Expr(inner) => each(inner, f),
            Part::Name(_) | Part::Block(_) => f(part),
        }),
        Expr::Call(call) => {
            for arg in &call.args {
                each(&arg.value, f);
            }
        }
        Expr::Collect(collect) => {
            if let Some(source) = &collect.each {
                each(&source.items, f);
            }
            if let Some((_, when)) = &collect.when {
                each(when, f);
            }
            if let Some((_, key)) = &collect.key {
                each(key, f);
            }
            match collect.item.as_deref() {
                Some(ArgValue::Expr(item)) => each(item, f),
                Some(ArgValue::Fields(block)) => each_field(block, f),
                None => {}
            }
        }
        Expr::Match(value) => {
            each(&value.subject, f);
            for arm in &value.arms {
                each(&arm.value, f);
            }
        }
        Expr::Fields(block) | Expr::Record(block) => each_field(block, f),
        Expr::Construct(construct) => match &construct.body {
            Body::Braces(block) | Body::Fields(block) => each_field(block, f),
            Body::Elements(block) => block.values().for_each(|item| each(item, f)),
        },
        Expr::Index { base, index, .. } => {
            each(base, f);
            each(index, f);
        }
        Expr::Field { base, .. } => each(base, f),
        Expr::Elements(block) => block.values().for_each(|item| each(item, f)),
        Expr::List { items, .. } => items.iter().for_each(|item| each(item, f)),
        Expr::Paren { inner, .. } => each(inner, f),
        Expr::Not { operand, .. } | Expr::Negative { operand, .. } => each(operand, f),
        Expr::Test { operand, .. } => each(operand, f),
        Expr::Pipeline { input, stages, .. } => {
            each(input, f);
            for stage in stages {
                for arg in &stage.call.args {
                    each(&arg.value, f);
                }
            }
        }
        Expr::Conditional {
            value,
            condition,
            fallback,
            ..
        } => {
            each(value, f);
            each(condition, f);
            each(fallback, f);
        }
        Expr::Binary { left, right, .. } => {
            each(left, f);
            each(right, f);
        }
    }
}

fn each_field<'a>(block: &'a Fields, f: &mut dyn FnMut(Part<'a>)) {
    if let Some(forward) = &block.forward {
        each(&forward.source, f);
    }
    for field in &block.fields {
        if let Key::Str(s) = &field.key {
            insertions(s, &mut |part| match part {
                Part::Expr(inner) => each(inner, f),
                Part::Name(_) | Part::Block(_) => f(part),
            });
        }
        each(&field.value, f);
    }
}

/// The names that the file uses: every name that an expression reads,
/// the first part of every type that it names, and the first part of
/// every head of an invocation, of `defaults for` and of a test.
pub(crate) fn uses<'a>(tree: &Tree<'a>) -> HashSet<&'a str> {
    let mut names = HashSet::new();
    let read = |part: Part<'a>, names: &mut HashSet<&'a str>| match part {
        Part::Name(id) | Part::Expr(Expr::Name(id)) => {
            names.insert(id.name.as_str());
        }
        Part::Expr(Expr::Construct(construct)) => types(&construct.ty, names),
        Part::Expr(Expr::Call(call)) => {
            for t in &call.types {
                types(t, names);
            }
        }
        Part::Expr(Expr::Pipeline { stages, .. }) => {
            for stage in stages {
                for t in &stage.call.types {
                    types(t, names);
                }
            }
        }
        Part::Expr(Expr::Test { test, .. }) => {
            if let Predicate::Is(t) = test.as_ref() {
                types(t, names);
            }
        }
        Part::Expr(_) | Part::Block(_) => {}
    };
    roots(tree, &mut |root, _| match root {
        Part::Expr(expr) => each(expr, &mut |part| read(part, &mut names)),
        Part::Name(_) | Part::Block(_) => read(root, &mut names),
    });
    for decl in &tree.file.declarations {
        match decl {
            Decl::Params(params) => {
                for entry in &params.entries {
                    match entry {
                        ParamEntry::Named(param) => {
                            if let Some(t) = &param.ty {
                                types(t, &mut names);
                            }
                        }
                        ParamEntry::Embed(_, embed) => types(&embed.ty, &mut names),
                    }
                }
            }
            Decl::Record(record) => {
                for member in &record.members {
                    match member {
                        Member::Field(field) => types(&field.ty, &mut names),
                        Member::Embed(embed) => types(&embed.ty, &mut names),
                    }
                }
            }
            Decl::Template(template) => {
                if let Some(t) = &template.result {
                    types(t, &mut names);
                }
                for part in &template.parts {
                    if let TemplatePart::Param(param) = part
                        && let Some(t) = &param.ty
                    {
                        types(t, &mut names);
                    }
                }
            }
            Decl::Defaults(defaults) => {
                for op in &defaults.operations {
                    names.extend(op.first().map(|id| id.name.as_str()));
                }
            }
            Decl::Test(test) => names.extend(test.target.first().map(|id| id.name.as_str())),
            Decl::Session(session) => types(&session.ty, &mut names),
            Decl::Secret(secret) => types(&secret.ty, &mut names),
            Decl::Sessions(_, sessions) => {
                for session in sessions {
                    types(&session.ty, &mut names);
                }
            }
            Decl::Import(_) | Decl::Handler(_) | Decl::Operation(_) => {}
        }
    }
    tree.walk(&mut |node, _| match node {
        crate::tree::Node::Invoke(invoke) => {
            // An alias also stands behind a session.
            match invoke.operation_head() {
                [first, second, ..] if tree.session(&first.name, first.span.start) => {
                    names.insert(first.name.as_str());
                    names.insert(second.name.as_str());
                }
                [first, ..] => {
                    names.insert(first.name.as_str());
                }
                [] => {}
            }
            for p in invoke
                .prefixes
                .iter()
                .map(|x| &x.property)
                .chain(&invoke.props)
            {
                if let Property::Output(output) = p
                    && let Some(t) = &output.ty
                {
                    types(t, &mut names);
                }
            }
        }
        crate::tree::Node::Group(group) => {
            for part in &group.parts {
                if let GroupPart::Defaults(defaults) = part {
                    for op in &defaults.operations {
                        names.extend(op.first().map(|id| id.name.as_str()));
                    }
                }
            }
        }
        _ => {}
    });
    if let Some(output) = &tree.file.output
        && let Some(t) = &output.ty
    {
        types(t, &mut names);
    }
    names
}

fn types<'a>(t: &'a TypeRef, names: &mut HashSet<&'a str>) {
    names.insert(t.name.split('.').next().unwrap_or(&t.name));
    for arg in &t.args {
        types(arg, names);
    }
}
