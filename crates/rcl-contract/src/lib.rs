//! Loads contract files and profiles.
//!
//! A contract file describes operations, session interfaces, session types,
//! types and functions, with the types of the language only
//! (`rnclang/spec/contracts/README.md`). A profile says what a target
//! provides (`rnclang/spec/profiles/README.md`). Both are data: the checker
//! takes them as inputs and expands short forms against these contracts.
//!
//! The files of the pinned specification are compiled in: [`spec`] gives
//! the contracts and [`profiles`] the profiles. Types stay text in the type
//! grammar of the language, such as `list[string]` or `Error?`; the checker
//! reads them.

mod function;
pub mod manifest;
pub mod target;
pub mod yaml;

pub use function::{Function, FunctionArg, Signature, TypeParameter};
pub use target::Target;

use std::fmt;

use yaml::Node;

mod files {
    include!(concat!(env!("OUT_DIR"), "/contracts.rs"));
    include!(concat!(env!("OUT_DIR"), "/profiles.rs"));
    include!(concat!(env!("OUT_DIR"), "/std.rs"));
}

/// An error in a contract file or a profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// A contract file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    /// The name of the contract, such as `core`.
    pub name: String,
    /// The record types, in the order of the file.
    pub types: Vec<RecordType>,
    /// The session interfaces.
    pub interfaces: Vec<Interface>,
    /// The session types.
    pub sessions: Vec<SessionType>,
    /// Every operation: those of the interfaces, then those under
    /// `commands`, each in the order of the file.
    pub operations: Vec<Operation>,
    /// Function declarations in the order of the contract.
    pub functions: Vec<Function>,
}

/// A record type of a contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordType {
    /// The name, such as `Error`.
    pub name: String,
    /// The fields in their order.
    pub fields: Vec<Field>,
}

/// A field of a record type or of a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// The name.
    pub name: String,
    /// The type, as text.
    pub ty: String,
    /// Whether the field can be missing.
    pub optional: bool,
    /// The value of a field that a record does not give, of the type of the
    /// field.
    pub default: Option<Value>,
    /// The smallest value of an integer or duration field where data is
    /// decoded or bound.
    pub minimum: Option<Limit>,
    /// The largest value of an integer or duration field where data is
    /// decoded or bound.
    pub maximum: Option<Limit>,
    /// Whether a field of a result is sensitive (`sensitive`).
    pub sensitive: Option<Sensitive>,
}

/// When a field of a result is sensitive (contracts/README.md, "Result
/// fields").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sensitive {
    /// Always.
    Always,
    /// If the value of the named argument is not public.
    Argument(String),
}

/// How an argument treats a sensitive value: the class of its sink
/// (secrets.md, section 4). For a list or a map the class holds for every
/// element; the keys of a map are always public.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sink {
    /// `reject`, or no key: it accepts only public values.
    #[default]
    Reject,
    /// `expose`: it accepts public values and values marked with `expose`.
    Expose,
    /// `accept`: it accepts every value and keeps it protected.
    Accept,
}

/// A session interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    /// The name, such as `host`.
    pub name: String,
    /// The session type of the target when nothing else sets it.
    pub default: Option<String>,
}

/// A session type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionType {
    /// The name, such as `local`.
    pub name: String,
    /// The interfaces that it implements.
    pub implements: Vec<String>,
    /// Where a session of this type gets its profile.
    pub profile: SessionProfile,
    /// The settings of a session of this type, in the order of the file.
    pub args: Vec<Argument>,
}

impl SessionType {
    /// The setting with the name `name`.
    pub fn arg(&self, name: &str) -> Option<&Argument> {
        self.args.iter().find(|a| a.name == name)
    }
}

/// Where a session gets its profile (`rnclang/spec/contracts/README.md`,
/// "The profile of a session type").
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionProfile {
    /// The profile of the program: the session works on its machine.
    Build,
    /// The profile of the session that the setting of this name holds,
    /// or of the target without the setting.
    Session(String),
    /// The profile that the setting of this name names, a constant.
    Argument(String),
}

/// How a successful operation reports a change before policies apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// The operation cannot change the target.
    Never,
    /// The operation cannot tell whether it changed the target.
    Unknown,
    /// The operation determines the value for each call.
    Computed,
    /// Every success changes the target.
    Always,
}

