//! Checks a scenario against contracts and a profile, and produces the plan.
//!
//! This part checks declared names, scalar and collection parameters,
//! the options of the entry scenario, operators,
//! insertions, the binding of an invocation against the contract of its
//! operation, also through `args`, command lines, results with `as`, the
//! title of an invocation, `output`, and the places of the resource type
//! `stream`.
//!
//! Contracts and the profile of the target are inputs. The checker knows no
//! target names (constraint B8 of `design/backends.md` in rnclang/rnclang).
//! It expands the built-in short forms against the supplied contracts.
//! It knows the common fields of a result (`operations.md`, section 1.1)
//! and the predeclared names `args`, `params`, `result` and `run`.
//!
//! Diagnostics are ordered by position and then by code. An expression with
//! an error has no type and causes no second diagnostic.

mod command;
mod consts;
mod embed;
mod expr;
mod flow;
mod inserted;
mod invoke;
mod line;
mod module;
mod operation;
mod order;
mod parameter;
mod prelude;
mod profile;
mod project;
mod record;
mod script;
mod secret;
mod select;
mod session;
mod step;
mod stream;
mod tags;
mod template;

pub use invoke::complete_operation;
pub use prelude::invocation_heads;
pub use project::{Module, Package, check_project, check_project_with, is_package};
pub use select::{Selection, select};
pub use tags::tags_of;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use rcl_contract::{Contract, Profile, Profiles};
use rcl_diag::{Code, Diagnostic, Source, Span};
use rcl_plan::{
    CliOption, Entry, Level, Plan, Pos, Presence, RecordType, Scenario, Type, Values, VarId,
    VarKind, Variable,
};
use rcl_syntax::Parsed;

pub use embed::Embeds;
use rcl_syntax::ast;

/// Checks a parsed file against `contracts` and `profile`.
///
/// # Errors
///
/// The diagnostics of the parser if it reported any; otherwise every
/// diagnostic of the check, in the order of their positions and codes.
pub fn check(
    parsed: &Parsed,
    contracts: &[Contract],
    profile: &Profile,
) -> Result<Plan, Vec<Diagnostic>> {
    check_with_tests(parsed, contracts, profile).map(|checked| checked.plan)
}

/// The program and the additional information for `test` and `doc`.
/// Only the plan is part of the compiled program.
#[derive(Debug)]
pub struct Checked {
    /// The plan of the ordinary program.
    pub plan: Plan,
    /// The tests declared in this file, in source order.
    pub tests: Vec<rcl_plan::TemplateTest>,
    /// Imported templates used by the entry or its own declarations,
    /// grouped by local alias. References in tests are private.
    pub template_refs: HashMap<String, HashSet<String>>,
    /// Parameters whose source defaults are public single-line literals.
    /// Publishing these still requires the author's opt-in.
    pub literal_defaults: HashSet<VarId>,
    /// The operations that the file declares, in source order.
    pub operations: Vec<DeclaredOperation>,
    /// Handler comments by declaration, including those in imported files.
    /// These stay out of the executable plan.
    pub handler_docs: HashMap<Pos, String>,
    /// What the lint rules cannot read in the tree of this file.
    pub notes: Notes,
}

/// An operation that the file declares (language.md, section 13.17), for
/// `doc`.
#[derive(Debug)]
pub struct DeclaredOperation {
    /// Its module in the plan.
    pub module: rcl_plan::ModuleId,
    /// Its place among the operations of the file, without those that the
    /// build target removes.
    pub index: usize,
    /// Its parameters, in the form of the options of a program, which they
    /// are not.
    pub parameters: Vec<CliOption>,
    /// The parameters whose source defaults are public single-line literals.
    pub literal_defaults: HashSet<VarId>,
}

/// What the check found out about a file for the lint rules. Each place is
/// the offset of its first byte in the file.
#[derive(Debug, Clone, Default)]
pub struct Notes {
    /// The names of the calls of `expose` that got a value that is not
    /// public.
    pub exposed: BTreeSet<u32>,
    /// The lists in brackets whose only element means the same without the
    /// brackets (language.md, section 39.6).
    pub single: BTreeSet<u32>,
    /// The template files that insert strings without a call of `json` or
    /// `yaml`, by the paths after `source`.
    pub plain: BTreeMap<u32, PlainInsertions>,
}

/// The strings that a template inserts as they are.
#[derive(Debug, Clone)]
pub struct PlainInsertions {
    /// The first of them in the file, or in a section if the file has none.
    pub first: rcl_plan::Pos,
    /// Their number.
    pub count: usize,
}

