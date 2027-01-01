//! Tags (`language.md`, section 40.8): what the annotations write, and what
//! the selection of a run needs to know about the names that a step reads
//! (`execution.md`, section 11).

use serde::{Deserialize, Serialize};

use crate::{Expr, ExprKind, Plan, Pos, Sequence, Step, VarId, VarKind, Variable};

/// A symbol of an annotation `@tags` or `@unit.tags`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tag {
    /// The symbol as written, such as `db-migrate`.
    pub name: String,
    /// The symbol in the source.
    pub at: Pos,
}

/// A name of a step or of a `values` binding that expressions read
/// (`design/runtime.md`, section 13.25).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Read<'p> {
    /// The result of the step, or the value.
    pub var: VarId,
    /// The first read in the order of the source.
    pub at: &'p Pos,
    /// Whether a read needs the output of the result. Always false for a
    /// value.
    pub output: bool,
}

/// The fields of a result that do not depend on its output
/// (`execution.md`, section 11.5).
const NO_OUTPUT: [&str; 9] = [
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

/// The names of steps and of `values` bindings that `exprs` read, each once,
/// in the order of their first reads. A parameter, a name of `each`,
/// `result` and a secret are no reads: no step binds them. `variables` is
/// the table of the scenario.
pub fn reads<'p>(
    variables: &[Variable],
    exprs: impl IntoIterator<Item = &'p Expr>,
) -> Vec<Read<'p>> {
    let mut reads: Vec<Read<'p>> = Vec::new();
    let mut add = |read: Read<'p>| match reads.iter_mut().find(|r| r.var == read.var) {
        Some(known) => {
            known.output |= read.output;
            if place(read.at) < place(known.at) {
                known.at = read.at;
            }
        }
        None => reads.push(read),
    };
    let mut pending: Vec<(&'p Expr, bool)> = exprs.into_iter().map(|e| (e, true)).collect();
    while let Some((expr, output)) = pending.pop() {
        match &expr.kind {
            ExprKind::Var { var } => {
                let kind = variables[*var as usize].kind;
                if matches!(kind, VarKind::Result | VarKind::Value) {
                    add(Read {
                        var: *var,
                        at: &expr.at,
                        output: output && kind == VarKind::Result,
                    });
                }
            }
            ExprKind::Field { base, name, .. } => {
                let output = !(is_result(variables, base) && NO_OUTPUT.contains(&name.as_str()));
                pending.push((base, output));
            }
            ExprKind::Narrow { value, .. } | ExprKind::Widen { value } => {
                pending.push((value, output));
            }
            _ => pending.extend(expr.children().into_iter().map(|child| (child, true))),
        }
    }
    reads.sort_by_key(|read| place(read.at));
    reads
}

fn place(at: &Pos) -> (u32, u32) {
    (at.line, at.column)
}

/// Whether the expression is the result of a step as a whole.
fn is_result(variables: &[Variable], mut expr: &Expr) -> bool {
    while let ExprKind::Narrow { value, .. } | ExprKind::Widen { value } = &expr.kind {
        expr = value;
    }
    matches!(expr.kind, ExprKind::Var { var }
        if variables[var as usize].kind == VarKind::Result)
}

impl Step {
    /// The symbols of the `@tags` before the step.
    pub fn tags(&self) -> &[Tag] {
        match self {
            Step::Values(_) | Step::Session(_) => &[],
            Step::Operation(op) => &op.tags,
            Step::Group(group) => &group.tags,
            Step::Match(step) => &step.tags,
        }
    }

    /// The expressions of the step itself: its guard, its title, its
    /// policies, its arguments, its collection and its limits, the subject
    /// of a `match` step, the output of an invocation, the values of a
    /// `values` block and the settings of a session. The steps in its
    /// sequences and the output of a group and of a case are left out.
    pub fn exprs(&self) -> Vec<&Expr> {
        let mut out = Vec::new();
        match self {
            Step::Values(values) => out.extend(values.entries.iter().map(|e| &e.value)),
            Step::Session(settings) => out.extend(settings.args.iter().map(|a| &a.value)),
            Step::Operation(op) => {
                out.extend(op.each.iter().map(|e| &e.source));
                out.extend(op.concurrency.iter().map(|l| &l.value));
                out.extend(op.max_failures.iter().map(|l| &l.value));
                out.extend(op.shared_limit.iter().map(|l| &l.value));
                out.extend(&op.guard);
                out.extend(&op.title);
                out.extend(op.policies.iter().map(|p| &p.value));
                out.extend(op.args.iter().map(|a| &a.value));
                out.extend(op.using.iter().map(|a| &a.value));
                out.extend(&op.output);
            }
            Step::Group(group) => {
                out.extend(group.each.iter().map(|e| &e.source));
                out.extend(group.concurrency.iter().map(|l| &l.value));
                out.extend(group.max_failures.iter().map(|l| &l.value));
                out.extend(group.shared_limit.iter().map(|l| &l.value));
                out.extend(&group.guard);
                out.push(&group.title);
                out.extend(group.policies.iter().map(|p| &p.value));
            }
            Step::Match(step) => out.push(&step.subject),
        }
        out
    }

    /// The position of the step, or `None` for a `values` block and the
    /// settings of a session.
    pub fn at(&self) -> Option<&Pos> {
        match self {
            Step::Values(_) | Step::Session(_) => None,
            Step::Operation(op) => Some(&op.at),
            Step::Group(group) => Some(&group.at),
            Step::Match(step) => Some(&step.at),
        }
    }

    /// The variable after `as`.
    pub fn name(&self) -> Option<VarId> {
        match self {
            Step::Values(_) | Step::Session(_) => None,
            Step::Operation(op) => op.name,
            Step::Group(group) => group.name,
            Step::Match(step) => step.name,
        }
    }
}

impl Plan {
    /// Every tag that a step or a scenario of the plan has, for a check of
    /// [`Plan::tags`].
    pub(crate) fn written_tags(&self) -> Vec<&Tag> {
        fn walk<'p>(steps: &'p [Step], out: &mut Vec<&'p Tag>) {
            for step in steps {
                out.extend(step.tags());
                for sequence in step.sequences() {
                    nested(sequence, out);
                }
            }
        }
        fn nested<'p>(sequence: &'p Sequence, out: &mut Vec<&'p Tag>) {
            walk(&sequence.steps, out);
            for handler in &sequence.handlers {
                nested(&handler.steps, out);
            }
        }
        let mut out = Vec::new();
        let scenarios =
            std::iter::once(&self.scenario).chain(self.modules.iter().map(|m| &m.scenario));
        for scenario in scenarios {
            out.extend(&scenario.tags);
            walk(&scenario.steps, &mut out);
            for handler in &scenario.handlers {
                nested(&handler.steps, &mut out);
            }
        }
        out
    }
}
