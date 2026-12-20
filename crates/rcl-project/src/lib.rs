//! Load only the files reachable from one entry. Disk projects and the
//! in-memory projects of the specification follow the same path rules.

mod path;

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use path::{Files, Problem, Reader};
use rcl_check::{Checked, Module};
use rcl_contract::{Contract, Profile};
use rcl_diag::{Code, Diagnostic, Source};
use rcl_syntax::ast::Decl;

/// Limits on the bytes read from a project (values.md, section 18).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest allowed file in bytes.
    pub file: u64,
    /// Largest allowed total in bytes.
    pub project: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            file: 256 << 20,
            project: 1 << 30,
        }
    }
}

/// Options common to loading a project for any command.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Use this root instead of searching for the nearest manifest.
    pub root: Option<PathBuf>,
    /// Maximum sizes of the inputs.
    pub limits: Limits,
}

/// A parsed project with an entry at index zero. A module is loaded once
/// per logical name, regardless of how many paths reach it.
pub struct Project {
    root: PathBuf,
    modules: Vec<Module>,
    assets: HashMap<String, Vec<u8>>,
    problems: Vec<Diagnostic>,
}

impl Project {
    /// Load an entry file and its local imports.
    ///
    /// # Errors
    ///
    /// An unreadable or oversized entry is an input error. A problem in an
    /// import is reported at its path by [Project::check].
    pub fn load(entry: &Path, options: &Options) -> io::Result<Self> {
        let (root, name) = path::root(entry, options.root.as_deref())?;
        Self::read(
            root.clone(),
            name,
            Reader::new(Files::Disk(root), options.limits),
        )
    }

    /// Load the project of a conformance case, rooted at `main.rcl`.
    ///
    /// # Errors
    ///
    /// The entry file must fit both limits.
    pub fn memory(entry: &str, others: &[(String, String)], limits: Limits) -> io::Result<Self> {
        let mut files: HashMap<_, _> = others
            .iter()
            .map(|(name, contents)| (name.as_str(), contents.as_bytes()))
            .collect();
        files.insert("main.rcl", entry.as_bytes());
        Self::read(
            PathBuf::new(),
            "main.rcl".into(),
            Reader::new(Files::Memory(files), limits),
        )
    }

    fn read(root: PathBuf, entry: String, mut reader: Reader<'_>) -> io::Result<Self> {
        let bytes = reader.read(&entry).map_err(Problem::entry)?;
        let mut modules = vec![module(&entry, &bytes)];
        drop(bytes);
        let mut names = HashMap::from([(entry, 0)]);
        let mut loaded = HashMap::new();
        let mut problems = Vec::new();
        let mut current = 0;
        while current < modules.len() {
            let parsed = &modules[current].parsed;
            let mut next = Vec::new();
            let mut imports = Vec::new();
            for decl in &parsed.file.declarations {
                let Decl::Import(import) = decl else { continue };
                let Some(path) = import.path.literal() else {
                    continue;
                };
                let at = parsed.source.position(import.path.span.start);
                if !path.starts_with("./") && !path.starts_with("../") {
                    problems.push(Diagnostic::new(
                        Code::NotSupported,
                        at,
                        "package imports are not yet supported",
                    ));
                    continue;
                }
                let index = path::resolve(parsed.source.name(), &path).and_then(|name| {
                    if let Some(&known) = names.get(&name) {
                        return Ok(known);
                    }
                    let data = reader.read(&name)?;
                    let index = modules.len() + next.len();
                    next.push(module(&name, &data));
                    names.insert(name, index);
                    Ok(index)
                });
                match index {
                    Ok(i) => imports.push(i),
                    Err(problem) => problems.push(problem.diagnostic(at, &path)),
                }
            }
            assets(parsed, &mut reader, &mut loaded, &mut problems);
            modules[current].imports = imports;
            modules.extend(next);
            current += 1;
        }
        Ok(Self {
            root,
            modules,
            assets: loaded,
            problems,
        })
    }

