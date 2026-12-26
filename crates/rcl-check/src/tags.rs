//! Tags (language.md, section 40.8): the reserved names, the places that a
//! selection does not reach, and the reads of the selection that the check
//! knows, that of a run without options (execution.md, chapter 11).

use std::collections::{BTreeSet, HashMap, HashSet};

use rcl_diag::{Code, Diagnostic, Position};
use rcl_plan::{
    Expr, Handler, HandlerId, Hooks, ModuleId, Plan, Pos, Read, Scenario, Sequence, Session,
    SessionId, Settings, Step, Tag, VarId, Variable, reads,
};
use rcl_syntax::ast::{self, Annotation, AnnotationKind, GroupPart, Item, Property, Symbol};

use crate::Checker;

/// The names that no list of tags holds.
const RESERVED: [&str; 3] = ["all", "tagged", "untagged"];

/// The tag that makes a list a gate (execution.md, section 11.3).
const NEVER: &str = "never";

// ---- The annotations --------------------------------------------------------

/// The symbols of the lists of tags among `annotations`.
pub(crate) fn symbols(annotations: &[Annotation]) -> impl Iterator<Item = &Symbol> {
    annotations
        .iter()
        .filter(|d| matches!(d.kind, AnnotationKind::Tags | AnnotationKind::UnitTags))
        .filter_map(|d| d.args.as_ref())
        .flat_map(|args| &args.symbols)
}

/// Every list of tags of a file, with whether it stands in a hook or in a
/// handler.
fn lists(file: &ast::File) -> Vec<(&Annotation, bool)> {
    let mut out: Vec<(&Annotation, bool)> = file.annotations.iter().map(|d| (d, false)).collect();
    for decl in &file.declarations {
        match decl {
            ast::Decl::Handler(handler) => items(&handler.body.items, true, &mut out),
            ast::Decl::Operation(operation) => out.extend(lists(&operation.body)),
            _ => {}
        }
    }
    items(&file.items, false, &mut out);
    out.retain(|(d, _)| matches!(d.kind, AnnotationKind::Tags | AnnotationKind::UnitTags));
    out
}

fn items<'f>(list: &'f [Item], inside: bool, out: &mut Vec<(&'f Annotation, bool)>) {
    fn hook<'f>(property: &'f Property, out: &mut Vec<(&'f Annotation, bool)>) {
        if let Property::Hook { body, .. } = property {
            items(&body.items, true, out);
        }
    }
    for item in list {
        match item {
            Item::Values(_) => {}
            Item::Invoke(invoke) => {
                out.extend(invoke.annotations.iter().map(|d| (d, inside)));
                for prefix in &invoke.prefixes {
                    hook(&prefix.property, out);
                }
                for property in &invoke.props {
                    hook(property, out);
                }
            }
            Item::Group(group) => {
                out.extend(group.annotations.iter().map(|d| (d, inside)));
                for prefix in &group.prefixes {
                    hook(&prefix.property, out);
                }
                for part in &group.parts {
                    match part {
                        GroupPart::Property(property) => hook(property, out),
                        GroupPart::Handler(handler) => items(&handler.body.items, true, out),
                        GroupPart::Steps(steps) => items(&steps.items, inside, out),
                        GroupPart::Defaults(_)
                        | GroupPart::Values(_)
                        | GroupPart::Sessions(..)
                        | GroupPart::On(_) => {}
                    }
                }
            }
            Item::Match(step) => {
                out.extend(step.annotations.iter().map(|d| (d, inside)));
                for case in &step.cases {
                    items(&case.items, inside, out);
                }
            }
        }
    }
}

/// The tags that the annotations of a file write, each once, in ascending
/// order of the bytes.
pub fn tags_of(file: &ast::File) -> BTreeSet<String> {
    lists(file)
        .into_iter()
        .filter_map(|(annotation, _)| annotation.args.as_ref())
        .flat_map(|args| &args.symbols)
        .map(|symbol| symbol.name.clone())
        .collect()
}

