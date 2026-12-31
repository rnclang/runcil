//! The plan: the checked form of a scenario, and its JSON form.
//!
//! The checker produces a plan, and a backend reads it. The plan is the
//! boundary between the two: a backend reads the plan and nothing else of
//! the source (`design/backends.md` in rnclang/rnclang, section 3). This
//! crate is the definition of the plan in phase 1. Every node kind is
//! documented next to its type, with its fields and what their order means.
//!
//! # What a plan holds
//!
//! - Names are resolved. A reference to a parameter, a value or a result is
//!   the identifier of a [`Variable`], never a name.
//! - Short forms are gone. A title before the step or on the line of its
//!   head is the [`Operation::title`], a command line is a
//!   [`ExprKind::Command`] with its words, and a property on the line of a
//!   head is a property like any other.
//! - Every expression has its [`Type`] and its position, and its
//!   [`Level`] if the value cannot be shown. The plan holds no value of a
//!   secret: a secret is a [`Variable`] that the program fills before the
//!   first step (`secrets.md`, section 8).
//! - The target of every step is known. A place that names a session holds
//!   the identifier of a [`Session`] of a sequence around it, and a place
//!   without one works on the target of its scope ([`Group::on`],
//!   [`Operation::target`]).
//! - The order of evaluation is the order of the nodes. Nothing is left to a
//!   rule that a reader of the plan would have to know.
//!
//! # What a plan does not hold
//!
//! The plan names nothing of LLVM and nothing of the runtime: no type of
//! either, no symbol, no slot, no pointer, no offset and no size in bytes. It
//! holds no path of the build machine, no source text apart from positions,
//! and no bytes of a static resource. This crate depends on no crate of the
//! workspace but `rcl-diag` (constraints B1 and B2 of `design/backends.md`).
//!
//! # The JSON form
//!
//! [`Plan::to_json`] writes a plan, and [`Plan::from_json`] reads it back.
//! The writer is stable: the keys of an object have the order of the fields
//! of its type, an absent optional field is left out, the text is indented
//! by two spaces and ends with a line feed, and no number is a floating
//! point number. Reading a plan and writing it again gives the same bytes.
//!
//! The form has the version 0 ([`VERSION`]). It has no promise of
//! compatibility and changes with the checker. `spec/plan.md` of the
//! specification is written from this crate when phase 2 starts.
//!
//! The plan of the scenario `message "Hello"`, which is
//! `tests/plans/message.json`:
//!
//! ```json
#![doc = include_str!("../tests/plans/message.json")]
//! ```

mod constant;
mod function;
mod level;
mod public_type;
mod resource;
mod session;
mod tags;
mod ty;

pub use public_type::{PRELUDE_TYPES, prelude_type};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub use constant::Constant;
pub use function::{call_type, fixed_signature, generic_function, valid_call};
pub use resource::ResourceStore;
pub use session::{Bound, On, Session, SessionId, SessionKind, Settings};
pub use tags::{Read, Tag, reads};
pub use ty::{BadType, Type};

/// The version of the JSON form that this crate writes and reads.
pub const VERSION: u32 = 0;

/// The checked form of a scenario.
///
/// The fields stand in this order in JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// The version of the form, [`VERSION`].
    pub version: u32,
    /// The names of the source files, from the root of the project, in the
    /// order in which the checker read them. The entry file is the first.
    /// Every [`Pos`] names one of them.
    pub files: Vec<Arc<str>>,
    /// The files of the project that the program is built from, in the order
    /// of their paths: the entry file, the modules, the external templates
    /// and the static resources. The record of a run names them (`tool.md`,
    /// section "The record of a run"). Only a loaded project has them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Resource>,
    /// The static resources of the scenario, in the order of their paths.
    /// Slice 1 has none.
    pub resources: Vec<Resource>,
    /// Every record type of the plan once, in the order of their names.
    pub types: Vec<RecordType>,
    /// Every variable. The identifier of a variable is its index here.
    pub variables: Vec<Variable>,
    /// Templates that the entry file and its imports declare.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<Template>,
    /// The entry scenario.
    pub scenario: Scenario,
    /// The scenarios of the other modules of the project, which steps
    /// invoke by their identifiers (`language.md`, section 13.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modules: Vec<Module>,
    /// The command line of the entry scenario: one entry for each parameter,
    /// in the order of the declarations.
    pub command_line: Vec<CliOption>,
    /// What the wrapper of a run over an inventory adds to its program.
    /// Every other scenario has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hosts: Option<Hosts>,
    /// The tags of the program: the symbols of the annotations `@tags` and
    /// `@unit.tags` of its files, each once, in ascending order of the bytes
    /// of the names (`tool.md`, section "Tags").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Where the lines of the files that the tool made come from, by the names
    /// of these files: the modules for the files of Ansible in an import
    /// (`tool.md`, section "Files of Ansible in an import"). A program names
    /// the origins and never the files.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub origins: BTreeMap<Arc<str>, Vec<LineOrigin>>,
}

/// Where the lines of a file come from, from a line up to that of the next
/// origin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineOrigin {
    /// The first of the lines.
    pub line: u32,
    /// The name of the file that they come from.
    pub file: Arc<str>,
    /// The line in that file.
    pub at: u32,
}

/// The file of the project behind the name of a source file. A module that a
/// tool made from a file has the name of that file, `//` and a name of its own.
pub fn made_from(name: &str) -> &str {
    name.split_once("//").map_or(name, |(file, _)| file)
}

impl LineOrigin {
    /// The origin of `line` among those of its file, which are in the order of
    /// their lines.
    pub fn of(origins: &[LineOrigin], line: u32) -> Option<&LineOrigin> {
        let after = origins.partition_point(|o| o.line <= line);
        origins[..after].last()
    }
}

impl Plan {
    /// The position that a program names for `at`: another one for a file
    /// with [`Plan::origins`].
    pub fn place(&self, at: &Pos) -> Option<Pos> {
        let origin = LineOrigin::of(self.origins.get(&at.file)?, at.line)?;
        Some(Pos {
            file: origin.file.clone(),
            line: origin.at,
            column: 1,
        })
    }
}

/// The scenario that the wrapper of a run over an inventory runs on each
/// host, or one for each play of a playbook, and where the wrapper gets its
/// values (inventory.md, sections 5 and 8.4). The program of the wrapper has
/// the command line of that scenario, or of all plays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hosts {
    /// The modules of the scenarios, in the order in which they run.
    pub modules: Vec<ModuleId>,
    /// The command line.
    pub command_line: Vec<HostsOption>,
    /// The parameters and the secrets of the wrapper that no option and no
    /// source of a secret gives.
    pub origins: BTreeMap<VarId, Origin>,
}

/// An option of a run over an inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostsOption {
    /// A module that has the parameter: `param` is a variable of it.
    pub module: ModuleId,
    /// The option.
    pub option: CliOption,
}

/// Where a parameter or a secret of the wrapper gets its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Origin {
    /// Its default.
    Default,
    /// The values that the command line gives to the scenario, as a map.
    Given,
    /// The option `--forks`.
    Forks,
    /// The option `--max-failures`.
    MaxFailures,
    /// The name of the user that runs the program.
    User,
    /// The names of the hosts of each play.
    Plays,
    /// The answer to a question on the terminal.
    Prompt(String),
}

/// The identifier of a [`Module`]: its index in [`Plan::modules`].
pub type ModuleId = u32;

/// The scenario of a module that the entry file imports, directly or
/// through other modules. A backend writes one table for it, however many
/// steps invoke it (`design/runtime.md`, section 13.2 in rnclang/rnclang).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Module {
    /// The identifier, which is the index of the module.
    pub id: ModuleId,
    /// The variables of the module. A [`VarId`] in the scenario of the
    /// module is an index here. A module sees no name of its caller.
    pub variables: Vec<Variable>,
    /// The parameters, the steps, the handlers and the output. Without an
    /// argument for it, a parameter gets its default in the scope of the
    /// module (`language.md`, section 13.14).
    pub scenario: Scenario,
}

impl Module {
    /// The index of the parameter `name` in the parameters of the scenario.
    pub fn param(&self, name: &str) -> Option<usize> {
        self.scenario.params.iter().position(|param| {
            let variable = self.variables.get(param.var as usize);
            variable.is_some_and(|v| v.name == name)
        })
    }
}

/// The module that a step invokes, and the name of the head that invokes
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invoked {
    /// The module.
    pub module: ModuleId,
    /// The head of the invocation: the alias of the import, or the name of
    /// the operation of a manifest, for the events.
    pub name: String,
    /// Whether the module is an operation of a manifest (`language.md`,
    /// section 13.16): one step in the events, with the tries and the
    /// default deadline of an operation.
    #[serde(default, skip_serializing_if = "is_false")]
    pub operation: bool,
    /// The default deadline of such an operation, the key `timeout` of its
    /// manifest: a constant of the type `duration`. Without it, the
    /// default is that of a contract without the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Expr>,
    /// `once: session` of the manifest: the engine performs the operation
    /// once for each session and gives that result to every later
    /// invocation on the same session (`language.md`, section 13.16).
    #[serde(default, skip_serializing_if = "is_false")]
    pub once: bool,
    /// The thing that such an operation manages, the key `manages` of its
    /// manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manages: Option<Manages>,
}

/// The thing that an operation manages (`contracts/README.md`, section "The
/// thing that an operation manages").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manages {
    /// The kind, such as `file` or `std/cron/job`.
    pub kind: String,
    /// The parameters of the module that name the thing, in their order.
    pub key: Vec<String>,
    /// Whether other steps can manage the rest of the thing.
    #[serde(default, skip_serializing_if = "is_false")]
    pub part: bool,
}

/// A static resource, named by its path. Its bytes are not in the plan: a
/// backend takes them from a resource store by the digest
/// (`design/backends.md`, section 3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    /// The path from the root of the project.
    pub path: String,
    /// The size in bytes.
    pub size: u64,
    /// The SHA-256 digest of the bytes, in lower-case hexadecimal.
    pub sha256: String,
}

/// A record type for an operation result, a contract type, a predeclared
/// record or an anonymous block of fields. An anonymous record uses the
/// module index and the byte offset of the block in its name. A common
/// record inferred from two types also carries a layout index.
///
/// The checker names the result of an operation by the contract of the
/// operation: `core/exec.result`, and `core/probe.result` for a probe, which
/// has one field more. With an output of the type `T`, the result has the
/// field `output` and the name `core/exec.result(T)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordType {
    /// The name. [`Type::Record`] refers to it.
    pub name: String,
    /// The fields in their order. [`ExprKind::Field`] reads a field by its
    /// index in this list.
    pub fields: Vec<Field>,
}

/// A field of a record type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// The name.
    pub name: String,
    /// The type.
    #[serde(rename = "type")]
    pub ty: Type,
    /// Whether the field can be missing, such as `stdout` of a process
    /// that did not start.
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
    /// A constant supplied for an omitted field when binding the record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Constant>,
    /// The smallest value of an `int` field, or of a `duration` field in
    /// nanoseconds, that data can have. A record of the program is not
    /// tested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<i64>,
    /// The largest value, in the same form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximum: Option<i64>,
}

impl Field {
    /// A required field without a default and without limits.
    pub fn new(name: impl Into<String>, ty: Type) -> Field {
        Field {
            name: name.into(),
            ty,
            optional: false,
            default: None,
            minimum: None,
            maximum: None,
        }
    }
}

/// The identifier of a [`Variable`]: its index in [`Plan::variables`].
pub type VarId = u32;

