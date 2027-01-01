//! The least level that every expression and every variable of a plan can
//! have (`secrets.md`, sections 2, 3 and 6). A backend writes the levels
//! into the program, and a program shows every value that is public. So a
//! level below that of its parts would show a secret, and a plan with one
//! is refused.

use std::collections::BTreeMap;

use crate::{
    BinaryOp, Each, Error, Expr, ExprKind, Hooks, Level, Limit, Operation, Plan, Policy, Scenario,
    Sequence, Step, VarId, VarKind, Variable,
};

/// Checks the levels of a plan whose references are valid.
pub(crate) fn check(plan: &Plan) -> Result<(), Error> {
    for module in &plan.modules {
        Levels::new(plan, &module.variables).scenario(&module.scenario)?;
    }
    Levels::new(plan, &plan.variables).scenario(&plan.scenario)?;
    // Whoever runs the program sees its output.
    match &plan.scenario.output {
        Some(output) => public(output, "the output of the entry scenario"),
        None => Ok(()),
    }
}

/// The fields of a result that are not public, by their names.
#[derive(Clone, Default)]
struct Shape<'a> {
    fields: Vec<&'a str>,
    /// Whether the result is the aggregate of a repeated step.
    repeated: bool,
}

impl Shape<'_> {
    /// The shape of a result that has no field to protect but its output.
    fn of_output(level: Level) -> Self {
        let mut shape = Shape::default();
        if !level.is_public() {
            shape.fields.push("output");
        }
        shape
    }

    fn whole(&self) -> Level {
        sensitive_if(!self.fields.is_empty())
    }

    fn field(&self, name: &str) -> Level {
        match name {
            _ if !self.repeated => sensitive_if(self.fields.contains(&name)),
            "items" => sensitive_if(self.fields.contains(&"output")),
            "iterations" => self.whole(),
            _ => Level::Public,
        }
    }
}

fn sensitive_if(sensitive: bool) -> Level {
    if sensitive {
        Level::Sensitive
    } else {
        Level::Public
    }
}

fn output_level(output: Option<&Expr>) -> Level {
    output.map_or(Level::Public, |output| output.level)
}

fn public(expr: &Expr, place: &str) -> Result<(), Error> {
    if expr.level.is_public() {
        Ok(())
    } else {
        Err(Error(format!("{} is not public, but {place} is", expr.at)))
    }
}

/// The value inside the nodes that only change the static type.
fn unwrapped(mut expr: &Expr) -> &Expr {
    while let ExprKind::Narrow { value, .. } | ExprKind::Widen { value } = &expr.kind {
        expr = value;
    }
    expr
}

/// The levels of one scenario.
struct Levels<'a> {
    plan: &'a Plan,
    variables: &'a [Variable],
    /// The variables that hold a result.
    results: BTreeMap<VarId, Shape<'a>>,
}

impl<'a> Levels<'a> {
    fn new(plan: &'a Plan, variables: &'a [Variable]) -> Self {
        Levels {
            plan,
            variables,
            results: BTreeMap::new(),
        }
    }

    fn scenario(&mut self, scenario: &'a Scenario) -> Result<(), Error> {
        for var in self.variables {
            if var.kind == VarKind::Secret {
                self.variable(var.id, Level::Sensitive)?;
            }
        }
        for param in &scenario.params {
            if let Some(default) = &param.default {
                self.expr(default)?;
                public(default, "a parameter")?;
            }
        }
        for step in &scenario.steps {
            self.step(step)?;
        }
        for handler in &scenario.handlers {
            self.sequence(&handler.steps)?;
        }
        self.optional(scenario.output.as_ref())
    }

    fn sequence(&mut self, seq: &'a Sequence) -> Result<(), Error> {
        for step in &seq.steps {
            self.step(step)?;
        }
        for handler in &seq.handlers {
            self.sequence(&handler.steps)?;
        }
        self.optional(seq.output.as_ref())
    }