impl Checker<'_> {
    /// Reports `RCL2011` for a reserved name in a list of tags, and for a
    /// list before a step of a hook or of a handler.
    pub(crate) fn tag_lists(&mut self, file: &ast::File) {
        for (annotation, inside) in lists(file) {
            if inside {
                let word = annotation.name.last().map_or(annotation.at, |id| id.span);
                self.error(
                    Code::InvalidTag,
                    word,
                    "a hook and a handler follow the step that owns or notifies them: \
                     no selection reaches their steps",
                );
                continue;
            }
            let symbols = annotation.args.iter().flat_map(|args| &args.symbols);
            for symbol in symbols.filter(|s| RESERVED.contains(&s.name.as_str())) {
                self.error(
                    Code::InvalidTag,
                    symbol.span,
                    format!("{} is a reserved name and no tag", symbol.name),
                );
            }
        }
    }

    /// The tags of a list for the plan.
    pub(crate) fn plan_tags(&self, annotations: &[Annotation]) -> Vec<Tag> {
        symbols(annotations)
            .map(|symbol| Tag {
                name: symbol.name.clone(),
                at: self.pos(symbol.span),
            })
            .collect()
    }
}

// ---- The reads of a run without options ------------------------------------

/// A read that ends at a step that the run leaves out.
struct Refusal<'p> {
    /// Where the chain of reads starts.
    at: &'p Pos,
    /// The step that is left out.
    step: &'p Pos,
    why: Why,
}

/// Why a run without options leaves a step out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Why {
    /// A list with `never` stands before it or around it.
    OnRequest,
    /// Everything that it holds is on request.
    Empty,
}

/// What the steps of a sequence hold, at any depth, outside of hooks and
/// handlers.
#[derive(Clone, Copy, Default)]
struct Held {
    /// Whether they hold an operation.
    operation: bool,
    /// Whether the run performs or enters one of them.
    selected: bool,
}

impl Held {
    fn add(&mut self, other: Held) {
        self.operation |= other.operation;
        self.selected |= other.selected;
    }

    /// Whether the run enters what holds the steps. `closed` says whether a
    /// gate around them is closed. Without an operation, the tags of the
    /// step itself decide (execution.md, section 11.2).
    fn entered(self, closed: bool) -> bool {
        self.selected || !self.operation && !closed
    }
}

/// What binds a name.
#[derive(Clone, Copy)]
enum Binder<'p> {
    Value(&'p Expr),
    Step(&'p Step),
}

/// The names of one scenario, and the steps of it that a run leaves out.
struct Names<'p> {
    scenario: &'p Scenario,
    variables: &'p [Variable],
    binders: HashMap<VarId, Binder<'p>>,
    handlers: HashMap<HandlerId, &'p Handler>,
    sessions: HashMap<SessionId, &'p Session>,
    settings: HashMap<SessionId, &'p Settings>,
    /// The steps that are left out, by their addresses in the plan.
    left: Left,
}

type Left = HashMap<*const Step, Why>;

impl<'p> Names<'p> {
    fn new(scenario: &'p Scenario, variables: &'p [Variable]) -> Self {
        let mut names = Names {
            scenario,
            variables,
            binders: HashMap::new(),
            handlers: HashMap::new(),
            sessions: scenario.sessions.iter().map(|s| (s.id, s)).collect(),
            settings: HashMap::new(),
            left: HashMap::new(),
        };
        names.steps(&scenario.steps);
        names.scope(&scenario.handlers);
        names
    }

    fn steps(&mut self, steps: &'p [Step]) {
        for step in steps {
            match step {
                Step::Values(values) => {
                    let entries = values.entries.iter();
                    self.binders
                        .extend(entries.map(|e| (e.var, Binder::Value(&e.value))));
                }
                Step::Session(settings) => {
                    self.settings.insert(settings.session, settings);
                }
                _ => {}
            }
            if let Some(var) = step.name() {
                self.binders.insert(var, Binder::Step(step));
            }
            for sequence in step.sequences() {
                self.sequence(sequence);
            }
        }
    }

    fn sequence(&mut self, sequence: &'p Sequence) {
        self.sessions
            .extend(sequence.sessions.iter().map(|s| (s.id, s)));
        self.steps(&sequence.steps);
        self.scope(&sequence.handlers);
    }

    fn scope(&mut self, handlers: &'p [Handler]) {
        for handler in handlers {
            self.handlers.insert(handler.id, handler);
            self.sequence(&handler.steps);
        }
    }
}

/// The selection of a run without options, where only a list with `never`
/// leaves a step out, and the reads of the steps that such a run performs.
struct Selection<'p> {
    plan: &'p Plan,
    /// The scenario of each invoked module, and what it holds. `selected`
    /// says whether a run enters it below no closed gate.
    modules: HashMap<ModuleId, (Names<'p>, Held)>,
    /// The modules that the run enters, and those of them whose reads were
    /// not followed yet.
    entered: HashSet<ModuleId>,
    open: Vec<ModuleId>,
    refusals: Vec<Refusal<'p>>,
    /// The names of a scenario that were followed from a position, so that a
    /// shared chain is followed once.
    seen: HashSet<(*const Scenario, *const Pos, VarId, bool)>,
    /// The sequences of handlers and hooks that were followed.
    followed: HashSet<*const Sequence>,
}