/// How to read an argument written as a string literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Literal {
    /// Split the literal into words for a command line.
    Command,
    /// Keep a script for the selected shell.
    Script,
}

/// A limit from a contract, in the unit of its argument or field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Limit {
    /// An integer bound.
    Int(i64),
    /// The text of a duration in the value notation.
    Duration(String),
}

/// An operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// The name of its contract.
    pub contract: String,
    /// The name, which the head of an invocation writes: `exec`.
    pub name: String,
    /// The interface that it belongs to, if any.
    pub interface: Option<String>,
    /// The interface whose session a command needs, if any.
    pub receiver: Option<String>,
    /// The underlying operation for a specialized form such as `probe`.
    pub form_of: Option<String>,
    /// How the operation reports changes.
    pub changed: Change,
    /// An explicit default duration or `none`. Absent for the standard deadline.
    pub timeout: Option<String>,
    /// The argument that a primary argument binds.
    pub primary: Option<String>,
    /// The arguments in the order of the file.
    pub args: Vec<Argument>,
    /// The fields that the operation adds to the common fields of a result,
    /// in their order.
    pub result: Vec<Field>,
    /// Whether a linter advises against the operation (language.md,
    /// section 40.7). It changes nothing else.
    pub deprecated: bool,
}

impl Operation {
    /// The argument with the name `name`.
    pub fn arg(&self, name: &str) -> Option<&Argument> {
        self.args.iter().find(|a| a.name == name)
    }
}

/// An argument of an operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Argument {
    /// The name.
    pub name: String,
    /// The type, as text.
    pub ty: String,
    /// Whether an invocation must bind it.
    pub required: bool,
    /// The strings that a `string` argument can have; empty for any.
    pub one_of: Vec<String>,
    /// The smallest value of an integer or duration argument.
    pub minimum: Option<Limit>,
    /// The largest value of an integer or duration argument.
    pub maximum: Option<Limit>,
    /// The smallest length of a list argument.
    pub min_items: Option<u64>,
    /// Whether a single element can stand for a list in this argument.
    pub single: bool,
    /// How to interpret a string literal, if it has a special meaning.
    pub literal: Option<Literal>,
    /// Whether a string supplies its UTF-8 bytes to a bytes argument.
    pub utf8: bool,
    /// Whether a linter advises against binding the argument. It changes
    /// nothing else.
    pub deprecated: bool,
    /// Whether only a module of `std/` can bind the argument (language.md,
    /// section 13.16).
    pub std: bool,
    /// The value of an argument that is not bound, of the type of the
    /// argument.
    pub default: Option<Value>,
    /// The class of the sink (`sensitive`).
    pub sensitive: Sink,
}

/// The default of an [`Argument`] or of a [`Field`], in the types that the
/// contracts use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A truth value.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A duration in the spelling of the language, such as `30s`.
    Duration(String),
    /// A text.
    String(String),
    /// A list with one type of element.
    List(Vec<Value>),
    /// A map without entries.
    EmptyMap,
}

impl Value {
    /// The text of a string.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(text) => Some(text),
            _ => None,
        }
    }

    /// The value of the type `ty` that a contract writes as `node`.
    fn of(node: &Node, ty: &str) -> Option<Value> {
        match (ty, node) {
            ("bool", Node::Scalar(text)) => text.parse().ok().map(Value::Bool),
            ("int", Node::Scalar(text)) => text.parse().ok().map(Value::Int),
            ("string", Node::Scalar(text)) => Some(Value::String(text.clone())),
            ("duration", Node::Map(entries)) => match entries.as_slice() {
                [(key, Node::Scalar(text))] if key == "$duration" && duration(text, false) => {
                    Some(Value::Duration(text.clone()))
                }
                _ => None,
            },
            (_, Node::Seq(items)) => {
                let item = ty.strip_prefix("list[")?.strip_suffix(']')?;
                let items = items.iter().map(|node| Value::of(node, item));
                items.collect::<Option<_>>().map(Value::List)
            }
            // `{$map: {}}`: `{}` alone is a record without fields (values.md,
            // section 16).
            (_, Node::Map(_)) if ty.starts_with("map[") => match node.get("$map")? {
                Node::Map(entries) if entries.is_empty() => Some(Value::EmptyMap),
                _ => None,
            },
            _ => None,
        }
    }

    /// The key `default` of a declaration of the type `ty`. `name` is the
    /// place of the declaration in an error.
    fn default(decl: &Node, ty: &str, name: &str) -> Result<Option<Value>, Error> {
        let Some(node) = decl.get("default") else {
            return Ok(None);
        };
        match Value::of(node, ty) {
            Some(value) => Ok(Some(value)),
            None => Err(Error(format!("{name}.default is no value of type {ty}"))),
        }
    }
}

