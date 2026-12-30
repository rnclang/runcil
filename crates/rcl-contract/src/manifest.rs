//! The manifest of a package of modules: the operations that are modules
//! (language.md, section 13.16; `rnclang/std/README.md`, "The keys of a
//! manifest"), and the prelude of the pinned specification.

use std::collections::BTreeMap;

use crate::yaml::{self, Node};
use crate::{Error, duration, flag, keys, map, text_of};

/// A manifest: `package.yaml` of a package or of the prelude.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The name, such as `std/prelude`.
    pub package: String,
    /// Named public strings that need no operation module.
    pub constants: BTreeMap<String, String>,
    /// The operations, in the order of the manifest.
    pub operations: Vec<Operation>,
}

/// An operation that is a module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// The name, such as `file.line`.
    pub name: String,
    /// The module, relative to the manifest, without the leading `./`.
    pub module: String,
    /// The default deadline of an invocation as written, such as `30m`.
    /// Without it the default is that of a contract without `timeout`.
    pub timeout: Option<String>,
    /// `once: session`: the engine performs the operation once for each
    /// session.
    pub once: bool,
    /// The thing that the operation manages.
    pub manages: Option<Manages>,
}

/// The key `manages` of an operation (`contracts/README.md`, section "The
/// thing that an operation manages").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manages {
    /// The kind, such as `file` or `std/cron/job`.
    pub kind: String,
    /// The arguments or parameters that name the thing, in their order.
    pub key: Vec<String>,
    /// Whether other steps can manage the rest of the thing.
    pub part: bool,
}

/// The kinds of the prelude.
const KINDS: [&str; 6] = ["file", "directory", "package", "service", "user", "group"];

impl Manages {
    /// The key `manages` of the operation `name` in `entry`. A kind that is
    /// not one of the prelude stands behind the name of `package`.
    pub(crate) fn read(
        name: &str,
        entry: &Node,
        package: Option<&str>,
    ) -> Result<Option<Manages>, Error> {
        let Some(node) = entry.get("manages") else {
            return Ok(None);
        };
        keys(node, &format!("{name}.manages"), &["kind", "key", "part"])?;
        let kind = text_of(node, "kind")?;
        let own = package
            .and_then(|p| kind.strip_prefix(p)?.strip_prefix('/'))
            .is_some_and(|k| !k.is_empty() && !k.contains('/'));
        if !own && !KINDS.contains(&kind) {
            return Err(Error(format!(
                "{name}: the kind {kind} is not one of the prelude and does not stand behind the name of the package"
            )));
        }
        let key: Option<Vec<String>> = node
            .get("key")
            .and_then(Node::as_seq)
            .and_then(|key| key.iter().map(|k| k.as_str().map(str::to_owned)).collect());
        let key = key.ok_or_else(|| Error(format!("{name}: the key of manages is no list")))?;
        if (1..key.len()).any(|i| key[..i].contains(&key[i])) {
            return Err(Error(format!("{name}: manages names a parameter twice")));
        }
        Ok(Some(Manages {
            kind: kind.to_owned(),
            key,
            part: flag(node, "part")?,
        }))
    }
}

impl Manifest {
    /// Reads a manifest from its text.
    ///
    /// # Errors
    ///
    /// If the text is not a manifest of language 1, or uses a key that
    /// `rnclang/std/README.md` does not define.
    pub fn parse(text: &str) -> Result<Manifest, Error> {
        let node = yaml::parse(text).map_err(Error)?;
        keys(
            &node,
            "a manifest",
            &[
                "package",
                "version",
                "language",
                "description",
                "license",
                "operations",
                "constants",
                "types",
            ],
        )?;
        if text_of(&node, "language")? != "1" {
            return Err(Error("a manifest has the language 1".to_owned()));
        }
        let package = text_of(&node, "package")?.to_owned();
        let mut operations = Vec::new();
        for (name, entry) in map(&node, "operations")? {
            operations.push(operation(&package, name, entry)?);
        }
        let mut constants = BTreeMap::new();
        if let Some(node) = node.get("constants") {
            let entries = node
                .entries()
                .ok_or_else(|| Error("constants must be a mapping".to_owned()))?;
            for (name, value) in entries {
                check_constant_name(name, &operations)?;
                let text = value
                    .as_str()
                    .ok_or_else(|| Error(format!("{name}: expected a string constant")))?;
                constants.insert(name.clone(), text.to_owned());
            }
        }
        Ok(Manifest {
            package,
            operations,
            constants,
        })
    }