/// A name that the scenario declares or that the language predeclares. It
/// gets its value once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Variable {
    /// The identifier, which is the index of the variable.
    pub id: VarId,
    /// The name in the source, for messages and for the command line.
    pub name: String,
    /// What declares it.
    pub kind: VarKind,
    /// The type of its value.
    #[serde(rename = "type")]
    pub ty: Type,
    /// Whether its value can be missing.
    pub presence: Presence,
    /// Whether its value can be shown.
    pub level: Level,
    /// The name in its declaration. A predeclared variable has the position
    /// of the first word of its scenario.
    pub at: Pos,
}

/// What declares a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VarKind {
    /// A parameter of the scenario. Its value is the argument of the caller
    /// or the default.
    Param,
    /// An entry of a `values` block.
    Value,
    /// An index, key, or element bound for one iteration of `collect`.
    Collect,
    /// An index, key, or element of a repeated step.
    Each,
    /// The result of an operation, with the name after `as`. Its value is
    /// published after the operation, also when it was skipped.
    Result,
    /// The predeclared name `result` of a step. In the `output`,
    /// `changedWhen` and `failedWhen` of an operation it is the result of a
    /// try, before its output is published. In the hooks of a step it is
    /// the result as it will be published.
    ResultBinding,
    /// The predeclared record `args`: the arguments that the caller
    /// supplied, before defaults.
    Args,
    /// The predeclared record `params`: the values of all parameters.
    Params,
    /// The predeclared record `run`: when the run began, and its identifier.
    /// It is the same in every scenario of a program.
    Run,
    /// A secret of the scenario. The entry gets its value from the sources
    /// of a program, a module from the `using` of its caller
    /// (`secrets.md`, sections 6 and 8).
    Secret,
}

/// Whether a value can be missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    /// The value is always there.
    Present,
    /// The value can be missing.
    Optional,
}

/// Whether a value can be shown (`secrets.md`, section 2). The levels are
/// ordered: a value computed from parts has the highest level of its parts.
/// A value that is not public is redacted wherever it would be shown, in
/// events, in messages of errors and in the record of a run (section 7).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// The value can be shown.
    #[default]
    Public,
    /// The value is sensitive, and the author allowed it in an exposing
    /// sink with `expose`.
    Marked,
    /// The value must not be shown.
    Sensitive,
}

impl Level {
    /// Whether the value can be shown.
    pub fn is_public(&self) -> bool {
        *self == Level::Public
    }
}

/// A scenario: its parameters, its sequence of steps and its output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// The name of its file.
    pub file: Arc<str>,
    /// The symbols of `@unit.tags` of the file, which mark every step of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    /// The parameters, in the order of their declarations. A default is
    /// evaluated after the defaults of the parameters that it reads and
    /// that are not bound, and otherwise in this order (`language.md`,
    /// section 13.14).
    pub params: Vec<Param>,
    /// The secrets, in the order of their declarations. A program obtains
    /// the secrets of the entry in this order before the first step
    /// (`secrets.md`, section 8).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<Secret>,
    /// The sequence of steps. They run in this order.
    pub steps: Vec<Step>,
    /// The handlers that the file declares, in the order of the
    /// declarations. The notified ones run after the last step, before the
    /// output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handlers: Vec<Handler>,
    /// The sessions that the file declares, and those that its steps use
    /// without a declaration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<Session>,
    /// The output, evaluated after the last step of a run that succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Expr>,
}

impl Scenario {
    /// Every expression at the top of the scenario, to change it: the
    /// defaults of the parameters, the expressions of every step and
    /// handler, also in nested sequences, and the output. The operands of
    /// an expression are reached through [`Expr::children_mut`].
    pub fn exprs_mut(&mut self) -> Vec<&mut Expr> {
        let mut out = Vec::new();
        out.extend(self.params.iter_mut().filter_map(|p| p.default.as_mut()));
        for step in &mut self.steps {
            step_exprs(step, &mut out);
        }
        for handler in &mut self.handlers {
            sequence_exprs(&mut handler.steps, &mut out);
        }
        out.extend(self.output.as_mut());
        out
    }
}

fn sequence_exprs<'a>(seq: &'a mut Sequence, out: &mut Vec<&'a mut Expr>) {
    for step in &mut seq.steps {
        step_exprs(step, out);
    }
    for handler in &mut seq.handlers {
        sequence_exprs(&mut handler.steps, out);
    }
    out.extend(seq.output.as_mut());
}

fn hook_exprs<'a>(hooks: &'a mut Option<Hooks>, out: &mut Vec<&'a mut Expr>) {
    if let Some(hooks) = hooks {
        for seq in hooks.on_failure.iter_mut().chain(&mut hooks.always) {
            sequence_exprs(seq, out);
        }
    }
}

fn step_exprs<'a>(step: &'a mut Step, out: &mut Vec<&'a mut Expr>) {
    match step {
        Step::Values(values) => out.extend(values.entries.iter_mut().map(|e| &mut e.value)),
        Step::Session(settings) => out.extend(settings.args.iter_mut().map(|a| &mut a.value)),
        Step::Operation(op) => {
            out.extend(op.each.as_mut().map(|e| &mut e.source));
            out.extend(op.concurrency.as_mut().map(|l| &mut l.value));
            out.extend(op.max_failures.as_mut().map(|l| &mut l.value));
            out.extend(op.shared_limit.as_mut().map(|l| &mut l.value));
            out.extend(op.guard.as_mut());
            out.extend(op.title.as_mut());
            out.extend(op.policies.iter_mut().map(|p| &mut p.value));
            out.extend(op.args.iter_mut().map(|a| &mut a.value));
            out.extend(op.using.iter_mut().map(|a| &mut a.value));
            out.extend(op.output.as_mut());
            hook_exprs(&mut op.hooks, out);
        }
        Step::Group(group) => {
            out.extend(group.each.as_mut().map(|e| &mut e.source));
            out.extend(group.concurrency.as_mut().map(|l| &mut l.value));
            out.extend(group.max_failures.as_mut().map(|l| &mut l.value));
            out.extend(group.shared_limit.as_mut().map(|l| &mut l.value));
            out.extend(group.guard.as_mut());
            out.push(&mut group.title);
            out.extend(group.policies.iter_mut().map(|p| &mut p.value));
            sequence_exprs(&mut group.steps, out);
            hook_exprs(&mut group.hooks, out);
        }
        Step::Match(step) => {
            out.push(&mut step.subject);
            for case in &mut step.cases {
                sequence_exprs(&mut case.steps, out);
            }
            if let Some(fallback) = &mut step.fallback {
                sequence_exprs(fallback, out);
            }
        }
    }
}

/// A sequence of steps inside a step: the steps of a group, of a hook or
/// of a case of a `match` step, or the steps of a handler
/// (`execution.md`, section 1). The names that its steps bind are private
/// to it. A backend writes one table for each sequence
/// (`design/runtime.md`, section 13 in rnclang/rnclang).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sequence {
    /// The first word of the block: `steps`, `on failure`, `always`, the
    /// first pattern of a case or `else`, or the name of a handler.
    pub at: Pos,
    /// The sessions that a group declares, and those that the steps of a
    /// group, of a hook or of a handler use without a declaration. A use in
    /// a case of a `match` step belongs to the sequence around that step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<Session>,
    /// The steps. They run in this order.
    pub steps: Vec<Step>,
    /// The handlers that a group declares, in the order of the
    /// declarations. The notified ones run after the last step, before the
    /// output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handlers: Vec<Handler>,
    /// The output of a group or of a case, evaluated after the steps and
    /// the handlers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Expr>,
}

/// The identifier of a [`Handler`]: unique in the plan.
pub type HandlerId = u32;

/// A handler (`language.md`, section 27.1). It runs at most once for one
/// execution of the scope that declares it, after the last step of that
/// scope, if a step notified it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handler {
    /// The identifier that [`Notify`] names.
    pub id: HandlerId,
    /// The name, for the event of a pending handler.
    pub name: String,
    /// The name in the declaration.
    pub at: Pos,
    /// The steps. They see what the last step of the scope sees.
    pub steps: Sequence,
}

/// A handler that a step notifies when an execution of the step succeeds
/// with `changed: true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notify {
    /// The handler: one of the scope of the step or of a scope around it,
    /// in the same file.
    pub handler: HandlerId,
    /// The name after `notify`.
    pub at: Pos,
}

/// A policy of an operation, a module invocation or a group (`execution.md`,
/// section 3.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// `timeout`, `attempts`, `delay`, `allowFail`, `changedWhen` or
    /// `failedWhen`. A group has neither of the last two.
    pub name: String,
    /// The first character of the value. A value outside the limits of the
    /// policy fails here with `RCL4005`.
    pub at: Pos,
    /// The value. `changedWhen` and `failedWhen` read the variable
    /// `result` of the step and are evaluated after a try; the others are
    /// evaluated before the arguments.
    pub value: Expr,
}

/// `concurrency`, `maxFailures` or `sharedLimit` of a step: an `int` of at
/// least 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    /// The first character of the value. A value below 1 fails here with
    /// `RCL4005`.
    pub at: Pos,
    /// The value, of the type `int`.
    pub value: Expr,
}

/// The hooks of an operation, a module invocation or a group
/// (`execution.md`, section 4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hooks {
    /// The variable `result` that the steps of the hooks read, of the kind
    /// [`VarKind::ResultBinding`]: the result of the execution as it will
    /// be published, the field `output` included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<VarId>,
    /// The steps that run after an execution that failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<Sequence>,
    /// The steps that run after every execution that was not skipped,
    /// after `on_failure`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<Sequence>,
}

/// A parameter of a scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Param {
    /// The variable of the parameter, of the kind [`VarKind::Param`].
    pub var: VarId,
    /// The default. Without one, the parameter is required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Expr>,
    /// The parameters whose values the default reads, as indexes into the
    /// parameters of the same scenario or template, in ascending order. A
    /// parameter without a default reads none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<u32>,
}

/// A secret of a scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Secret {
    /// The variable of the secret, of the kind [`VarKind::Secret`].
    pub var: VarId,
    /// The documentation comment of a secret of the entry, for the help
    /// text (`secrets.md`, section 7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

/// A step of a sequence. In JSON a step is an object whose `kind` is
/// `values`, `session`, `operation`, `group` or `match`, with the fields of
/// the variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    /// A `values` block.
    Values(Values),
    /// The settings of a managed session. At the top of a scenario they
    /// stand before every other step, and in a group before its steps, in
    /// the order of the source with its `values` blocks.
    Session(Settings),
    /// An invocation of an operation.
    Operation(Box<Operation>),
    /// A group of steps.
    Group(Box<Group>),
    /// A `match` step.
    Match(Box<MatchStep>),
}

impl Step {
    /// The sequences inside the step, in the order of the source: the
    /// steps of a group, the cases of a `match` step, and the hooks.
    pub fn sequences(&self) -> Vec<&Sequence> {
        fn hooks(hooks: &Option<Hooks>) -> Vec<&Sequence> {
            hooks
                .iter()
                .flat_map(|h| h.on_failure.iter().chain(&h.always))
                .collect()
        }
        match self {
            Step::Values(_) | Step::Session(_) => Vec::new(),
            Step::Operation(op) => hooks(&op.hooks),
            Step::Group(group) => {
                let mut all = vec![&group.steps];
                all.extend(hooks(&group.hooks));
                all
            }
            Step::Match(step) => step
                .cases
                .iter()
                .map(|c| &c.steps)
                .chain(&step.fallback)
                .collect(),
        }
    }
}

