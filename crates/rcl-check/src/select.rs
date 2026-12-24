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
use rcl_syntax::Parsed;
use rcl_syntax::ast::{
    BinOp, Decl, Directive, DirectiveKind, Expr, File, GroupPart, Item, ParamEntry, Prefix,
    Property, Suite, Values,
};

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
    let mut directives = Vec::new();
    collect_file(&parsed.file, &mut directives);
    let mut conditions = Conditions {
        source,
        diagnostics: Vec::new(),
    };
    for directive in directives.iter().filter(|d| is_build(d)) {
        conditions.directive(directive);
    }
    if !conditions.diagnostics.is_empty() {
        selection.diagnostics = conditions.diagnostics;
        return selection;
    }
    selection.excluded = parsed
        .file
        .directives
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
    };
    pruner.file(&mut parsed.file);
    selection.diagnostics = pruner.diagnostics;
    selection
}

fn is_build(directive: &Directive) -> bool {
    matches!(
        directive.kind,
        DirectiveKind::Build | DirectiveKind::UnitBuild
    )
}

// ---- Every directive of a file ---------------------------------------------

fn collect_file<'f>(file: &'f File, out: &mut Vec<&'f Directive>) {
    out.extend(&file.directives);
    for decl in &file.declarations {
        match decl {
            Decl::Import(import) => out.extend(&import.directives),
            Decl::Secret(secret) => out.extend(&secret.directives),
            Decl::Params(params) => {
                out.extend(&params.directives);
                for entry in &params.entries {
                    if let ParamEntry::Named(param) = entry {
                        out.extend(&param.directives);
                    }
                }
            }
            Decl::Session(_) | Decl::Sessions(..) => {}
            Decl::Record(record) => out.extend(&record.directives),
            Decl::Defaults(defaults) => out.extend(&defaults.directives),
            Decl::Resources(resources) => out.extend(&resources.directives),
            Decl::Template(template) => out.extend(&template.directives),
            Decl::Handler(handler) => {
                out.extend(&handler.directives);
                collect_items(&handler.body.items, out);
            }
            Decl::Test(test) => out.extend(&test.directives),
            Decl::Operation(operation) => {
                out.extend(&operation.directives);
                collect_file(&operation.body, out);
            }
        }
    }
    collect_items(&file.items, out);
}

fn collect_items<'f>(items: &'f [Item], out: &mut Vec<&'f Directive>) {
    for item in items {
        match item {
            Item::Values(values) => collect_values(values, out),
            Item::Invoke(invoke) => {
                out.extend(&invoke.directives);
                for prefix in &invoke.prefixes {
                    collect_property(&prefix.property, out);
                }
                for property in &invoke.props {
                    collect_property(property, out);
                }
            }
            Item::Group(group) => {
                out.extend(&group.directives);
                for prefix in &group.prefixes {
                    collect_property(&prefix.property, out);
                }
                for part in &group.parts {
                    match part {
                        GroupPart::Property(property) => collect_property(property, out),
                        GroupPart::Defaults(defaults) => out.extend(&defaults.directives),
                        GroupPart::Values(values) => collect_values(values, out),
                        GroupPart::Handler(handler) => {
                            out.extend(&handler.directives);
                            collect_items(&handler.body.items, out);
                        }
                        GroupPart::Steps(steps) => collect_items(&steps.items, out),
                        GroupPart::Sessions(..) | GroupPart::On(_) => {}
                    }
                }
            }
            Item::Match(step) => {
                out.extend(&step.directives);
                for case in &step.cases {
                    collect_items(&case.items, out);
                }
            }
        }
    }
}

fn collect_values<'f>(values: &'f Values, out: &mut Vec<&'f Directive>) {
    for binding in &values.bindings {
        out.extend(&binding.directives);
    }
}

fn collect_property<'f>(property: &'f Property, out: &mut Vec<&'f Directive>) {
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
    fn directive(&mut self, directive: &Directive) {
        // The syntax gives every such directive its condition.
        let Some(condition) = &directive.payload else {
            return;
        };
        if let Some(selector) = directive.args.as_ref().and_then(|a| a.symbols.first()) {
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

/// Whether the condition of a checked `directive` holds for `target`.
fn holds(directive: &Directive, target: &Target) -> bool {
    let Some(condition) = &directive.payload else {
        return true;
    };
    match directive.args.as_ref().and_then(|a| a.symbols.first()) {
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
}

impl Pruner<'_> {
    /// Whether every condition before an owner holds.
    fn keep(&self, directives: &[Directive]) -> bool {
        directives
            .iter()
            .filter(|d| is_build(d))
            .all(|d| holds(d, self.target))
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
            Decl::Import(import) => self.keep(&import.directives),
            Decl::Secret(secret) => self.keep(&secret.directives),
            Decl::Params(params) => {
                if !self.keep(&params.directives) {
                    return false;
                }
                let block = params.entries.iter().find_map(|entry| match entry {
                    ParamEntry::Named(param) => param.group,
                    ParamEntry::Embed(header, _) => Some(*header),
                });
                params.entries.retain(|entry| match entry {
                    ParamEntry::Named(param) => self.keep(&param.directives),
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
            Decl::Record(record) => self.keep(&record.directives),
            Decl::Defaults(defaults) => self.keep(&defaults.directives),
            Decl::Resources(resources) => self.keep(&resources.directives),
            Decl::Template(template) => self.keep(&template.directives),
            Decl::Handler(handler) => {
                if !self.keep(&handler.directives) {
                    return false;
                }
                self.suite(&mut handler.body, "the body of the handler");
                true
            }
            Decl::Test(test) => self.keep(&test.directives),
            Decl::Operation(operation) => {
                if !self.keep(&operation.directives) {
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
                if !self.keep(&invoke.directives) {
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
                if !self.keep(&group.directives) {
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
                    GroupPart::Defaults(defaults) => self.keep(&defaults.directives),
                    GroupPart::Values(values) => self.values(values),
                    GroupPart::Sessions(..) | GroupPart::On(_) => true,
                    GroupPart::Handler(handler) => {
                        if !self.keep(&handler.directives) {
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
                if !self.keep(&step.directives) {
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
        values.bindings.retain(|b| self.keep(&b.directives));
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