/// What a target provides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// The name, such as `linux`.
    pub name: String,
    /// The name of the kernel of a machine with this system, as `uname -s`
    /// prints it, if the profile gives it.
    pub kernel: Option<String>,
    /// What the target provides of each contract.
    pub contracts: Vec<Provided>,
    /// The operations of the prelude that are modules and that the target
    /// provides, by their names in `std/prelude/package.yaml`.
    pub prelude: Vec<String>,
}

/// The profiles of one check: that of the program and those that sessions
/// can have (`rnclang/spec/profiles/README.md`, "Execution contexts").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profiles {
    /// The profile of the program: that of the operating system of its
    /// build target.
    pub program: Profile,
    /// The profiles that a session can name, by their names.
    pub named: Vec<Profile>,
    /// The profile of every name that `named` does not give, if any.
    pub fallback: Option<Profile>,
    /// The name of the profile of the target of an entry file that a tool
    /// binds, as `--os` gives it. Without it the target is the session
    /// `local`, with the profile of the program.
    pub target: Option<String>,
}

impl Profiles {
    /// One profile for the program and every session, as a check case with
    /// `profile` or with neither `profile` nor `profiles` has.
    pub fn single(profile: Profile) -> Profiles {
        Profiles {
            program: profile.clone(),
            named: Vec::new(),
            fallback: Some(profile),
            target: None,
        }
    }

    /// The profile of the program for the operating system `os`, with the
    /// profiles of the pinned specification for the sessions.
    pub fn spec(os: &str) -> Option<Profiles> {
        let named = profiles();
        Some(Profiles {
            program: named.iter().find(|p| p.name == os)?.clone(),
            named,
            fallback: None,
            target: None,
        })
    }

    /// The profile with the name `name`, if a session can have it.
    pub fn named(&self, name: &str) -> Option<&Profile> {
        self.named
            .iter()
            .find(|p| p.name == name)
            .or(self.fallback.as_ref())
    }
}

/// What a target provides of one contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provided {
    /// The name of the contract.
    pub contract: String,
    /// The session types.
    pub sessions: Vec<String>,
    /// The operations.
    pub operations: Vec<String>,
}

impl Profile {
    /// The profile that provides every session type and every operation of
    /// `contracts`. A check case without a profile is checked with it
    /// (`rnclang/spec/profiles/README.md`).
    pub fn all(contracts: &[Contract]) -> Profile {
        Profile {
            name: "all".to_owned(),
            kernel: None,
            contracts: contracts
                .iter()
                .map(|c| Provided {
                    contract: c.name.clone(),
                    sessions: c.sessions.iter().map(|s| s.name.clone()).collect(),
                    operations: c.operations.iter().map(|o| o.name.clone()).collect(),
                })
                .collect(),
            prelude: manifest::prelude()
                .operations
                .into_iter()
                .map(|o| o.name)
                .collect(),
        }
    }

    /// Whether the target provides the operation `name` of `contract`.
    pub fn has_operation(&self, contract: &str, name: &str) -> bool {
        self.provided(contract)
            .is_some_and(|p| p.operations.iter().any(|o| o == name))
    }

    /// Whether the target provides the session type `name` of `contract`.
    pub fn has_session(&self, contract: &str, name: &str) -> bool {
        self.provided(contract)
            .is_some_and(|p| p.sessions.iter().any(|s| s == name))
    }

    fn provided(&self, contract: &str) -> Option<&Provided> {
        self.contracts.iter().find(|p| p.contract == contract)
    }