/// A group: a sequence that runs as one step (`execution.md`, section 6).
///
/// Evaluate the collection, `concurrency` and `max_failures` of a repeated
/// group first. For each iteration, evaluate the guard, the title and the
/// policies, and for a group without `each` the limits. Then run the
/// steps, the notified handlers and the output of [`Group::steps`], and
/// the hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// The word `group`.
    pub at: Pos,
    /// The symbols of the `@tags` before the group.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    /// The record type of a single result: the common fields, and the
    /// field `output` if the group has an output.
    pub result_type: Type,
    /// The variable after `as`, of the kind [`VarKind::Result`]. For a
    /// repeated group it holds the aggregate with `iterations` and, if the
    /// group has an output, `items`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<VarId>,
    /// The collection and its bindings for a repeated group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub each: Option<Each>,
    /// With `each`, how many iterations run at the same time. Without it,
    /// how many steps of one batch run at the same time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<Limit>,
    /// After how many failures that are not tolerated no further iteration
    /// or step of the batch starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_failures: Option<Limit>,
    /// How many executions of this step run at the same time in the whole
    /// run (`execution.md`, section 5.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_limit: Option<Limit>,
    /// The guard, of the type `bool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<Expr>,
    /// The title, of the type `string`.
    pub title: Expr,
    /// The policies, in the order of the source.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policies: Vec<Policy>,
    /// The target of the group. Without it, the group has the target of the
    /// scope that holds it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<On>,
    /// The `values` blocks and the settings of the sessions of the group,
    /// then its steps; its sessions, its handlers and its output.
    pub steps: Sequence,
    /// `deferHandlers: true`: the scope around the step runs the handlers
    /// of the group (`language.md`, section 27.8).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub defer_handlers: bool,
    /// The hooks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Hooks>,
}

/// A `match` step: it runs the steps of one case (`execution.md`, section
/// 7). It has no guard, no repetition, no policy and no hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchStep {
    /// The word `match`.
    pub at: Pos,
    /// The symbols of the `@tags` before the step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    /// The record type of the result: the common fields, and the field
    /// `output` if a case has an output.
    pub result_type: Type,
    /// The variable after `as`, of the kind [`VarKind::Result`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<VarId>,
    /// The subject, of the type `string`, `int` or `bool`. If no case fits
    /// and there is no fallback, the step fails with `RCL4010` here.
    pub subject: Expr,
    /// The cases in the order of the source. The first case with a pattern
    /// equal to the subject runs.
    pub cases: Vec<MatchCase>,
    /// The steps of `else`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Sequence>,
}

/// A case of a [`MatchStep`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchCase {
    /// The patterns, of the type of the subject. No pattern occurs twice in
    /// one step.
    pub patterns: Vec<MatchPattern>,
    /// The steps and the output of the case.
    pub steps: Sequence,
}

/// A `values` block. Its entries are evaluated in their order and published
/// together after the last one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Values {
    /// The word `values`.
    pub at: Pos,
    /// The entries in the order of evaluation: an entry stands after every
    /// entry of the block that it reads. Entries that do not depend on each
    /// other keep the order of the source.
    pub entries: Vec<Entry>,
}

/// A template's identity survives import aliases and sharing across files.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateId {
    /// The file that declares the template.
    pub file: Arc<str>,
    /// The name in that file.
    pub name: String,
}

/// A reusable expression with a private frame. Parameters occupy the
/// first slots, in declaration order. Local values follow them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// The template's name, qualified by its declaring file.
    pub id: TemplateId,
    /// Position of its name.
    pub at: Pos,
    /// The local variables, indexed from zero for each template.
    pub variables: Vec<Variable>,
    /// The parameters, which are the first variables, in the order of
    /// their declarations. The arguments are bound first, then the defaults
    /// of the other parameters in the order of the list, each after the
    /// defaults of the unbound parameters that it reads.
    pub params: Vec<Param>,
    /// The values and the texts of the sections, each after those that it
    /// reads.
    pub bindings: Vec<Entry>,
    /// The result after the bindings are evaluated.
    pub body: Expr,
}

impl Template {
    /// Number of leading slots that accept arguments.
    pub fn param_count(&self) -> usize {
        self.params.len()
    }
}

/// One argument of a template call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateArg {
    /// The parameter's slot in the template frame.
    pub slot: VarId,
    /// The expression in the caller's frame.
    pub value: Expr,
}

/// A checked test. Tests are separate from the plan of the scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateTest {
    /// Position of the `test` keyword.
    pub at: Pos,
    /// The test name, unique within its file.
    pub name: String,
    /// The implicit render call.
    pub actual: Expr,
    /// The expected result, checked against the type of the template.
    pub expect: Expr,
}

/// An entry of a `values` block or a binding of a template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// The variable.
    pub var: VarId,
    /// The value.
    pub value: Expr,
}

/// A collection evaluated once, with bindings local to one iteration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Each {
    /// A list or map in the enclosing scope.
    pub source: Expr,
    /// An optional list index or map key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<VarId>,
    /// The element of the list or value of the map.
    pub element: VarId,
}

/// A form of an operation that the operation with its arguments cannot say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form {
    /// `probe`, a form of `core/exec`: it only reads, it accepts every exit
    /// code, and its result has the field `ok`, true for the exit code 0
    /// and missing without an exit code (`operations.md`, section 3.8). It
    /// binds neither `readOnly` nor `okCodes`.
    Probe,
}

/// An invocation of an operation.
///
/// Evaluate the collection, `concurrency` and `max_failures` first, if
/// present. For each iteration, evaluate the guard, then the title, the
/// policies other than `changedWhen` and `failedWhen`, and the arguments
/// (`execution.md`, section 2). Try the operation; after a try, evaluate
/// `failedWhen`, and after a try that succeeded `changedWhen` and the
/// output. Notify the handlers after a success with `changed: true`, then
/// run the hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    /// The operation by its contract: the name of the contract file, a
    /// slash, and the name of the operation, such as `core/exec`. A backend
    /// maps this name to its own code (constraint B4). Empty for a module
    /// invocation. `sh` and `probe` are forms of `exec`, and the plan names
    /// `core/exec` for both (`operations.md`, sections 3.7 and 3.8): a step
    /// with `sh` holds the arguments of the `exec` that performs it, and
    /// nothing else tells it from an `exec`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub contract: String,
    /// The form of the operation, if it needs more than the operation with
    /// its arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<Form>,
    /// The module of a module invocation. Exactly one of `contract` and
    /// `module` is given. Each argument names a parameter of the module.
    /// An argument whose value is missing leaves its parameter unbound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<Invoked>,
    /// The first word of the head, also if it is a session.
    pub at: Pos,
    /// The symbols of the `@tags` before the invocation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<Tag>,
    /// The session that the step names before its head, which is its
    /// target. Without it, the step works on the target of its scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<SessionId>,
    /// The record type of a single result, with the field `output` if the
    /// operation has an output.
    pub result_type: Type,
    /// The variable after `as`, of the kind [`VarKind::Result`]. For a
    /// repeated operation it holds the aggregate with `iterations` and,
    /// if the step has an output, `items`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<VarId>,
    /// The variable `result` that the output, `changedWhen` and
    /// `failedWhen` read, of the kind [`VarKind::ResultBinding`]: the
    /// result of the try. Its type is the result without the field
    /// `output`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<VarId>,
    /// The collection and its bindings for a repeated operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub each: Option<Each>,
    /// How many iterations of a repeated operation run at the same time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrency: Option<Limit>,
    /// After how many iterations that failed without being tolerated no
    /// further iteration starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_failures: Option<Limit>,
    /// How many executions of this step run at the same time in the whole
    /// run (`execution.md`, section 5.4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_limit: Option<Limit>,
    /// The guard, of the type `bool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<Expr>,
    /// The title, of the type `string`: what the operation does, for the
    /// person who watches the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<Expr>,
    /// The policies, in the order of the source.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policies: Vec<Policy>,
    /// The arguments that the invocation binds, in the order of the
    /// source; the primary argument is the first. The arguments that it
    /// leaves to the defaults of the contract follow, at the position of
    /// the operation. An argument that is not here has no value.
    pub args: Vec<Arg>,
    /// The secrets of a module invocation that `using` binds, each by the
    /// name of a secret of the module, in the order of the source. Each
    /// value is protected (`secrets.md`, section 6).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub using: Vec<Arg>,
    /// The sessions that `using` binds: one for each required session of
    /// the module, in the order of their declarations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sessions: Vec<Bound>,
    /// The fields of the result that are sensitive, in the order of the
    /// result type: an event reports no piece of the output of a process for
    /// such a field, and the value of the field is redacted wherever it
    /// would be shown (`secrets.md`, sections 3 and 7). `sensitive: true`
    /// names `output` last when the result has no such field: the name then
    /// hides the diff of a dry run (`operations.md`, section 4.5).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sensitive: Vec<String>,
    /// `sensitive: true`: nothing shows the arguments of the step and the key
    /// of its iteration, and nothing shows those of the steps inside a module
    /// (`secrets.md`, section 7.1).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    /// The output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Expr>,
    /// The handlers that the step notifies, in the order of the source.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notify: Vec<Notify>,
    /// `deferHandlers: true`: the scope around the step runs the handlers
    /// of the module (`language.md`, section 27.8).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub defer_handlers: bool,
    /// The hooks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Hooks>,
}

/// An argument of an operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arg {
    /// The name of the argument in the contract.
    pub name: String,
    /// The first character of the value. A value outside the limits of the
    /// contract fails here.
    pub at: Pos,
    /// The value.
    pub value: Expr,
}

/// The checked scalar of a match pattern. A pattern cannot read a name
/// or evaluate a function.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MatchPattern {
    /// A signed integer, including its sign.
    Int(i64),
    /// A string after decoding escapes.
    String(String),
    /// A Boolean literal.
    Bool(bool),
}

impl MatchPattern {
    /// The one subject type this pattern can match.
    pub fn ty(&self) -> Type {
        match self {
            Self::Int(_) => Type::Int,
            Self::String(_) => Type::String,
            Self::Bool(_) => Type::Bool,
        }
    }
}

/// A group of alternatives with a single lazily evaluated value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchArm {
    /// One or more scalar alternatives. The optional final fallback has none.
    pub patterns: Vec<MatchPattern>,
    /// The expression of the arm in the caller's frame.
    pub value: Expr,
}

/// An expression: a tree of nodes, each with its type and its position.
///
/// In JSON a node is one object: `type`, `at`, `kind`, then the fields of
/// the kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expr {
    /// The type of the value.
    #[serde(rename = "type")]
    pub ty: Type,
    /// The position of an error of the evaluation of this node: an
    /// operator for an operator, the first character for every other node.
    pub at: Pos,
    /// Whether the value can be shown. An error of the evaluation of a node
    /// that is not public quotes no value (`secrets.md`, section 7).
    #[serde(default, skip_serializing_if = "Level::is_public")]
    pub level: Level,
    /// What the node computes.
    #[serde(flatten)]
    pub kind: ExprKind,
}