    fn step(&mut self, step: &'a Step) -> Result<(), Error> {
        match step {
            Step::Values(values) => {
                for entry in &values.entries {
                    self.expr(&entry.value)?;
                    self.variable(entry.var, entry.value.level)?;
                }
                Ok(())
            }
            Step::Session(settings) => {
                for arg in &settings.args {
                    self.expr(&arg.value)?;
                }
                Ok(())
            }
            Step::Operation(op) => self.operation(op),
            Step::Group(group) => {
                let each = group.each.as_ref();
                self.repetition(
                    each,
                    [&group.concurrency, &group.max_failures, &group.shared_limit],
                )?;
                self.optional(group.guard.as_ref())?;
                self.expr(&group.title)?;
                self.policies(&group.policies)?;
                self.sequence(&group.steps)?;
                let shape = Shape::of_output(output_level(group.steps.output.as_ref()));
                self.hooks(group.hooks.as_ref(), &shape)?;
                self.name(group.name, shape, each)
            }
            Step::Match(step) => {
                self.expr(&step.subject)?;
                let mut level = Level::Public;
                for seq in step.cases.iter().map(|c| &c.steps).chain(&step.fallback) {
                    self.sequence(seq)?;
                    level = level.max(output_level(seq.output.as_ref()));
                }
                self.name(step.name, Shape::of_output(level), None)
            }
        }
    }

    fn operation(&mut self, op: &'a Operation) -> Result<(), Error> {
        let each = op.each.as_ref();
        self.repetition(each, [&op.concurrency, &op.max_failures, &op.shared_limit])?;
        for expr in [&op.guard, &op.title].into_iter().flatten() {
            self.expr(expr)?;
        }
        for arg in op.args.iter().chain(&op.using) {
            self.expr(&arg.value)?;
        }
        // `sensitive: true` names `output` also where the result has no such
        // field. The name then protects no part of the result.
        let result = op.result_type.record();
        let result = result.and_then(|name| self.plan.record(name));
        let has = |name: &&str| result.is_some_and(|r| r.fields.iter().any(|f| f.name == **name));
        let shape = Shape {
            fields: op
                .sensitive
                .iter()
                .map(String::as_str)
                .filter(has)
                .collect(),
            repeated: false,
        };
        let mut module_output = Level::Public;
        if let Some(invoked) = &op.module {
            for arg in &op.args {
                public(&arg.value, "a parameter of a module")?;
            }
            if let Some(module) = self.plan.modules.get(invoked.module as usize) {
                module_output = output_level(module.scenario.output.as_ref());
            }
        }
        if let Some(result) = op.result {
            // The output of the step is not part of the result of a try. The
            // output of a module is.
            let mut tried = shape.clone();
            if module_output.is_public() && !output_level(op.output.as_ref()).is_public() {
                tried.fields.retain(|name| *name != "output");
            }
            self.result(result, tried)?;
        }
        self.policies(&op.policies)?;
        self.optional(op.output.as_ref())?;
        let output = op.output.as_ref().map_or(module_output, |o| o.level);
        if shape.field("output") < Shape::of_output(output).whole() {
            return Err(Error(format!(
                "the step at {} has an output that is not public and does not mark it",
                op.at
            )));
        }
        self.hooks(op.hooks.as_ref(), &shape)?;
        self.name(op.name, shape, each)
    }

