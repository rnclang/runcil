//! The parameters of a template that reach a key of a map (secrets.md,
//! section 5). A template is checked without its callers, so `render` judges
//! the values that it binds to these parameters.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use rcl_plan::{Expr, ExprKind, Pos, Template, TemplateId, VarId};

/// The keys of maps that a template builds from its parameters.
#[derive(Debug, Default)]
pub(super) struct Keys {
    /// What the values, the sections and the body give.
    body: Reached,
    /// What the default of each parameter gives a call that does not bind
    /// the parameter: the parameters that it reads, and its keys.
    defaults: BTreeMap<VarId, (BTreeSet<VarId>, Reached)>,
}

/// Parameters, each with the position of the first key that reads it.
type Reached = BTreeMap<VarId, Pos>;

impl Keys {
    /// The keys of `template`. `callee` gives those of the templates that it
    /// renders.
    pub(super) fn new<'k>(
        template: &Template,
        callee: &dyn Fn(&TemplateId) -> Option<&'k Keys>,
    ) -> Self {
        let mut flow = Flow {
            callee,
            reads: HashMap::new(),
            keys: Reached::new(),
        };
        for param in &template.params {
            flow.reads.insert(param.var, BTreeSet::from([param.var]));
        }
        let mut defaults = BTreeMap::new();
        for param in &template.params {
            if let Some(default) = &param.default {
                let reads = flow.expr(default);
                defaults.insert(param.var, (reads, std::mem::take(&mut flow.keys)));
            }
        }
        for entry in &template.bindings {
            let reads = flow.expr(&entry.value);
            flow.reads.insert(entry.var, reads);
        }
        flow.expr(&template.body);
        Keys {
            body: flow.keys,
            defaults,
        }
    }

    /// The parameters among `bound`, those that a call binds, whose values
    /// reach a key, each with such a key.
    pub(super) fn reached(&self, bound: &BTreeSet<VarId>) -> BTreeMap<VarId, &Pos> {
        let used = self.defaults.iter().filter(|(var, _)| !bound.contains(var));
        let mut todo: VecDeque<(VarId, &Pos)> = used
            .flat_map(|(_, (_, keys))| keys)
            .chain(&self.body)
            .map(|(var, at)| (*var, at))
            .collect();
        let mut seen = BTreeMap::new();
        while let Some((var, at)) = todo.pop_front() {
            if seen.contains_key(&var) {
                continue;
            }
            seen.insert(var, at);
            if !bound.contains(&var)
                && let Some((reads, _)) = self.defaults.get(&var)
            {
                todo.extend(reads.iter().map(|&read| (read, at)));
            }
        }
        seen.retain(|var, _| bound.contains(var));
        seen
    }
}

/// A walk over the expressions of a template in the order of evaluation.
struct Flow<'c, 'k> {
    callee: &'c dyn Fn(&TemplateId) -> Option<&'k Keys>,
    /// The parameters that the value of each variable depends on.
    reads: HashMap<VarId, BTreeSet<VarId>>,
    keys: Reached,
}

impl Flow<'_, '_> {
    /// The parameters that the value of `expr` depends on. Records its keys.
    fn expr(&mut self, expr: &Expr) -> BTreeSet<VarId> {
        let mut all = BTreeSet::new();
        match &expr.kind {
            ExprKind::Var { var } => all.extend(self.reads.get(var).into_iter().flatten()),
            ExprKind::Collect {
                source,
                first,
                element,
                when,
                key,
                item,
            } => {
                all = self.expr(source);
                for var in first.iter().chain([element]) {
                    self.reads.insert(*var, all.clone());
                }
                if let Some(when) = when {
                    all.extend(self.expr(when));
                }
                if let Some(key) = key {
                    all.extend(self.key(key));
                }
                all.extend(self.expr(item));
            }
            ExprKind::Map { entries } => {
                for entry in entries {
                    all.extend(self.key(&entry.key));
                    all.extend(self.expr(&entry.value));
                }
            }
            ExprKind::Render { target, args } => {
                let bound = args.iter().map(|arg| arg.slot).collect();
                let reached = (self.callee)(target).map(|keys| keys.reached(&bound));
                for arg in args {
                    let reads = self.expr(&arg.value);
                    if let Some(at) = reached.as_ref().and_then(|r| r.get(&arg.slot)) {
                        self.record(&reads, at);
                    }
                    all.extend(reads);
                }
            }
            _ => {
                for part in expr.children() {
                    all.extend(self.expr(part));
                }
            }
        }
        all
    }

    fn key(&mut self, key: &Expr) -> BTreeSet<VarId> {
        let reads = self.expr(key);
        self.record(&reads, &key.at);
        reads
    }

    fn record(&mut self, reads: &BTreeSet<VarId>, at: &Pos) {
        for &var in reads {
            self.keys.entry(var).or_insert_with(|| at.clone());
        }
    }
}
