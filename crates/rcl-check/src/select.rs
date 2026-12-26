//! Selection by the build target (language.md, sections 40.4 and 40.5).
//!
//! Selection runs after the syntax of a file and before its imports are
//! loaded and its names are resolved. It checks every condition of the file,
//! also a condition of an owner that another condition removes, and then
//! removes each owner whose conditions do not all hold, with all that it
//! holds. A removed owner is absent: it declares no name and is no step.
//!
//! The fields of a target and their values come from [`rcl_contract::target`],
//! so this module names no target itself.

use rcl_contract::Target;
use rcl_diag::{Code, Diagnostic, Source, Span};
use rcl_syntax::ast::{
    Annotation, AnnotationKind, BinOp, Decl, Expr, File, GroupPart, Item, ParamEntry, Prefix,
    Property, Suite, Values,
};
use rcl_syntax::{Kind, Parsed, Token};

/// What selection found in a file.
#[derive(Debug, Default)]
pub struct Selection {
    /// The `@` of the first `@unit.build` of the file whose condition is
    /// false: the target excludes the whole file, which is left as written.
    pub excluded: Option<Span>,
    /// The errors of the conditions, and the blocks that selection left
    /// without an entry (`RCL1202`). With an error of a condition nothing
    /// is removed.
    pub diagnostics: Vec<Diagnostic>,
}

/// Checks the conditions of `parsed` and removes the owners that `target`
/// does not select. A file with syntax errors is left alone.
pub fn select(parsed: &mut Parsed, target: &Target) -> Selection {
    let mut selection = Selection::default();
    if !parsed.diagnostics.is_empty() {
        return selection;
    }
    let source = &parsed.source;
    let mut annotations = Vec::new();
    collect_file(&parsed.file, &mut annotations);
    let mut conditions = Conditions {
        source,
        diagnostics: Vec::new(),
    };
    for annotation in annotations.iter().filter(|d| is_build(d)) {
        conditions.annotation(annotation);
    }
    if !conditions.diagnostics.is_empty() {
        selection.diagnostics = conditions.diagnostics;
        return selection;
    }
    selection.excluded = parsed
        .file
        .annotations
        .iter()
        .find(|d| is_build(d) && !holds(d, target))
        .map(|d| d.at);
    if selection.excluded.is_some() {
        return selection;
    }
    let mut pruner = Pruner {
        target,
        source,
        diagnostics: Vec::new(),
        removed: Vec::new(),
    };
    pruner.file(&mut parsed.file);
    selection.diagnostics = pruner.diagnostics;
    let removed: Vec<Span> = pruner
        .removed
        .iter()
        .map(|&start| extent(&parsed.tokens, start))
        .collect();
    parsed.embeds.retain(|file| {
        let start = file.span.start;
        !removed.iter().any(|s| s.start <= start && start < s.end)
    });
    selection
}

/// From the first prefix of an owner, which starts at `start`, to the end of
/// the owner: its line, and the block below it.
fn extent(tokens: &[Token], start: u32) -> Span {
    // An `IN` or an `OUT` can stand at the place of the `@`.
    let mut first = tokens.partition_point(|t| t.span.start < start);
    while tokens.get(first).is_some_and(|t| t.kind != Kind::At) {
        first += 1;
    }
    let mut at = first;
    let mut depth = 0usize;
    // Whether the line at hand is one of a prefix.
    let mut prefix = true;
    while let Some(token) = tokens.get(at) {
        match token.kind {
            Kind::Eof => break,
            Kind::Indent => depth += 1,
            Kind::Dedent if depth == 0 => break,
            Kind::Dedent => {
                depth -= 1;
                if depth == 0 && !prefix {
                    break;
                }
            }
            Kind::Newline if depth == 0 => {
                let next = tokens.get(at + 1).map(|t| &t.kind);
                if !prefix && next != Some(&Kind::Indent) {
                    break;
                }
            }
            _ if depth == 0 => {
                let begins =
                    at == first || matches!(tokens[at - 1].kind, Kind::Newline | Kind::Dedent);
                if begins {
                    prefix = token.kind == Kind::At;
                }
            }
            _ => {}
        }
        at += 1;
    }
    let end = tokens.get(at).map_or(u32::MAX, |t| t.span.end);
    Span::new(start, end)
}