    /// The collection with its names, and the limits of a repeated step.
    fn repetition(
        &mut self,
        each: Option<&'a Each>,
        limits: [&'a Option<Limit>; 3],
    ) -> Result<(), Error> {
        if let Some(each) = each {
            self.expr(&each.source)?;
            self.iteration(&each.source, each.first, each.element)?;
        }
        for limit in limits.into_iter().flatten() {
            self.expr(&limit.value)?;
        }
        Ok(())
    }

    /// The names of an iteration have the level of the collection. One
    /// iteration of a repeated step is a result of its own.
    fn iteration(
        &mut self,
        source: &'a Expr,
        first: Option<VarId>,
        element: VarId,
    ) -> Result<(), Error> {
        if let Some(first) = first {
            self.variable(first, source.level)?;
        }
        match self.iterations(source) {
            Some(shape) => self.result(element, shape),
            None => self.variable(element, source.level),
        }
    }

    fn policies(&mut self, policies: &'a [Policy]) -> Result<(), Error> {
        policies.iter().try_for_each(|p| self.expr(&p.value))
    }

    fn hooks(&mut self, hooks: Option<&'a Hooks>, shape: &Shape<'a>) -> Result<(), Error> {
        let Some(hooks) = hooks else {
            return Ok(());
        };
        if let Some(result) = hooks.result {
            self.result(result, shape.clone())?;
        }
        for seq in [&hooks.on_failure, &hooks.always].into_iter().flatten() {
            self.sequence(seq)?;
        }
        Ok(())
    }

    /// The name after `as`.
    fn name(
        &mut self,
        name: Option<VarId>,
        mut shape: Shape<'a>,
        each: Option<&Each>,
    ) -> Result<(), Error> {
        let Some(name) = name else {
            return Ok(());
        };
        shape.repeated = each.is_some();
        self.result(name, shape)
    }

    fn result(&mut self, var: VarId, shape: Shape<'a>) -> Result<(), Error> {
        self.variable(var, shape.whole())?;
        self.results.insert(var, shape);
        Ok(())
    }

    fn variable(&self, id: VarId, least: Level) -> Result<(), Error> {
        let var = &self.variables[id as usize];
        if var.level < least {
            return Err(Error(format!(
                "the variable {} at {} has the level {:?}, but its value has {least:?}",
                var.name, var.at, var.level
            )));
        }
        Ok(())
    }

    fn optional(&mut self, expr: Option<&'a Expr>) -> Result<(), Error> {
        expr.map_or(Ok(()), |expr| self.expr(expr))
    }

    fn expr(&mut self, expr: &'a Expr) -> Result<(), Error> {
        if let ExprKind::Collect {
            source,
            first,
            element,
            ..
        } = &expr.kind
        {
            self.iteration(source, *first, *element)?;
        }
        for child in expr.children() {
            self.expr(child)?;
        }
        let least = self.least(expr);
        if expr.level < least {
            return Err(Error(format!(
                "the expression at {} has the level {:?}, but its parts have {least:?}",
                expr.at, expr.level
            )));
        }
        Ok(())
    }

    /// The level of an expression by the levels of its parts.
    fn least(&self, expr: &Expr) -> Level {
        let parts = || {
            let levels = expr.children().into_iter().map(|part| part.level);
            levels.max().unwrap_or(Level::Public)
        };
        match &expr.kind {
            ExprKind::Var { var } => self.variables[*var as usize].level,
            ExprKind::Field { base, name, .. } => match self.shape(base) {
                Some(shape) => shape.field(name),
                None => base.level,
            },
            ExprKind::Call { function, .. } if function == "expose" => parts().min(Level::Marked),
            _ => parts(),
        }
    }

    /// The shape of an expression that is a result.
    fn shape(&self, expr: &Expr) -> Option<Shape<'a>> {
        match &unwrapped(expr).kind {
            ExprKind::Var { var } => self.results.get(var).cloned(),
            ExprKind::Binary {
                op: BinaryOp::ListIndex,
                left,
                ..
            } => self.iterations(left),
            _ => None,
        }
    }

    /// The shape of one element if `expr` is the field `iterations` of a
    /// repeated step.
    fn iterations(&self, expr: &Expr) -> Option<Shape<'a>> {
        match &unwrapped(expr).kind {
            ExprKind::Field { base, name, .. } if name == "iterations" => {
                let mut shape = self.shape(base).filter(|shape| shape.repeated)?;
                shape.repeated = false;
                Some(shape)
            }
            _ => None,
        }
    }
}
