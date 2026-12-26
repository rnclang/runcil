//! Secrets and sensitive values (secrets.md; language.md, chapter 24): the
//! declarations of secrets, the level of every expression, the levels of
//! the fields of a result, the class of every sink, and `RCL2401`.

use std::collections::BTreeSet;

use rcl_contract::{Operation as Contracted, Sensitive, Sink};
use rcl_diag::{Code, Span};
use rcl_plan::{Arg, BinaryOp, Bound, Expr, ExprKind, Level, Type, VarId, VarKind};
use rcl_syntax::ast;

use crate::profile::Machine;
use crate::{
    Checker, Place,
    expr::{is_empty_list, ungroup},
    module::Interface,
    session,
};

/// The fields of every result that are always public (secrets.md,
/// section 3).
const PUBLIC_FIELDS: [&str; 9] = [
    "status",
    "outcome",
    "succeeded",
    "failed",
    "skipped",
    "changed",
    "attempts",
    "duration",
    "error",
];

/// What the property `sensitive` covers (language.md, section 24.3).
pub(crate) enum Covered {
    /// `true`: every field of the result of the contract, and `output`.
    All,
    /// `false`: nothing. The output of a process is then public.
    Nothing,
    /// The fields that a list names.
    Fields(Vec<String>),
}

/// The levels of the fields of a result (secrets.md, section 3). A field
/// that is not named is public.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Shape {
    /// The fields of one result that are sensitive, by their names.
    pub sensitive: BTreeSet<String>,
    /// Whether the value is the aggregate of a repeated step: `items` then
    /// has the level of `output`, and every element of `iterations` is a
    /// result of this shape.
    pub repeated: bool,
}

impl Shape {
    /// The level of the result as a whole value: sensitive if one of its
    /// fields is.
    pub(crate) fn level(&self) -> Level {
        if self.sensitive.is_empty() {
            Level::Public
        } else {
            Level::Sensitive
        }
    }

    fn field(&self, name: &str) -> Level {
        if self.sensitive.contains(name) {
            Level::Sensitive
        } else {
            Level::Public
        }
    }
}

/// What the source wrote for the value of a sink, for the position of
/// `RCL2401` (secrets.md, section 5).
#[derive(Clone, Copy)]
pub(crate) enum Written<'s> {
    /// An expression.
    Expr(&'s ast::Expr),
    /// A block of fields.
    Fields(&'s ast::Fields),
    /// A value without its own expression, such as one that `forward`
    /// reads from a field.
    At(Span),
}

impl<'s> From<&'s ast::ArgValue> for Written<'s> {
    fn from(value: &'s ast::ArgValue) -> Self {
        match value {
            ast::ArgValue::Expr(expr) => Written::Expr(expr),
            ast::ArgValue::Fields(fields) => Written::Fields(fields),
        }
    }
}

/// Whether a sink of the class `sink` accepts a value of the level `level`
/// (secrets.md, section 4).
pub(crate) fn accepts(sink: Sink, level: Level) -> bool {
    match sink {
        Sink::Reject => level == Level::Public,
        Sink::Expose => level <= Level::Marked,
        Sink::Accept => true,
    }
}

/// The value inside the nodes that only change the static type.
pub(crate) fn unwrapped(mut expr: &Expr) -> &Expr {
    while let ExprKind::Narrow { value, .. } | ExprKind::Widen { value } = &expr.kind {
        expr = value;
    }
    expr
}

impl<'a> Checker<'a> {
    /// `secret name: T`: a name of the scenario whose value is sensitive.
    /// `T` is `string` or `bytes` (secrets.md, section 1).
    pub(crate) fn secret(&mut self, secret: &ast::Secret) {
        let Some(var) = self.declare(&secret.name, VarKind::Secret, 0, false) else {
            return;
        };
        self.vars[var as usize].level = Level::Sensitive;
        let ty = match (
            secret.ty.name.as_str(),
            secret.ty.args.is_empty(),
            secret.ty.nullable,
        ) {
            ("string", true, false) => Some(Type::String),
            ("bytes", true, false) => Some(Type::Bytes),
            _ => {
                self.error(
                    Code::TypeMismatch,
                    secret.ty.span,
                    "a secret has the type string or bytes",
                );
                None
            }
        };
        if let Some(ty) = ty {
            self.set_type(var, ty);
        }
        // The documentation stands before the annotations.
        let declared = secret.annotations.first().map_or(secret.span, |d| d.span);
        let doc = self.entry.then(|| self.parsed.documentation(declared));
        self.secrets.push(rcl_plan::Secret {
            var,
            doc: doc.flatten(),
        });
    }

