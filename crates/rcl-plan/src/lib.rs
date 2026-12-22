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
//! - Every expression has its [`Type`] and its position.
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
mod public_type;
mod resource;
mod ty;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub use constant::Constant;
pub use function::{call_type, fixed_signature, generic_function, valid_call};
pub use resource::ResourceStore;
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
    /// The command line of the entry scenario: one entry for each parameter,
    /// in the order of the declarations.
    pub command_line: Vec<CliOption>,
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
/// operation: `core/exec.result`. With an output of the type `T`, the
/// result has the field `output` and the name `core/exec.result(T)`.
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
    /// An index, key, or element of a repeated operation.
    Each,
    /// The result of an operation, with the name after `as`. Its value is
    /// published after the operation, also when it was skipped.
    Result,
    /// The predeclared name `result` in the `output` of an operation: the
    /// result of the operation itself, before its output is published.
    ResultBinding,
    /// The predeclared record `args`: the arguments that the caller
    /// supplied, before defaults.
    Args,
    /// The predeclared record `params`: the values of all parameters.
    Params,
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

/// Whether a value can be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// The value can be shown.
    Public,
    /// The value is protected: it is redacted wherever it would be shown.
    /// Slice 1 has no sensitive value.
    Sensitive,
}

/// A scenario: its parameters, its sequence of steps and its output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// The name of its file.
    pub file: Arc<str>,
    /// The parameters, in the order in which their defaults are evaluated.
    pub params: Vec<Param>,
    /// The sequence of steps. They run in this order.
    pub steps: Vec<Step>,
    /// The output, evaluated after the last step of a run that succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Expr>,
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
}

/// A step of a sequence. In JSON a step is an object whose `kind` is
/// `values` or `operation`, with the fields of the variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    /// A `values` block.
    Values(Values),
    /// An invocation of an operation.
    Operation(Box<Operation>),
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
    /// The defaults, then the values, each in dependency order. A
    /// parameter with no binding is required.
    pub bindings: Vec<Entry>,
    /// The result after the bindings are evaluated.
    pub body: Expr,
}