    /// Reads a profile from a tree of YAML.
    ///
    /// # Errors
    ///
    /// If the tree is not a profile of format 1.
    pub fn from_node(node: &Node) -> Result<Profile, Error> {
        keys(
            node,
            "a profile",
            &["profile", "name", "kernel", "contracts", "prelude"],
        )?;
        if text_of(node, "profile")? != "1" {
            return Err(Error("a profile has the format 1".to_owned()));
        }
        let name = text_of(node, "name")?.to_owned();
        let mut contracts = Vec::new();
        for (contract, part) in map(node, "contracts")? {
            keys(part, contract, &["sessions", "operations"])?;
            contracts.push(Provided {
                contract: contract.clone(),
                sessions: names(part.get("sessions"))?,
                operations: names(part.get("operations"))?,
            });
        }
        let prelude = names(node.get("prelude"))?;
        let kernel = node
            .get("kernel")
            .map(|_| text_of(node, "kernel"))
            .transpose()?
            .map(str::to_owned);
        Ok(Profile {
            name,
            kernel,
            contracts,
            prelude,
        })
    }

    /// Reads a profile from its text.
    ///
    /// # Errors
    ///
    /// If the text is not a profile of format 1.
    pub fn parse(text: &str) -> Result<Profile, Error> {
        Profile::from_node(&yaml::parse(text).map_err(Error)?)
    }
}

impl Contract {
    /// Reads a contract file from its text.
    ///
    /// # Errors
    ///
    /// If the text is not a contract file of format 1, or uses a key that
    /// `rnclang/spec/contracts/README.md` does not define.
    pub fn parse(text: &str) -> Result<Contract, Error> {
        Self::from_node(&yaml::parse(text).map_err(Error)?)
    }

    /// Reads an embedded contract, for example in a conformance case.
    ///
    /// # Errors
    ///
    /// The same format and key checks as [`Contract::parse`] apply.
    pub fn from_node(node: &Node) -> Result<Contract, Error> {
        let top = [
            "contract",
            "name",
            "version",
            "types",
            "interfaces",
            "sessions",
            "commands",
            "functions",
        ];
        keys(node, "a contract", &top)?;
        if text_of(node, "contract")? != "1" {
            return Err(Error("a contract file has the format 1".to_owned()));
        }
        let name = text_of(node, "name")?.to_owned();
        let mut contract = Contract {
            name: name.clone(),
            types: Vec::new(),
            interfaces: Vec::new(),
            sessions: Vec::new(),
            operations: Vec::new(),
            functions: Vec::new(),
        };
        for (type_name, decl) in map(node, "types")? {
            keys(decl, type_name, &["fields", "scalar"])?;
            let mut fields = Vec::new();
            for (field, decl) in map(decl, "fields")? {
                fields.push(field_of(field, decl, None)?);
            }
            contract.types.push(RecordType {
                name: type_name.clone(),
                fields,
            });
        }
        for (interface, decl) in map(node, "interfaces")? {
            keys(decl, interface, &["commands", "default"])?;
            for (op, decl) in map(decl, "commands")? {
                let op = operation(&name, Some(interface), op, decl)?;
                contract.operations.push(op);
            }
            contract.interfaces.push(Interface {
                name: interface.clone(),
                default: decl
                    .get("default")
                    .map(|_| text_of(decl, "default"))
                    .transpose()?
                    .map(str::to_owned),
            });
        }
        for (session, decl) in map(node, "sessions")? {
            keys(
                decl,
                session,
                &["implements", "profile", "arguments", "capabilities"],
            )?;
            let args = map(decl, "arguments")?
                .iter()
                .map(|(arg, decl)| argument(session, arg, decl))
                .collect::<Result<Vec<_>, _>>()?;
            let profile = session_profile(session, decl, &args)?;
            contract.sessions.push(SessionType {
                name: session.clone(),
                implements: names(decl.get("implements"))?,
                profile,
                args,
            });
        }
        for (op, decl) in map(node, "commands")? {
            contract.operations.push(operation(&name, None, op, decl)?);
        }
        for (name, decl) in map(node, "functions")? {
            contract.functions.push(Function::read(name, decl)?);
        }
        Ok(contract)
    }

    /// A function by its qualified name.
    pub fn function(&self, name: &str) -> Option<&Function> {
        self.functions.iter().find(|f| f.name == name)
    }

    /// The operation with the name `name`.
    pub fn operation(&self, name: &str) -> Option<&Operation> {
        self.operations.iter().find(|o| o.name == name)
    }

    /// The interface with the name `name`.
    pub fn interface(&self, name: &str) -> Option<&Interface> {
        self.interfaces.iter().find(|i| i.name == name)
    }
}