/// Check the scenario and its template tests without evaluating a test.
///
/// # Errors
///
/// Report the same diagnostics as [check].
pub fn check_with_tests(
    parsed: &Parsed,
    contracts: &[Contract],
    profile: &Profile,
) -> Result<Checked, Vec<Diagnostic>> {
    check_with_folding(parsed, contracts, profile, Folding::from_env())
}

/// Which form of a checked constant to hand to the backend.
/// Both forms issue the same compile-time diagnostics.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Folding {
    /// Keep a literal instead of the calculation.
    On,
    /// Retain the checked calculation for differential tests.
    Off,
}

impl Folding {
    fn from_env() -> Self {
        if std::env::var_os("RUNCIL_FOLD").is_some_and(|s| s == "off") {
            Self::Off
        } else {
            Self::On
        }
    }
}

/// Check a single file with an explicit choice of constant folding.
///
/// # Errors
///
/// Report the same diagnostics as [check].
pub fn check_with_folding(
    parsed: &Parsed,
    contracts: &[Contract],
    profile: &Profile,
    folding: Folding,
) -> Result<Checked, Vec<Diagnostic>> {
    if !parsed.diagnostics.is_empty() {
        return Err(parsed.diagnostics.clone());
    }
    let profiles = Profiles::single(profile.clone());
    let mut checker = Checker::new(parsed, contracts, &profiles, folding);
    let external = HashMap::new();
    let (templates, tests, parameters) =
        checker.declarations(parsed, HashMap::new(), 0, &Embeds::new(), &external);
    let scenario = checker.scenario(&parsed.file, &parameters);
    let mut diags = std::mem::take(&mut checker.diags);
    let entry_uses = std::mem::take(&mut checker.uses);
    let operations = operation::split(checker.take_operations());
    diags.extend(profile::check(&entry_uses, &operations.uses));
    if !diags.is_empty() {
        finish_diagnostics(&mut diags);
        return Err(diags);
    }
    let mut checked = checker.finish(scenario, tests, &parameters);
    checked.plan.templates = templates;
    checked.plan.modules = operations.modules;
    checked.operations = operations.declared;
    checked.plan.tags = tags::tags_of(&parsed.file).into_iter().collect();
    let position = |at: &Pos| consts::position(&parsed.source, at);
    match tags::unselected_read(&checked.plan, position) {
        Some(error) => Err(vec![error]),
        None => Ok(checked),
    }
}

/// Several paths to a failed instance can report the same declaration.
fn finish_diagnostics(diags: &mut Vec<Diagnostic>) {
    rcl_diag::sort(diags);
    diags.dedup();
}

/// A name that the scenario declares.
#[derive(Debug, Clone, Copy)]
struct Decl {
    var: VarId,
    kind: VarKind,
    /// The open sequence that declares it, an index of [`Checker::levels`].
    level: usize,
    /// The index of the item that declares it; 0 for a parameter.
    item: usize,
    /// Whether the step that publishes a result can be skipped or can fail
    /// without ending the run: it has a guard, or it may allow failure.
    guarded: bool,
    /// Whether the output of a `match` step can be missing after a
    /// success, because a case has no output.
    partial: bool,
}

/// Where an expression stands. Visibility and presence depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The default of a parameter.
    Default,
    /// A record field default may only read constants.
    FieldDefault,
    /// A shared operation argument, after parameter binding and before steps.
    ArgumentDefault,
    /// An item of the sequence, by its index: a `values` block, or the
    /// guard, the title and the arguments of an invocation.
    Item(usize),
    /// The output of the invocation at an index.
    Output(usize),
    /// A setting of a session, which is evaluated before the item at an
    /// index binds its names.
    Before(usize),
    /// The output of the scenario, after every item.
    End,
}

/// The binding `result` of a step: in its output, `changedWhen` and
/// `failedWhen`, or in its hooks.
#[derive(Debug, Clone)]
struct Binding {
    ty: Type,
    at: Pos,
    var: Option<VarId>,
    /// The levels of the fields of the result.
    shape: secret::Shape,
    /// Whether the optional fields of the result are present: after a try
    /// that did its work, but not in a hook.
    present: bool,
}

/// What the check of an expression gave: its value and the diagnostics.
type Checking = (Option<rcl_plan::Expr>, Vec<Diagnostic>);

/// What an `in` keeps while it checks its operands, which it can do twice.
/// The keys are addresses in the tree of the source, which does not move.
#[derive(Clone, Default)]
struct Memberships {
    /// The checked `in` expressions, by the right operand.
    values: HashMap<usize, Checking>,
    /// The variables of the comprehensions, by the names after `for`. Both
    /// checks give a name the same variable, because a kept value reads it.
    variables: HashMap<usize, VarId>,
}

