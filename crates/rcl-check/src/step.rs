//! Sequences inside a step: groups, `match` steps, hooks and handlers, with
//! the scopes of their names (execution.md, sections 1 and 4 to 7), the
//! policies (section 3), the limits of repetition (section 5) and the
//! batches of a group whose steps run at the same time (section 6.1).

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use rcl_contract::Sink;
use rcl_diag::{Code, Span};
use rcl_fold::Value;
use rcl_plan::{
    Expr, Group, Handler, HandlerId, Hooks, Limit, MatchCase, MatchStep, Notify, On, Policy, Pos,
    Sequence, Step, Type, VarId, VarKind,
};
use rcl_syntax::ast::{self, GroupPart, Hook, Item, Property};

use crate::expr::judge_apart;
use crate::invoke::Defaults;
use crate::profile::Machine;
use crate::secret::{Shape, Written};
use crate::{Binding, Checker, Decl, Place};

/// A sequence that is open. Its names are in [`Checker::names`] until it
/// is closed.
#[derive(Debug, Clone, Default)]
pub(crate) struct Level<'a> {
    /// The index of the item of the sequence around at which this one is
    /// nested; `usize::MAX` for a handler, which sees every item of its
    /// scope. Unused for the scenario.
    at: usize,
    /// For the steps of a group whose steps run at the same time: the
    /// number of the batch of each item.
    batches: Option<Vec<usize>>,
    /// The entries of [`Checker::names`] that its declarations replaced.
    pub(crate) saved: Vec<(String, Option<Decl>)>,
    /// The sessions of the sequence, in the order of the plan.
    pub(crate) sessions: Vec<rcl_plan::Session>,
    /// The target of its steps, for a sequence that holds the sessions that
    /// they use without a declaration. A case of a `match` step has none,
    /// nor has a group before its steps: both belong to the sequence
    /// around (sessions.md, sections 1.1 and 1.2).
    pub(crate) target: Option<Machine<'a>>,
}

/// What the checker knows about a handler while it checks a file.
#[derive(Debug, Clone)]
pub(crate) struct HandlerInfo {
    name: String,
    /// The name in the declaration.
    span: Span,
}

/// `concurrency`, `maxFailures` and `sharedLimit` of a step.
#[derive(Debug, Clone, Default)]
pub(crate) struct Limits {
    pub(crate) concurrency: Option<Limit>,
    pub(crate) max_failures: Option<Limit>,
    pub(crate) shared: Option<Limit>,
    /// Whether `concurrency` is given and is not the constant 1.
    parallel: bool,
}

/// The binding `result` of a try. `changedWhen`, `failedWhen` and the output
/// of one step share its variable.
pub(crate) struct TryBinding {
    pub(crate) ty: Option<Type>,
    pub(crate) at: Pos,
    pub(crate) var: Option<VarId>,
    /// The levels of the fields of the result of a try.
    pub(crate) shape: crate::secret::Shape,
}