/// The contracts of the pinned specification, in the order of their files.
///
/// # Panics
///
/// If a file of the specification is not a valid contract. The tests of
/// this crate read every file.
pub fn spec() -> Vec<Contract> {
    files::CONTRACTS
        .iter()
        .map(|(file, text)| Contract::parse(text).unwrap_or_else(|e| panic!("{file}: {e}")))
        .collect()
}

/// The profiles of the pinned specification, in the order of their files.
///
/// # Panics
///
/// If a file of the specification is not a valid profile. The tests of this
/// crate read every file.
pub fn profiles() -> Vec<Profile> {
    files::PROFILES
        .iter()
        .map(|(file, text)| Profile::parse(text).unwrap_or_else(|e| panic!("{file}: {e}")))
        .collect()
}

/// The profile of the pinned specification with the name `name`.
pub fn profile(name: &str) -> Option<Profile> {
    profiles().into_iter().find(|p| p.name == name)
}

/// Validate the spelling of a duration in the contract schema. Evaluation
/// of the value and range belongs to the language checker.
fn duration(text: &str, positive: bool) -> bool {
    let mut rest = text;
    if text.is_empty() || positive && !text.bytes().any(|b| matches!(b, b'1'..=b'9')) {
        return false;
    }
    while !rest.is_empty() {
        let digits = |c: char| c.is_ascii_digit();
        let tail = rest.trim_start_matches(digits);
        if rest.len() == tail.len() {
            return false;
        }
        rest = tail;
        if let Some(fraction) = rest.strip_prefix('.') {
            rest = fraction.trim_start_matches(digits);
            if rest.len() == fraction.len() {
                return false;
            }
        }
        let Some(tail) = ["ns", "us", "ms", "s", "m", "h"]
            .iter()
            .find_map(|unit| rest.strip_prefix(unit))
        else {
            return false;
        };
        rest = tail;
    }
    true
}

fn operation(
    contract: &str,
    interface: Option<&String>,
    name: &str,
    decl: &Node,
) -> Result<Operation, Error> {
    let allowed = [
        "receiver",
        "primary",
        "arguments",
        "result",
        "capabilities",
        "formOf",
        "changed",
        "timeout",
        "deprecated",
        "manages",
    ];
    keys(decl, name, &allowed)?;
    let changed = match text_of(decl, "changed")? {
        "false" => Change::Never,
        "true" => Change::Always,
        "null" => Change::Unknown,
        "computed" => Change::Computed,
        _ => {
            return Err(Error(format!(
                "{name}.changed must be false, true, null or computed"
            )));
        }
    };
    let form_of = decl
        .get("formOf")
        .map(|_| text_of(decl, "formOf"))
        .transpose()?;
    if form_of.is_some_and(|op| op != "exec") {
        return Err(Error(format!("{name}.formOf must be exec")));
    }
    let timeout = decl
        .get("timeout")
        .map(|_| text_of(decl, "timeout"))
        .transpose()?;
    if timeout.is_some_and(|value| value != "none" && !duration(value, true)) {
        return Err(Error(format!(
            "{name}.timeout must be none or a positive duration"
        )));
    }
    let args = map(decl, "arguments")?
        .iter()
        .map(|(arg, decl)| argument(name, arg, decl))
        .collect::<Result<Vec<_>, _>>()?;
    let mut result = Vec::new();
    for (field, decl) in map(decl, "result")? {
        let mut own = field_of(field, decl, Some(&args))?;
        // A step that failed or was left out has no output, whatever the
        // contract says (language.md, section 16.9).
        own.optional |= own.name == "output";
        result.push(own);
    }
    let primary = decl
        .get("primary")
        .map(|_| text_of(decl, "primary"))
        .transpose()?;
    if let Some(primary) = primary
        && !args.iter().any(|a| a.name == primary)
    {
        return Err(Error(format!(
            "{name}: the primary argument {primary:?} is not declared"
        )));
    }
    // The runtime reads this key. The compiler only checks it.
    let manages = manifest::Manages::read(name, decl, None)?;
    if let Some(missing) = manages
        .iter()
        .flat_map(|m| &m.key)
        .find(|key| !args.iter().any(|a| a.name == **key))
    {
        return Err(Error(format!(
            "{name}: manages names {missing:?}, which is not declared"
        )));
    }
    let receiver = decl
        .get("receiver")
        .map(|_| text_of(decl, "receiver"))
        .transpose()?;
    Ok(Operation {
        contract: contract.to_owned(),
        name: name.to_owned(),
        interface: interface.cloned(),
        receiver: receiver.map(str::to_owned),
        form_of: form_of.map(str::to_owned),
        changed,
        timeout: timeout.map(str::to_owned),
        primary: primary.map(str::to_owned),
        args,
        result,
        deprecated: flag(decl, "deprecated")?,
    })
}