#[derive(Clone)]
struct Checker<'a> {
    folding: Folding,
    /// Type declarations remain here while a template reads its external body.
    module_source: &'a Source,
    /// The file of the declarations of [`Checker::module_source`].
    parsed: &'a Parsed,
    /// The index of the module of [`Checker::module_source`].
    module: usize,
    source: &'a Source,
    file: Arc<str>,
    contracts: &'a [Contract],
    /// The profile of the program and those of the sessions.
    profiles: &'a Profiles,
    diags: Vec<Diagnostic>,
    vars: Vec<Variable>,
    /// The type of each variable, or `None` while it is unknown or after an
    /// error in its declaration.
    var_types: Vec<Option<Type>>,
    records: BTreeMap<String, RecordType>,
    /// From a type name in this file to its identity in the shared plan.
    record_names: HashMap<String, String>,
    /// Original declarations for flattened fields, including derived records.
    record_origins: HashMap<String, Vec<module::Origin<'a>>>,
    /// The modules that the file imports, by their aliases.
    imports: HashMap<String, Rc<module::Interface<'a>>>,
    /// The operations of the prelude that are modules and that this file
    /// can invoke, by their names (language.md, section 13.16).
    prelude: HashMap<String, module::PreludeOperation<'a>>,
    /// The standard packages that this file imports, by their aliases: the
    /// operations of each, with their modules if the file can invoke them.
    packages: module::Packages<'a>,
    /// The aliases of the imports of the prelude (language.md, section
    /// 28.8).
    prelude_aliases: HashSet<String>,
    /// The operations that the file declares (language.md, section 13.17).
    operations: operation::Operations<'a>,
    /// The name of the one that is being checked.
    operation: Option<&'a str>,
    /// Whether a type of the file is being expanded for an operation, so
    /// that `Args` and `Params` in it are those of the file.
    outside: bool,
    /// The names of the scenario of the file, while an operation is checked,
    /// which does not see them: a use is `RCL2009`.
    outer: HashSet<String>,
    /// The identifier in the plan of the next module that an operation of
    /// the file becomes.
    next_module: rcl_plan::ModuleId,
    /// Whether the file is a module of `std/`, which can bind an argument
    /// that only such a module binds, such as `code` of `fail`.
    std: bool,
    /// Whether the file is a module of the prelude. Its operations are not
    /// checked against the profile: the invocation of the operation is.
    prelude_body: bool,
    /// Whether an error in another module explains a name without a type
    /// here, so that it needs no diagnostic of its own.
    silenced: bool,
    /// Whether the parameters are declared, so that the types `Args` and
    /// `Params` of the module are known.
    params_declared: bool,
    /// Whether a type named `Args` or `Params` before that.
    generated_later: bool,
    /// The inferred types of the parameters of the module of
    /// [`Checker::parsed`], for a record type that embeds `Args` or
    /// `Params`. A first pass finds them.
    param_types: Option<Rc<HashMap<String, Type>>>,
    /// The first error of the first pass. It explains a parameter without a
    /// type.
    failed_types: Option<Diagnostic>,
    /// Whether this check only finds the types of the parameters. A record
    /// type that embeds an inferred one has no layout in it.
    first_pass: bool,
    /// The parameters and embeds, by the start of their names or types,
    /// whose types contain themselves through `Args` or `Params`.
    cyclic_params: HashSet<u32>,
    /// Generic declarations available for instantiation in this file.
    generics: HashMap<String, &'a ast::Record>,
    /// One diagnostic per failed instance lets each dependent fail in turn.
    failed_instances: HashMap<String, Diagnostic>,
    /// The same for the record types of this file that have no layout, by
    /// their identities in the plan.
    failed_records: HashMap<String, Diagnostic>,
    /// While an operand next to a value of the type `any` is checked: for
    /// each such operand in it, by its start, whether it keeps its own type
    /// (language.md, section 8.8).
    own_types: Option<HashMap<u32, bool>>,
    /// A formal has no concrete type while checking the declaration itself.
    type_arguments: HashMap<&'a str, Option<Type>>,
    /// What the outermost `in` that is being checked keeps.
    memberships: Option<Memberships>,
    /// The place of the reference that is being expanded, outside of the
    /// generic types.
    expanded_at: Option<rcl_diag::Position>,
    /// The error of the first reference with too many or too large instances.
    failed_limit: Option<Diagnostic>,
    /// What the check can still compute.
    budget: Rc<rcl_fold::Budget>,
    /// Expanding one declaration can require instances of others.
    expanding: Vec<&'a str>,
    names: HashMap<String, Decl>,
    /// The declared sessions of the open sequences, by their names.
    sessions: HashMap<String, session::Declared<'a>>,
    /// The names of the sessions that the groups of the file declare. Where
    /// such a session is not visible, a use is `RCL2009`.
    hidden_sessions: HashSet<String>,
    /// The identifier of the next session of the plan.
    next_session: rcl_plan::SessionId,
    /// The parameters in the order of their declarations.
    params: Vec<VarId>,
    /// Which parameters have a default.
    defaults: Vec<bool>,
    /// The predeclared records, once an expression reads them as a whole.
    args_var: Option<VarId>,
    params_var: Option<VarId>,
    run_var: Option<VarId>,
    /// The bindings of `result` that are open, the innermost last.
    bindings: Vec<Binding>,
    /// The sequences that are open, the scenario first.
    levels: Vec<step::Level<'a>>,
    /// The names that a step binds somewhere in the steps that are being
    /// checked. Where such a name is not visible, a use is `RCL2009`.
    bound: HashSet<String>,
    /// The handlers of the scopes that are open, the outermost first.
    handler_scopes: Vec<HashMap<String, rcl_plan::HandlerId>>,
    /// Every handler of the file, by its identifier.
    handlers: Vec<step::HandlerInfo>,
    handler_docs: HashMap<Pos, String>,
    /// The handlers whose steps are being checked, the innermost last.
    current_handler: Vec<rcl_plan::HandlerId>,
    catalog: Rc<template::Catalog>,
    /// Distinguishes inferred layouts from isolated templates and tests.
    scope: usize,
    /// Template defaults, bodies, inputs and expectations have no access
    /// to the scenario's variables, even when the file is the same.
    isolated: bool,
    /// Whether the file is the entry scenario, whose parameters are the
    /// options of the program.
    entry: bool,
    /// What the file needs of the machines that its invocations give it.
    uses: profile::Uses<'a>,
    calls: Vec<rcl_plan::TemplateId>,
    template_refs: HashMap<String, HashSet<String>>,
    /// Facts valid only in the enclosing guarded branches.
    facts: Vec<flow::Fact>,
    /// The hidden slot of the separator of each section of a template
    /// that has one, by the variable of the section.
    separators: HashMap<VarId, VarId>,
    /// What the place of the next expression takes besides data. The
    /// expression resets it for its parts.
    streams: stream::Streams,
    /// What the place of the next expression says about a type that the
    /// expression leaves open. The expression takes it.
    peers: expr::Peers,
    /// The secrets in the order of their declarations.
    secrets: Vec<rcl_plan::Secret>,
    /// The levels of the fields of each result, by its variable.
    shapes: HashMap<VarId, secret::Shape>,
    /// The class of the sink that each insertion of the next string literal
    /// is, for a key of a map (secrets.md, section 5). The string takes it,
    /// so its parts do not see it.
    insertions: Option<rcl_contract::Sink>,
    /// The values that a template inserts beside other text of a line, by
    /// their place, with the dollar signs of their insertions.
    lines: HashMap<Span, Span>,
    /// What the template that is checked inserts.
    inserted: inserted::Inserted,
    notes: Notes,
}