    /// Sets the level of every node of `expr`, its operands first, and
    /// returns the level of `expr` (secrets.md, section 2).
    pub(crate) fn mark(&self, expr: &mut Expr) -> Level {
        for child in expr.children_mut() {
            self.mark(child);
        }
        expr.level = self.node_level(expr);
        expr.level
    }

    /// The level of a node whose operands have their levels.
    fn node_level(&self, expr: &Expr) -> Level {
        match &expr.kind {
            ExprKind::Var { var } => self
                .vars
                .get(*var as usize)
                .map_or(Level::Public, |v| v.level),
            ExprKind::Field { base, name, .. } => match self.result_shape(base) {
                Some((shape, true)) => match name.as_str() {
                    "items" => shape.field("output"),
                    "iterations" => shape.level(),
                    _ => Level::Public,
                },
                Some((shape, false)) => shape.field(name),
                None => base.level,
            },
            // `expose` adds the mark to a value that is not public
            // (language.md, section 24.4).
            ExprKind::Call { function, args, .. } if function == "expose" => {
                if args.iter().all(|a| a.level == Level::Public) {
                    Level::Public
                } else {
                    Level::Marked
                }
            }
            _ => expr
                .children()
                .iter()
                .map(|c| c.level)
                .max()
                .unwrap_or(Level::Public),
        }
    }