impl<'p> Selection<'p> {
    /// Marks the steps of a sequence that the run leaves out. `closed` says
    /// whether a gate around it is closed.
    fn mark(&mut self, steps: &'p [Step], closed: bool, left: &mut Left) -> Held {
        let mut all = Held::default();
        for step in steps {
            let closed = closed || gate(step.tags());
            let held = match step {
                Step::Values(_) | Step::Session(_) => continue,
                Step::Operation(op) => match &op.module {
                    Some(invoked) if !invoked.operation => {
                        let held = self.module(invoked.module);
                        Held {
                            selected: held.selected && !closed,
                            ..held
                        }
                    }
                    _ => Held {
                        operation: true,
                        selected: !closed,
                    },
                },
                Step::Group(group) => {
                    let held = self.mark(&group.steps.steps, closed, left);
                    Held {
                        selected: held.entered(closed),
                        ..held
                    }
                }
                Step::Match(step) => {
                    let cases = step.cases.iter().map(|case| &case.steps);
                    let mut held = Held::default();
                    for sequence in cases.chain(&step.fallback) {
                        held.add(self.mark(&sequence.steps, closed, left));
                    }
                    Held {
                        selected: held.entered(closed),
                        ..held
                    }
                }
            };
            if !held.selected {
                let why = if closed { Why::OnRequest } else { Why::Empty };
                left.insert(std::ptr::from_ref(step), why);
            }
            all.add(held);
        }
        all
    }

    /// What a module holds below no closed gate, and whether the run enters
    /// it there.
    fn module(&mut self, id: ModuleId) -> Held {
        if let Some((_, held)) = self.modules.get(&id) {
            return *held;
        }
        let module = &self.plan.modules[id as usize];
        let mut names = Names::new(&module.scenario, &module.variables);
        let closed = gate(&module.scenario.tags);
        let held = self.mark(&module.scenario.steps, closed, &mut names.left);
        let held = Held {
            selected: held.entered(closed),
            ..held
        };
        self.modules.insert(id, (names, held));
        held
    }

    /// Follows the reads of the performed steps of a sequence, and of the
    /// steps in them. In a `whole` sequence, that of a hook or of a handler,
    /// a module is performed as a whole, so nothing in it is left out.
    fn roots(&mut self, names: &Names<'p>, steps: &'p [Step], whole: bool) {
        for step in steps {
            if names.left.contains_key(&std::ptr::from_ref(step))
                || matches!(step, Step::Values(_) | Step::Session(_))
            {
                continue;
            }
            for read in reads(names.variables, step.exprs()) {
                self.follow(names, read.at, read);
            }
            let hooks = match step {
                Step::Operation(op) => {
                    if let Some(invoked) = op.module.as_ref().filter(|m| !m.operation && !whole)
                        && self.entered.insert(invoked.module)
                    {
                        self.open.push(invoked.module);
                    }
                    let using = op.sessions.iter().filter_map(|bound| bound.session);
                    for id in op.target.into_iter().chain(using) {
                        self.session(names, id);
                    }
                    for notify in &op.notify {
                        if let Some(handler) = names.handlers.get(&notify.handler) {
                            self.whole(names, &handler.steps);
                        }
                    }
                    &op.hooks
                }
                Step::Group(group) => {
                    if let Some(on) = &group.on {
                        self.session(names, on.session);
                    }
                    self.roots(names, &group.steps.steps, whole);
                    &group.hooks
                }
                Step::Match(step) => {
                    for sequence in step.cases.iter().map(|c| &c.steps).chain(&step.fallback) {
                        self.roots(names, &sequence.steps, whole);
                    }
                    &None
                }
                Step::Values(_) | Step::Session(_) => &None,
            };
            let hooks: &'p Option<Hooks> = hooks;
            for sequence in hooks
                .iter()
                .flat_map(|h| h.on_failure.iter().chain(&h.always))
            {
                self.whole(names, sequence);
            }
        }
    }

    /// The steps of a hook or of a handler, which are all performed.
    fn whole(&mut self, names: &Names<'p>, sequence: &'p Sequence) {
        // A handler that several steps notify is followed once.
        if self.followed.insert(std::ptr::from_ref(sequence)) {
            self.roots(names, &sequence.steps, true);
        }
    }