/// The names that every scenario predeclares (language.md, section 28.8).
const PREDECLARED: [&str; 4] = ["args", "params", "result", "run"];

impl<'a> Checker<'a> {
    fn new(
        parsed: &'a Parsed,
        contracts: &'a [Contract],
        profiles: &'a Profiles,
        folding: Folding,
    ) -> Checker<'a> {
        Checker {
            folding,
            module_source: &parsed.source,
            parsed,
            module: 0,
            source: &parsed.source,
            file: parsed.source.name().into(),
            contracts,
            profiles,
            diags: Vec::new(),
            vars: Vec::new(),
            var_types: Vec::new(),
            records: BTreeMap::new(),
            record_names: HashMap::new(),
            record_origins: HashMap::new(),
            imports: HashMap::new(),
            prelude: HashMap::new(),
            packages: HashMap::new(),
            prelude_aliases: HashSet::new(),
            operations: operation::Operations::default(),
            operation: None,
            outside: false,
            outer: HashSet::new(),
            next_module: 0,
            std: false,
            prelude_body: false,
            silenced: false,
            params_declared: false,
            generated_later: false,
            param_types: None,
            failed_types: None,
            first_pass: false,
            cyclic_params: HashSet::new(),
            generics: HashMap::new(),
            failed_instances: HashMap::new(),
            failed_records: HashMap::new(),
            own_types: None,
            type_arguments: HashMap::new(),
            memberships: None,
            expanded_at: None,
            failed_limit: None,
            budget: Rc::default(),
            expanding: Vec::new(),
            names: HashMap::new(),
            sessions: HashMap::new(),
            hidden_sessions: HashSet::new(),
            next_session: 0,
            params: Vec::new(),
            defaults: Vec::new(),
            args_var: None,
            params_var: None,
            run_var: None,
            bindings: Vec::new(),
            levels: vec![step::Level::default()],
            bound: HashSet::new(),
            handler_scopes: Vec::new(),
            handlers: Vec::new(),
            handler_docs: HashMap::new(),
            current_handler: Vec::new(),
            catalog: Rc::default(),
            scope: 0,
            isolated: false,
            entry: true,
            uses: profile::Uses::default(),
            calls: Vec::new(),
            template_refs: HashMap::new(),
            facts: Vec::new(),
            separators: HashMap::new(),
            streams: stream::Streams::None,
            peers: expr::Peers::default(),
            secrets: Vec::new(),
            shapes: HashMap::new(),
            insertions: None,
            lines: HashMap::new(),
            inserted: inserted::Inserted::default(),
            notes: Notes::default(),
        }
    }

    fn pos(&self, span: Span) -> Pos {
        Pos::from(&self.source.position(span.start))
    }

    fn error(&mut self, code: Code, span: Span, message: impl Into<String>) {
        let position = self.source.position(span.start);
        self.diags.push(Diagnostic::new(code, position, message));
    }

    fn new_var(&mut self, name: &str, kind: VarKind, ty: Option<Type>, at: Pos) -> VarId {
        let id = VarId::try_from(self.vars.len()).expect("fewer than 2^32 variables");
        self.vars.push(Variable {
            id,
            name: name.to_owned(),
            kind,
            ty: ty.clone().unwrap_or(Type::String),
            presence: Presence::Present,
            level: Level::Public,
            at,
        });
        self.var_types.push(ty);
        id
    }

    fn set_type(&mut self, var: VarId, ty: Type) {
        self.vars[var as usize].ty = ty.clone();
        self.var_types[var as usize] = Some(ty);
    }

    /// Declares a name of the open sequence at the index `item`. A name
    /// that the sequence declares already is `RCL2006`, and a name that is
    /// visible from an outer scope is `RCL2007` (language.md, section
    /// 28.8). The predeclared names belong to the scope of the scenario.
    fn declare(
        &mut self,
        id: &ast::Ident,
        kind: VarKind,
        item: usize,
        guarded: bool,
    ) -> Option<VarId> {
        if !self.isolated && session::RESERVED.contains(&id.name.as_str()) {
            // A template names no session. In a scenario the name stays
            // declared, so that a read before it is RCL2009; in an inner
            // scope it is RCL2007.
            let code = if self.levels.len() == 1 {
                Code::DuplicateDeclaration
            } else {
                Code::Shadowing
            };
            self.error(
                code,
                id.span,
                format!("{} is a session of every scenario", id.name),
            );
        }
        if self.session_clash(id) {
            return None;
        }
        let level = self.levels.len() - 1;
        let existing = self.names.get(&id.name).copied();
        let predeclared = PREDECLARED.contains(&id.name.as_str());
        // An alias belongs to the value name space (language.md, section
        // 13.10).
        let alias = self.alias(&id.name);
        let clash = match existing {
            _ if alias => Some(self.alias_clash()),
            Some(decl)
                if decl.level == level
                    && !matches!(decl.kind, VarKind::Each | VarKind::Collect) =>
            {
                Some(Code::DuplicateDeclaration)
            }
            Some(decl) if self.visible(&decl, Place::Item(item)) => Some(Code::Shadowing),
            _ if predeclared && level == 0 => Some(Code::DuplicateDeclaration),
            _ if predeclared => Some(Code::Shadowing),
            _ => None,
        };
        match clash {
            Some(Code::Shadowing) => {
                self.error(
                    Code::Shadowing,
                    id.span,
                    format!("{} hides a visible name", id.name),
                );
                return None;
            }
            Some(code) => {
                self.error(
                    code,
                    id.span,
                    format!("the name {} is already declared", id.name),
                );
                return None;
            }
            None => {}
        }
        let var = self.new_var(&id.name, kind, None, self.pos(id.span));
        let previous = self.names.insert(
            id.name.clone(),
            Decl {
                var,
                kind,
                level,
                item,
                guarded,
                partial: false,
            },
        );
        if let Some(saved) = self.levels.last_mut() {
            saved.saved.push((id.name.clone(), previous));
        }
        Some(var)
    }

    fn scenario(&mut self, file: &ast::File, sources: &[parameter::Source<'a>]) -> Scenario {
        // Every name is declared first, so that a use before the
        // declaration is RCL2009 and not RCL2001.
        for declaration in &file.declarations {
            match declaration {
                ast::Decl::Session(session) => self.declare_session(&session.name, 0),
                ast::Decl::Sessions(_, sessions) => {
                    for session in sessions {
                        self.declare_session(&session.name, 0);
                    }
                }
                _ => {}
            }
        }
        session::group_sessions(&file.items, &mut self.hidden_sessions);
        self.tag_lists(file);
        let mut param_vars = Vec::new();
        let mut options = HashSet::new();
        let mut inventory = false;
        // A secret and a parameter are declared in the order of the source,
        // so that a second name is the one that clashes.
        let mut secrets = file
            .declarations
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Secret(secret) => Some(secret),
                _ => None,
            })
            .peekable();
        for param in sources {
            while let Some(secret) = secrets.next_if(|s| s.span.start < param.name.span.start) {
                self.secret(secret);
            }
            let var = self.declare(&param.name, VarKind::Param, 0, false);
            if let Some(var) = var {
                let name = &param.name.name;
                let option = option_name(name);
                if matches!(&param.ty, Some(Type::Record(n)) if n == INVENTORY) {
                    // --inventory and --limit bind it, so it has no option
                    // of its own (inventory.md, section 4).
                    if self.entry && inventory {
                        self.error(
                            Code::AmbiguousInventory,
                            param.name.span,
                            "the entry scenario has a second parameter of the type Inventory",
                        );
                    }
                    inventory = true;
                } else if !self.entry {
                    // Only the parameters of the entry scenario are options
                    // of the program (diagnostics.yaml, RCL2210).
                } else if name.starts_with('_') || name.ends_with('_') || name.contains("__") {
                    self.error(
                        Code::OptionCollision,
                        param.name.span,
                        format!("{name} needs a single underscore between words to form an option"),
                    );
                } else if PROGRAM_OPTIONS.contains(&option.as_str())
                    || !options.insert(option.clone())
                {
                    self.error(
                        Code::OptionCollision,
                        param.name.span,
                        format!("the option --{option} is already in use"),
                    );
                }
                self.params.push(var);
                self.defaults.push(param.default.is_some());
            }
            param_vars.push(var);
        }
        for secret in secrets {
            self.secret(secret);
        }
        self.bound = step::bound_names(&file.items);
        let parts = step::parts(&file.items);
        let item_vars = self.declare_parts(&parts);

        let params = self.parameters(sources, &param_vars);
        let settings = self.session_declarations(&file.declarations);
        self.declare_generated(sources);

        let defaults = self.argument_defaults(file.declarations.iter().filter_map(|d| match d {
            ast::Decl::Defaults(block) => Some(block),
            _ => None,
        }));
        let handlers: Vec<&ast::Handler> = file
            .declarations
            .iter()
            .filter_map(|d| match d {
                ast::Decl::Handler(handler) => Some(handler),
                _ => None,
            })
            .collect();
        self.open_handlers(&handlers);
        // The settings are bound before the first step (sessions.md,
        // section 2.1).
        let mut steps: Vec<_> = settings.into_iter().map(rcl_plan::Step::Session).collect();
        steps.extend(self.steps(&parts, &item_vars, 0..parts.len(), &defaults));
        let handlers = self.handlers(&handlers, &defaults);
        self.handler_scopes.pop();

        let output = file.output.as_ref().and_then(|out| {
            let mut value = self.sequence_output(out)?;
            // A tool prints the output of the entry scenario: a public sink
            // (secrets.md, section 4). The output of a module passes its
            // level on to the caller.
            if self.entry {
                self.sink(
                    rcl_contract::Sink::Reject,
                    secret::Written::Expr(&out.value),
                    &mut value,
                );
            }
            Some(value)
        });
        let mut scenario = Scenario {
            file: self.file.clone(),
            tags: self.plan_tags(&file.annotations),
            params,
            secrets: self.secrets.clone(),
            steps,
            handlers,
            sessions: std::mem::take(&mut self.levels[0].sessions),
            output,
        };
        // Every variable has its level now, and so has every node.
        for expr in scenario.exprs_mut() {
            self.mark(expr);
        }
        self.drop_unknown_records();
        scenario
    }

    /// Resolve a source type and report the first excess type argument at its source.
    fn type_name(&mut self, id: &ast::TypeRef) -> Option<Type> {
        if matches!(id.name.as_str(), "stream" | "secret" | "session") {
            self.error(
                Code::ResourceEscape,
                id.name_span,
                format!(
                    "{} is a resource type; a place for data cannot have it",
                    id.name
                ),
            );
            return None;
        }
        if id.name.contains('.') {
            return self.imported_type(id);
        }
        // The generated types of the module (language.md, section 13.13).
        // A type parameter can have neither name.
        if !self.type_arguments.contains_key(id.name.as_str()) {
            match id.name.as_str() {
                "Output" => {
                    self.error(
                        Code::NotVisible,
                        id.name_span,
                        "Output is known only after the last step: another module writes alias.Output",
                    );
                    return None;
                }
                "Args" | "Params" => {
                    if let Some(arg) = id.args.first() {
                        self.error(
                            Code::InvalidTypeArguments,
                            arg.span,
                            format!("too many type arguments for {}", id.name),
                        );
                        return None;
                    }
                    let ty = self.generated_type(&id.name);
                    return Some(if id.nullable { Type::nullable(ty) } else { ty });
                }
                _ => {}
            }
        }
        if !matches!(
            id.name.as_str(),
            "string"
                | "bytes"
                | "int"
                | "bool"
                | "duration"
                | "float"
                | "datetime"
                | "any"
                | "list"
                | "map"
                | "partial"
        ) && !self.record_names.contains_key(&id.name)
            && !self.type_arguments.contains_key(id.name.as_str())
        {
            if PRELUDE_TYPES.contains(&id.name.as_str()) {
                return self.prelude_type(id, &id.name);
            }
            self.error(
                Code::UnknownType,
                id.name_span,
                format!("no type has the name {}", id.name),
            );
            return None;
        }
        let generic = self.generics.get(&id.name).copied();
        let expected = match generic {
            Some(record) => record.formals.len(),
            None => usize::from(matches!(id.name.as_str(), "list" | "map" | "partial")),
        };
        if let Some(arg) = id.args.get(expected) {
            self.error(
                Code::InvalidTypeArguments,
                arg.span,
                format!("too many type arguments for {}", id.name),
            );
            return None;
        }
        if id.args.len() < expected {
            self.error(
                Code::InvalidTypeArguments,
                id.name_span,
                if expected == 1 {
                    format!("the type {} needs a type argument", id.name)
                } else {
                    format!("the type {} needs {expected} type arguments", id.name)
                },
            );
            return None;
        }
        let ty = match id.name.as_str() {
            "string" => Type::String,
            "bytes" => Type::Bytes,
            "int" => Type::Int,
            "bool" => Type::Bool,
            "duration" => Type::Duration,
            "datetime" => Type::Datetime,
            "any" => Type::Any,
            "float" => Type::Float,
            "list" => Type::list(self.type_name(&id.args[0])?),
            "map" => Type::map(self.type_name(&id.args[0])?),
            "partial" => self.partial_record(&id.args[0])?,
            name => {
                if let Some(argument) = self.type_arguments.get(name) {
                    argument.clone()?
                } else if let Some(record) = generic {
                    // Check all arguments even if one still contains a formal.
                    let args: Vec<_> = id.args.iter().map(|arg| self.type_name(arg)).collect();
                    self.instance(
                        record,
                        args.into_iter().collect::<Option<Vec<_>>>()?,
                        id.name_span,
                    )?
                } else {
                    let id = self.record_names.get(name)?.clone();
                    if let Some(reason) = self.failed_records.get(&id) {
                        self.diags.push(reason.clone());
                        return None;
                    }
                    Type::Record(id)
                }
            }
        };
        // Substituting int? for T in T? still gives int?.
        Some(if id.nullable && !matches!(ty, Type::Nullable(_)) {
            Type::nullable(ty)
        } else {
            ty
        })
    }

    /// A `values` block: its entries in the order of their dependencies.
    fn values(
        &mut self,
        bindings: &[&ast::Binding],
        at: Span,
        item: usize,
        vars: &[Option<VarId>],
    ) -> Option<Values> {
        let n = bindings.len();
        let indices: HashMap<_, _> = bindings
            .iter()
            .enumerate()
            .filter(|(index, _)| vars[*index].is_some())
            .map(|(index, binding)| (binding.name.name.as_str(), index))
            .collect();
        let reads: Vec<_> = bindings
            .iter()
            .map(|binding| expr::dependencies(self, &binding.value, &indices))
            .collect();
        let schedule = order::order(&reads);
        for &i in &schedule.cycles {
            let name = &bindings[i].name;
            self.error(
                Code::DependencyCycle,
                name.span,
                format!("the value {} depends on itself", name.name),
            );
        }
        let mut entries = Vec::new();
        let mut failed = schedule.ready.len() != n;
        for i in schedule.ready {
            let binding = bindings[i];
            // A value can be a stream (network.md, section 10.3).
            self.streams = stream::Streams::Any;
            match (
                vars[i],
                self.optional(&binding.value, Place::Item(item), None),
            ) {
                (Some(var), Some(mut value)) => {
                    self.set_type(var, value.ty.clone());
                    self.vars[var as usize].presence = self.presence(&value);
                    self.constant(&mut value);
                    // A value keeps the level of its expression, also the
                    // mark (secrets.md, section 2).
                    self.vars[var as usize].level = self.mark(&mut value);
                    entries.push(Entry { var, value });
                }
                _ => failed = true,
            }
        }
        if failed {
            return None;
        }
        Some(Values {
            at: self.pos(at),
            entries,
        })
    }

    fn finish(
        mut self,
        scenario: Scenario,
        tests: Vec<rcl_plan::TemplateTest>,
        sources: &[parameter::Source],
    ) -> Checked {
        let template_refs = std::mem::take(&mut self.template_refs);
        let notes = std::mem::take(&mut self.notes);
        let (command_line, literal_defaults) = self.options(sources);
        Checked {
            handler_docs: std::mem::take(&mut self.handler_docs),
            plan: self.plan(scenario, command_line),
            tests,
            template_refs,
            literal_defaults,
            operations: Vec::new(),
            notes,
        }
    }

    /// The parameters as options, and those whose defaults are public
    /// single-line literals.
    fn options(&self, sources: &[parameter::Source]) -> (Vec<CliOption>, HashSet<VarId>) {
        let literal_defaults = self
            .params
            .iter()
            .copied()
            .zip(sources)
            .filter_map(|(id, source)| {
                (self.vars[id as usize].level == Level::Public
                    && source.literal_default(&source.file.source))
                .then_some(id)
            })
            .collect();
        let options = self
            .params
            .iter()
            .zip(sources)
            .map(|(&param, source)| {
                let var = &self.vars[param as usize];
                CliOption {
                    param,
                    option: option_name(&var.name),
                    primary: source.primary,
                    doc: source.file.documentation(source.doc_at),
                    default_text: source.default.as_ref().map(|expr| {
                        let span = expr.span();
                        source.file.source.text()[span.start as usize..span.end as usize].to_owned()
                    }),
                }
            })
            .collect();
        (options, literal_defaults)
    }

    /// The plan, after a check without a diagnostic.
    fn plan(self, scenario: Scenario, command_line: Vec<CliOption>) -> Plan {
        Plan {
            version: rcl_plan::VERSION,
            files: vec![self.file.clone()],
            sources: Vec::new(),
            resources: Vec::new(),
            templates: Vec::new(),
            types: self.records.into_values().collect(),
            variables: self.vars,
            scenario,
            modules: Vec::new(),
            command_line,
            hosts: None,
            tags: Vec::new(),
            origins: BTreeMap::new(),
        }
    }
}

