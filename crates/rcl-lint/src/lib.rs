//! Advice on Runcil source: the lint rules, their levels and the lint
//! annotations that suppress their advice (language.md, sections 40.6 and
//! 40.7, and design/architecture.md, section 9).
//!
//! A rule reports advice, a code `RCL7xxx` of diagnostics.yaml, and each
//! piece of advice is about one owner of annotations, as a whole or about
//! one of its properties. [`RULES`] lists the rules that runcil implements,
//! and [`lint`] runs them on a selected file and applies its annotations.
//! A rule that needs the syntax reads the tree alone. No rule changes what
//! the check accepts or what a run does, and no rule runs a command.

mod check;
mod file_mode;
mod nolint;
mod prelude;
mod read_only;
mod rules;
mod tree;
mod type_reference;
mod visit;
mod words;

use std::collections::{HashMap, HashSet};

use rcl_check::Notes;
use rcl_contract::Contract;
use rcl_diag::{Code, Position};
use rcl_syntax::Parsed;
use rcl_syntax::ast::{Decl, File};

pub use nolint::{Kind, Owner, locate, owners, suppress, validate};
pub use rules::{Level, Needs, RULES, Rule, rule, runs};

/// The rule of unused entries, which no annotation can name.
pub const UNUSED: &str = "unused-nolint";

/// A selected file, with what the rules and the annotations read besides its
/// tree.
pub struct Unit<'a> {
    parsed: &'a Parsed,
    contracts: &'a [Contract],
    /// The primary parameters of the modules that the file imports, by the
    /// aliases of the imports.
    primaries: HashMap<&'a str, &'a str>,
    /// Those of the operations that these modules declare, by the alias and
    /// the name of the operation.
    exported: HashMap<(&'a str, &'a str), &'a str>,
    notes: Option<&'a Notes>,
}

impl<'a> Unit<'a> {
    /// A file without imports that the check has not seen. `contracts` name
    /// the operations.
    pub fn new(parsed: &'a Parsed, contracts: &'a [Contract]) -> Self {
        Self {
            parsed,
            contracts,
            primaries: HashMap::new(),
            exported: HashMap::new(),
            notes: None,
        }
    }

    /// Adds the files that the file imports, by the aliases of the imports.
    #[must_use]
    pub fn imports(mut self, files: impl IntoIterator<Item = (&'a str, &'a Parsed)>) -> Self {
        let primary = |file: &'a File| {
            let param = file.params().find(|p| p.primary.is_some())?;
            Some(param.name.name.as_str())
        };
        for (alias, parsed) in files {
            if let Some(name) = primary(&parsed.file) {
                self.primaries.insert(alias, name);
            }
            for decl in &parsed.file.declarations {
                if let Decl::Operation(operation) = decl
                    && let Some(name) = primary(&operation.body)
                {
                    let key = (alias, operation.name.name.as_str());
                    self.exported.insert(key, name);
                }
            }
        }
        self
    }

    /// Adds what the check found out about the file. The rules that need it
    /// report nothing without it.
    #[must_use]
    pub fn notes(mut self, notes: Option<&'a Notes>) -> Self {
        self.notes = notes;
        self
    }
}

/// The names of the rules that an annotation can name.
#[derive(Debug, Clone)]
pub struct Registry {
    names: HashSet<String>,
}

impl Registry {
    /// The rules of diagnostics.yaml: each advice code with a `rule`.
    pub fn standard() -> Self {
        Self {
            names: Code::ALL
                .iter()
                .filter_map(|code| code.rule())
                .map(str::to_owned)
                .collect(),
        }
    }

    /// The standard rules and `more`, such as the rules of a lint case.
    pub fn with(more: impl IntoIterator<Item = String>) -> Self {
        let mut registry = Self::standard();
        registry.names.extend(more);
        registry
    }

    /// Whether an annotation can name `rule`.
    pub fn names(&self, rule: &str) -> bool {
        rule != UNUSED && self.names.contains(rule)
    }
}

/// The advice code of a registered rule, by its name, also of
/// [`UNUSED`].
pub fn code(rule: &str) -> Option<Code> {
    Code::ALL.into_iter().find(|code| code.rule() == Some(rule))
}

/// A finding of a rule, before suppression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// The name of the rule.
    pub rule: String,
    /// Where the advice is reported: the position that diagnostics.yaml
    /// gives its code.
    pub at: Position,
    /// The text for a person. It is not part of the language.
    pub message: String,
    /// The first token of the owner of annotations that the advice is
    /// about, after its annotations and prefix properties. `None` for
    /// advice about a construct that takes no annotation, such as a handler.
    pub owner: Option<u32>,
    /// The canonical path of the property that the advice is about, or
    /// `None` for the owner as a whole.
    pub property: Option<String>,
    /// A safe replacement for the given byte span of this source.
    /// The caller applies only the fixes left after suppression.
    pub fix: Option<(rcl_diag::Span, String)>,
}

/// The advice on a selected file, in the order of positions: the findings
/// of the rules of [`RULES`] for which `runs` holds and the findings in
/// `more`, such as those of the rules of a conformance case, less the
/// advice that a valid entry of `@nolint` matches, and the unused entries.
/// `runs` says whether a rule runs, by its name, also for [`UNUSED`] and
/// for the rules of `more`. An annotation names the rules of `registry`.
pub fn lint(
    unit: &Unit<'_>,
    registry: &Registry,
    runs: &dyn Fn(&str) -> bool,
    more: Vec<Finding>,
) -> Vec<Finding> {
    let owners = owners(unit);
    let source = &unit.parsed.source;
    let (_, failed) = validate(&owners, registry, source);
    let mut findings = more;
    let tree = tree::Tree::new(unit);
    for rule in RULES.iter().filter(|rule| runs(rule.name())) {
        for tree in tree.all() {
            rule.find(tree, &mut findings);
        }
    }
    suppress(&owners, &failed, &findings, runs, source)
}
