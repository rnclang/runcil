//! Branch-local knowledge about immutable references (language.md, 8.7).

use rcl_plan::{BinaryOp, Expr, ExprKind, Level, PresenceTest, Type, VarId, VarKind};

use crate::Checker;

#[derive(Clone, PartialEq, Eq)]
enum Part {
    Field(String),
    Index(i64),
    Key(String),
}

/// Key references by binding, so a shadowing collect cannot use an outer fact.
#[derive(Clone, PartialEq, Eq)]
struct Reference {
    root: VarId,
    parts: Vec<Part>,
}

impl Reference {
    fn of(expr: &Expr, records: &rcl_fold::Records) -> Option<Self> {
        match &expr.kind {
            ExprKind::Var { var } => Some(Self {
                root: *var,
                parts: Vec::new(),
            }),
            ExprKind::Field { base, name, .. } => {
                let mut reference = Self::of(base, records)?;
                reference.parts.push(Part::Field(name.clone()));
                Some(reference)
            }
            ExprKind::Binary {
                op:
                    op @ (BinaryOp::ListIndex
                    | BinaryOp::MapIndex
                    | BinaryOp::AnyField
                    | BinaryOp::AnyIndex),
                left,
                right,
            } => {
                let mut reference = Self::of(left, records)?;
                let index = rcl_fold::eval(right, records).ok()??;
                reference
                    .parts
                    .push(if matches!(op, BinaryOp::ListIndex | BinaryOp::AnyIndex) {
                        Part::Index(index.as_int()?)
                    } else {
                        Part::Key(index.as_str()?.to_owned())
                    });
                Some(reference)
            }
            ExprKind::Narrow { value, .. } | ExprKind::Widen { value } => Self::of(value, records),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Property {
    Tested(Type),
    Present,
    NonNull,
    Succeeded,
}

#[derive(Clone)]
pub(super) struct Fact(Reference, Property);

impl Checker<'_> {
    /// Record the facts a test establishes. The caller restores the previous
    /// length on leaving the protected scope, including on an error path.
    pub(super) fn assume(&mut self, test: &Expr, truth: bool) {
        use Property::{NonNull, Present, Succeeded};
        match &test.kind {
            ExprKind::Test { test, operand } => match (test, truth) {
                (PresenceTest::Present | PresenceTest::Null, true)
                | (PresenceTest::Missing, false) => self.remember(operand, Present),
                (PresenceTest::HasValue, true) => {
                    self.remember(operand, Present);
                    self.remember(operand, NonNull);
                }
                (PresenceTest::Null, false) => self.remember(operand, NonNull),
                (PresenceTest::Is(ty), true) => {
                    self.remember(operand, Present);
                    self.remember(operand, Property::Tested(ty.clone()));
                }
                _ => {}
            },
            ExprKind::Not { operand } => self.assume(operand, !truth),
            ExprKind::Binary { op, left, right } => match (op, truth) {
                (BinaryOp::And, true) | (BinaryOp::Or, false) => {
                    self.assume(left, truth);
                    self.assume(right, truth);
                }
                (BinaryOp::Eq, false) | (BinaryOp::Ne, true) => {
                    if matches!(right.kind, ExprKind::Null) {
                        self.remember(left, NonNull);
                    } else if matches!(left.kind, ExprKind::Null) {
                        self.remember(right, NonNull);
                    }
                }
                _ => {}
            },
            ExprKind::Field { base, name, .. } if truth => {
                if let ExprKind::Var { var } = base.kind
                    && matches!(
                        self.vars[var as usize].kind,
                        VarKind::Result | VarKind::ResultBinding
                    )
                {
                    if name == "succeeded" {
                        self.remember(base, Succeeded);
                    } else if name == "failed" {
                        let error = Reference {
                            root: var,
                            parts: vec![Part::Field("error".into())],
                        };
                        self.facts.push(Fact(error, NonNull));
                    }
                }
            }
            _ => {}
        }
    }

    fn remember(&mut self, expr: &Expr, property: Property) {
        if let Some(reference) = Reference::of(expr, &self.records) {
            self.facts.push(Fact(reference, property));
        }
    }

    fn knows(&self, expr: &Expr, property: Property) -> bool {
        if self.facts.is_empty() {
            return false;
        }
        let Some(reference) = Reference::of(expr, &self.records) else {
            return false;
        };
        self.facts
            .iter()
            .rev()
            .any(|Fact(path, p)| *p == property && path == &reference)
    }

    pub(super) fn known_present(&self, expr: &Expr) -> bool {
        self.knows(expr, Property::Present)
    }

    pub(super) fn known_success(&self, result: &Expr) -> bool {
        self.knows(result, Property::Succeeded)
    }

    pub(super) fn narrow(&self, value: Expr) -> Expr {
        if self.facts.is_empty()
            || !matches!(
                value.kind,
                ExprKind::Var { .. }
                    | ExprKind::Field { .. }
                    | ExprKind::Binary {
                        op: BinaryOp::ListIndex
                            | BinaryOp::MapIndex
                            | BinaryOp::AnyField
                            | BinaryOp::AnyIndex,
                        ..
                    }
            )
        {
            return value;
        }
        // Presence is queried again after leaving both arms of a conditional.
        // Keep the guard's fact alongside the narrowed type in the plan.
        let present = self.known_present(&value)
            || matches!(&value.kind, ExprKind::Field {base, ..} if self.present(base));
        let tested = Reference::of(&value, &self.records).and_then(|reference| {
            self.facts
                .iter()
                .rev()
                .find_map(|Fact(path, fact)| match fact {
                    Property::Tested(ty) if *path == reference => Some(ty),
                    _ => None,
                })
        });
        let ty = match tested.unwrap_or(&value.ty) {
            Type::Nullable(ty) if self.knows(&value, Property::NonNull) => (**ty).clone(),
            ty if present => ty.clone(),
            _ => return value,
        };
        Expr {
            at: value.at.clone(),
            ty,
            level: Level::Public,
            kind: ExprKind::Narrow {
                value: Box::new(value),
                present,
            },
        }
    }
}