fn is_build(annotation: &Annotation) -> bool {
    matches!(
        annotation.kind,
        AnnotationKind::Build | AnnotationKind::UnitBuild
    )
}

// ---- Every annotation of a file ---------------------------------------------

fn collect_file<'f>(file: &'f File, out: &mut Vec<&'f Annotation>) {
    out.extend(&file.annotations);
    for decl in &file.declarations {
        match decl {
            Decl::Import(import) => out.extend(&import.annotations),
            Decl::Secret(secret) => out.extend(&secret.annotations),
            Decl::Params(params) => {
                out.extend(&params.annotations);
                for entry in &params.entries {
                    if let ParamEntry::Named(param) = entry {
                        out.extend(&param.annotations);
                    }
                }
            }
            Decl::Session(_) | Decl::Sessions(..) => {}
            Decl::Record(record) => out.extend(&record.annotations),
            Decl::Defaults(defaults) => out.extend(&defaults.annotations),
            Decl::Template(template) => out.extend(&template.annotations),
            Decl::Handler(handler) => {
                out.extend(&handler.annotations);
                collect_items(&handler.body.items, out);
            }
            Decl::Test(test) => out.extend(&test.annotations),
            Decl::Operation(operation) => {
                out.extend(&operation.annotations);
                collect_file(&operation.body, out);
            }
        }
    }
    collect_items(&file.items, out);
}

fn collect_items<'f>(items: &'f [Item], out: &mut Vec<&'f Annotation>) {
    for item in items {
        match item {
            Item::Values(values) => collect_values(values, out),
            Item::Invoke(invoke) => {
                out.extend(&invoke.annotations);
                for prefix in &invoke.prefixes {
                    collect_property(&prefix.property, out);
                }
                for property in &invoke.props {
                    collect_property(property, out);
                }
            }
            Item::Group(group) => {
                out.extend(&group.annotations);
                for prefix in &group.prefixes {
                    collect_property(&prefix.property, out);
                }
                for part in &group.parts {
                    match part {
                        GroupPart::Property(property) => collect_property(property, out),
                        GroupPart::Defaults(defaults) => out.extend(&defaults.annotations),
                        GroupPart::Values(values) => collect_values(values, out),
                        GroupPart::Handler(handler) => {
                            out.extend(&handler.annotations);
                            collect_items(&handler.body.items, out);
                        }
                        GroupPart::Steps(steps) => collect_items(&steps.items, out),
                        GroupPart::Sessions(..) | GroupPart::On(_) => {}
                    }
                }
            }
            Item::Match(step) => {
                out.extend(&step.annotations);
                for case in &step.cases {
                    collect_items(&case.items, out);
                }
            }
        }
    }
}

fn collect_values<'f>(values: &'f Values, out: &mut Vec<&'f Annotation>) {
    for binding in &values.bindings {
        out.extend(&binding.annotations);
    }
}

fn collect_property<'f>(property: &'f Property, out: &mut Vec<&'f Annotation>) {
    if let Property::Hook { body, .. } = property {
        collect_items(&body.items, out);
    }
}

// ---- The check of a condition ----------------------------------------------

/// The type of a part of a condition.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty {
    Bool,
    /// A string literal.
    Literal,
    /// A field of the target, with its values.
    Field(&'static [&'static str]),
}

struct Conditions<'s> {
    source: &'s Source,
    diagnostics: Vec<Diagnostic>,
}

