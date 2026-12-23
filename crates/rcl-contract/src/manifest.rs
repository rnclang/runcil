//! The manifest of a package of modules: the operations that are modules
//! (language.md, section 13.16; `rnclang/std/README.md`, "The keys of a
//! manifest"), and the prelude of the pinned specification.

use crate::yaml::{self, Node};
use crate::{Error, duration, keys, map, text_of};

/// A manifest: `package.yaml` of a package or of the prelude.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The name, such as `std/prelude`.
    pub package: String,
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
                "types",
            ],
        )?;
        if text_of(&node, "language")? != "1" {
            return Err(Error("a manifest has the language 1".to_owned()));
        }
        let package = text_of(&node, "package")?.to_owned();
        let mut operations = Vec::new();
        for (name, entry) in map(&node, "operations")? {
            operations.push(operation(name, entry)?);
        }
        Ok(Manifest {
            package,
            operations,
        })
    }

    /// The operation with the name `name`.
    pub fn operation(&self, name: &str) -> Option<&Operation> {
        self.operations.iter().find(|o| o.name == name)
    }
}

fn operation(name: &str, entry: &Node) -> Result<Operation, Error> {
    keys(entry, name, &["module", "timeout", "once"])?;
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
