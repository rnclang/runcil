//! The options of a run over an inventory (inventory.md of rnclang/rnclang,
//! sections 4 and 6).
//!
//! A scenario with a parameter of the type `Inventory` gets the selected
//! hosts from `--inventory` and `--limit`, which its program reads. A
//! scenario without one runs through the wrapper of section 5, which takes
//! the options of section 6 before the path.

use rcl_plan::{Plan, Type};

use crate::Failure;

/// The options of section 6 that take a value, but for `--forks` and
/// `--max-failures`, which are options of a program too ([`Wrapper::count`]).
const VALUE_OPTIONS: [&str; 5] = [
    "--user",
    "--identity-file",
    "--verify",
    "--os",
    "--become-user",
];

/// The options of section 6 that take no value.
const FLAG_OPTIONS: [&str; 3] = ["--ask-password", "--become", "--ask-become-password"];

/// The options of section 6 before the path, by their names, in the order
/// of the command line.
#[derive(Default)]
pub struct Wrapper {
    given: Vec<String>,
}

impl Wrapper {
    /// Takes `name` if it is an option of section 6 that `run` keeps.
    /// `inline` is the value after `=`, and `value` reads the next
    /// argument. Returns whether `name` was such an option.
    pub fn take<'a>(
        &mut self,
        name: &str,
        inline: Option<&'a str>,
        value: impl FnOnce() -> Result<&'a str, Failure>,
    ) -> Result<bool, Failure> {
        if FLAG_OPTIONS.contains(&name) {
            if inline.is_some() {
                return Err(Failure::Usage(format!("{name} takes no value")));
            }
        } else if VALUE_OPTIONS.contains(&name) {
            let value = value()?;
            match name {
                "--verify" if !matches!(value, "known" | "new") => {
                    return Err(Failure::Usage(format!(
                        "--verify {value:?} is neither known nor new"
                    )));
                }
                "--os" => {
                    crate::source::os_option(value)?;
                }
                _ => {}
            }
        } else {
            return Ok(false);
        }
        self.once(name)?;
        Ok(true)
    }

    /// Checks a value of `--forks` or `--max-failures` before the path
    /// and notes the option.
    pub fn count(&mut self, name: &str, value: Option<&str>) -> Result<(), Failure> {
        if let Some(value) = value
            && !value.parse::<u64>().is_ok_and(|n| n >= 1)
        {
            return Err(Failure::Usage(format!(
                "{name} {value:?} is no integer of at least 1"
            )));
        }
        self.once(name)
    }

    fn once(&mut self, name: &str) -> Result<(), Failure> {
        if self.given.iter().any(|g| g == name) {
            return Err(Failure::Usage(format!("{name} is given twice")));
        }
        self.given.push(name.to_owned());
        Ok(())
    }

    /// Checks the options that need another, once the command line of
    /// `run` is read.
    pub fn validate(&self) -> Result<(), Failure> {
        let become_ = self.given.iter().any(|g| g == "--become");
        match self
            .given
            .iter()
            .find(|g| matches!(g.as_str(), "--become-user" | "--ask-become-password"))
        {
            Some(name) if !become_ => Err(Failure::Usage(format!("{name} needs --become"))),
            _ => Ok(()),
        }
    }

    /// Decides how the checked scenario runs. `program` and `scenario` are
    /// the arguments of the program before and after the path. A scenario
    /// with a parameter of the type `Inventory` runs as itself, and so does
    /// a run without `--inventory`. Otherwise the run needs the wrapper.
    pub fn check(&self, plan: &Plan, program: &[&str], scenario: &[&str]) -> Result<(), Failure> {
        let inventory = has_option(program, "--inventory") || has_option(scenario, "--inventory");
        if inventory_parameter(plan) {
            return match self.given.first() {
                Some(name) => Err(Failure::Usage(format!(
                    "{name} belongs to a run through the wrapper, and the scenario has a parameter of the type Inventory"
                ))),
                None => Ok(()),
            };
        }
        if !inventory {
            if let Some(name) = self.given.first() {
                return Err(Failure::Usage(format!("{name} needs --inventory")));
            }
            if has_option(program, "--limit") {
                return Err(Failure::Usage("--limit needs --inventory".to_owned()));
            }
            return Ok(());
        }
        // The wrapper needs secrets, sessions in groups, `on` and `using`
        // (rnclang/runcil#25, #26 and #31), and the runtime opens no ssh
        // session yet (rnclang/runtime#33).
        Err(Failure::Error(
            "runcil cannot run a scenario over an inventory through the wrapper yet; \
             a scenario with a parameter of the type Inventory gets the hosts itself"
                .to_owned(),
        ))
    }
}

/// Whether the entry scenario has a parameter of the type `Inventory`.
fn inventory_parameter(plan: &Plan) -> bool {
    plan.scenario.params.iter().any(|p| {
        plan.variables
            .get(p.var as usize)
            .is_some_and(|v| matches!(&v.ty, Type::Record(name) if name == "core/Inventory"))
    })
}

/// Whether `args` give the option `name` before a `--`.
fn has_option(args: &[&str], name: &str) -> bool {
    args.iter()
        .take_while(|a| **a != "--")
        .any(|a| *a == name || a.strip_prefix(name).is_some_and(|r| r.starts_with('=')))
}
