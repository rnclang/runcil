//! Loads contract files and profiles.
//!
//! A contract file describes operations, session interfaces, session types,
//! types and functions, with the types of the language only
//! (`rnclang/spec/contracts/README.md`). A profile says what a target
//! provides (`rnclang/spec/profiles/README.md`). Both are data: the checker
//! takes them as inputs and knows no operation and no target by its name.
//!
//! The files of the pinned specification are compiled in: [`spec`] gives
//! the contracts and [`profiles`] the profiles. Types stay text in the type
//! grammar of the language, such as `list[string]` or `Error?`; the checker
//! reads them.

pub mod yaml;

use std::fmt;

use yaml::Node;

mod files {
    include!(concat!(env!("OUT_DIR"), "/contracts.rs"));
    include!(concat!(env!("OUT_DIR"), "/profiles.rs"));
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
    /// The names of the functions under `functions`, in the order of the
    /// file. Slice 1 has no call, so their signatures are not read yet.
    pub functions: Vec<String>,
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
    /// The argument that a primary argument binds.
    pub primary: Option<String>,
    /// The arguments in the order of the file.
    pub args: Vec<Argument>,
    /// The fields that the operation adds to the common fields of a result,
    /// in their order.
    pub result: Vec<Field>,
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
    /// The smallest value of an `int` argument.
    pub minimum: Option<i64>,
    /// The largest value of an `int` argument.
    pub maximum: Option<i64>,
    /// The smallest length of a list argument.
    pub min_items: Option<u64>,
    /// Whether a single element can stand for a list in this argument.
    pub single: bool,
    /// Whether a string literal in its place is a command line.
    pub command: bool,
}

/// What a target provides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// The name, such as `linux`.
    pub name: String,
    /// What the target provides of each contract.
    pub contracts: Vec<Provided>,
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
            contracts: contracts
                .iter()
                .map(|c| Provided {
                    contract: c.name.clone(),
                    sessions: c.sessions.iter().map(|s| s.name.clone()).collect(),
                    operations: c.operations.iter().map(|o| o.name.clone()).collect(),
                })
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
        keys(node, "a profile", &["profile", "name", "contracts"])?;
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
        Ok(Profile { name, contracts })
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
                fields.push(field_of(field, decl)?);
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
            keys(decl, session, &["implements", "arguments", "capabilities"])?;
            contract.sessions.push(SessionType {
                name: session.clone(),
                implements: names(decl.get("implements"))?,
            });
        }
        for (op, decl) in map(node, "commands")? {
            contract.operations.push(operation(&name, None, op, decl)?);
        }
        for (function, _) in map(node, "functions")? {
            contract.functions.push(function.clone());
        }
        Ok(contract)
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

fn operation(
    contract: &str,
    interface: Option<&String>,
    name: &str,
    decl: &Node,
) -> Result<Operation, Error> {
    let allowed = ["receiver", "primary", "arguments", "result", "capabilities"];
    keys(decl, name, &allowed)?;
    let mut args = Vec::new();
    for (arg, decl) in map(decl, "arguments")? {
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
        ];
        keys(decl, arg, &allowed)?;
        let at = |key: &str| format!("{name}.{arg}.{key}");
        let int = |key: &str| -> Result<Option<i64>, Error> {
            decl.get(key)
                .map(|n| {
                    n.as_str()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| Error(format!("{} is not an integer", at(key))))
                })
                .transpose()
        };
        let literal = decl
            .get("literal")
            .map(|_| text_of(decl, "literal"))
            .transpose()?;
        if literal.is_some_and(|l| l != "command") {
            return Err(Error(format!("{} is not \"command\"", at("literal"))));
        }
        let ty = text_of(decl, "type")?;
        let single = flag(decl, "single")?;
        if single && !(ty.starts_with("list[") && ty.ends_with(']')) {
            return Err(Error(format!("{} needs a list argument", at("single"))));
        }
        args.push(Argument {
            name: arg.clone(),
            ty: ty.to_owned(),
            single,
            required: flag(decl, "required")?,
            one_of: names(decl.get("enum"))?,
            minimum: int("minimum")?,
            maximum: int("maximum")?,
            min_items: int("minItems")?
                .map(|n| u64::try_from(n).map_err(|_| Error(at("minItems"))))
                .transpose()?,
            command: literal.is_some(),
        });
    }
    let mut result = Vec::new();
    for (field, decl) in map(decl, "result")? {
        result.push(field_of(field, decl)?);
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
    Ok(Operation {
        contract: contract.to_owned(),
        name: name.to_owned(),
        interface: interface.cloned(),
        primary: primary.map(str::to_owned),
        args,
        result,
    })
}

fn field_of(name: &str, decl: &Node) -> Result<Field, Error> {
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
    Ok(Field {
        name: name.to_owned(),
        ty: text_of(decl, "type")?.to_owned(),
        optional: flag(decl, "optional")?,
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