    /// The shape of `expr` if it is a result, and whether it is the
    /// aggregate of a repeated step. An element of `iterations` is one
    /// result of the same shape.
    pub(crate) fn result_shape(&self, expr: &Expr) -> Option<(&Shape, bool)> {
        match &unwrapped(expr).kind {
            ExprKind::Var { var } => self.shapes.get(var).map(|s| (s, s.repeated)),
            ExprKind::Binary {
                op: BinaryOp::ListIndex,
                left,
                ..
            } => match &unwrapped(left).kind {
                ExprKind::Field { base, name, .. } if name == "iterations" => {
                    match self.result_shape(base) {
                        Some((shape, true)) => Some((shape, false)),
                        _ => None,
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// Gives the variable of a result its shape, and the level of the
    /// result as a whole.
    pub(crate) fn set_shape(&mut self, var: VarId, shape: Shape) {
        self.vars[var as usize].level = shape.level();
        self.shapes.insert(var, shape);
    }

    /// Gives a name that iterates over `source` its level: that of the
    /// collection. A name over the iterations of a result is one result of
    /// the same shape (secrets.md, sections 2 and 3).
    pub(crate) fn element_level(&mut self, var: VarId, source: &mut Expr) {
        let level = self.mark(source);
        let element = match &unwrapped(source).kind {
            ExprKind::Field { base, name, .. } if name == "iterations" => {
                match self.result_shape(base) {
                    Some((shape, true)) => Some(Shape {
                        sensitive: shape.sensitive.clone(),
                        repeated: false,
                    }),
                    _ => None,
                }
            }
            _ => None,
        };
        match element {
            Some(shape) => self.set_shape(var, shape),
            None => self.vars[var as usize].level = level,
        }
    }

    /// The property `sensitive`: `true`, `false` or a constant list of the
    /// names of fields of the result. `result` is the type of the result
    /// without its output, and `output` says whether the step has one.
    pub(crate) fn sensitive(
        &mut self,
        value: &ast::Expr,
        result: Option<&Type>,
        output: bool,
        place: Place,
    ) -> Option<Covered> {
        if is_empty_list(value) {
            return Some(Covered::Fields(Vec::new()));
        }
        let mut checked = self.expr(value, place, None)?;
        if checked.ty != Type::Bool && checked.ty != Type::list(Type::String) {
            self.error(
                Code::TypeMismatch,
                value.span(),
                format!(
                    "sensitive is true, false or a list of the names of fields, not a value of the type {}",
                    checked.ty
                ),
            );
            return None;
        }
        if !rcl_fold::is_constant(&checked) {
            self.error(
                Code::NotConstant,
                session::first_name(value).unwrap_or(value.span()),
                "sensitive is a constant",
            );
            return None;
        }
        let constant = self.constant(&mut checked)?;
        if let Some(all) = constant.as_bool() {
            return Some(if all { Covered::All } else { Covered::Nothing });
        }
        let fields = result
            .and_then(|ty| match ty {
                Type::Record(name) => self.records.get(name),
                _ => None,
            })
            .map(|record| record.fields.clone())
            .unwrap_or_default();
        let elements = ungroup(value).elements();
        let mut names = Vec::new();
        for (index, name) in constant.as_list().unwrap_or_default().iter().enumerate() {
            let name = name.as_str().unwrap_or_default();
            if !(fields.iter().any(|f| f.name == name) || output && name == "output") {
                let at = elements
                    .as_ref()
                    .and_then(|items| items.get(index))
                    .map_or(value.span(), |item| item.span());
                self.error(
                    Code::UnknownField,
                    at,
                    format!("the result has no field {name}"),
                );
                return None;
            }
            names.push(name.to_owned());
        }
        Some(Covered::Fields(names))
    }

    /// The sensitive fields of the result of `op` after its arguments: the
    /// fields that the contract marks, the output of a process that got a
    /// value that is not public, and the fields that the property
    /// `sensitive` covers (secrets.md, section 3). `output` says whether
    /// the result has the field `output`.
    pub(crate) fn result_levels(
        &self,
        op: &Contracted,
        args: &mut [Arg],
        covered: Option<&Covered>,
        output: bool,
    ) -> Shape {
        for arg in args.iter_mut() {
            self.mark(&mut arg.value);
        }
        let level = |name: &str| {
            args.iter()
                .find(|a| a.name == name)
                .map_or(Level::Public, |a| a.value.level)
        };
        let mut shape = Shape::default();
        for field in &op.result {
            let sensitive = match &field.sensitive {
                Some(Sensitive::Always) => true,
                Some(Sensitive::Argument(arg)) => level(arg) != Level::Public,
                None => false,
            };
            if sensitive {
                shape.sensitive.insert(field.name.clone());
            }
        }
        let process =
            op.contract == "core" && (op.name == "exec" || op.form_of.as_deref() == Some("exec"));
        if process
            && !matches!(covered, Some(Covered::Nothing))
            && args.iter().any(|a| a.value.level != Level::Public)
        {
            for field in &op.result {
                if matches!(field.name.as_str(), "stdout" | "stderr" | "text") {
                    shape.sensitive.insert(field.name.clone());
                }
            }
        }
        match covered {
            Some(Covered::All) => {
                shape
                    .sensitive
                    .extend(op.result.iter().map(|f| f.name.clone()));
                if output {
                    shape.sensitive.insert("output".to_owned());
                }
            }
            Some(Covered::Fields(names)) => shape.sensitive.extend(
                names
                    .iter()
                    .filter(|name| !PUBLIC_FIELDS.contains(&name.as_str()))
                    .cloned(),
            ),
            Some(Covered::Nothing) | None => {}
        }
        shape
    }

    /// The bindings of `using`. Each names a secret of `module` and gives it
    /// a value of its type, of every level (secrets.md, section 6), or
    /// names a required session and gives it a session (sessions.md,
    /// section 3). `named` gets each name that the block binds. False after
    /// an error.
    pub(crate) fn using(
        &mut self,
        module: Option<&Interface<'_>>,
        fields: &ast::Fields,
        place: Place,
        using: &mut Vec<Arg>,
        sessions: &mut Vec<(Bound, Machine<'a>)>,
        named: &mut Vec<String>,
    ) -> bool {
        let mut ok = true;
        for field in &fields.fields {
            let Some(key) = self.name_key(&field.key) else {
                ok = false;
                continue;
            };
            let at = field.key.span();
            if named.contains(&key) {
                self.error(Code::DuplicateBinding, at, format!("{key} is bound twice"));
                ok = false;
                continue;
            }
            let required = module.and_then(|m| m.sessions.iter().find(|(name, _)| *name == key));
            if let Some((_, ty)) = required {
                named.push(key.clone());
                match self.bound_session(&field.value, ty) {
                    Some(session) => {
                        let bound = Bound {
                            name: key,
                            session: session.id,
                            at: self.pos(field.value.span()),
                        };
                        sessions.push((bound, session.machine));
                    }
                    None => ok = false,
                }
                continue;
            }
            let Some((_, ty)) =
                module.and_then(|m| m.secrets.iter().find(|(name, _)| *name == key))
            else {
                self.error(
                    Code::UnknownArgument,
                    at,
                    format!("the module has no secret and no session named {key}"),
                );
                ok = false;
                continue;
            };
            named.push(key.clone());
            let Some(ty) = ty.clone() else {
                ok = false;
                continue;
            };
            let Some(mut value) = self.value(&field.value, place, Some(&ty)) else {
                ok = false;
                continue;
            };
            self.constant(&mut value);
            self.mark(&mut value);
            using.push(Arg {
                name: key,
                at: self.pos(field.value.span()),
                value,
            });
        }
        ok
    }

    /// Reports `RCL2401` if a sink of the class `sink` does not accept
    /// `value`, which the source wrote as `written`. A list or a block that
    /// is written in place is judged part by part (secrets.md, section 5).
    /// False after the error.
    pub(crate) fn sink(&mut self, sink: Sink, written: Written<'_>, value: &mut Expr) -> bool {
        self.judge(sink, written, value, || {
            match sink {
                Sink::Reject => "a public place cannot take a sensitive value",
                Sink::Expose | Sink::Accept => {
                    "a sensitive value reaches a process argument only through expose"
                }
            }
            .to_owned()
        })
    }

    /// [`Checker::sink`] for a public sink that needs a message of its own.
    pub(crate) fn public(
        &mut self,
        written: Written<'_>,
        value: &mut Expr,
        message: impl FnOnce() -> String,
    ) -> bool {
        self.judge(Sink::Reject, written, value, message)
    }

    fn judge(
        &mut self,
        sink: Sink,
        written: Written<'_>,
        value: &mut Expr,
        message: impl FnOnce() -> String,
    ) -> bool {
        let level = self.mark(value);
        if accepts(sink, level) {
            return true;
        }
        let at = disclosed(sink, written, value);
        self.error(Code::SensitiveValueDisclosed, at, message());
        false
    }
}

/// Where a sink receives a value that it does not accept: the first
/// element or entry of a list or a block written in place, or the
/// expression.
fn disclosed(sink: Sink, written: Written<'_>, value: &Expr) -> Span {
    let value = unwrapped(value);
    let fields = match written {
        Written::At(span) => return span,
        Written::Fields(fields) => fields,
        Written::Expr(expr) => {
            let inner = ungroup(expr);
            if let Some(items) = inner.elements()
                && let ExprKind::List { items: values } = &value.kind
                && values.len() == items.len()
                && let Some((item, _)) = items
                    .iter()
                    .zip(values)
                    .find(|(_, v)| !accepts(sink, v.level))
            {
                return item.span();
            }
            let fields = match inner {
                ast::Expr::Fields(fields) | ast::Expr::Record(fields) => Some(&**fields),
                ast::Expr::Construct(construct) => construct.fields(),
                _ => None,
            };
            let Some(fields) = fields else {
                return expr.span();
            };
            fields
        }
    };
    let levels: Vec<Level> = match &value.kind {
        ExprKind::Map { entries } => entries.iter().map(|e| e.value.level).collect(),
        ExprKind::Record { fields, .. } => fields.iter().map(|f| f.level).collect(),
        _ => Vec::new(),
    };
    fields
        .fields
        .iter()
        .zip(levels)
        .find(|(_, level)| !accepts(sink, *level))
        .map_or(fields.span, |(field, _)| field.value.span())
}