/// The key `profile` of a session type. The setting that it names must
/// hold a session, or be a string with a default and an enum.
fn session_profile(session: &str, decl: &Node, args: &[Argument]) -> Result<SessionProfile, Error> {
    let bad = || {
        Error(format!(
            "{session}.profile must be build, {{session: a}} or {{argument: a}}"
        ))
    };
    let node = decl
        .get("profile")
        .ok_or_else(|| Error(format!("{session}: the key profile is missing")))?;
    if node.as_str() == Some("build") {
        return Ok(SessionProfile::Build);
    }
    let entries = node.entries().ok_or_else(bad)?;
    let [(key, value)] = entries else {
        return Err(bad());
    };
    let setting = value.as_str().ok_or_else(bad)?;
    let arg = args
        .iter()
        .find(|a| a.name == setting)
        .ok_or_else(|| Error(format!("{session}.profile names no setting {setting:?}")))?;
    match key.as_str() {
        "session" if arg.ty.starts_with("session[") => {
            Ok(SessionProfile::Session(arg.name.clone()))
        }
        "argument" if arg.ty == "string" && arg.default.is_some() && !arg.one_of.is_empty() => {
            Ok(SessionProfile::Argument(arg.name.clone()))
        }
        "session" | "argument" => Err(Error(format!(
            "{session}.profile cannot take its profile from {setting:?}"
        ))),
        _ => Err(bad()),
    }
}

/// An argument of an operation or a setting of a session type.
fn argument(name: &str, arg: &str, decl: &Node) -> Result<Argument, Error> {
    let allowed = [
        "type",
        "required",
        "default",
        "enum",
        "minimum",
        "maximum",
        "minItems",
        "single",
        "sensitive",
        "literal",
        "utf8",
        "deprecated",
        "std",
    ];
    keys(decl, arg, &allowed)?;
    let at = |key: &str| format!("{name}.{arg}.{key}");
    let ty = text_of(decl, "type")?;
    let literal = match decl
        .get("literal")
        .map(|_| text_of(decl, "literal"))
        .transpose()?
    {
        Some("command") if ty == "list[string]" => Some(Literal::Command),
        Some("script") if ty == "string" => Some(Literal::Script),
        Some(_) => return Err(Error(format!("{} is invalid for {ty}", at("literal")))),
        None => None,
    };
    let utf8 = flag(decl, "utf8")?;
    if decl.get("utf8").is_some() && (!utf8 || ty != "bytes") {
        return Err(Error(format!(
            "{} must be true on a bytes argument",
            at("utf8")
        )));
    }
    if decl.get("required").is_some() && decl.get("default").is_some() {
        return Err(Error(format!("{name}.{arg} has both required and default")));
    }
    let single = flag(decl, "single")?;
    if single && !(ty.starts_with("list[") && ty.ends_with(']')) {
        return Err(Error(format!("{} needs a list argument", at("single"))));
    }
    let sensitive = match decl
        .get("sensitive")
        .map(|_| text_of(decl, "sensitive"))
        .transpose()?
    {
        None | Some("reject") => Sink::Reject,
        Some("expose") => Sink::Expose,
        Some("accept") => Sink::Accept,
        Some(other) => {
            return Err(Error(format!(
                "{} is {other:?}, not accept, expose or reject",
                at("sensitive")
            )));
        }
    };
    Ok(Argument {
        sensitive,
        name: arg.to_owned(),
        ty: ty.to_owned(),
        single,
        required: flag(decl, "required")?,
        one_of: names(decl.get("enum"))?,
        minimum: limit(decl, "minimum", ty, &at("minimum"))?,
        maximum: limit(decl, "maximum", ty, &at("maximum"))?,
        min_items: int(decl, "minItems", &at("minItems"))?
            .map(|n| u64::try_from(n).map_err(|_| Error(at("minItems"))))
            .transpose()?,
        literal,
        utf8,
        deprecated: flag(decl, "deprecated")?,
        std: flag(decl, "std")?,
        default: Value::default(decl, ty, &format!("{name}.{arg}"))?,
    })
}