impl Conditions<'_> {
    fn error(&mut self, code: Code, span: Span, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::new(
            code,
            self.source.position(span.start),
            message,
        ));
    }

    /// A condition of `@build` or `@unit.build` (language.md, section 40.4).
    fn annotation(&mut self, annotation: &Annotation) {
        // The syntax gives every such annotation its condition.
        let Some(condition) = &annotation.payload else {
            return;
        };
        if let Some(selector) = annotation.args.as_ref().and_then(|a| a.symbols.first()) {
            let Some(values) = Target::values(&selector.name) else {
                self.error(
                    Code::UnknownField,
                    selector.span,
                    format!("the build target has no field {}", selector.name),
                );
                return;
            };
            for literal in literals(condition) {
                self.value(values, literal);
            }
            return;
        }
        if let Some(ty) = self.ty(condition)
            && ty != Ty::Bool
        {
            self.error(
                Code::TypeMismatch,
                condition.span(),
                "a condition of the build target has the type bool",
            );
        }
    }

    /// A string literal compared with a field of the target is one of its
    /// values (`RCL2308`).
    fn value(&mut self, values: &[&str], literal: &Expr) {
        let Expr::Str(text) = literal else { return };
        let text = text.literal().unwrap_or_default();
        if !values.contains(&text.as_str()) {
            self.error(
                Code::ConstantOutOfRange,
                literal.span(),
                format!(
                    "{text:?} is not a value of this field of the build target: {}",
                    values.join(", ")
                ),
            );
        }
    }

    /// The type of `expr`, or `None` after an error.
    fn ty(&mut self, expr: &Expr) -> Option<Ty> {
        match expr {
            Expr::Bool(..) => Some(Ty::Bool),
            Expr::Str(_) => Some(Ty::Literal),
            Expr::Field { name, .. } => match Target::values(&name.name) {
                Some(values) => Some(Ty::Field(values)),
                None => {
                    self.error(
                        Code::UnknownField,
                        name.span,
                        format!("the build target has no field {}", name.name),
                    );
                    None
                }
            },
            Expr::Paren { inner, .. } => self.ty(inner),
            Expr::Not { operand, .. } => {
                self.boolean(operand)?;
                Some(Ty::Bool)
            }
            Expr::Binary {
                op,
                op_span,
                left,
                right,
            } => match op {
                BinOp::And | BinOp::Or => {
                    let l = self.boolean(left);
                    let r = self.boolean(right);
                    l.and(r).map(|()| Ty::Bool)
                }
                BinOp::Eq | BinOp::NotEq => {
                    let l = self.ty(left);
                    let r = self.ty(right);
                    let (l, r) = (l?, r?);
                    if (l == Ty::Bool) != (r == Ty::Bool) {
                        self.error(
                            Code::InvalidOperands,
                            *op_span,
                            "a string and a bool cannot be compared",
                        );
                        return None;
                    }
                    if let Ty::Field(values) = l {
                        self.value(values, right);
                    }
                    if let Ty::Field(values) = r {
                        self.value(values, left);
                    }
                    Some(Ty::Bool)
                }
                BinOp::In | BinOp::NotIn => {
                    let l = self.ty(left)?;
                    if l == Ty::Bool {
                        self.error(
                            Code::InvalidOperands,
                            *op_span,
                            "a bool cannot be tested for membership in a list of strings",
                        );
                        return None;
                    }
                    if let Ty::Field(values) = l {
                        for literal in literals(right) {
                            self.value(values, literal);
                        }
                    }
                    Some(Ty::Bool)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// An operand of `not`, `and` or `or`: `RCL2301` unless it is a bool.
    fn boolean(&mut self, expr: &Expr) -> Option<()> {
        match self.ty(expr)? {
            Ty::Bool => Some(()),
            _ => {
                self.error(
                    Code::TypeMismatch,
                    expr.span(),
                    "an operand of not, and and or has the type bool",
                );
                None
            }
        }
    }
}

/// The string literals of a selector payload or of the list of `in`.
fn literals(expr: &Expr) -> impl Iterator<Item = &Expr> {
    match expr {
        Expr::List { items, .. } => items.iter(),
        other => std::slice::from_ref(other).iter(),
    }
}

// ---- Evaluation ------------------------------------------------------------

/// A value of a condition.
#[derive(PartialEq, Eq)]
enum Value {
    Bool(bool),
    Text(String),
}

/// Whether the condition of a checked `annotation` holds for `target`.
fn holds(annotation: &Annotation, target: &Target) -> bool {
    let Some(condition) = &annotation.payload else {
        return true;
    };
    match annotation.args.as_ref().and_then(|a| a.symbols.first()) {
        Some(selector) => {
            let value = target.field(&selector.name).unwrap_or_default();
            literals(condition).any(|l| text(l) == value)
        }
        None => eval(condition, target) == Value::Bool(true),
    }
}

fn text(expr: &Expr) -> String {
    match expr {
        Expr::Str(s) => s.literal().unwrap_or_default(),
        _ => String::new(),
    }
}

fn eval(expr: &Expr, target: &Target) -> Value {
    match expr {
        Expr::Bool(b, _) => Value::Bool(*b),
        Expr::Str(_) => Value::Text(text(expr)),
        Expr::Field { name, .. } => {
            Value::Text(target.field(&name.name).unwrap_or_default().to_owned())
        }
        Expr::Paren { inner, .. } => eval(inner, target),
        Expr::Not { operand, .. } => Value::Bool(eval(operand, target) == Value::Bool(false)),
        Expr::Binary {
            op, left, right, ..
        } => {
            let value = match op {
                BinOp::And => {
                    eval(left, target) == Value::Bool(true)
                        && eval(right, target) == Value::Bool(true)
                }
                BinOp::Or => {
                    eval(left, target) == Value::Bool(true)
                        || eval(right, target) == Value::Bool(true)
                }
                BinOp::Eq => eval(left, target) == eval(right, target),
                BinOp::NotEq => eval(left, target) != eval(right, target),
                BinOp::In | BinOp::NotIn => {
                    let needle = eval(left, target);
                    let found = literals(right).any(|l| Value::Text(text(l)) == needle);
                    found == (*op == BinOp::In)
                }
                _ => false,
            };
            Value::Bool(value)
        }
        _ => Value::Bool(false),
    }
}

// ---- Removal ---------------------------------------------------------------

struct Pruner<'s> {
    target: &'s Target,
    source: &'s Source,
    diagnostics: Vec<Diagnostic>,
    /// The first prefix of each owner that was removed.
    removed: Vec<u32>,
}

impl Pruner<'_> {
    /// Whether every condition before an owner holds.
    fn keep(&mut self, annotations: &[Annotation]) -> bool {
        let kept = annotations
            .iter()
            .filter(|d| is_build(d))
            .all(|d| holds(d, self.target));
        if !kept && let Some(first) = annotations.first() {
            self.removed.push(first.at.start);
        }
        kept
    }

    /// A block that needs an entry has none left (language.md, section
    /// 40.5): `RCL1202` at the first token of the line that opens it.
    fn empty(&mut self, at: Span, what: &str) {
        self.diagnostics.push(Diagnostic::new(
            Code::MissingPart,
            self.source.position(at.start),
            format!("{what} has no entry left for this build target"),
        ));
    }

    fn file(&mut self, file: &mut File) {
        file.declarations.retain_mut(|decl| self.decl(decl));
        self.items(&mut file.items);
    }

    /// Whether the declaration stays.
    fn decl(&mut self, decl: &mut Decl) -> bool {
        match decl {
            Decl::Import(import) => self.keep(&import.annotations),
            Decl::Secret(secret) => self.keep(&secret.annotations),
            Decl::Params(params) => {
                if !self.keep(&params.annotations) {
                    return false;
                }
                let block = params.entries.iter().find_map(|entry| match entry {
                    ParamEntry::Named(param) => param.group,
                    ParamEntry::Embed(header, _) => Some(*header),
                });
                params.entries.retain(|entry| match entry {
                    ParamEntry::Named(param) => self.keep(&param.annotations),
                    ParamEntry::Embed(..) => true,
                });
                if params.entries.is_empty() {
                    // A single parameter is removed with its declaration.
                    if let Some(header) = block {
                        self.empty(header, "the params block");
                    }
                    return false;
                }
                true
            }
            Decl::Session(_) | Decl::Sessions(..) => true,
            Decl::Record(record) => self.keep(&record.annotations),
            Decl::Defaults(defaults) => self.keep(&defaults.annotations),
            Decl::Template(template) => self.keep(&template.annotations),
            Decl::Handler(handler) => {
                if !self.keep(&handler.annotations) {
                    return false;
                }
                self.suite(&mut handler.body, "the body of the handler");
                true
            }
            Decl::Test(test) => self.keep(&test.annotations),
            Decl::Operation(operation) => {
                if !self.keep(&operation.annotations) {
                    return false;
                }
                self.file(&mut operation.body);
                if !crate::module::has_scenario(&operation.body) {
                    self.empty(operation.header, "the operation");
                }
                true
            }
        }
    }

    fn items(&mut self, items: &mut Vec<Item>) {
        items.retain_mut(|item| self.item(item));
    }

    /// Whether the item stays.
    fn item(&mut self, item: &mut Item) -> bool {
        match item {
            Item::Values(values) => self.values(values),
            Item::Invoke(invoke) => {
                if !self.keep(&invoke.annotations) {
                    return false;
                }
                for prefix in &mut invoke.prefixes {
                    self.prefix(prefix);
                }
                for property in &mut invoke.props {
                    self.property(property);
                }
                true
            }
            Item::Group(group) => {
                if !self.keep(&group.annotations) {
                    return false;
                }
                for prefix in &mut group.prefixes {
                    self.prefix(prefix);
                }
                group.parts.retain_mut(|part| match part {
                    GroupPart::Property(property) => {
                        self.property(property);
                        true
                    }
                    GroupPart::Defaults(defaults) => self.keep(&defaults.annotations),
                    GroupPart::Values(values) => self.values(values),
                    GroupPart::Sessions(..) | GroupPart::On(_) => true,
                    GroupPart::Handler(handler) => {
                        if !self.keep(&handler.annotations) {
                            return false;
                        }
                        self.suite(&mut handler.body, "the body of the handler");
                        true
                    }
                    GroupPart::Steps(steps) => {
                        self.suite(steps, "the steps of the group");
                        true
                    }
                });
                true
            }
            Item::Match(step) => {
                if !self.keep(&step.annotations) {
                    return false;
                }
                for case in &mut step.cases {
                    self.items(&mut case.items);
                    if case.items.is_empty() && case.output.is_none() {
                        self.empty(case.head.span, "the case");
                    }
                }
                true
            }
        }
    }

    /// Whether the `values` block stays: it does while a binding is left.
    fn values(&mut self, values: &mut Values) -> bool {
        values.bindings.retain(|b| self.keep(&b.annotations));
        if values.bindings.is_empty() {
            self.empty(values.span, "the values block");
            return false;
        }
        true
    }

    fn property(&mut self, property: &mut Property) {
        if let Property::Hook { body, .. } = property {
            let line = body.header;
            self.hook(property, line);
        }
    }

    /// A property before its owner. The line of a hook opens at the `@`.
    fn prefix(&mut self, prefix: &mut Prefix) {
        self.hook(&mut prefix.property, prefix.at);
    }

    fn hook(&mut self, property: &mut Property, line: Span) {
        if let Property::Hook { kind, body } = property {
            self.items(&mut body.items);
            if body.items.is_empty() {
                self.empty(line, &format!("the block {}", kind.text()));
            }
        }
    }

    fn suite(&mut self, suite: &mut Suite, what: &str) {
        self.items(&mut suite.items);
        if suite.items.is_empty() {
            self.empty(suite.header, what);
        }
    }
}