impl Expr {
    /// The operands of the node, in the order of their evaluation.
    pub fn children(&self) -> Vec<&Expr> {
        let mut out = Vec::new();
        match &self.kind {
            ExprKind::Null
            | ExprKind::Missing
            | ExprKind::Bytes { .. }
            | ExprKind::Datetime { .. }
            | ExprKind::Resource { .. }
            | ExprKind::String { .. }
            | ExprKind::Float { .. }
            | ExprKind::Duration { .. }
            | ExprKind::Int { .. }
            | ExprKind::Bool { .. }
            | ExprKind::Var { .. } => {}
            ExprKind::Narrow { value, .. } | ExprKind::Widen { value } => out.push(&**value),
            ExprKind::Parse { text } | ExprKind::Line { text } => out.push(text),
            ExprKind::Neg { operand }
            | ExprKind::Test { operand, .. }
            | ExprKind::Not { operand } => out.push(operand),
            ExprKind::Field { base, .. } => out.push(base),
            ExprKind::Record { fields, .. } => out.extend(fields),
            ExprKind::Call { args, .. } => out.extend(args),
            ExprKind::Render { args, .. } => out.extend(args.iter().map(|a| &a.value)),
            ExprKind::Binary { left, right, .. } => out.extend([&**left, &**right]),
            ExprKind::List { items } => out.extend(items),
            ExprKind::Conditional {
                condition,
                value,
                fallback,
            } => out.extend([&**condition, &**value, &**fallback]),
            ExprKind::Match { subject, arms, .. } => {
                out.push(subject);
                out.extend(arms.iter().map(|a| &a.value));
            }
            ExprKind::Collect {
                source,
                when,
                key,
                item,
                ..
            } => {
                out.push(source);
                out.extend(when.as_deref());
                out.extend(key.as_deref());
                out.push(item);
            }
            ExprKind::Map { entries } => {
                for entry in entries {
                    out.extend([&entry.key, &entry.value]);
                }
            }
            ExprKind::Text { parts } | ExprKind::Block { parts, .. } => out.extend(parts),
            ExprKind::Command { words } => out.extend(words.iter().map(|w| &w.value)),
        }
        out
    }

    /// The operands of the node, as [`Expr::children`], to change them.
    pub fn children_mut(&mut self) -> Vec<&mut Expr> {
        let mut out = Vec::new();
        match &mut self.kind {
            ExprKind::Null
            | ExprKind::Missing
            | ExprKind::Bytes { .. }
            | ExprKind::Datetime { .. }
            | ExprKind::Resource { .. }
            | ExprKind::String { .. }
            | ExprKind::Float { .. }
            | ExprKind::Duration { .. }
            | ExprKind::Int { .. }
            | ExprKind::Bool { .. }
            | ExprKind::Var { .. } => {}
            ExprKind::Narrow { value, .. } | ExprKind::Widen { value } => out.push(&mut **value),
            ExprKind::Parse { text } | ExprKind::Line { text } => out.push(text),
            ExprKind::Neg { operand }
            | ExprKind::Test { operand, .. }
            | ExprKind::Not { operand } => out.push(operand),
            ExprKind::Field { base, .. } => out.push(base),
            ExprKind::Record { fields, .. } => out.extend(fields),
            ExprKind::Call { args, .. } => out.extend(args),
            ExprKind::Render { args, .. } => out.extend(args.iter_mut().map(|a| &mut a.value)),
            ExprKind::Binary { left, right, .. } => out.extend([&mut **left, &mut **right]),
            ExprKind::List { items } => out.extend(items),
            ExprKind::Conditional {
                condition,
                value,
                fallback,
            } => out.extend([&mut **condition, &mut **value, &mut **fallback]),
            ExprKind::Match { subject, arms, .. } => {
                out.push(subject);
                out.extend(arms.iter_mut().map(|a| &mut a.value));
            }
            ExprKind::Collect {
                source,
                when,
                key,
                item,
                ..
            } => {
                out.push(source);
                out.extend(when.as_deref_mut());
                out.extend(key.as_deref_mut());
                out.push(item);
            }
            ExprKind::Map { entries } => {
                for entry in entries {
                    out.extend([&mut entry.key, &mut entry.value]);
                }
            }
            ExprKind::Text { parts } | ExprKind::Block { parts, .. } => out.extend(parts),
            ExprKind::Command { words } => out.extend(words.iter_mut().map(|w| &mut w.value)),
        }
        out
    }
}

/// The kinds of expression nodes. The operands of a node are evaluated in
/// the order of its fields and, in a list, in the order of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExprKind {
    /// An explicit null, distinct from an absent binding.
    Null,
    /// The absent result of a constant lookup. Keep its declared
    /// value type for any later presence check or fallback.
    Missing,
    /// The result of a constant binary conversion. No UTF-8 is required.
    Bytes {
        /// The exact octets, including embedded zeros.
        value: Vec<u8>,
    },
    /// A UTC instant computed during checking.
    Datetime {
        /// Whole seconds since the Unix epoch, rounded down.
        seconds: i64,
        /// Fraction of that second in nanoseconds.
        nanos: u32,
    },
    /// A reference known to be present, non-null or of a tested type in its branch.
    /// A change of record layout requires a view of the tested fields.
    Narrow {
        /// Whether the guard established presence, independent of nullability.
        present: bool,
        /// The unchanged reference with its declared type.
        value: Box<Expr>,
    },
    /// Assignment to a wider type. Records can change layout or become
    /// maps at `any` positions. No field default or scalar conversion applies.
    Widen {
        /// The unchanged value at its original type.
        value: Box<Expr>,
    },
    /// A read of an immutable asset. Only the logical path belongs here.
    Resource {
        /// Entry of [Plan::resources] with the size and digest.
        path: String,
    },
    /// A record with its supplied fields and any applied defaults.
    Record {
        /// Values in source order, which is also the order of evaluation.
        fields: Vec<Expr>,
        /// The field index in the record type for each value. Omit this
        /// array for consecutive indices starting at zero. Unused slots
        /// belong to omitted optional fields and remain Missing.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        field_indices: Vec<u32>,
        /// Whether a dry run judges each field on its own, as an entry of
        /// `outputs`: a field that reads an unknown value is unknown, and
        /// the others keep their values (dry-run.md, section 3.3).
        #[serde(default, skip_serializing_if = "is_false")]
        apart: bool,
    },
    /// A call to an eager standard function without explicit type arguments.
    Call {
        /// Name of the function in the contract.
        function: String,
        /// Arguments in source order, followed by any applied defaults.
        args: Vec<Expr>,
        /// The parameter index of each argument. Empty means identity.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        argument_indices: Vec<u32>,
    },
    /// A template invocation. Arguments stay in source order.
    Render {
        /// The template in its declaring file.
        target: TemplateId,
        /// Each argument with its slot in the callee.
        args: Vec<TemplateArg>,
    },
    /// A string.
    String {
        /// The text.
        value: String,
    },
    /// A finite binary64 literal.
    Float {
        /// The exact bit pattern, independent of JSON decimal parsing.
        bits: u64,
    },
    /// A duration literal.
    Duration {
        /// Nanoseconds, after exact decimal conversion.
        nanos: i64,
    },
    /// An integer.
    Int {
        /// The number.
        value: i64,
    },
    /// `true` or `false`.
    Bool {
        /// The truth value.
        value: bool,
    },
    /// The value of a variable.
    Var {
        /// The variable.
        var: VarId,
    },
    /// A field of a record.
    Field {
        /// The record.
        base: Box<Expr>,
        /// The name of the field.
        name: String,
        /// The index of the field in its [`RecordType`].
        index: u32,
    },
    /// `parse[T](text)`. The type of the expression is the requested scalar type.
    Parse {
        /// The checked string argument.
        text: Box<Expr>,
    },
    /// A string that a template inserts beside other text of a line. A line
    /// feed or a carriage return in it is `RCL4014`, at the dollar sign.
    Line {
        /// The string to insert.
        text: Box<Expr>,
    },
    /// `-operand`, with checked signed negation.
    Neg {
        /// The number or duration to negate.
        operand: Box<Expr>,
    },
    /// Test the presence or nullness of a single value.
    Test {
        /// The test specified by the source.
        test: PresenceTest,
        /// The operand can be missing or null.
        operand: Box<Expr>,
    },
    /// `not operand`.
    Not {
        /// The operand, of the type `bool`.
        operand: Box<Expr>,
    },
    /// An operator with two operands. `and` and `or` evaluate the right
    /// operand only if the left one does not decide the result.
    Binary {
        /// The operator.
        op: BinaryOp,
        /// The left operand.
        left: Box<Expr>,
        /// The right operand.
        right: Box<Expr>,
    },
    /// A list display.
    List {
        /// The elements.
        items: Vec<Expr>,
    },
    /// Evaluate the condition first, then exactly one branch.
    Conditional {
        /// A present boolean.
        condition: Box<Expr>,
        /// The result when the condition is true.
        value: Box<Expr>,
        /// The result when the condition is false.
        fallback: Box<Expr>,
    },
    /// Evaluate the subject once and the chosen arm only.
    Match {
        /// The checked subject.
        subject: Box<Expr>,
        /// A short name for the subject in a diagnostic.
        label: String,
        /// Cases in source order. The fallback, if present, comes last.
        arms: Vec<MatchArm>,
    },
    /// A list or map built by visiting a collection in a child frame.
    Collect {
        /// The collection, evaluated once in the enclosing frame.
        source: Box<Expr>,
        /// The optional first variable, bound to the index or map key.
        first: Option<VarId>,
        /// The element variable.
        element: VarId,
        /// The optional guard, evaluated in the child frame.
        when: Option<Box<Expr>>,
        /// The optional output map key, evaluated after the guard.
        key: Option<Box<Expr>>,
        /// The output element, evaluated after the key.
        item: Box<Expr>,
    },
    /// A block of fields that builds a map. For each entry, in the order
    /// of the source, the key is evaluated and then the value. The map
    /// orders them by key. Two entries whose keys are equal when the
    /// scenario runs are the error `RCL4007` at the position of the second
    /// key.
    Map {
        /// The entries in the order of the source. No two keys are equal
        /// constants.
        entries: Vec<MapEntry>,
    },
    /// A string with insertions: the text forms of the parts, joined. A
    /// part of the type `string` is its text, an `int` its decimal digits,
    /// and a `bool` `true` or `false`.
    Text {
        /// The parts in their order: [`ExprKind::String`] nodes for the
        /// characters of the literal, other nodes for the insertions.
        parts: Vec<Expr>,
    },
    /// A formatted block with whole-line list insertions.
    Block {
        /// Scalar text and list values in their source order.
        parts: Vec<Expr>,
        /// Rows identifying the list values among the parts.
        fragments: Vec<BlockFragment>,
    },
    /// A command line that the checker split into words. Its type is
    /// `list[string]`.
    Command {
        /// The words in their order.
        words: Vec<Word>,
    },
}

/// One whole-line list insertion in a formatted block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockFragment {
    /// Index of the list in the block parts.
    pub index: u32,
    /// Spaces beyond the block margin before the insertion.
    pub indent: String,
    /// Whether the source line keeps a line feed.
    pub line_feed: bool,
    /// Whether the part after the list is the separator of the section
    /// that the insertion names directly (language.md, section 22.3).
    /// Without one the texts are joined with a line feed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub separator: bool,
}

/// A predicate on presence, nullability or the complete type of a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceTest {
    /// True only when the value is absent.
    Missing,
    /// True for every supplied value, including null.
    Present,
    /// True only for an explicit null.
    Null,
    /// True for a present value other than null.
    HasValue,
    /// True for a present value that has the given type.
    Is(Type),
}

