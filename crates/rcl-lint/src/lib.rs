//! Advice on Runcil source: the lint rules, their levels and the lint
//! directives that suppress their advice (language.md, sections 40.6 and
//! 40.7, and design/architecture.md, section 9).
//!
//! A rule reports advice, a code `RCL7xxx` of diagnostics.yaml, and each
//! piece of advice is about one owner of directives, as a whole or about
//! one of its properties. [`RULES`] lists the rules that runcil implements,
//! and [`lint`] runs them on a selected file and applies its directives.
//! A rule that needs the syntax reads the tree alone. No rule changes what
//! the check accepts or what a run does, and no rule runs a command.

mod check;
mod nolint;
mod prelude;
mod read_only;
mod rules;
mod tree;
mod type_reference;
mod visit;
mod words;

use std::collections::HashSet;

use rcl_contract::Contract;
use rcl_diag::{Code, Position};

pub use nolint::{Kind, Owner, locate, owners, suppress, validate};
pub use rules::{Level, Needs, RULES, Rule, rule, runs};

/// The rule of unused entries, which no directive can name.
pub const UNUSED: &str = "unused-nolint";

/// The names of the rules that a directive can name.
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

    /// Whether a directive can name `rule`.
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
    /// The first token of the owner of directives that the advice is
    /// about, after its directives and prefix properties. `None` for
    /// advice about a construct that takes no directive, such as a type.
    pub owner: Option<u32>,
    /// The canonical path of the property that the advice is about, or
    /// `None` for the owner as a whole.
    pub property: Option<String>,
}

/// The advice on a selected file, in the order of positions: the findings
/// of the rules of [`RULES`] for which `runs` holds and the findings in
/// `more`, such as those of the rules of a conformance case, less the
/// advice that a valid entry of `@nolint` matches, and the unused entries.
/// `runs` says whether a rule runs, by its name, also for [`UNUSED`] and
/// for the rules of `more`. A directive names the rules of `registry`.
pub fn lint(
    parsed: &rcl_syntax::Parsed,
    contracts: &[Contract],
    registry: &Registry,
    runs: &dyn Fn(&str) -> bool,
    more: Vec<Finding>,
) -> Vec<Finding> {
    let owners = owners(parsed, contracts);
    let (_, failed) = validate(&owners, registry, &parsed.source);
    let mut findings = more;
    let tree = tree::Tree::new(&parsed.file, &parsed.source, contracts);
    for rule in RULES.iter().filter(|rule| runs(rule.name())) {
        rule.find(&tree, &mut findings);
    }
    suppress(&owners, &failed, &findings, runs, &parsed.source)
}