/// The integer of an optional key. `at` names it in an error.
fn int(decl: &Node, key: &str, at: &str) -> Result<Option<i64>, Error> {
    decl.get(key)
        .map(|n| {
            n.as_str()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| Error(format!("{at} is not an integer")))
        })
        .transpose()
}

/// `minimum` or `maximum` of an argument or a field of the type `ty`.
fn limit(decl: &Node, key: &str, ty: &str, at: &str) -> Result<Option<Limit>, Error> {
    if ty != "duration" {
        return Ok(int(decl, key, at)?.map(Limit::Int));
    }
    let Some(node) = decl.get(key) else {
        return Ok(None);
    };
    keys(node, at, &["$duration"])?;
    let value = text_of(node, "$duration")?;
    if !duration(value, false) {
        return Err(Error(format!("{at} is not a duration")));
    }
    Ok(Some(Limit::Duration(value.to_owned())))
}

/// A field of a record type or of a result. Only a field of a result can be
/// `sensitive`; `args` names the arguments that it can refer to.
fn field_of(name: &str, decl: &Node, args: Option<&[Argument]>) -> Result<Field, Error> {
    let allowed = [
        "type",
        "optional",
        "default",
        "sensitive",
        "enum",
        "minimum",
        "maximum",
        "minItems",
    ];
    keys(decl, name, &allowed)?;
    let sensitive = match (decl.get("sensitive").map(Node::as_str), args) {
        (None, _) => None,
        (Some(Some("true")), Some(_)) => Some(Sensitive::Always),
        (Some(Some("false")), Some(_)) => None,
        (Some(Some(arg)), Some(args)) if args.iter().any(|a| a.name == arg) => {
            Some(Sensitive::Argument(arg.to_owned()))
        }
        _ => {
            return Err(Error(format!(
                "{name}.sensitive must be true, false or the name of an argument"
            )));
        }
    };
    let ty = text_of(decl, "type")?;
    Ok(Field {
        name: name.to_owned(),
        ty: ty.to_owned(),
        optional: flag(decl, "optional")?,
        default: Value::default(decl, ty, name)?,
        minimum: limit(decl, "minimum", ty, &format!("{name}.minimum"))?,
        maximum: limit(decl, "maximum", ty, &format!("{name}.maximum"))?,
        sensitive,
    })
}

/// Fails if `node` is no mapping or has a key outside `allowed`.
fn keys(node: &Node, what: &str, allowed: &[&str]) -> Result<(), Error> {
    let entries = node
        .entries()
        .ok_or_else(|| Error(format!("{what} is not a mapping")))?;
    match entries.iter().find(|(k, _)| !allowed.contains(&k.as_str())) {
        Some((key, _)) => Err(Error(format!("{what}: unknown key {key:?}"))),
        None => Ok(()),
    }
}

/// The scalar of a required key.
fn text_of<'a>(node: &'a Node, key: &str) -> Result<&'a str, Error> {
    node.get(key)
        .and_then(Node::as_str)
        .ok_or_else(|| Error(format!("{key:?} is missing or not a text")))
}

/// The entries of a mapping under an optional key.
fn map<'a>(node: &'a Node, key: &str) -> Result<&'a [(String, Node)], Error> {
    match node.get(key) {
        None => Ok(&[]),
        Some(Node::Scalar(s)) if s.is_empty() => Ok(&[]),
        Some(value) => value
            .entries()
            .ok_or_else(|| Error(format!("{key:?} is not a mapping"))),
    }
}

/// A list of names under an optional key.
fn names(node: Option<&Node>) -> Result<Vec<String>, Error> {
    let Some(node) = node else {
        return Ok(Vec::new());
    };
    node.as_seq()
        .ok_or_else(|| Error("a list of names is expected".to_owned()))?
        .iter()
        .map(|n| {
            n.as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error("a name is not a text".to_owned()))
        })
        .collect()
}

/// `true` or `false` under an optional key; `false` without it.
fn flag(node: &Node, key: &str) -> Result<bool, Error> {
    match node.get(key).map(Node::as_str) {
        None => Ok(false),
        Some(Some("true")) => Ok(true),
        Some(Some("false")) => Ok(false),
        Some(_) => Err(Error(format!("{key:?} is not true or false"))),
    }
}