/// An operator of [`ExprKind::Binary`]. It names one signature: `add` adds
/// two integers and `concat` joins two strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinaryOp {
    /// `default(a, b)`, evaluating b only when a is missing.
    Default,
    /// `a ?? b`, evaluating b only when a is missing or null.
    Coalesce,
    /// `a or b`, for two `bool`.
    Or,
    /// `a and b`, for two `bool`.
    And,
    /// `a == b`, for two values of one type, one of them maybe nullable.
    Eq,
    /// `a != b`, as `Eq`.
    Ne,
    /// `a < b` for operands of one ordered type.
    Lt,
    /// `a <= b` for operands of one ordered type.
    Le,
    /// `a > b` for operands of one ordered type.
    Gt,
    /// `a >= b` for operands of one ordered type.
    Ge,
    /// `xs[i]`, for a list and a zero-based integer index.
    ListIndex,
    /// `m[key]`, for a map and a string key. The result can be missing.
    MapIndex,
    /// `v.name` or `v[key]` on dynamic data, including missing parents.
    AnyField,
    /// `v[i]` on dynamic data. An out-of-range index yields Missing.
    AnyIndex,
    /// `x in xs`, for an element and a list.
    InList,
    /// `key in m`, for a string key and a map.
    InMap,
    /// `a - b`, for two `int`.
    Sub,
    /// `a / b`, for two `int`, rounded toward zero.
    Div,
    /// `a % b`, for two `int`, with the sign of the dividend.
    Rem,
    /// `a + b`, for two `int`.
    Add,
    /// `a * b`, for two `int`.
    Mul,
    /// `a + b`, for two `string`.
    Concat,
    /// `float + float` gives a `float`.
    FloatAdd,
    /// `float - float` gives a `float`.
    FloatSub,
    /// `float * float` gives a `float`.
    FloatMul,
    /// `float / float` gives a `float`.
    FloatDiv,
    /// `duration + duration` gives a `duration`.
    DurationAdd,
    /// `duration - duration` gives a `duration`.
    DurationSub,
    /// `duration * int` gives a `duration`.
    DurationMul,
    /// `int * duration` gives a `duration`.
    ScaleDuration,
    /// `duration / int` gives a `duration`.
    DurationDiv,
    /// `duration / duration` gives a `int`.
    DurationRatio,
    /// `datetime + duration` gives a `datetime`.
    DatetimeAdd,
    /// `duration + datetime` gives a `datetime`.
    ShiftDatetime,
    /// `datetime - duration` gives a `datetime`.
    DatetimeSub,
    /// `datetime - datetime` gives a `duration`.
    DatetimeDiff,
}

impl BinaryOp {
    /// Operand and result types for one arithmetic signature (section 8.5).
    /// The checker selects a signature and the plan checks it independently.
    pub fn arithmetic(self) -> Option<(Type, Type, Type)> {
        use Type::{Datetime, Duration, Float, Int, String};
        Some(match self {
            Self::Add | Self::Sub | Self::Mul | Self::Div | Self::Rem => (Int, Int, Int),
            Self::Concat => (String, String, String),
            Self::FloatAdd | Self::FloatSub | Self::FloatMul | Self::FloatDiv => {
                (Float, Float, Float)
            }
            Self::DurationAdd | Self::DurationSub => (Duration, Duration, Duration),
            Self::DurationMul | Self::DurationDiv => (Duration, Int, Duration),
            Self::ScaleDuration => (Int, Duration, Duration),
            Self::DurationRatio => (Duration, Duration, Int),
            Self::DatetimeAdd | Self::DatetimeSub => (Datetime, Duration, Datetime),
            Self::ShiftDatetime => (Duration, Datetime, Datetime),
            Self::DatetimeDiff => (Datetime, Datetime, Duration),
            _ => return None,
        })
    }
}

/// An entry of [`ExprKind::Map`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapEntry {
    /// The key: an expression of the type `string`. Its position is the
    /// position of the key in the source: a string literal, a name, or an
    /// expression in parentheses (language.md, section 11.2).
    pub key: Expr,
    /// The value.
    pub value: Expr,
}

/// A word of [`ExprKind::Command`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Word {
    /// Whether the value is a list whose elements are words, one for each
    /// element and none for an empty list. Otherwise the value is one word.
    #[serde(default, skip_serializing_if = "is_false")]
    pub spread: bool,
    /// The word, of the type `string`, or the list, of the type
    /// `list[string]`.
    pub value: Expr,
}

/// An option of the command line of the entry scenario.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CliOption {
    /// The parameter, a variable of the kind [`VarKind::Param`]. Its name,
    /// its type and its default come from there.
    pub param: VarId,
    /// The name of the option, without `--`.
    pub option: String,
    /// Whether the parameter is primary: a positional argument binds it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub primary: bool,
    /// The documentation comment of the parameter, for the help text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// The spelling of the default expression, including any parentheses.
    /// The expression in the scenario still determines the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_text: Option<String>,
}

/// A position in a source file: the name of the file, a line and a column,
/// both counted from 1, the column in code points (`values.md`, section
/// 17). In JSON it is the text `file:line:column`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pos {
    /// The name of the file, one of [`Plan::files`].
    pub file: Arc<str>,
    /// The line.
    pub line: u32,
    /// The column.
    pub column: u32,
}

impl Pos {
    /// The position in `file` at `line` and `column`.
    pub fn new(file: impl Into<Arc<str>>, line: u32, column: u32) -> Pos {
        Pos {
            file: file.into(),
            line,
            column,
        }
    }
}

impl From<&rcl_diag::Position> for Pos {
    /// The position without its offset, which a plan does not hold.
    fn from(p: &rcl_diag::Position) -> Pos {
        Pos {
            file: p.file.clone(),
            line: p.line,
            column: p.column,
        }
    }
}

impl fmt::Display for Pos {
    /// Writes `file:line:column`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

/// The error of reading a text that is not a position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadPos(pub String);

impl fmt::Display for BadPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a position file:line:column", self.0)
    }
}

impl std::error::Error for BadPos {}

impl FromStr for Pos {
    type Err = BadPos;

    /// Reads `file:line:column`. The name of the file can hold a colon.
    fn from_str(s: &str) -> Result<Pos, BadPos> {
        let bad = || BadPos(s.to_owned());
        let mut parts = s.rsplitn(3, ':');
        let column = number(parts.next()).ok_or_else(bad)?;
        let line = number(parts.next()).ok_or_else(bad)?;
        let file = parts.next().filter(|f| !f.is_empty()).ok_or_else(bad)?;
        Ok(Pos::new(file, line, column))
    }
}

/// A number from 1 in decimal digits without a leading zero.
fn number(text: Option<&str>) -> Option<u32> {
    let text = text?;
    if text.starts_with('0') || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

impl Serialize for Pos {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Pos {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Pos, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The error of reading a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid plan: {}", self.0)
    }
}

impl std::error::Error for Error {}

impl Plan {
    /// The JSON form of the plan, with a line feed at its end.
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).expect("a plan has a JSON form");
        text.push('\n');
        text
    }

    /// Reads the JSON form of a plan and checks it with
    /// [`validate`](Plan::validate).
    ///
    /// # Errors
    ///
    /// If the text is not the JSON form of a plan of [`VERSION`], or if the
    /// plan is not valid.
    pub fn from_json(text: &str) -> Result<Plan, Error> {
        let plan: Plan = serde_json::from_str(text).map_err(|e| Error(e.to_string()))?;
        plan.validate()?;
        Ok(plan)
    }

    /// The path of the scenario that the user runs. For a run over an
    /// inventory it is the scenario inside the wrapper, because the wrapper
    /// is no file of the project.
    pub fn entry(&self) -> Option<&str> {
        let module = |hosts: &Hosts| self.modules.get(*hosts.modules.first()? as usize);
        let file = match self.hosts.as_ref().and_then(module) {
            Some(module) => &module.scenario.file,
            None => &**self.files.first()?,
        };
        Some(made_from(file))
    }

    /// The variable with the identifier `id`.
    ///
    /// # Panics
    ///
    /// If the plan has no such variable. A valid plan has every variable
    /// that it refers to.
    pub fn var(&self, id: VarId) -> &Variable {
        &self.variables[id as usize]
    }

    /// Metadata for a normalized resource path in this plan.
    pub fn resource(&self, path: &str) -> Option<&Resource> {
        self.resources
            .binary_search_by(|r| r.path.as_str().cmp(path))
            .ok()
            .map(|i| &self.resources[i])
    }

    /// The record type with the name `name`, if the plan has it.
    pub fn record(&self, name: &str) -> Option<&RecordType> {
        self.types.iter().find(|t| t.name == name)
    }

    /// Checks what the types of Rust do not hold: the version; that every
    /// position names a file of the plan; that the identifier of every
    /// variable is its index, and that every reference names a variable
    /// that exists; that every record type has a name of its own, and that
    /// every type names a record type of the plan; that every field that an
    /// expression reads exists at its index with its name; that every
    /// option of the command line names a parameter, and no option occurs
    /// twice; that no expression and no variable has a lower level than the
    /// parts of its value (`secrets.md`, sections 2 and 3).
    ///
    /// It does not check the types of expressions against each other. That
    /// is the work of the checker.
    ///
    /// # Errors
    ///
    /// The first problem that it finds.
    pub fn validate(&self) -> Result<(), Error> {
        Validator::new(self)?.plan()?;
        level::check(self)
    }

    /// Check the expressions of the selected tests in an empty frame.
    /// They may render templates of the project but read no scenario slot.
    ///
    /// # Errors
    ///
    /// Report invalid calls, mismatched expectations, missing positions
    /// and duplicate test names before generating a test program.
    pub fn validate_tests(&self, tests: &[TemplateTest]) -> Result<(), Error> {
        let mut validator = Validator::new(self)?;
        validator.variables = &[];
        let mut names = BTreeSet::new();
        for test in tests {
            validator.pos(&test.at)?;
            if test.at.file != self.scenario.file
                || !names.insert(&test.name)
                || !matches!(test.actual.kind, ExprKind::Render { .. })
                || test.actual.ty != test.expect.ty
            {
                return Err(Error(format!(
                    "{} is not a valid test of the entry file",
                    test.at
                )));
            }
            validator.expr(&test.actual)?;
            validator.expr(&test.expect)?;
        }
        Ok(())
    }
}

/// Every handler of the steps and of the handlers once, by its identifier.
fn collect_handlers(
    steps: &[Step],
    handlers: &[Handler],
    ids: &mut BTreeSet<HandlerId>,
) -> Result<(), Error> {
    for handler in handlers {
        if !ids.insert(handler.id) {
            return Err(Error(format!(
                "{} has the identifier of another handler",
                handler.at
            )));
        }
        collect_handlers(&handler.steps.steps, &handler.steps.handlers, ids)?;
    }
    for step in steps {
        for seq in step.sequences() {
            collect_handlers(&seq.steps, &seq.handlers, ids)?;
        }
    }
    Ok(())
}

struct Validator<'a> {
    plan: &'a Plan,
    variables: &'a [Variable],
    handlers: BTreeSet<HandlerId>,
    templates: BTreeMap<&'a TemplateId, &'a Template>,
    files: BTreeSet<&'a str>,
    records: BTreeMap<&'a str, &'a RecordType>,
}

macro_rules! fail {
    ($($arg:tt)*) => {
        return Err(Error(format!($($arg)*)))
    };
}

