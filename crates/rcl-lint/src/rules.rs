//! The rules that runcil implements, what each needs, and the levels of a
//! rule (language.md, sections 40.6 and 40.7).

use std::fmt;
use std::str::FromStr;

use rcl_diag::Code;

use crate::tree::{self, Tree};
use crate::{Finding, UNUSED};
use crate::{check, file_mode, prelude, read_only, type_reference};

/// What a rule needs. A rule that needs the check runs only when the check
/// passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// The tree of the file alone.
    Syntax,
    /// The names, types and contracts that the check resolved.
    Check,
}

/// The level of a rule. A level changes how advice is reported, and not
/// what an annotation matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The rule does not run.
    Off,
    /// The rule reports advice.
    Advice,
    /// The rule reports its advice as errors.
    Error,
}

impl Level {
    /// The level of the rule `name` in a project that does not name it.
    pub fn default_of(name: &str) -> Level {
        match rule(name) {
            Some(rule) if rule.code.off_by_default() => Level::Off,
            _ => Level::Advice,
        }
    }
}

impl FromStr for Level {
    type Err = ();

    /// Parses `off`, `advice` or `error`.
    fn from_str(s: &str) -> Result<Level, ()> {
        match s {
            "off" => Ok(Level::Off),
            "advice" => Ok(Level::Advice),
            "error" => Ok(Level::Error),
            _ => Err(()),
        }
    }
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Level::Off => "off",
            Level::Advice => "advice",
            Level::Error => "error",
        })
    }
}

/// A lint rule that runcil implements.
pub struct Rule {
    /// The advice code of the rule. diagnostics.yaml gives its name.
    pub code: Code,
    /// What the rule needs.
    pub needs: Needs,
    find: fn(&Tree<'_>, &mut Vec<Finding>),
}

impl Rule {
    /// The name of the rule, such as `shell-in-exec`.
    pub fn name(&self) -> &'static str {
        self.code.rule().expect("an advice code names its rule")
    }

    /// Adds the findings of the rule on `tree` to `out`.
    pub(crate) fn find(&self, tree: &Tree<'_>, out: &mut Vec<Finding>) {
        (self.find)(tree, out);
    }
}

impl fmt::Debug for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rule")
            .field("code", &self.code)
            .field("needs", &self.needs)
            .finish_non_exhaustive()
    }
}

/// The rules that runcil implements, in the order of their codes.
pub static RULES: &[Rule] = &[
    Rule {
        code: Code::MissingTitle,
        needs: Needs::Check,
        find: check::missing_title,
    },
    Rule {
        code: Code::ShellInExec,
        needs: Needs::Syntax,
        find: tree::shell_in_exec,
    },
    Rule {
        code: Code::NeedlessShell,
        needs: Needs::Syntax,
        find: tree::needless_shell,
    },
    Rule {
        code: Code::ProcessForOperation,
        needs: Needs::Syntax,
        find: tree::process_for_operation,
    },
    Rule {
        code: Code::UnusedName,
        needs: Needs::Check,
        find: check::unused,
    },
    Rule {
        code: Code::IgnoredFailure,
        needs: Needs::Check,
        find: check::ignored_failure,
    },
    Rule {
        code: Code::ExposedSecret,
        needs: Needs::Check,
        find: check::exposed_secret,
    },
    Rule {
        code: Code::UntrimmedOutput,
        needs: Needs::Check,
        find: check::untrimmed_stdout,
    },
    Rule {
        code: Code::ShortFormAvailable,
        needs: Needs::Check,
        find: check::short_form,
    },
    Rule {
        code: Code::ConstantGuard,
        needs: Needs::Check,
        find: check::constant_guard,
    },
    Rule {
        code: Code::TriesWithoutDelay,
        needs: Needs::Syntax,
        find: tree::attempts_without_delay,
    },
    Rule {
        code: Code::LocalInTargetGroup,
        needs: Needs::Check,
        find: check::local_in_group,
    },
    Rule {
        code: Code::NotCamelCase,
        needs: Needs::Syntax,
        find: tree::camel_case,
    },
    Rule {
        code: Code::Deprecated,
        needs: Needs::Check,
        find: check::deprecated,
    },
    Rule {
        code: Code::UnconditionalProcess,
        needs: Needs::Check,
        find: check::unconditional_process,
    },
    Rule {
        code: Code::SuspiciousReadOnly,
        needs: Needs::Syntax,
        find: read_only::suspicious_read_only,
    },
    Rule {
        code: Code::MisleadingTypeReference,
        needs: Needs::Check,
        find: type_reference::misleading_type_reference,
    },
    Rule {
        code: Code::HidesPreludeName,
        needs: Needs::Check,
        find: prelude::hides_prelude_name,
    },
    Rule {
        code: Code::UnencodedInsertion,
        needs: Needs::Check,
        find: check::unencoded_insertion,
    },
    Rule {
        code: Code::PromptWithoutDefault,
        needs: Needs::Check,
        find: check::prompt_without_default,
    },
    Rule {
        code: Code::UnguardedReboot,
        needs: Needs::Check,
        find: check::unguarded_reboot,
    },
    Rule {
        code: Code::NotifyOrder,
        needs: Needs::Check,
        find: check::notify_order,
    },
    Rule {
        code: Code::OctalFileMode,
        needs: Needs::Check,
        find: file_mode::octal_file_mode,
    },
];

/// The implemented rule with the name `name`.
pub fn rule(name: &str) -> Option<&'static Rule> {
    RULES.iter().find(|rule| rule.name() == name)
}

/// Whether the rule `name` runs at `level`, when the check passed if
/// `checked` holds. [`UNUSED`] runs at every level but `off`. A rule that
/// runcil does not implement never runs, so no entry of `@nolint` for it is
/// reported as unused.
pub fn runs(name: &str, level: Level, checked: bool) -> bool {
    level != Level::Off
        && (name == UNUSED || rule(name).is_some_and(|r| checked || r.needs == Needs::Syntax))
}