impl Template {
    /// Number of leading slots that accept arguments.
    pub fn param_count(&self) -> usize {
        self.variables
            .iter()
            .take_while(|v| v.kind == VarKind::Param)
            .count()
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
    /// The variable. A template can also bind a parameter default.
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

/// An invocation of an operation.
///
/// Evaluate the collection first, if present. For each iteration, evaluate
/// the guard before the title and arguments. Run the operation and
/// evaluate the output on success.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    /// The operation by its contract: the name of the contract file, a
    /// slash, and the name of the operation, such as `core/exec`. A backend
    /// maps this name to its own code (constraint B4).
    pub contract: String,
    /// The first word of the head.
    pub at: Pos,
    /// The record type of a single result, with the field `output` if the
    /// operation has an output.
    pub result_type: Type,
    /// The variable after `as`, of the kind [`VarKind::Result`]. For a
    /// repeated operation it holds the aggregate with `iterations` and,
    /// if the step has an output, `items`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<VarId>,
    /// The variable `result` that the output reads, of the kind
    /// [`VarKind::ResultBinding`]. Its type is the result without the field
    /// `output`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<VarId>,
    /// The collection and its bindings for a repeated operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub each: Option<Each>,
    /// The guard, of the type `bool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<Expr>,
    /// The title, of the type `string`: what the operation does, for the
    /// person who watches the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<Expr>,
    /// The arguments that the invocation binds, in the order of the
    /// source; the primary argument is the first. An argument that is not
    /// bound has the default of its contract, which the plan does not
    /// repeat.
    pub args: Vec<Arg>,
    /// The output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Expr>,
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
    /// What the node computes.
    #[serde(flatten)]
    pub kind: ExprKind,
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
    /// twice.
    ///
    /// It does not check the types of expressions against each other. That
    /// is the work of the checker.
    ///
    /// # Errors
    ///
    /// The first problem that it finds.
    pub fn validate(&self) -> Result<(), Error> {
        Validator::new(self)?.plan()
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

struct Validator<'a> {
    plan: &'a Plan,
    variables: &'a [Variable],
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
        for (i, resource) in plan.resources.iter().enumerate() {
            let digest = &resource.sha256;
            let hex = digest.len() == 64
                && digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !hex {
                fail!("the resource {:?} has no digest", resource.path);
            }
            if i > 0 && plan.resources[i - 1].path >= resource.path {
                fail!(
                    "the resource {:?} is listed twice or out of order",
                    resource.path
                );
            }
        }
        for record in &plan.types {
            for field in &record.fields {
                self.ty(&field.ty)?;
                if let Some(value) = &field.default
                    && (field.optional || !value.fits(&field.ty))
                {
                    fail!("invalid default for field {}.{}", record.name, field.name);
                }
            }
        }
        for (index, var) in plan.variables.iter().enumerate() {
            if var.id as usize != index {
                fail!(
                    "the variable at index {index} has the identifier {}",
                    var.id
                );
            }
            self.ty(&var.ty)?;
            self.pos(&var.at)?;
        }
        let scenario = &plan.scenario;
        if !self.files.contains(&*scenario.file) {
            fail!(
                "the scenario names the file {:?}, which is not listed",
                scenario.file
            );
        }
        let mut defaults = BTreeSet::new();
        for param in &scenario.params {
            self.var_of(param.var, VarKind::Param)?;
            if let Some(default) = &param.default {
                defaults.insert(param.var);
                self.expr(default)?;
            }
        }
        for step in &scenario.steps {
            self.step(step)?;
        }
        if let Some(output) = &scenario.output {
            self.expr(output)?;
        }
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
        Ok(())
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
        let mut values = false;
        for entry in &template.bindings {
            let var = self.var(entry.var)?;
            if !initialized.insert(entry.var)
                || entry.value.ty != var.ty
                || !matches!(var.kind, VarKind::Param | VarKind::Value)
                || (values && var.kind == VarKind::Param)
            {
                fail!(
                    "{} has an invalid template binding for {}",
                    entry.value.at,
                    var.name
                );
            }
            self.expr(&entry.value)?;
            values |= var.kind == VarKind::Value;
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
        supplied.extend(template.bindings.iter().map(|b| b.var));
        for var in template.variables.iter().take(template.param_count()) {
            if !supplied.contains(&var.id) {
                fail!("{} has no argument for {}", expr.at, var.name);
            }
        }
        Ok(())
    }

    fn step(&self, step: &Step) -> Result<(), Error> {
        match step {
            Step::Values(values) => {
                self.pos(&values.at)?;
                for entry in &values.entries {
                    self.var_of(entry.var, VarKind::Value)?;
                    self.expr(&entry.value)?;
                }
            }
            Step::Operation(op) => {
                if op
                    .contract
                    .split_once('/')
                    .is_none_or(|(c, n)| c.is_empty() || n.is_empty())
                {
                    fail!("{:?} is no name of an operation", op.contract);
                }
                self.pos(&op.at)?;
                if op.result_type.record().is_none() {
                    fail!(
                        "the result of {} has the type {}",
                        op.contract,
                        op.result_type
                    );
                }
                self.ty(&op.result_type)?;
                if let Some(name) = op.name {
                    self.var_of(name, VarKind::Result)?;
                }
                if let Some(result) = op.result {
                    self.var_of(result, VarKind::ResultBinding)?;
                }
                let scope = match &op.each {
                    Some(each) => {
                        if let Some(name) = op.name {
                            self.check_aggregate(op, name)?;
                        }
                        self.iteration(&each.source, each.first, each.element, VarKind::Each, &[])?
                    }
                    None => Vec::new(),
                };
                for expr in [&op.guard, &op.title, &op.output].into_iter().flatten() {
                    self.expr_in(expr, &scope)?;
                }
                for arg in &op.args {
                    self.pos(&arg.at)?;
                    self.expr_in(&arg.value, &scope)?;
                }
            }
        }
        Ok(())
    }

    fn check_aggregate(&self, op: &Operation, name: VarId) -> Result<(), Error> {
        let Some(record) = self
            .var(name)?
            .ty
            .record()
            .and_then(|n| self.records.get(n))
        else {
            fail!("{} has no aggregate result", op.at);
        };
        let field = |name| record.fields.iter().find(|f| f.name == name);
        let list_of = |name, item: &Type| {
            field(name)
                .is_some_and(|f| !f.optional && matches!(&f.ty, Type::List(t) if **t == *item))
        };
        if !list_of("iterations", &op.result_type)
            || field("output").is_some()
            || match &op.output {
                Some(out) => !list_of("items", &out.ty),
                None => field("items").is_some(),
            }
        {
            fail!("{} has inconsistent aggregate result fields", op.at);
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
            | Type::Null => Ok(()),
            Type::List(inner) | Type::Map(inner) | Type::Nullable(inner) => self.ty(inner),
            Type::Record(name) if self.records.contains_key(&**name) => Ok(()),
            Type::Record(name) => fail!("the record type {name:?} is not declared"),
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