impl<'a> Validator<'a> {
    fn new(plan: &'a Plan) -> Result<Validator<'a>, Error> {
        if plan.version != VERSION {
            fail!("version {} is not {VERSION}", plan.version);
        }
        let mut files = BTreeSet::new();
        for file in &plan.files {
            if file.is_empty() || !files.insert(&**file) {
                fail!("the file {file:?} is empty or listed twice");
            }
        }
        let mut records = BTreeMap::new();
        for (i, record) in plan.types.iter().enumerate() {
            if Type::from_str(&record.name) != Ok(Type::Record(record.name.clone())) {
                fail!("{:?} is no name of a record type", record.name);
            }
            if records.insert(&*record.name, record).is_some() {
                fail!("the record type {:?} is declared twice", record.name);
            }
            let mut fields = BTreeSet::new();
            for field in &record.fields {
                if !fields.insert(&field.name) {
                    fail!(
                        "the record type {:?} declares field {:?} twice",
                        record.name,
                        field.name
                    );
                }
            }
            if i > 0 && plan.types[i - 1].name > record.name {
                fail!(
                    "the record type {:?} is out of the order of names",
                    record.name
                );
            }
        }
        let mut templates = BTreeMap::new();
        for t in &plan.templates {
            if templates.insert(&t.id, t).is_some() {
                fail!("{} declares {} twice", t.at, t.id.name);
            }
        }
        Ok(Validator {
            plan,
            variables: &plan.variables,
            handlers: BTreeSet::new(),
            templates,
            files,
            records,
        })
    }

    fn plan(mut self) -> Result<(), Error> {
        let plan = self.plan;
        for template in &plan.templates {
            self.variables = &template.variables;
            self.template(template)?;
        }
        self.variables = &plan.variables;
        for files in [&plan.resources, &plan.sources] {
            for (i, file) in files.iter().enumerate() {
                let hex = file.sha256.len() == 64
                    && file
                        .sha256
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
                if !hex {
                    fail!("the file {:?} has no digest", file.path);
                }
                if i > 0 && files[i - 1].path >= file.path {
                    fail!("the file {:?} is listed twice or out of order", file.path);
                }
            }
        }
        for record in &plan.types {
            for field in &record.fields {
                self.ty(&field.ty)?;
                if let Some(value) = &field.default
                    && (field.optional
                        || !value.fits(&field.ty, &|name| self.records.get(name).copied()))
                {
                    fail!("invalid default for field {}.{}", record.name, field.name);
                }
            }
        }
        for (index, module) in plan.modules.iter().enumerate() {
            if module.id as usize != index {
                fail!(
                    "the module at index {index} has the identifier {}",
                    module.id
                );
            }
            self.variables = &module.variables;
            self.scenario(&module.scenario)?;
        }
        self.variables = &plan.variables;
        let defaults = self.scenario(&plan.scenario)?;
        let mut options = BTreeSet::new();
        for option in &plan.command_line {
            self.var_of(option.param, VarKind::Param)?;
            if defaults.contains(&option.param) != option.default_text.is_some() {
                fail!(
                    "the default of {:?} disagrees with its help text",
                    option.option
                );
            }
            if !options.insert(&option.option) {
                fail!("the option {:?} occurs twice", option.option);
            }
        }
        if let Some(hosts) = &plan.hosts {
            self.hosts(hosts, &plan.modules)?;
        }
        if !plan.tags.is_sorted_by(|a, b| a < b) {
            fail!("the tags of the plan are not in ascending order");
        }
        for tag in plan.written_tags() {
            if plan.tags.binary_search(&tag.name).is_err() {
                fail!("{}: the plan has no tag {:?}", tag.at, tag.name);
            }
        }
        Ok(())
    }

    /// The origins name parameters and secrets of the wrapper, and the
    /// command line parameters of its module.
    fn hosts(&mut self, hosts: &Hosts, modules: &'a [Module]) -> Result<(), Error> {
        for (&var, origin) in &hosts.origins {
            let kind = match origin {
                Origin::Prompt(_) => VarKind::Secret,
                _ => VarKind::Param,
            };
            self.var_of(var, kind)?;
        }
        if hosts.modules.is_empty() {
            fail!("the wrapper runs no module");
        }
        for id in &hosts.modules {
            if modules.get(*id as usize).is_none() {
                fail!("the wrapper runs the module {id}, which is not in the plan");
            }
        }
        for option in &hosts.command_line {
            let Some(place) = hosts.modules.iter().find(|id| **id == option.module) else {
                fail!(
                    "the wrapper runs no module {}, which has the option {:?}",
                    option.module,
                    option.option.option
                );
            };
            self.variables = &modules[*place as usize].variables;
            self.var_of(option.option.param, VarKind::Param)?;
        }
        Ok(())
    }

    /// A scenario with its variables in [`Validator::variables`]. Gives
    /// the parameters that have a default.
    fn scenario(&mut self, scenario: &Scenario) -> Result<BTreeSet<VarId>, Error> {
        for (index, var) in self.variables.iter().enumerate() {
            if var.id as usize != index {
                fail!(
                    "the variable at index {index} has the identifier {}",
                    var.id
                );
            }
            self.ty(&var.ty)?;
            self.pos(&var.at)?;
        }
        if !self.files.contains(&*scenario.file) {
            fail!(
                "the scenario names the file {:?}, which is not listed",
                scenario.file
            );
        }
        for session in &scenario.sessions {
            self.pos(&session.at)?;
        }
        session::validate(self.plan, scenario)?;
        let mut secrets = BTreeSet::new();
        for &Secret { var, .. } in &scenario.secrets {
            self.var_of(var, VarKind::Secret)?;
            if !matches!(self.var(var)?.ty, Type::String | Type::Bytes) || !secrets.insert(var) {
                fail!("the secret {var} is invalid");
            }
        }
        let defaults = self.params(&scenario.params)?;
        let mut handlers = BTreeSet::new();
        collect_handlers(&scenario.steps, &scenario.handlers, &mut handlers)?;
        self.handlers = handlers;
        for step in &scenario.steps {
            self.step(step, &[])?;
        }
        for handler in &scenario.handlers {
            self.handler(handler, &[])?;
        }
        if let Some(output) = &scenario.output {
            self.expr(output)?;
        }
        Ok(defaults)
    }

    /// Checks the parameters of a scenario or a template, and gives those
    /// with a default.
    fn params(&self, params: &[Param]) -> Result<BTreeSet<VarId>, Error> {
        let mut defaults = BTreeSet::new();
        for (index, param) in params.iter().enumerate() {
            self.var_of(param.var, VarKind::Param)?;
            if let Some(default) = &param.default {
                defaults.insert(param.var);
                self.expr(default)?;
            }
            let ordered = param.reads.windows(2).all(|w| w[0] < w[1]);
            let inside = param
                .reads
                .iter()
                .all(|&r| (r as usize) < params.len() && r as usize != index);
            if !ordered || !inside || (param.default.is_none() && !param.reads.is_empty()) {
                fail!(
                    "the parameter {} reads invalid parameters",
                    self.var(param.var)?.name
                );
            }
        }
        Ok(defaults)
    }

    fn template(&self, template: &Template) -> Result<(), Error> {
        self.pos(&template.at)?;
        if template.at.file != template.id.file {
            fail!("{} declares a template in another file", template.at);
        }
        let mut initialized = BTreeSet::new();
        let mut locals = false;
        for (i, var) in template.variables.iter().enumerate() {
            if var.id as usize != i
                || !matches!(var.kind, VarKind::Param | VarKind::Value | VarKind::Collect)
                || (locals && var.kind == VarKind::Param)
            {
                fail!("{} has an invalid template slot {i}", template.at);
            }
            self.ty(&var.ty)?;
            self.pos(&var.at)?;
            locals |= var.kind != VarKind::Param;
        }
        let slots = template.variables.iter().take(template.param_count());
        let count = |kind| template.variables.iter().filter(|v| v.kind == kind).count();
        if count(VarKind::Param) != template.param_count()
            || !slots
                .map(|v| v.id)
                .eq(template.params.iter().map(|p| p.var))
        {
            fail!("{} has invalid template parameters", template.at);
        }
        self.params(&template.params)?;
        for param in &template.params {
            if let Some(default) = &param.default
                && default.ty != self.var(param.var)?.ty
            {
                fail!("{} has an invalid template default", default.at);
            }
        }
        for entry in &template.bindings {
            let var = self.var(entry.var)?;
            if !initialized.insert(entry.var)
                || entry.value.ty != var.ty
                || var.kind != VarKind::Value
            {
                fail!(
                    "{} has an invalid template binding for {}",
                    entry.value.at,
                    var.name
                );
            }
            self.expr(&entry.value)?;
        }
        for var in &template.variables {
            if var.kind == VarKind::Value && !initialized.contains(&var.id) {
                fail!("{} has no initializer for {}", var.at, var.name);
            }
        }
        self.expr(&template.body)
    }

    fn render(
        &self,
        expr: &Expr,
        target: &TemplateId,
        args: &[TemplateArg],
        scope: &[VarId],
    ) -> Result<(), Error> {
        let Some(template) = self.templates.get(target) else {
            fail!("{} names an unknown template {}", expr.at, target.name);
        };
        if expr.ty != template.body.ty {
            fail!("{} has the wrong result type for {}", expr.at, target.name);
        }
        let mut supplied = BTreeSet::new();
        for arg in args {
            let Some(param) = template.variables.get(arg.slot as usize) else {
                fail!("{} names a missing parameter of {}", expr.at, target.name);
            };
            if param.kind != VarKind::Param
                || param.ty != arg.value.ty
                || !supplied.insert(arg.slot)
            {
                fail!("{} has an invalid argument for {}", expr.at, param.name);
            }
            self.expr_in(&arg.value, scope)?;
        }
        for param in &template.params {
            if param.default.is_none() && !supplied.contains(&param.var) {
                let name = &template.variables[param.var as usize].name;
                fail!("{} has no argument for {name}", expr.at);
            }
        }
        Ok(())
    }

    fn step(&self, step: &Step, scope: &[VarId]) -> Result<(), Error> {
        match step {
            Step::Values(values) => {
                self.pos(&values.at)?;
                for entry in &values.entries {
                    self.var_of(entry.var, VarKind::Value)?;
                    self.expr_in(&entry.value, scope)?;
                }
            }
            Step::Session(settings) => {
                for arg in &settings.args {
                    self.pos(&arg.at)?;
                    self.expr_in(&arg.value, scope)?;
                }
            }
            Step::Operation(op) => {
                // The output of a module gives `items` too.
                let mut output = op.output.as_ref().map(|o| &o.ty);
                match &op.module {
                    Some(invoked) if op.contract.is_empty() => {
                        let Some(module) = self.plan.modules.get(invoked.module as usize) else {
                            fail!("{} invokes an unknown module", op.at);
                        };
                        if invoked.name.is_empty() {
                            fail!("{} invokes a module without a name", op.at);
                        }
                        if let Some(timeout) = &invoked.timeout
                            && (!invoked.operation
                                || !matches!(timeout.kind, ExprKind::Duration { .. }))
                        {
                            fail!("{} has an invalid default deadline", op.at);
                        }
                        if invoked.once && !invoked.operation {
                            fail!("{} is performed once but is no operation", op.at);
                        }
                        if invoked.once && !module.scenario.params.is_empty() {
                            fail!("{} is performed once but takes parameters", op.at);
                        }
                        if let Some(manages) = &invoked.manages {
                            let known = |key: &String| module.param(key).is_some();
                            if !invoked.operation || !manages.key.iter().all(known) {
                                fail!("{} manages a thing that no parameter names", op.at);
                            }
                        }
                        output = output.or(module.scenario.output.as_ref().map(|o| &o.ty));
                    }
                    Some(_) => fail!("{} names both a module and an operation", op.at),
                    None if op
                        .contract
                        .split_once('/')
                        .is_some_and(|(c, n)| !c.is_empty() && !n.is_empty()) => {}
                    _ => fail!("{:?} is no name of an operation", op.contract),
                }
                if matches!(op.contract.as_str(), "core/sh" | "core/probe") {
                    fail!("{} names {}, a form of core/exec", op.at, op.contract);
                }
                if let Some(Form::Probe) = op.form
                    && (op.contract != "core/exec"
                        || op
                            .args
                            .iter()
                            .any(|a| matches!(a.name.as_str(), "readOnly" | "okCodes")))
                {
                    fail!("{} is no valid probe", op.at);
                }
                self.pos(&op.at)?;
                self.result_record(&op.at, &op.result_type)?;
                if let Some(result) = op.result {
                    self.var_of(result, VarKind::ResultBinding)?;
                }
                let inner = self.repetition(
                    &op.at,
                    op.name,
                    &op.result_type,
                    output,
                    op.each.as_ref(),
                    scope,
                )?;
                self.limits(
                    op.each.is_some(),
                    op.concurrency.as_ref(),
                    op.max_failures.as_ref(),
                    op.shared_limit.as_ref(),
                    &op.at,
                    scope,
                )?;
                for expr in [&op.guard, &op.title, &op.output].into_iter().flatten() {
                    self.expr_in(expr, &inner)?;
                }
                for policy in &op.policies {
                    self.policy(policy, false, &inner)?;
                }
                for arg in &op.args {
                    self.pos(&arg.at)?;
                    self.expr_in(&arg.value, &inner)?;
                }
                // The secrets of a module, and the sensitive fields of the
                // result in the order of the record.
                if !op.using.is_empty() && op.module.is_none() {
                    fail!("{} binds secrets of an operation", op.at);
                }
                for arg in &op.using {
                    self.pos(&arg.at)?;
                    self.expr_in(&arg.value, &inner)?;
                }
                for bound in &op.sessions {
                    self.pos(&bound.at)?;
                }
                let fields = op
                    .result_type
                    .record()
                    .and_then(|name| self.plan.record(name))
                    .map_or(&[][..], |record| &record.fields[..]);
                let mut rest = fields.iter();
                let without_output = !fields.iter().any(|f| f.name == "output");
                for (index, name) in op.sensitive.iter().enumerate() {
                    let last = index + 1 == op.sensitive.len();
                    if !(rest.any(|f| f.name == *name)
                        || name == "output" && last && without_output)
                    {
                        fail!(
                            "{} marks the field {name}, which the result does not have in this order",
                            op.at
                        );
                    }
                }
                for notify in &op.notify {
                    self.pos(&notify.at)?;
                    if !self.handlers.contains(&notify.handler) {
                        fail!("{} notifies an unknown handler", notify.at);
                    }
                }
                if let Some(hooks) = &op.hooks {
                    self.hooks(hooks, &inner)?;
                }
            }
            Step::Group(group) => {
                self.pos(&group.at)?;
                self.result_record(&group.at, &group.result_type)?;
                let output = group.steps.output.as_ref().map(|o| &o.ty);
                let inner = self.repetition(
                    &group.at,
                    group.name,
                    &group.result_type,
                    output,
                    group.each.as_ref(),
                    scope,
                )?;
                self.limits(
                    true,
                    group.concurrency.as_ref(),
                    group.max_failures.as_ref(),
                    group.shared_limit.as_ref(),
                    &group.at,
                    scope,
                )?;
                for expr in [&group.guard, &Some(group.title.clone())]
                    .into_iter()
                    .flatten()
                {
                    self.expr_in(expr, &inner)?;
                }
                for policy in &group.policies {
                    self.policy(policy, true, &inner)?;
                }
                if let Some(on) = &group.on {
                    self.pos(&on.at)?;
                }
                self.sequence(&group.steps, &inner)?;
                if let Some(hooks) = &group.hooks {
                    self.hooks(hooks, &inner)?;
                }
            }
            Step::Match(step) => {
                self.pos(&step.at)?;
                self.result_record(&step.at, &step.result_type)?;
                if let Some(name) = step.name {
                    self.var_of(name, VarKind::Result)?;
                }
                self.expr_in(&step.subject, scope)?;
                let mut seen = BTreeSet::new();
                for case in &step.cases {
                    if case.patterns.is_empty() {
                        fail!("{} has a case without a pattern", case.steps.at);
                    }
                    for pattern in &case.patterns {
                        if pattern.ty() != step.subject.ty || !seen.insert(pattern) {
                            fail!("{} has an invalid pattern {pattern:?}", case.steps.at);
                        }
                    }
                    self.sequence(&case.steps, scope)?;
                }
                if let Some(fallback) = &step.fallback {
                    self.sequence(fallback, scope)?;
                }
            }
        }
        Ok(())
    }

    /// The steps, the handlers and the output of a sequence.
    fn sequence(&self, seq: &Sequence, scope: &[VarId]) -> Result<(), Error> {
        self.pos(&seq.at)?;
        for session in &seq.sessions {
            self.pos(&session.at)?;
        }
        for step in &seq.steps {
            self.step(step, scope)?;
        }
        for handler in &seq.handlers {
            self.handler(handler, scope)?;
        }
        if let Some(output) = &seq.output {
            self.expr_in(output, scope)?;
        }
        Ok(())
    }

    fn handler(&self, handler: &Handler, scope: &[VarId]) -> Result<(), Error> {
        self.pos(&handler.at)?;
        if !handler.steps.handlers.is_empty() || handler.steps.output.is_some() {
            fail!("{} has handlers or an output", handler.at);
        }
        self.sequence(&handler.steps, scope)
    }

    fn hooks(&self, hooks: &Hooks, scope: &[VarId]) -> Result<(), Error> {
        if let Some(result) = hooks.result {
            self.var_of(result, VarKind::ResultBinding)?;
        }
        for seq in [&hooks.on_failure, &hooks.always].into_iter().flatten() {
            if !seq.handlers.is_empty() || seq.output.is_some() {
                fail!("{} has handlers or an output", seq.at);
            }
            self.sequence(seq, scope)?;
        }
        Ok(())
    }

    /// The type of a single result, of a step that publishes it.
    fn result_record(&self, at: &Pos, ty: &Type) -> Result<(), Error> {
        if ty.record().is_none() {
            fail!("the result of the step at {at} has the type {ty}");
        }
        self.ty(ty)
    }

    /// The name after `as` and the iteration of a step. Gives the scope of
    /// the guard, the arguments and the inner sequences.
    fn repetition(
        &self,
        at: &Pos,
        name: Option<VarId>,
        result: &Type,
        output: Option<&Type>,
        each: Option<&Each>,
        scope: &[VarId],
    ) -> Result<Vec<VarId>, Error> {
        if let Some(name) = name {
            self.var_of(name, VarKind::Result)?;
        }
        match each {
            Some(each) => {
                if let Some(name) = name {
                    self.check_aggregate(at, result, output, name)?;
                }
                self.iteration(&each.source, each.first, each.element, VarKind::Each, scope)
            }
            None => Ok(scope.to_vec()),
        }
    }

    /// `concurrency`, `maxFailures` and `sharedLimit`, evaluated in the scope around the
    /// step.
    fn limits(
        &self,
        allowed: bool,
        concurrency: Option<&Limit>,
        max_failures: Option<&Limit>,
        shared: Option<&Limit>,
        at: &Pos,
        scope: &[VarId],
    ) -> Result<(), Error> {
        if !allowed && (concurrency.is_some() || max_failures.is_some()) {
            fail!("{at} has an invalid limit");
        }
        for limit in [concurrency, max_failures, shared].into_iter().flatten() {
            if limit.value.ty != Type::Int {
                fail!("{at} has an invalid limit");
            }
            self.pos(&limit.at)?;
            self.expr_in(&limit.value, scope)?;
        }
        Ok(())
    }

    fn policy(&self, policy: &Policy, group: bool, scope: &[VarId]) -> Result<(), Error> {
        let ty = match policy.name.as_str() {
            "timeout" | "delay" => Type::Duration,
            "allowFail" => Type::Bool,
            "attempts" => Type::Int,
            "changedWhen" | "failedWhen" if !group => Type::Bool,
            _ => fail!("{} has the policy {:?}", policy.at, policy.name),
        };
        if policy.value.ty != ty {
            fail!("{} has a policy of the type {}", policy.at, policy.value.ty);
        }
        self.pos(&policy.at)?;
        self.expr_in(&policy.value, scope)
    }

    fn check_aggregate(
        &self,
        at: &Pos,
        result: &Type,
        output: Option<&Type>,
        name: VarId,
    ) -> Result<(), Error> {
        let Some(record) = self
            .var(name)?
            .ty
            .record()
            .and_then(|n| self.records.get(n))
        else {
            fail!("{at} has no aggregate result");
        };
        let field = |name| record.fields.iter().find(|f| f.name == name);
        let list_of = |name, item: &Type| {
            field(name)
                .is_some_and(|f| !f.optional && matches!(&f.ty, Type::List(t) if **t == *item))
        };
        if !list_of("iterations", result)
            || field("output").is_some()
            || match output {
                Some(ty) => !list_of("items", ty),
                None => field("items").is_some(),
            }
        {
            fail!("{at} has inconsistent aggregate result fields");
        }
        Ok(())
    }

    fn iteration(
        &self,
        source: &Expr,
        first: Option<VarId>,
        element: VarId,
        kind: VarKind,
        scope: &[VarId],
    ) -> Result<Vec<VarId>, Error> {
        let (first_ty, element_ty) = match &source.ty {
            Type::List(item) => (Type::Int, &**item),
            Type::Map(item) => (Type::String, &**item),
            _ => fail!("{} has a collection of type {}", source.at, source.ty),
        };
        self.expr_in(source, scope)?;
        self.var_of(element, kind)?;
        if self.var(element)?.ty != *element_ty || scope.contains(&element) {
            fail!("{} has an invalid element binding", source.at);
        }
        let mut child = scope.to_vec();
        if let Some(first) = first {
            self.var_of(first, kind)?;
            if first == element || self.var(first)?.ty != first_ty || scope.contains(&first) {
                fail!("{} has an invalid index or key binding", source.at);
            }
            child.push(first);
        }
        child.push(element);
        Ok(child)
    }

    fn expr(&self, expr: &Expr) -> Result<(), Error> {
        self.expr_in(expr, &[])
    }

    fn expr_in(&self, expr: &Expr, scope: &[VarId]) -> Result<(), Error> {
        self.ty(&expr.ty)?;
        self.pos(&expr.at)?;
        match &expr.kind {
            ExprKind::Missing => Ok(()),
            ExprKind::Bytes { .. } => {
                if expr.ty != Type::Bytes {
                    fail!("{} has an invalid bytes literal", expr.at);
                }
                Ok(())
            }
            ExprKind::Datetime { seconds, nanos } => {
                // UTC years 0001 through 9999, as in Value::datetime.
                if expr.ty != Type::Datetime
                    || !(-62_135_596_800..=253_402_300_799).contains(seconds)
                    || *nanos >= 1_000_000_000
                {
                    fail!("{} has an invalid datetime literal", expr.at);
                }
                Ok(())
            }
            ExprKind::Null => {
                if expr.ty != Type::Null {
                    fail!("{} gives a null literal the type {}", expr.at, expr.ty);
                }
                Ok(())
            }
            ExprKind::Narrow { value, present } => {
                let non_null = matches!(&value.ty, Type::Nullable(ty) if **ty == expr.ty);
                let tested = *present
                    && value
                        .ty
                        .can_test(&expr.ty, |name| self.records.get(name).copied());
                if !(non_null || tested)
                    || !matches!(
                        &value.kind,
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
                    fail!("{} cannot narrow {} to {}", expr.at, value.ty, expr.ty);
                }
                self.expr_in(value, scope)
            }
            ExprKind::Widen { value } => {
                if !value
                    .ty
                    .assignable_to(&expr.ty, |name| self.records.get(name).copied())
                {
                    fail!("{} cannot widen {} to {}", expr.at, value.ty, expr.ty);
                }
                self.expr_in(value, scope)
            }
            ExprKind::Float { bits } => {
                if expr.ty != Type::Float || !f64::from_bits(*bits).is_finite() {
                    fail!("{} has an invalid float literal", expr.at);
                }
                Ok(())
            }
            ExprKind::Duration { .. } => {
                if expr.ty != Type::Duration {
                    fail!("{} has an invalid duration literal", expr.at);
                }
                Ok(())
            }
            ExprKind::String { .. } if expr.ty == Type::String => Ok(()),
            ExprKind::Int { .. } if expr.ty == Type::Int => Ok(()),
            ExprKind::Bool { .. } if expr.ty == Type::Bool => Ok(()),
            ExprKind::String { .. } | ExprKind::Int { .. } | ExprKind::Bool { .. } => {
                fail!(
                    "{} has a literal of the wrong type for {}",
                    expr.at,
                    expr.ty
                )
            }
            ExprKind::Var { var } => {
                let value = self.var(*var)?;
                if matches!(value.kind, VarKind::Collect | VarKind::Each) && !scope.contains(var) {
                    fail!("{} reads an iteration variable outside its scope", expr.at);
                }
                Ok(())
            }
            ExprKind::Field { base, name, index } => {
                self.expr_in(base, scope)?;
                let record = base.ty.record().and_then(|r| self.records.get(r));
                let field = record.and_then(|r| r.fields.get(*index as usize));
                if field.is_none_or(|f| f.name != *name) {
                    fail!(
                        "{} reads the field {name:?} at {index} of {}",
                        expr.at,
                        base.ty
                    );
                }
                Ok(())
            }
            ExprKind::Resource { path } => {
                if !matches!(expr.ty, Type::String | Type::Bytes)
                    || self.plan.resource(path).is_none()
                {
                    fail!("{} has an invalid resource {path:?}", expr.at);
                }
                Ok(())
            }
            ExprKind::Record {
                fields,
                field_indices,
                ..
            } => {
                let Some(record) = expr.ty.record().and_then(|r| self.records.get(r)) else {
                    fail!("{} needs a record type", expr.at);
                };
                if fields.len() > record.fields.len() {
                    fail!("{} has the wrong number of record fields", expr.at);
                }
                if !field_indices.is_empty() && field_indices.len() != fields.len() {
                    fail!("{} has the wrong number of record field indices", expr.at);
                }
                let mut seen = BTreeSet::new();
                for (i, value) in fields.iter().enumerate() {
                    let index = field_indices.get(i).map_or(i, |&index| index as usize);
                    let Some(field) = record.fields.get(index) else {
                        fail!("{} has an unknown record field index", expr.at);
                    };
                    if !seen.insert(index) {
                        fail!("{} repeats a record field index", expr.at);
                    }
                    if value.ty != field.ty {
                        fail!("{} has the wrong type for field {}", expr.at, field.name);
                    }
                    self.expr_in(value, scope)?;
                }
                for (i, field) in record.fields.iter().enumerate() {
                    if !field.optional && !seen.contains(&i) {
                        fail!("{} omits required record field {}", expr.at, field.name);
                    }
                }
                Ok(())
            }
            ExprKind::Call {
                function,
                args,
                argument_indices,
            } => {
                if !function::valid_call(function, args, argument_indices, &expr.ty) {
                    fail!("{} has an invalid call to {function}", expr.at);
                }
                args.iter().try_for_each(|a| self.expr_in(a, scope))
            }
            ExprKind::Render { target, args } => self.render(expr, target, args, scope),
            ExprKind::Parse { text } => {
                if text.ty != Type::String || !expr.ty.scalar() {
                    fail!(
                        "{} has an invalid parse from {} to {}",
                        expr.at,
                        text.ty,
                        expr.ty
                    );
                }
                self.expr_in(text, scope)
            }
            ExprKind::Line { text } => {
                if !text.ty.is_text() || expr.ty != text.ty {
                    fail!("{} has a line of a template that is no string", expr.at);
                }
                self.expr_in(text, scope)
            }
            ExprKind::Neg { operand } => {
                if operand.ty != expr.ty
                    || !matches!(expr.ty, Type::Int | Type::Float | Type::Duration)
                {
                    fail!("{} has an invalid operand or result of negation", expr.at);
                }
                self.expr_in(operand, scope)
            }
            ExprKind::Test { operand, test } => {
                if let PresenceTest::Is(target) = test {
                    self.ty(target)?;
                    if !operand
                        .ty
                        .can_test(target, |name| self.records.get(name).copied())
                    {
                        fail!("{} cannot test {} for {}", expr.at, operand.ty, target);
                    }
                }
                if expr.ty != Type::Bool {
                    fail!("{} has a non-boolean test result", expr.at);
                }
                self.expr_in(operand, scope)
            }
            ExprKind::Not { operand } => {
                if expr.ty != Type::Bool || operand.ty != Type::Bool {
                    fail!("{} has a non-boolean operand or result of not", expr.at);
                }
                self.expr_in(operand, scope)
            }
            ExprKind::Binary { op, left, right } => {
                let valid = match op {
                    BinaryOp::Eq | BinaryOp::Ne => {
                        expr.ty == Type::Bool
                            && left
                                .ty
                                .can_equal(&right.ty, |name| self.records.get(name).copied())
                    }
                    BinaryOp::Default => left.ty == expr.ty && right.ty == expr.ty,
                    BinaryOp::Coalesce => {
                        (left.ty == expr.ty || left.ty == Type::nullable(expr.ty.clone()))
                            && right.ty == expr.ty
                    }
                    BinaryOp::AnyField | BinaryOp::AnyIndex => {
                        left.ty == Type::Any
                            && expr.ty == Type::Any
                            && right.ty
                                == if *op == BinaryOp::AnyIndex {
                                    Type::Int
                                } else {
                                    Type::String
                                }
                    }
                    BinaryOp::MapIndex => {
                        matches!(&left.ty, Type::Map(t) if **t == expr.ty)
                            && right.ty == Type::String
                    }
                    BinaryOp::ListIndex => {
                        matches!(&left.ty, Type::List(t) if **t == expr.ty) && right.ty == Type::Int
                    }
                    BinaryOp::InList => {
                        matches!(&right.ty, Type::List(t) if **t == left.ty)
                            && expr.ty == Type::Bool
                    }
                    BinaryOp::InMap => {
                        matches!(right.ty, Type::Map(_))
                            && left.ty == Type::String
                            && expr.ty == Type::Bool
                    }
                    _ => true,
                };
                if !valid {
                    fail!("{} has incompatible types for {op:?}", expr.at);
                }
                if matches!(
                    op,
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
                ) && (!left.ty.ordered() || left.ty != right.ty || expr.ty != Type::Bool)
                {
                    fail!("{} has incompatible types for {op:?}", expr.at);
                }
                if let Some((a, b, result)) = op.arithmetic()
                    && (left.ty != a || right.ty != b || expr.ty != result)
                {
                    fail!("{} has incompatible types for {op:?}", expr.at);
                }
                self.expr_in(left, scope)?;
                self.expr_in(right, scope)
            }
            ExprKind::Block { parts, fragments } => {
                if expr.ty != Type::String {
                    fail!("{} has a block of type {}, not string", expr.at, expr.ty);
                }
                // The first part that the next row can name.
                let mut next = 0;
                let mut separators = BTreeSet::new();
                for fragment in fragments {
                    let index = fragment.index as usize;
                    let last = index + usize::from(fragment.separator);
                    if last >= parts.len()
                        || index < next
                        || parts[index].ty != Type::list(Type::String)
                        || (fragment.separator && parts[last].ty != Type::String)
                        || !fragment.indent.bytes().all(|b| b == b' ')
                    {
                        fail!("{} has an invalid fragment row", expr.at);
                    }
                    if fragment.separator {
                        separators.insert(last);
                    }
                    next = last + 1;
                }
                if fragments.is_empty() {
                    fail!("{} has a block without fragments", expr.at);
                }
                for (i, part) in parts.iter().enumerate() {
                    let is_fragment = fragments.iter().any(|f| f.index as usize == i);
                    if !is_fragment && !separators.contains(&i) && !part.ty.scalar() {
                        fail!("{} has a non-scalar block part", part.at);
                    }
                    self.expr_in(part, scope)?;
                }
                Ok(())
            }
            ExprKind::List { items } | ExprKind::Text { parts: items } => {
                items.iter().try_for_each(|item| self.expr_in(item, scope))
            }
            ExprKind::Conditional {
                condition,
                value,
                fallback,
            } => {
                if condition.ty != Type::Bool || value.ty != expr.ty || fallback.ty != expr.ty {
                    fail!("{} has inconsistent conditional types", expr.at);
                }
                self.expr_in(condition, scope)?;
                self.expr_in(value, scope)?;
                self.expr_in(fallback, scope)
            }
            ExprKind::Match { subject, arms, .. } => {
                if !matches!(subject.ty, Type::String | Type::Int | Type::Bool)
                    || arms.first().is_none_or(|a| a.patterns.is_empty())
                {
                    fail!("{} has an invalid match subject or no patterns", expr.at);
                }
                self.expr_in(subject, scope)?;
                let mut seen = BTreeSet::new();
                for (i, arm) in arms.iter().enumerate() {
                    if arm.value.ty != expr.ty || (arm.patterns.is_empty() && i + 1 != arms.len()) {
                        fail!("{} has an invalid match arm", arm.value.at);
                    }
                    for pattern in &arm.patterns {
                        if pattern.ty() != subject.ty || !seen.insert(pattern) {
                            fail!("{} has an invalid or repeated match pattern", expr.at);
                        }
                    }
                    self.expr_in(&arm.value, scope)?;
                }
                Ok(())
            }
            ExprKind::Collect {
                source,
                first,
                element,
                when,
                key,
                item,
            } => {
                let child_scope =
                    self.iteration(source, *first, *element, VarKind::Collect, scope)?;
                if when.as_ref().is_some_and(|e| e.ty != Type::Bool)
                    || key.as_ref().is_some_and(|e| e.ty != Type::String)
                    || expr.ty
                        != if key.is_some() {
                            Type::map(item.ty.clone())
                        } else {
                            Type::list(item.ty.clone())
                        }
                {
                    fail!("{} has inconsistent collect types", expr.at);
                }
                if let Some(when) = when {
                    self.expr_in(when, &child_scope)?;
                }
                if let Some(key) = key {
                    self.expr_in(key, &child_scope)?;
                }
                self.expr_in(item, &child_scope)
            }
            ExprKind::Map { entries } => {
                let mut keys = BTreeSet::new();
                for entry in entries {
                    if entry.key.ty != Type::String {
                        fail!(
                            "{}: a key of a map has the type {}, not string",
                            entry.key.at,
                            entry.key.ty
                        );
                    }
                    if let ExprKind::String { value } = &entry.key.kind
                        && !keys.insert(value)
                    {
                        fail!("{} has the key {value:?} twice", expr.at);
                    }
                    self.expr_in(&entry.key, scope)?;
                    self.expr_in(&entry.value, scope)?;
                }
                Ok(())
            }
            ExprKind::Command { words } => {
                words.iter().try_for_each(|w| self.expr_in(&w.value, scope))
            }
        }
    }

    fn ty(&self, ty: &Type) -> Result<(), Error> {
        match ty {
            Type::String
            | Type::Bytes
            | Type::Int
            | Type::Bool
            | Type::Duration
            | Type::Float
            | Type::Datetime
            | Type::Any
            | Type::Null
            | Type::Stream => Ok(()),
            Type::List(inner) | Type::Map(inner) | Type::Nullable(inner) => self.ty(inner),
            Type::Record(name) if self.records.contains_key(&**name) => Ok(()),
            Type::Record(name) => fail!("the record type {name:?} is not declared"),
            Type::Unknown => fail!("the plan has an unknown type"),
        }
    }

    fn pos(&self, pos: &Pos) -> Result<(), Error> {
        if !self.files.contains(&*pos.file) {
            fail!("the position {pos} names a file that is not listed");
        }
        Ok(())
    }

    fn var(&self, id: VarId) -> Result<&'a Variable, Error> {
        match self.variables.get(id as usize) {
            Some(var) => Ok(var),
            None => fail!("no variable has the identifier {id}"),
        }
    }

    fn var_of(&self, id: VarId, kind: VarKind) -> Result<(), Error> {
        let var = self.var(id)?;
        if var.kind != kind {
            fail!("the variable {id} is a {:?}, not a {kind:?}", var.kind);
        }
        Ok(())
    }
}
