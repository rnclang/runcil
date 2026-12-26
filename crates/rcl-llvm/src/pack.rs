//! A runtime pack as the generator sees it: `pack.json`, `abi.json` and
//! `abi.ll` (docs/pack.md and docs/abi.md of rnclang/runtime).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::Error;

/// The interface between a generated module and the runtime, from
/// `abi.json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Abi {
    /// The number of the interface.
    pub abi: u32,
    /// The exported functions.
    pub functions: Vec<Function>,
    /// The tables, with their fields in their order.
    pub tables: Vec<Table>,
    /// The numbers of the kinds of a step, by name.
    pub kinds: BTreeMap<String, u64>,
    /// Type tags for the kind field of a structural type description.
    pub type_kinds: BTreeMap<String, u64>,
    /// The numbers of the keys of the properties of a step, by name.
    #[serde(default)]
    pub properties: BTreeMap<String, u64>,
    /// The fields of the results that belong to no operation in their
    /// order, by the name of the layout: `sequence` and `repeated`.
    #[serde(default)]
    pub results: BTreeMap<String, Vec<String>>,
    /// The slots of the frame of a step by name: `first`, `element` and
    /// `result`.
    #[serde(default)]
    pub step_frame: BTreeMap<String, u64>,
    /// The operations.
    pub operations: Vec<Operation>,
    /// The numbers of the origins of a parameter, by name.
    #[serde(default)]
    pub param_origins: BTreeMap<String, u64>,
    /// The numbers of the kinds of a session, by name.
    #[serde(default)]
    pub session_kinds: BTreeMap<String, u64>,
    /// The session types.
    #[serde(default)]
    pub sessions: Vec<SessionType>,
}

/// An exported function with the LLVM types of its parameters and result.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Function {
    /// The symbol.
    pub name: String,
    /// The types of the parameters, such as `ptr` or `i64`.
    pub params: Vec<String>,
    /// The type of the result, or `void`.
    pub result: String,
}

/// A table: an array of words.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Table {
    /// The name, such as `rcl_step`.
    pub name: String,
    /// The fields in their order.
    pub fields: Vec<TableField>,
}

/// A field of a table.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TableField {
    /// The name.
    pub name: String,
    /// Whether all bits zero is a valid value.
    pub optional: bool,
}

/// An operation of the runtime.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Operation {
    /// The data symbol, such as `rcl_op_exec`.
    pub symbol: String,
    /// The name as a plan has it: the contract and the operation, such as
    /// `core/exec`.
    pub name: String,
    /// The names of the arguments.
    pub args: Vec<String>,
    /// The fields of every result of the operation in their order: the
    /// common fields, `output`, and the fields of the contract. A result
    /// has this layout whether its step has an output or not.
    pub result: Vec<String>,
}

/// A session type of the runtime.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SessionType {
    /// The data symbol, such as `rcl_session_ssh`.
    pub symbol: String,
    /// The name as a plan has it: the contract and the type, such as
    /// `ssh/ssh`.
    pub name: String,
    /// The names of the settings.
    pub settings: Vec<String>,
    /// The setting that holds a session, if the type has one.
    pub via: Option<String>,
}

/// A pack for one target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pack {
    /// The name for messages, such as `darwin-arm64`.
    pub name: String,
    /// The LLVM target triple.
    pub triple: String,
    /// The LLVM data layout.
    pub datalayout: String,
    /// The commit of the specification that the runtime pins.
    pub spec_commit: String,
    /// The content of `abi.json`.
    pub abi: Abi,
    /// The content of `abi.ll`: the declarations of the functions and of
    /// the data symbols.
    pub abi_ll: String,
    /// How `lld` links a program for the target.
    pub link: Link,
    /// The directory of the pack, which `{pack}` in the arguments of the
    /// link names. A pack from [`Pack::from_parts`] has none.
    pub dir: Option<PathBuf>,
}

/// The `link` object of `pack.json`: the flavor of `lld` and its arguments
/// for each link mode. `{pack}`, `{input}` and `{output}` stand for the
/// directory of the pack, the bitcode of the scenario and the program. A list
/// is empty if the pack cannot link this kind.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Link {
    /// The flavor of `lld`: `gnu` or `darwin`.
    pub flavor: String,
    /// The arguments with the runtime as bitcode, `rt.bc`.
    #[serde(default)]
    pub merged: Vec<String>,
    /// The arguments with the runtime as native objects, `rt.a`.
    #[serde(default)]
    pub objects: Vec<String>,
    /// The arguments for a shared library. `{symbol}` stands for the function
    /// that it exports, and `{name}` for its file name.
    #[serde(default)]
    pub library: Vec<String>,
}

#[derive(Deserialize)]
struct PackJson {
    triple: String,
    datalayout: String,
    abi: u32,
    spec: SpecJson,
    link: Link,
}

#[derive(Deserialize)]
struct SpecJson {
    commit: String,
}

impl Pack {
    /// Reads the pack in `dir`. Its name is the name of the directory.
    pub fn load(dir: &Path) -> Result<Pack, Error> {
        let read = |file: &str| {
            let path = dir.join(file);
            std::fs::read_to_string(&path).map_err(|e| Error(format!("{}: {e}", path.display())))
        };
        let name = dir.file_name().map_or_else(
            || dir.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let mut pack = Pack::from_parts(
            &name,
            &read("pack.json")?,
            &read("abi.json")?,
            &read("abi.ll")?,
        )?;
        pack.dir =
            Some(std::path::absolute(dir).map_err(|e| Error(format!("{}: {e}", dir.display())))?);
        Ok(pack)
    }

    /// Makes a pack from the text of its three files.
    pub fn from_parts(
        name: &str,
        pack_json: &str,
        abi_json: &str,
        abi_ll: &str,
    ) -> Result<Pack, Error> {
        let pack: PackJson = serde_json::from_str(pack_json)
            .map_err(|e| Error(format!("the pack {name}: pack.json: {e}")))?;
        let abi: Abi = serde_json::from_str(abi_json)
            .map_err(|e| Error(format!("the pack {name}: abi.json: {e}")))?;
        if pack.abi != abi.abi {
            return Err(Error(format!(
                "the pack {name}: pack.json gives the interface {} and abi.json {}",
                pack.abi, abi.abi
            )));
        }
        Ok(Pack {
            name: name.to_owned(),
            triple: pack.triple,
            datalayout: pack.datalayout,
            spec_commit: pack.spec.commit,
            abi,
            abi_ll: abi_ll.to_owned(),
            link: pack.link,
            dir: None,
        })
    }

    /// An exported function.
    pub fn function(&self, name: &str) -> Option<&Function> {
        self.abi.functions.iter().find(|f| f.name == name)
    }

    /// A table.
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.abi.tables.iter().find(|t| t.name == name)
    }

    /// An operation by its name in the plan, such as `core/exec`.
    pub fn operation(&self, name: &str) -> Option<&Operation> {
        self.abi.operations.iter().find(|o| o.name == name)
    }

    /// A session type by its name in the plan, such as `ssh/ssh`.
    pub fn session(&self, name: &str) -> Option<&SessionType> {
        self.abi.sessions.iter().find(|s| s.name == name)
    }
}