/// One item of a sequence: a `values` block, a `sessions` block of a group,
/// or a step.
#[derive(Clone, Copy)]
pub(crate) enum Part<'b> {
    Values(&'b ast::Values),
    Sessions(&'b [ast::Session]),
    Step(&'b Item),
}

/// The items of a block of steps.
pub(crate) fn parts(items: &[Item]) -> Vec<Part<'_>> {
    items
        .iter()
        .map(|item| match item {
            Item::Values(values) => Part::Values(values),
            step => Part::Step(step),
        })
        .collect()
}

/// The names that the steps bind, also inside groups, cases and hooks, and
/// the names of `each`. The steps of a handler are left out: their names
/// are not known outside the handler (language.md, section 27.2).
pub(crate) fn bound_names(items: &[Item]) -> HashSet<String> {
    let mut names = HashSet::new();
    collect_names(items, &mut names);
    names
}

fn collect_names(items: &[Item], names: &mut HashSet<String>) {
    let properties = |props: &[Property], names: &mut HashSet<String>| {
        for prop in props {
            match prop {
                Property::Each(each) => names.extend(each.names.iter().map(|n| n.name.clone())),
                Property::Hook { body, .. } => collect_names(&body.items, names),
                _ => {}
            }
        }
    };
    for item in items {
        match item {
            Item::Values(values) => {
                names.extend(values.bindings.iter().map(|b| b.name.name.clone()));
            }
            Item::Invoke(inv) => {
                names.extend(inv.alias.iter().map(|a| a.name.clone()));
                properties(&inv.properties(), names);
            }
            Item::Group(group) => {
                names.extend(group.alias.iter().map(|a| a.name.clone()));
                properties(&group.properties(), names);
                for part in &group.parts {
                    match part {
                        GroupPart::Values(values) => {
                            names.extend(values.bindings.iter().map(|b| b.name.name.clone()));
                        }
                        GroupPart::Steps(steps) => collect_names(&steps.items, names),
                        _ => {}
                    }
                }
            }
            Item::Match(step) => {
                names.extend(step.alias.iter().map(|a| a.name.clone()));
                for case in &step.cases {
                    collect_names(&case.items, names);
                }
            }
        }
    }
}

/// The number of the batch of each item: the `values` blocks up to and
/// including it. A step reads the result of another step only from an
/// earlier batch, and a `values` block starts a batch of its own.
fn batches(parts: &[Part<'_>]) -> Vec<usize> {
    let mut batch = 0;
    parts
        .iter()
        .map(|part| {
            if matches!(part, Part::Values(_)) {
                batch += 1;
            }
            batch
        })
        .collect()
}

fn has_when(props: &[Property]) -> bool {
    props.iter().any(|p| matches!(p, Property::When { .. }))
}

/// A policy after its check.
#[derive(Debug, Clone)]
pub(crate) struct CheckedPolicy {
    pub policy: Policy,
    /// Whether the policy can let the step fail without ending the run.
    tolerates: bool,
}

impl<'a> Checker<'a> {
    /// Whether `decl` is visible in `place` of the innermost open sequence
    /// (execution.md, section 1): a name is visible in the later items of
    /// its sequence and in everything nested in them. The entries of one
    /// `values` block see each other. In a group whose steps run at the
    /// same time, a result is visible only from a later batch.
    pub(crate) fn visible(&self, decl: &Decl, place: Place) -> bool {
        match (decl.kind, place) {
            (VarKind::Collect | VarKind::Each | VarKind::Param, _) => return true,
            (_, Place::Default | Place::FieldDefault) => return false,
            // A secret is visible in the whole scenario, but in no default of
            // a parameter (language.md, section 6.3).
            (VarKind::Secret, _) => return true,
            (_, Place::ArgumentDefault) => return false,
            _ => {}
        }
        let depth = self.levels.len() - 1;
        let innermost = decl.level >= depth;
        let index = if innermost {
            match place {
                Place::Item(i) | Place::Output(i) | Place::Before(i) => i,
                _ => usize::MAX,
            }
        } else {
            self.levels[decl.level + 1].at
        };
        let before = decl.item < index
            || (decl.kind == VarKind::Value
                && innermost
                && matches!(place, Place::Item(_))
                && decl.item == index);
        if !before {
            return false;
        }
        match &self.levels[decl.level.min(depth)].batches {
            Some(batches) if decl.kind == VarKind::Result && index != usize::MAX => {
                batches[decl.item] < batches[index]
            }
            _ => true,
        }
    }

    /// Declares the names of the items of the open sequence: the entries of
    /// `values` and `sessions` blocks and the names after `as`.
    pub(crate) fn declare_parts(&mut self, parts: &[Part<'_>]) -> Vec<Vec<Option<VarId>>> {
        let mut vars = Vec::with_capacity(parts.len());
        for (i, part) in parts.iter().enumerate() {
            let declared = match part {
                Part::Values(values) => values
                    .bindings
                    .iter()
                    .map(|b| self.declare(&b.name, VarKind::Value, i, false))
                    .collect(),
                Part::Sessions(sessions) => {
                    for session in *sessions {
                        self.declare_session(&session.name, i);
                    }
                    Vec::new()
                }
                Part::Step(Item::Invoke(inv)) => {
                    let guarded = has_when(&inv.properties());
                    let alias = inv.alias.as_ref();
                    vec![alias.and_then(|a| self.declare(a, VarKind::Result, i, guarded))]
                }
                Part::Step(Item::Group(group)) => {
                    let guarded = has_when(&group.properties());
                    let alias = group.alias.as_ref();
                    vec![alias.and_then(|a| self.declare(a, VarKind::Result, i, guarded))]
                }
                Part::Step(Item::Match(step)) => {
                    let alias = step.alias.as_ref();
                    let var = alias.and_then(|a| self.declare(a, VarKind::Result, i, false));
                    if let (Some(var), Some(alias)) = (var, alias)
                        && step.cases.iter().any(|case| case.output.is_none())
                        && let Some(decl) = self.names.get_mut(&alias.name)
                        && decl.var == var
                    {
                        decl.partial = true;
                    }
                    vec![var]
                }
                Part::Step(Item::Values(_)) => Vec::new(),
            };
            vars.push(declared);
        }
        vars
    }

    /// The steps of the items `range` of the open sequence, after
    /// [`Checker::declare_parts`], which gave `vars`. A step with an error
    /// is left out; its diagnostic is reported.
    pub(crate) fn steps(
        &mut self,
        parts: &[Part<'_>],
        vars: &[Vec<Option<VarId>>],
        range: Range<usize>,
        defaults: &Defaults,
    ) -> Vec<Step> {
        let mut steps = Vec::new();
        for i in range {
            let alias = vars[i].first().copied().flatten();
            let step = match parts[i] {
                Part::Values(values) => {
                    let bindings: Vec<_> = values.bindings.iter().collect();
                    self.values(&bindings, values.span, i, &vars[i])
                        .map(Step::Values)
                }
                Part::Sessions(sessions) => {
                    let settings = self.managed_sessions(sessions, i);
                    steps.extend(settings.into_iter().map(Step::Session));
                    None
                }
                Part::Step(Item::Invoke(inv)) => self
                    .invoke(inv, i, alias, defaults)
                    .map(|op| Step::Operation(Box::new(op))),
                Part::Step(Item::Group(group)) => self
                    .group(group, i, alias, defaults)
                    .map(|g| Step::Group(Box::new(g))),
                Part::Step(Item::Match(step)) => self
                    .match_step(step, i, alias, defaults)
                    .map(|m| Step::Match(Box::new(m))),
                Part::Step(Item::Values(_)) => None,
            };
            steps.extend(step);
        }
        steps
    }

    /// Opens a sequence nested in the item `at` of the innermost one and
    /// declares its names. [`Checker::close`] closes it.
    fn open(
        &mut self,
        parts: &[Part<'_>],
        at: usize,
        parallel: bool,
        target: Option<Machine<'a>>,
    ) -> Vec<Vec<Option<VarId>>> {
        self.levels.push(Level {
            at,
            batches: parallel.then(|| batches(parts)),
            saved: Vec::new(),
            sessions: Vec::new(),
            target,
        });
        self.declare_parts(parts)
    }

    /// Closes the innermost sequence. Its names are not visible any more.
    /// Returns its sessions.
    fn close(&mut self) -> Vec<rcl_plan::Session> {
        let level = self.levels.pop().expect("a nested sequence is open");
        for (name, previous) in level.saved.into_iter().rev() {
            match previous {
                Some(decl) => self.names.insert(name, decl),
                None => self.names.remove(&name),
            };
        }
        self.hide_sessions();
        level.sessions
    }

    /// Checks a sequence nested in the item `at` of the innermost one, and
    /// then `after`. A sequence with a target holds the sessions that its
    /// steps use without a declaration.
    fn nested<T>(
        &mut self,
        header: Span,
        parts: &[Part<'_>],
        at: usize,
        target: Option<Machine<'a>>,
        defaults: &Defaults,
        after: impl FnOnce(&mut Self) -> T,
    ) -> (Sequence, T) {
        let vars = self.open(parts, at, false, target);
        let steps = self.steps(parts, &vars, 0..parts.len(), defaults);
        let out = after(self);
        let sequence = Sequence {
            at: self.pos(header),
            sessions: self.close(),
            steps,
            handlers: Vec::new(),
            output: None,
        };
        (sequence, out)
    }

    /// A result that can be missing after its step: the step has a guard,
    /// may allow failure, or has `creates` or `removes`.
    pub(crate) fn guard_result(&mut self, var: VarId) {
        let name = &self.vars[var as usize].name;
        if let Some(decl) = self.names.get_mut(name)
            && decl.var == var
        {
            decl.guarded = true;
        }
    }

    /// Checks `check` with `result` bound to the result of a try, whose
    /// optional fields are present.
    pub(crate) fn with_try<T>(
        &mut self,
        tried: &mut TryBinding,
        check: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Option<T> {
        let ty = tried.ty.clone()?;
        self.bindings.push(Binding {
            ty,
            at: tried.at.clone(),
            var: tried.var,
            shape: tried.shape.clone(),
            present: true,
        });
        let out = check(self);
        tried.var = self.bindings.pop().and_then(|b| b.var);
        out
    }

    /// `concurrency`, `maxFailures` and `sharedLimit`: an `int` of at least 1
    /// (execution.md, section 5.1).
    pub(crate) fn step_limits(&mut self, props: &[Property], place: Place) -> Option<Limits> {
        let mut limits = Limits::default();
        let mut failed = false;
        for prop in props {
            let Property::Limit { name, value } = prop else {
                continue;
            };
            let Some(mut checked) = self.value(value, place, Some(&Type::Int)) else {
                failed = true;
                continue;
            };
            if !self.sink(Sink::Reject, Written::Expr(value), &mut checked) {
                failed = true;
                continue;
            }
            let constant = self.constant(&mut checked).and_then(|v| v.as_int());
            if constant.is_some_and(|n| n < 1) {
                self.error(
                    Code::InvalidArgument,
                    value.span(),
                    format!("{} must be at least 1", name.name),
                );
                failed = true;
                continue;
            }
            let limit = Limit {
                at: self.pos(value.span()),
                value: checked,
            };
            match name.name.as_str() {
                "concurrency" => {
                    limits.parallel = constant != Some(1);
                    limits.concurrency = Some(limit);
                }
                "sharedLimit" => limits.shared = Some(limit),
                _ => limits.max_failures = Some(limit),
            }
        }
        (!failed).then_some(limits)
    }

    /// The policies of a block `policy` (execution.md, section 3.1). A group
    /// and a module invocation have neither `changedWhen` nor `failedWhen`.
    pub(crate) fn policies(
        &mut self,
        fields: &ast::Fields,
        group: bool,
        place: Place,
        alias: Option<VarId>,
        tried: &mut TryBinding,
    ) -> Option<Vec<Policy>> {
        let mut policies = Vec::new();
        let mut failed = false;
        let mut seen = HashSet::new();
        for field in &fields.fields {
            let Some(name) = self.name_key(&field.key) else {
                failed = true;
                continue;
            };
            if !seen.insert(name.clone()) {
                self.error(
                    Code::DuplicateBinding,
                    field.key.span(),
                    format!("the policy {name} is given twice"),
                );
                failed = true;
                continue;
            }
            match self.policy(field, group, place, Some(tried)) {
                Some(checked) => policies.push(self.apply(checked, alias)),
                None => failed = true,
            }
        }
        (!failed).then_some(policies)
    }

    /// One policy. `tried` gives `changedWhen` and `failedWhen` the name
    /// `result`; a default has none.
    pub(crate) fn policy(
        &mut self,
        field: &ast::Field,
        group: bool,
        place: Place,
        tried: Option<&mut TryBinding>,
    ) -> Option<CheckedPolicy> {
        let name = self.name_key(&field.key)?;
        let ty = match name.as_str() {
            "timeout" | "delay" => Type::Duration,
            "attempts" => Type::Int,
            "allowFail" | "changedWhen" | "failedWhen" => Type::Bool,
            _ => {
                self.error(
                    Code::UnknownArgument,
                    field.key.span(),
                    format!("{name} is no policy"),
                );
                return None;
            }
        };
        let condition = matches!(name.as_str(), "changedWhen" | "failedWhen");
        if group && condition {
            self.error(
                Code::CapabilityNotSupported,
                field.key.span(),
                format!("a group or a module invocation cannot have the policy {name}"),
            );
            return None;
        }
        let mut value = match tried.filter(|_| condition) {
            Some(tried) => self.with_try(tried, |checker| {
                checker.value(&field.value, place, Some(&ty))
            }),
            None => self.value(&field.value, place, Some(&ty)),
        }?;
        // A policy is a public sink. A condition is no sink: it decides
        // what runs (secrets.md, section 4).
        if !condition && !self.sink(Sink::Reject, Written::Expr(&field.value), &mut value) {
            return None;
        }
        let constant = self.constant(&mut value);
        let outside = match (name.as_str(), &constant) {
            ("timeout", Some(v)) => v.as_duration().is_some_and(|n| n <= 0),
            ("delay", Some(v)) => v.as_duration().is_some_and(|n| n < 0),
            ("attempts", Some(v)) => v.as_int().is_some_and(|n| n < 1),
            _ => false,
        };
        if outside {
            self.error(
                Code::InvalidArgument,
                field.value.span(),
                format!("the value is outside the limits of the policy {name}"),
            );
            return None;
        }
        Some(CheckedPolicy {
            tolerates: name == "allowFail"
                && constant.as_ref().and_then(Value::as_bool) != Some(false),
            policy: Policy {
                name,
                at: self.pos(field.value.span()),
                value,
            },
        })
    }

    /// The policy of a step with the name `alias`. After a step that may fail
    /// without ending the run, the fields of the result can be missing.
    pub(crate) fn apply(&mut self, checked: CheckedPolicy, alias: Option<VarId>) -> Policy {
        if checked.tolerates
            && let Some(alias) = alias
        {
            self.guard_result(alias);
        }
        checked.policy
    }

    /// The handlers after `notify` (language.md, section 27.1).
    pub(crate) fn notify(&mut self, names: &[ast::Ident]) -> Option<Vec<Notify>> {
        let mut notify = Vec::new();
        let mut failed = false;
        for name in names {
            let mut scopes = self.handler_scopes.iter().rev();
            let found = scopes.find_map(|scope| Some((scope, *scope.get(&name.name)?)));
            let Some((scope, id)) = found else {
                self.error(
                    Code::UnknownName,
                    name.span,
                    format!("no handler has the name {}", name.name),
                );
                failed = true;
                continue;
            };
            // The handlers of a scope run in the order of their declarations,
            // which their numbers have. One of the handlers around the step
            // that stands behind the named one runs too late for it.
            let late = self.current_handler.iter().copied();
            let late = late.filter(|other| *other >= id && scope.values().any(|h| h == other));
            if let Some(around) = late.max() {
                let around = &self.handlers[around as usize].name;
                let message = match *around == name.name {
                    true => {
                        format!("the handler {around} notifies itself, and a handler runs once")
                    }
                    false => format!(
                        "the handler {around} notifies {}, which has run by then: declare {} after {around}",
                        name.name, name.name
                    ),
                };
                self.error(Code::LateNotification, name.span, message);
                failed = true;
                continue;
            }
            notify.push(Notify {
                handler: id,
                at: self.pos(name.span),
            });
        }
        (!failed).then_some(notify)
    }

    /// Opens the scope of the handlers of a file or a group. A name is
    /// unique among the handlers of its scope (`RCL2006`) and does not hide
    /// a handler of a scope around it (`RCL2007`).
    pub(crate) fn open_handlers(&mut self, decls: &[&ast::Handler]) {
        let mut scope = HashMap::new();
        for handler in decls {
            let name = &handler.name;
            if scope.contains_key(&name.name) {
                self.error(
                    Code::DuplicateDeclaration,
                    name.span,
                    format!("the handler {} is already declared", name.name),
                );
                continue;
            }
            if self
                .handler_scopes
                .iter()
                .any(|outer| outer.contains_key(&name.name))
            {
                self.error(
                    Code::Shadowing,
                    name.span,
                    format!("the handler {} hides a visible handler", name.name),
                );
                continue;
            }
            let id = HandlerId::try_from(self.handlers.len()).expect("fewer than 2^32 handlers");
            self.handlers.push(HandlerInfo {
                name: name.name.clone(),
                span: name.span,
            });
            scope.insert(name.name.clone(), id);
        }
        self.handler_scopes.push(scope);
    }

    /// The handlers of the innermost scope of handlers, after its steps.
    /// Their steps see what the last step of the scope sees (language.md,
    /// section 27.2).
    pub(crate) fn handlers(
        &mut self,
        decls: &[&ast::Handler],
        defaults: &Defaults,
    ) -> Vec<Handler> {
        let scope = self.handler_scopes.last().cloned().unwrap_or_default();
        let mut handlers = Vec::new();
        for handler in decls {
            let Some(&id) = scope.get(&handler.name.name) else {
                continue;
            };
            if self.handlers[id as usize].span != handler.name.span {
                continue;
            }
            let saved = self.bound.clone();
            self.bound.extend(bound_names(&handler.body.items));
            self.current_handler.push(id);
            let parts = parts(&handler.body.items);
            let (steps, ()) = self.nested(
                handler.name.span,
                &parts,
                usize::MAX,
                Some(self.target()),
                defaults,
                |_| (),
            );
            self.current_handler.pop();
            self.bound = saved;
            let header = handler
                .annotations
                .first()
                .map_or(handler.body.header, |a| a.span);
            if let Some(doc) = self.parsed.documentation(header) {
                self.handler_docs.insert(steps.at.clone(), doc);
            }
            handlers.push(Handler {
                id,
                name: handler.name.name.clone(),
                at: steps.at.clone(),
                steps,
            });
        }
        handlers
    }

    /// The hooks of a step, with `result` bound to the result of the
    /// execution as it will be published (execution.md, section 4). Its
    /// optional fields can be missing. The steps work on `target`.
    #[allow(clippy::too_many_arguments)] // The parts of one step, as invoke has them.
    pub(crate) fn hooks(
        &mut self,
        hooks: &[(Hook, &ast::Suite)],
        item: usize,
        target: Machine<'a>,
        result: &Type,
        shape: &crate::secret::Shape,
        head: Span,
        defaults: &Defaults,
    ) -> Option<Option<Hooks>> {
        if hooks.is_empty() {
            return Some(None);
        }
        self.bindings.push(Binding {
            ty: result.clone(),
            at: self.pos(head),
            var: None,
            shape: shape.clone(),
            present: false,
        });
        let mut checked = Hooks {
            result: None,
            on_failure: None,
            always: None,
        };
        for (kind, body) in hooks {
            let parts = parts(&body.items);
            let (seq, ()) = self.nested(body.header, &parts, item, Some(target), defaults, |_| ());
            match kind {
                Hook::OnFailure => checked.on_failure = Some(seq),
                Hook::Always => checked.always = Some(seq),
            }
        }
        checked.result = self.bindings.pop().and_then(|b| b.var);
        Some(Some(checked))
    }

    /// The output of a scenario, a group or a case, after its steps. Its value
    /// must be present (language.md, section 16.5).
    pub(crate) fn sequence_output(&mut self, out: &ast::Output) -> Option<Expr> {
        let mut value = match &out.ty {
            Some(name) => {
                let ty = self.type_name(name)?;
                self.value(&out.value, Place::End, Some(&ty))?
            }
            None => self.inferred_output(&out.value, Place::End)?,
        };
        if out.fields {
            judge_apart(&mut value);
        }
        self.constant(&mut value);
        Some(value)
    }

    /// A group (execution.md, section 6).
    fn group(
        &mut self,
        group: &ast::Group,
        item: usize,
        alias: Option<VarId>,
        defaults: &Defaults,
    ) -> Option<Group> {
        let props = group.properties();
        let place = Place::Item(item);
        let limits = self.step_limits(&props, place);
        if let Some(Property::Each(each)) = props.iter().find(|p| matches!(p, Property::Each(_))) {
            return self.with_each(each, place, VarKind::Each, |checker, each| {
                checker.check_group(group, &props, item, alias, defaults, Some(each), limits)
            });
        }
        let mark = self.facts.len();
        let checked = self.check_group(group, &props, item, alias, defaults, None, limits);
        self.facts.truncate(mark);
        checked
    }

    #[allow(clippy::too_many_arguments)] // The parts of one step, as invoke has them.
    fn check_group(
        &mut self,
        group: &ast::Group,
        props: &[Property],
        item: usize,
        alias: Option<VarId>,
        defaults: &Defaults,
        mut each: Option<rcl_plan::Each>,
        limits: Option<Limits>,
    ) -> Option<Group> {
        let place = Place::Item(item);
        let mut failed = limits.is_none();
        if let Some(each) = &mut each {
            self.constant(&mut each.source);
        }
        let guard = match props.iter().find_map(|p| match p {
            Property::When { value, .. } => Some(value),
            _ => None,
        }) {
            Some(value) => {
                let mut test = self.value(value, place, Some(&Type::Bool))?;
                self.assume(&test, true);
                self.constant(&mut test);
                Some(test)
            }
            None => None,
        };
        // The title is evaluated after the guard and before the policies
        // (language.md, section 15.1).
        let title_source = group.title.as_ref().or_else(|| {
            props.iter().find_map(|p| match p {
                Property::Title { value, .. } => Some(value),
                _ => None,
            })
        });
        let mut title =
            title_source.and_then(|value| self.value(value, place, Some(&Type::String)));
        failed |= title.is_none();
        if let (Some(text), Some(value)) = (&mut title, title_source) {
            failed |= !self.sink(Sink::Reject, Written::Expr(value), text);
            self.constant(text);
        }
        let mut policies = Vec::new();
        let mut hooks = Vec::new();
        let mut output_prop = None;
        let mut outputs_prop = None;
        let mut defer_handlers = false;
        let mut unused = TryBinding {
            ty: None,
            at: self.pos(group.header),
            var: None,
            shape: Shape::default(),
        };
        for prop in props {
            match prop {
                Property::When { .. }
                | Property::Title { .. }
                | Property::Each(_)
                | Property::Limit { .. } => {}
                Property::Fields { name, fields, .. } if name.name == "policy" => {
                    match self.policies(fields, true, place, alias, &mut unused) {
                        Some(checked) => policies.extend(checked),
                        None => failed = true,
                    }
                }
                Property::Fields { name, fields, .. } if name.name == "outputs" => {
                    outputs_prop = Some(fields);
                }
                Property::Hook { kind, body } => hooks.push((*kind, body)),
                Property::Output(out) => output_prop = Some(out),
                Property::DeferHandlers { value, .. } => defer_handlers = *value,
                _ => {
                    self.error(
                        Code::NotSupported,
                        prop.span(),
                        "this property of a group is not supported yet",
                    );
                    failed = true;
                }
            }
        }

        // The `values` and `sessions` blocks of the group come before its
        // steps (execution.md, section 6). Its defaults win over those
        // around it, entry by entry (language.md, section 39.5).
        let mut parts = Vec::new();
        let mut handler_decls = Vec::new();
        let mut blocks = Vec::new();
        let mut on = None;
        let mut steps_at = group.header;
        for part in &group.parts {
            match part {
                GroupPart::Values(values) => parts.push(Part::Values(values)),
                GroupPart::Sessions(_, sessions) => parts.push(Part::Sessions(sessions)),
                GroupPart::Handler(handler) => handler_decls.push(handler),
                GroupPart::Defaults(block) => blocks.push(block),
                GroupPart::On(value) => on = Some(value),
                GroupPart::Steps(_) | GroupPart::Property(_) => {}
            }
        }
        let head = parts.len();
        for part in &group.parts {
            if let GroupPart::Steps(suite) = part {
                steps_at = suite.header;
                parts.extend(self::parts(&suite.items));
            }
        }
        let scoped = self
            .scope_defaults(blocks.into_iter(), place)
            .within(defaults);
        let parallel = each.is_none() && limits.as_ref().is_some_and(|l| l.parallel);
        self.open_handlers(&handler_decls);
        let vars = self.open(&parts, item, parallel, None);
        let mut steps = self.steps(&parts, &vars, 0..head, &scoped);
        // `on` can name a session of the group itself, but the target there
        // and in the settings is still that around the group (language.md,
        // section 25.11).
        let mut target = self.target();
        let on = on.and_then(|on| {
            let Some(session) = self.on(on) else {
                target = Machine::Unknown;
                failed = true;
                return None;
            };
            let at = self.pos(on.value.span());
            // `on: target` changes nothing.
            session.id.map(|id| {
                target = session.machine;
                On { session: id, at }
            })
        });
        if let Some(level) = self.levels.last_mut() {
            level.target = Some(target);
        }
        steps.extend(self.steps(&parts, &vars, head..parts.len(), &scoped));
        let handlers = self.handlers(&handler_decls, &scoped);
        let output = match (output_prop, outputs_prop) {
            (Some(out), _) => Some(self.sequence_output(out)),
            (None, Some(fields)) => {
                Some(self.output_fields(fields, Place::End).map(|mut value| {
                    self.constant(&mut value);
                    value
                }))
            }
            (None, None) => None,
        };
        let sessions = self.close();
        self.handler_scopes.pop();
        let mut output = match output {
            Some(None) => {
                failed = true;
                None
            }
            Some(value) => value,
            None => None,
        };
        let result_type = self.sequence_type(output.as_ref().map(|o| &o.ty))?;
        // The output passes its level on (secrets.md, section 4).
        let mut shape = Shape::default();
        if let Some(value) = &mut output
            && self.mark(value) != rcl_plan::Level::Public
        {
            shape.sensitive.insert("output".to_owned());
        }
        if let Some(alias) = alias {
            let published = if each.is_some() {
                self.aggregate_type(&result_type, output.as_ref().map(|o| &o.ty))?
            } else {
                result_type.clone()
            };
            self.set_type(alias, published);
            self.set_shape(
                alias,
                Shape {
                    sensitive: shape.sensitive.clone(),
                    repeated: each.is_some(),
                },
            );
        }
        let hooks = self.hooks(
            &hooks,
            item,
            target,
            &result_type,
            &shape,
            group.header,
            defaults,
        )?;
        if failed {
            return None;
        }
        let limits = limits?;
        Some(Group {
            at: self.pos(group.header),
            tags: self.plan_tags(&group.annotations),
            result_type,
            name: alias,
            each,
            concurrency: limits.concurrency,
            max_failures: limits.max_failures,
            shared_limit: limits.shared,
            guard,
            title: title?,
            policies,
            on,
            steps: Sequence {
                at: self.pos(steps_at),
                sessions,
                steps,
                handlers,
                output,
            },
            defer_handlers,
            hooks,
        })
    }

    /// A `match` step (execution.md, section 7).
    fn match_step(
        &mut self,
        step: &ast::MatchStep,
        item: usize,
        alias: Option<VarId>,
        defaults: &Defaults,
    ) -> Option<MatchStep> {
        let place = Place::Item(item);
        let span = step.subject.span();
        let subject = if matches!(step.subject, ast::Expr::Float(_) | ast::Expr::Duration(_)) {
            self.error(
                Code::TypeMismatch,
                span,
                "match expects a string, int or bool",
            );
            None
        } else {
            self.value(&step.subject, place, None)
                .filter(|subject| {
                    let fits = matches!(subject.ty, Type::String | Type::Int | Type::Bool);
                    if !fits {
                        self.error(
                            Code::TypeMismatch,
                            span,
                            "match expects a string, int or bool",
                        );
                    }
                    fits
                })
                .map(|mut subject| {
                    self.constant(&mut subject);
                    subject
                })
        };
        let mut failed = subject.is_none();
        let mut seen = std::collections::BTreeSet::new();
        // Each case with its patterns, its steps, and its output with the
        // position of the value.
        let mut entries = Vec::new();
        for case in &step.cases {
            let mut patterns = Vec::new();
            if let Some(subject) = &subject {
                for pattern in &case.head.patterns {
                    let at = pattern.minus.unwrap_or_else(|| pattern.literal.span());
                    let Some(value) = self.pattern(pattern, &subject.ty) else {
                        failed = true;
                        continue;
                    };
                    if !seen.insert(value.clone()) {
                        self.error(
                            Code::DuplicateCase,
                            at,
                            "the pattern occurs twice in this match",
                        );
                        failed = true;
                        continue;
                    }
                    patterns.push(value);
                }
            }
            let parts = parts(&case.items);
            let (seq, output) =
                self.nested(case.head.span, &parts, item, None, defaults, |checker| {
                    case.output
                        .as_ref()
                        .map(|out| (out.value.span(), checker.sequence_output(out)))
                });
            let output = match output {
                Some((at, Some(value))) => Some((at, value)),
                Some((_, None)) => {
                    failed = true;
                    None
                }
                None => None,
            };
            entries.push((case.head.patterns.is_empty(), patterns, seq, output));
        }
        // The outputs of the cases have a common type (language.md,
        // section 14.9). The first output that does not fit is the error.
        let mut common: Option<Type> = None;
        for (_, _, _, output) in &entries {
            let Some((at, value)) = output else {
                continue;
            };
            common = match &common {
                None => Some(value.ty.clone()),
                Some(ty) => match self.common_type(ty, &value.ty, *at) {
                    Some(ty) => Some(ty),
                    None => {
                        self.error(
                            Code::TypeMismatch,
                            *at,
                            "the outputs of the cases have no common type",
                        );
                        failed = true;
                        break;
                    }
                },
            };
        }
        let mut cases = Vec::new();
        let mut fallback = None;
        // The output of the step is sensitive if the output of a case is.
        let mut shape = Shape::default();
        for (other, patterns, mut seq, output) in entries {
            if let (Some(ty), Some((at, mut value))) = (&common, output) {
                if self.align_element(&mut value, ty) {
                    if self.mark(&mut value) != rcl_plan::Level::Public {
                        shape.sensitive.insert("output".to_owned());
                    }
                    seq.output = Some(value);
                } else {
                    self.error(
                        Code::TypeMismatch,
                        at,
                        "the outputs of the cases have no common type",
                    );
                    failed = true;
                }
            }
            if other {
                fallback = Some(seq);
            } else {
                cases.push(MatchCase {
                    patterns,
                    steps: seq,
                });
            }
        }
        let result_type = self.sequence_type(common.as_ref())?;
        if let Some(alias) = alias {
            self.set_type(alias, result_type.clone());
            self.set_shape(alias, shape);
        }
        if failed {
            return None;
        }
        Some(MatchStep {
            at: self.pos(step.header),
            tags: self.plan_tags(&step.annotations),
            result_type,
            name: alias,
            subject: subject?,
            cases,
            fallback,
        })
    }
}