    /// Bytes of a static resource or an external template, keyed by its
    /// normalized name within the project.
    pub fn asset(&self, name: &str) -> Option<&[u8]> {
        self.assets.get(name).map(Vec::as_slice)
    }

    /// The source of a file under its logical name.
    pub fn source(&self, name: &str) -> Option<&Source> {
        self.modules
            .iter()
            .map(|m| &m.parsed.source)
            .find(|src| src.name() == name)
    }

    /// The physical root on disk, or an empty path for a memory project.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The logical name that appears in the plan for the entry file.
    pub fn entry(&self) -> &str {
        self.modules[0].parsed.source.name()
    }

    /// Check all reachable files. Select only the entry's tests.
    ///
    /// # Errors
    ///
    /// Syntax errors in any module precede the diagnostics of the check.
    pub fn check(
        &self,
        contracts: &[Contract],
        profile: &Profile,
    ) -> Result<Checked, Vec<Diagnostic>> {
        if !self.problems.is_empty() && self.modules.iter().all(|m| m.parsed.diagnostics.is_empty())
        {
            let mut problems = self.problems.clone();
            rcl_diag::sort(&mut problems);
            return Err(problems);
        }
        rcl_check::check_project(&self.modules, contracts, profile)
    }
}

fn module(name: &str, data: &[u8]) -> Module {
    Module {
        parsed: rcl_syntax::parse(name, data),
        imports: Vec::new(),
    }
}

/// Read static references under the same prefix, root and byte limits as
/// local imports. No parsing or expression evaluation is needed for paths.
fn assets(
    parsed: &rcl_syntax::Parsed,
    reader: &mut Reader<'_>,
    loaded: &mut HashMap<String, Vec<u8>>,
    problems: &mut Vec<Diagnostic>,
) {
    use rcl_syntax::ast::{ArgValue, Expr};
    for decl in &parsed.file.declarations {
        let mut read = |literal: &rcl_syntax::ast::Str, text: bool, external: bool| {
            let Some(path) = literal.literal() else {
                return;
            };
            let at = parsed.source.position(literal.span.start);
            let result = path::resolve(parsed.source.name(), &path).and_then(|name| {
                if !loaded.contains_key(&name) {
                    let bytes = reader.read(&name)?;
                    loaded.insert(name.clone(), bytes);
                }
                Ok(name)
            });
            match result {
                Ok(name) => {
                    let data = &loaded[&name];
                    if text && std::str::from_utf8(data).is_err() {
                        problems.push(Diagnostic::new(
                            Code::InvalidText,
                            at,
                            "the referenced text is not UTF-8",
                        ));
                    } else if external && data.starts_with(b"\xef\xbb\xbf") {
                        problems.push(Diagnostic::new(
                            Code::InvalidCharacter,
                            Source::new(name, "").position(0),
                            "unexpected byte order mark in a template",
                        ));
                    }
                }
                Err(problem) => problems.push(problem.diagnostic(at, &path)),
            }
        };
        match decl {
            Decl::Resources(resources) => {
                for asset in &resources.assets {
                    read(&asset.path, asset.kind.name == "text", false);
                }
            }
            Decl::Template(t) if t.body.key.name == "source" => {
                if let ArgValue::Expr(Expr::Str(s)) = &t.body.value {
                    read(s, true, true);
                }
            }
            _ => {}
        }
    }
}

impl Problem {
    fn diagnostic(self, at: rcl_diag::Position, path: &str) -> Diagnostic {
        let (code, message) = match self {
            Self::Outside => (
                Code::InvalidPath,
                "invalid path or path outside the project",
            ),
            Self::TooLarge => (Code::FileTooLarge, "file or project exceeds its size limit"),
            Self::Read(_) => (Code::ModuleNotFound, "cannot read file"),
        };
        Diagnostic::new(code, at, format!("{message}: {path:?}"))
    }
}