    /// The operation with the name `name`.
    pub fn operation(&self, name: &str) -> Option<&Operation> {
        self.operations.iter().find(|o| o.name == name)
    }
}

/// Check a constant name against the operations of the same package.
///
/// # Errors
///
/// A constant has one name and cannot hide an operation or a group of
/// operations (project.md, section 3).
pub fn check_constant_name(name: &str, operations: &[Operation]) -> Result<(), Error> {
    if !name.starts_with(|c: char| c.is_ascii_lowercase())
        || !name.bytes().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(Error(format!("{name:?} is not a constant name")));
    }
    if operations
        .iter()
        .any(|op| op.name.split('.').next() == Some(name))
    {
        return Err(Error(format!(
            "{name}: a constant cannot hide a package operation"
        )));
    }
    Ok(())
}

/// Read one operation with the same rules for standard and project packages.
///
/// # Errors
///
/// The entry must name a module and have valid settings for a module operation.
pub fn operation(package: &str, name: &str, entry: &Node) -> Result<Operation, Error> {
    keys(entry, name, &["module", "timeout", "once", "manages"])?;
    let module = text_of(entry, "module")?;
    let Some(module) = module.strip_prefix("./") else {
        return Err(Error(format!("{name}: the module does not start with ./")));
    };
    let timeout = match entry.get("timeout") {
        None => None,
        Some(_) => {
            let text = text_of(entry, "timeout")?;
            if !duration(text, true) {
                return Err(Error(format!(
                    "{name}: the timeout {text:?} is no duration"
                )));
            }
            Some(text.to_owned())
        }
    };
    let once = match entry.get("once").map(Node::as_str) {
        None => false,
        Some(Some("session")) => true,
        Some(_) => return Err(Error(format!("{name}: once is not session"))),
    };
    Ok(Operation {
        name: name.to_owned(),
        module: module.to_owned(),
        timeout,
        once,
        manages: Manages::read(name, entry, Some(package))?,
    })
}

/// The manifest of the prelude of the pinned specification,
/// `std/prelude/package.yaml`.
///
/// # Panics
///
/// If the file is missing or is no valid manifest. The tests of this crate
/// read it.
pub fn prelude() -> Manifest {
    let text = prelude_file("package.yaml").expect("the prelude has a manifest");
    Manifest::parse(text).unwrap_or_else(|e| panic!("std/prelude/package.yaml: {e}"))
}

/// The text of a file of `std/prelude/` of the pinned specification, by its
/// name in that directory.
pub fn prelude_file(name: &str) -> Option<&'static str> {
    std_file(&format!("prelude/{name}"))
}

/// The text of a file of `std/` of the pinned specification, by its path
/// below `std/`, such as `apt/package.yaml`.
pub fn std_file(path: &str) -> Option<&'static str> {
    crate::files::STD
        .iter()
        .find(|(file, _)| *file == path)
        .map(|(_, text)| *text)
}

/// The modules of `std/` of the pinned specification: the path of each
/// below `std/`, such as `apt/key.rcl`, and its text.
pub fn std_modules() -> impl Iterator<Item = (&'static str, &'static str)> {
    crate::files::STD
        .iter()
        .filter(|(file, _)| file.ends_with(".rcl"))
        .copied()
}

/// The prelude and the standard packages of the pinned specification: the
/// name of the directory below `std/` and the manifest of each.
///
/// # Panics
///
/// As for [`prelude`].
pub fn std() -> impl Iterator<Item = (&'static str, Manifest)> {
    crate::files::STD.iter().filter_map(|(file, text)| {
        let name = file.strip_suffix("/package.yaml")?;
        let manifest = Manifest::parse(text).unwrap_or_else(|e| panic!("std/{file}: {e}"));
        Some((name, manifest))
    })
}

/// Whether `name` is a standard package that a scenario can import: a
/// directory of `std/` with a manifest, other than the prelude.
pub fn is_std_package(name: &str) -> bool {
    name != "prelude" && std_file(&format!("{name}/package.yaml")).is_some()
}
