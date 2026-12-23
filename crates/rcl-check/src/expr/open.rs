//! Types that an expression leaves open (language.md, sections 4.11 and
//! 8.6). `[]` and `{}` have no type of their own: the same place of the
//! other parts of the expression gives it.
//!
//! The check looks at such an expression twice at most. The first look
//! allows [`Type::Unknown`] in the type of the value, and its plan nodes are
//! not used. The second one knows the type that the other parts have.

use rcl_diag::{Code, Span};
use rcl_plan::{Expr, ExprKind, Level, Type};
use rcl_syntax::ast;

use super::{required, ungroup, widen};
use crate::{Checker, Place};

/// What the place of the next expression says about a type that the
/// expression leaves open. The expression takes it, and a list, a record, a
/// choice and a call pass it on to their parts.
#[derive(Debug, Clone, Default)]
pub(crate) struct Peers {
    /// The type that the other parts have in the same place.
    pub ty: Option<Type>,
    /// Whether the value can have an unknown type, because the caller looks
    /// for it in the other parts.
    pub open: bool,
}

impl Peers {
    /// The first look at an expression.
    pub(super) fn open() -> Self {
        Peers {
            ty: None,
            open: true,
        }
    }

    /// The second look: the other parts have the type `ty`.
    pub(super) fn known(ty: Type) -> Self {
        Peers {
            ty: Some(ty),
            open: false,
        }
    }

    /// The same for a part of the expression, whose type `part` finds in
    /// the type of the expression. Every part of `any` is `any`.
    pub(super) fn part(&self, part: impl FnOnce(&Type) -> Option<Type>) -> Self {
        Peers {
            ty: self.ty.as_ref().and_then(|ty| match required(ty) {
                Type::Any => Some(Type::Any),
                ty => part(ty),
            }),
            open: self.open,
        }
    }

    pub(super) fn element(&self) -> Self {
        self.part(|ty| match ty {
            Type::List(item) => Some((**item).clone()),
            _ => None,
        })
    }

    pub(crate) fn entry(&self) -> Self {
        self.part(|ty| match ty {
            Type::Map(item) => Some((**item).clone()),
            _ => None,
        })
    }
}