    /// The settings of a session that a step uses, and of those that it
    /// works through.
    fn session(&mut self, names: &Names<'p>, id: SessionId) {
        let mut next = Some(id);
        while let Some(id) = next {
            if let Some(settings) = names.settings.get(&id) {
                let settings = settings.args.iter().map(|a| &a.value);
                for read in reads(names.variables, settings) {
                    self.follow(names, read.at, read);
                }
            }
            next = names.sessions.get(&id).and_then(|session| session.via);
        }
    }

    /// Follows a read of the chain that starts at `at` to what binds the
    /// name.
    fn follow(&mut self, names: &Names<'p>, at: &'p Pos, read: Read<'p>) {
        let key = (
            std::ptr::from_ref(names.scenario),
            std::ptr::from_ref(at),
            read.var,
            read.output,
        );
        if !self.seen.insert(key) {
            return;
        }
        let step = match names.binders.get(&read.var) {
            None => return,
            Some(Binder::Value(value)) => {
                for read in reads(names.variables, [*value]) {
                    self.follow(names, at, read);
                }
                return;
            }
            Some(Binder::Step(step)) => *step,
        };
        if let Some(why) = names.left.get(&std::ptr::from_ref(step)) {
            self.refusals.extend(step.at().map(|step| Refusal {
                at,
                step,
                why: *why,
            }));
            return;
        }
        if !read.output {
            return;
        }
        match step {
            Step::Group(group) => self.output(names, at, group.steps.output.as_ref()),
            Step::Match(step) => {
                for sequence in step.cases.iter().map(|c| &c.steps).chain(&step.fallback) {
                    self.output(names, at, sequence.output.as_ref());
                }
            }
            Step::Operation(op) => {
                if let Some(invoked) = op.module.as_ref().filter(|m| !m.operation)
                    && let Some((names, held)) = self.modules.remove(&invoked.module)
                {
                    self.output(&names, at, names.scenario.output.as_ref());
                    self.modules.insert(invoked.module, (names, held));
                }
            }
            Step::Values(_) | Step::Session(_) => {}
        }
    }

    fn output(&mut self, names: &Names<'p>, at: &'p Pos, output: Option<&'p Expr>) {
        for read in reads(names.variables, output) {
            self.follow(names, at, read);
        }
    }
}

/// Whether a list of tags is a gate, which a run without options leaves
/// closed.
fn gate(tags: &[Tag]) -> bool {
    tags.iter().any(|tag| tag.name == NEVER)
}

/// `RCL2012` for the selection of a run without options: a step that such a
/// run performs reads a step that it leaves out. Of several, the one with
/// the first position. `position` finds a position of the plan in the
/// source.
pub(crate) fn unselected_read(
    plan: &Plan,
    position: impl Fn(&Pos) -> Position,
) -> Option<Diagnostic> {
    if plan
        .tags
        .binary_search_by(|tag| tag.as_str().cmp(NEVER))
        .is_err()
    {
        return None;
    }
    let mut selection = Selection {
        plan,
        modules: HashMap::new(),
        entered: HashSet::new(),
        open: Vec::new(),
        refusals: Vec::new(),
        seen: HashSet::new(),
        followed: HashSet::new(),
    };
    let mut names = Names::new(&plan.scenario, &plan.variables);
    let closed = gate(&plan.scenario.tags);
    selection.mark(&plan.scenario.steps, closed, &mut names.left);
    selection.roots(&names, &plan.scenario.steps, false);
    while let Some(id) = selection.open.pop() {
        let Some((names, held)) = selection.modules.remove(&id) else {
            continue;
        };
        selection.roots(&names, &names.scenario.steps, false);
        selection.modules.insert(id, (names, held));
    }
    let first = selection.refusals.into_iter().min_by(|a, b| {
        let key = |r: &Refusal<'_>| (r.at.file.clone(), r.at.line, r.at.column);
        key(a).cmp(&key(b))
    })?;
    let step = first.step;
    let why = match first.why {
        Why::OnRequest => "a list of tags before it or around it holds never",
        Why::Empty => "everything that it holds is on request",
    };
    Some(
        Diagnostic::new(
            Code::UnselectedRead,
            position(first.at),
            format!(
                "a run without --tags leaves out the step at {step}, whose result is read here: \
                 {why}"
            ),
        )
        .with_second(position(step), "the step that is left out"),
    )
}