/// The name of the entry file of a run over an inventory, which the tool
/// writes (inventory.md, section 5). No file of a project has it.
pub const WRAPPER: &str = "<inventory>";

pub use rcl_plan::PRELUDE_TYPES;

/// The prelude type of a parameter that `--inventory` and `--limit` bind,
/// with the name of its contract.
pub(crate) const INVENTORY: &str = "core/Inventory";

/// All options of a built program, including the ones reserved for later
/// parts of the language (tool.md, "Options of a program").
pub const PROGRAM_OPTIONS: &[&str] = &[
    "help",
    "version",
    "args-file",
    "events",
    "progress",
    "verbose",
    "secret-env",
    "secret-file",
    "secret-fd",
    "secrets-fd",
    "dry-run",
    "exit-code",
    "inventory",
    "limit",
    "forks",
    "max-failures",
    "reconnect-timeout",
    "run-handlers",
    "run-label",
    "tags",
    "skip-tags",
    "list-tags",
    "describe",
    "history",
    "no-history",
    "otlp",
];

/// The option of a parameter: its name in lower case with hyphens. A
/// hyphen goes before every upper-case letter that follows a lower-case
/// letter or a digit, and an underscore becomes a hyphen
/// (design/spec-review.md of rnclang/rnclang, the command line of a
/// scenario).
pub fn option_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut prev: Option<char> = None;
    for c in name.chars() {
        if c.is_ascii_uppercase()
            && prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
        {
            out.push('-');
        }
        out.push(if c == '_' {
            '-'
        } else {
            c.to_ascii_lowercase()
        });
        prev = Some(c);
    }
    out
}