impl Checker<'_> {
    /// The inferred record types of a first look, whose fields have no
    /// known type, are no part of the plan.
    pub(crate) fn drop_unknown_records(&mut self) {
        let unknown: Vec<String> = self
            .records
            .keys()
            .filter(|name| name.starts_with("record."))
            .filter(|name| self.unknown(&Type::Record((*name).clone())))
            .cloned()
            .collect();
        for name in unknown {
            self.records.remove(&name);
        }
    }

    /// Whether a part of the type is unknown. Only an inferred record can
    /// have such a field.
    pub(crate) fn unknown(&self, ty: &Type) -> bool {
        let mut pending = vec![ty];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(ty) = pending.pop() {
            match ty {
                Type::Unknown => return true,
                Type::List(inner) | Type::Map(inner) | Type::Nullable(inner) => {
                    pending.push(inner);
                }
                Type::Record(name) if name.starts_with("record.") && seen.insert(name) => {
                    if let Some(record) = self.records.get(name) {
                        pending.extend(record.fields.iter().map(|field| &field.ty));
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// The first look at `expr`, whose type can stay unknown.
    pub(crate) fn first_look(
        &mut self,
        expr: &ast::Expr,
        place: Place,
        expected: Option<&Type>,
    ) -> Option<Expr> {
        self.peers = Peers::open();
        self.optional(expr, place, expected)
    }

    /// The second look at `expr`, next to parts of the type `ty`.
    pub(super) fn second_look(
        &mut self,
        expr: &ast::Expr,
        place: Place,
        expected: Option<&Type>,
        ty: &Type,
    ) -> Option<Expr> {
        self.peers = Peers::known(ty.clone());
        self.optional(expr, place, expected)
    }

    /// The type that an operand of `==` or `!=` takes from the other one,
    /// which has the type `other`: braces take a record type, a map type
    /// and `any`, and a list in square brackets a list type and `any`
    /// (language.md, section 8.8).
    pub(super) fn given(&self, operand: &ast::Expr, other: &Type) -> Option<Type> {
        let other = required(other);
        let takes = match ungroup(operand) {
            ast::Expr::Record(_) => matches!(other, Type::Record(_) | Type::Map(_) | Type::Any),
            _ => written(operand) && matches!(other, Type::List(_) | Type::Any),
        };
        (takes && !self.unknown(other)).then(|| other.clone())
    }

    /// Such an operand next to a value of the type `any`: it keeps its own
    /// type if the comparison is valid with it, and is `any` otherwise. Every
    /// other type is the own type of the operand in a valid comparison, so
    /// only `any` needs this choice.
    ///
    /// An operand can hold another such comparison. The choice is made once
    /// for each of them while the outermost one is checked, so the time does
    /// not double with every level.
    pub(super) fn own_type_or_any(&mut self, operand: &ast::Expr, place: Place) -> Option<Expr> {
        let key = operand.span().start;
        let outermost = self.own_types.is_none();
        let known = self.own_types.get_or_insert_default().get(&key).copied();
        let mut value = None;
        if known != Some(false) {
            let own = |checker: &mut Self| {
                let before = checker.diags.len();
                let mut value = checker.first_look(operand, place, None)?;
                if checker.unknown(&value.ty) {
                    value = checker.second_look(operand, place, None, &Type::Any)?;
                    checker.align_element(&mut value, &Type::Any);
                }
                if value.ty.contains_record() {
                    widen(&mut value, &Type::Any);
                }
                (checker.diags.len() == before && value.ty.widens_to(&Type::Any)).then_some(value)
            };
            value = self.probe(own);
        }
        if known.is_none()
            && let Some(types) = &mut self.own_types
        {
            types.insert(key, value.is_some());
        }
        if value.is_none() {
            value = self.value(operand, place, Some(&Type::Any));
        }
        if outermost {
            self.own_types = None;
        }
        value
    }

    /// The type that the other parts give an empty list or empty braces.
    /// Null gives none. Without one the type stays unknown in a first look,
    /// and is `RCL2307` otherwise.
    pub(crate) fn type_of_empty(
        &mut self,
        span: Span,
        text: &str,
        peers: &Peers,
    ) -> Option<Option<Type>> {
        let given = peers
            .ty
            .as_ref()
            .map(required)
            .filter(|ty| **ty != Type::Null && !self.unknown(ty))
            .cloned();
        if given.is_none() && !peers.open {
            self.error(
                Code::CannotInferType,
                span,
                format!("the type of {text} cannot be determined: write the type"),
            );
            return None;
        }
        Some(given)
    }

    /// A value whose type is known in part, for the first look. Its nodes
    /// stand for nothing.
    pub(crate) fn half_known(&self, span: Span, ty: Type) -> Expr {
        Expr {
            ty,
            at: self.pos(span),
            level: Level::Public,
            kind: ExprKind::Null,
        }
    }
}

/// Whether an expression is written with braces without a type, or chooses
/// such an expression: only the type of its place says whether it is a map
/// (language.md, section 11.2).
pub(super) fn braces(source: &ast::Expr) -> bool {
    match ungroup(source) {
        ast::Expr::Record(_) => true,
        ast::Expr::Conditional {
            value, fallback, ..
        } => braces(value) || braces(fallback),
        ast::Expr::Binary {
            op: ast::BinOp::Coalesce,
            left,
            right,
            ..
        } => braces(left) || braces(right),
        ast::Expr::Match(value) => value.arms.iter().any(|arm| braces(&arm.value)),
        _ => false,
    }
}

/// Whether an operand of a comparison is written as braces without a type,
/// or as a list or a list comprehension in square brackets.
pub(super) fn written(source: &ast::Expr) -> bool {
    match ungroup(source) {
        ast::Expr::Record(_) | ast::Expr::List { .. } => true,
        ast::Expr::Collect(collect) => collect.comprehension,
        _ => false,
    }
}

/// Whether the check of an argument needs the type of its parameter: for
/// braces and for a decimal literal.
pub(crate) fn needs_type(checker: &Checker<'_>, source: &ast::Expr) -> bool {
    braces(source) || checker.decimal(source)
}
