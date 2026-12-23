//! The options of a run over an inventory (inventory.md of rnclang/rnclang,
//! sections 4 and 6).
//!
//! A scenario with a parameter of the type `Inventory` gets the selected
//! hosts from `--inventory` and `--limit`, which its program reads. A
//! scenario without one runs through the wrapper of section 5, which takes
//! the options of section 6 before the path.

use rcl_project::Login;

use crate::Failure;

/// The options of section 6 before the path, but for `--forks` and
/// `--max-failures`, which are options of a program too
/// ([`Options::count`]).
#[derive(Default)]
pub struct Options {
    /// The names of all options of section 6, in the order of the command
    /// line.
    given: Vec<String>,
    /// What the wrapper is written from.
    pub login: Login,
    /// The path of `--identity-file`.
    identity: Option<String>,
}

impl Options {
    /// Takes `name` if it is an option of section 6 that `run` keeps.
    /// `inline` is the value after `=`, and `value` reads the next
    /// argument. Returns whether `name` was such an option.
    pub fn take<'a>(
        &mut self,
        name: &str,
        inline: Option<&'a str>,
        value: impl FnOnce() -> Result<&'a str, Failure>,
    ) -> Result<bool, Failure> {
        let login = &mut self.login;
        let flag = match name {
            "--ask-password" => &mut login.password,
            "--become" => &mut login.sudo,
            "--ask-become-password" => &mut login.sudo_password,
            _ => {
                match name {
                    "--user" => login.user = Some(value()?.to_owned()),
                    "--become-user" => login.sudo_user = Some(value()?.to_owned()),
                    "--os" => login.os = Some(crate::source::os_option(value()?)?),
                    "--identity-file" => {
                        login.identity = true;
                        self.identity = Some(value()?.to_owned());
                    }
                    "--verify" => {
                        let value = value()?;
                        if !matches!(value, "known" | "new") {
                            return Err(Failure::Usage(format!(
                                "--verify {value:?} is neither known nor new"
                            )));
                        }
                        login.verify = Some(value.to_owned());
                    }
                    _ => return Ok(false),
                }
                self.once(name)?;
                return Ok(true);
            }
        };
        if inline.is_some() {
            return Err(Failure::Usage(format!("{name} takes no value")));
        }
        *flag = true;
        self.once(name)?;
        Ok(true)
    }

    /// Checks a value of `--forks` or `--max-failures` before the path
    /// and notes the option.
    pub fn count(&mut self, name: &str, value: &str) -> Result<(), Failure> {
        if !value.parse::<i64>().is_ok_and(|n| n >= 1) {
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
        let mut names = self.given.iter();
        match names.find(|g| matches!(g.as_str(), "--become-user" | "--ask-become-password")) {
            Some(name) if !self.login.sudo => Err(Failure::Usage(format!("{name} needs --become"))),
            _ => Ok(()),
        }
    }

    /// Checks the options of a run without the wrapper. `inventory` is
    /// whether the command line has `--inventory`, so that the scenario has
    /// a parameter for it, and `program` are the options of the program
    /// before the path.
    pub fn unused(&self, inventory: bool, program: &[&str]) -> Result<(), Failure> {
        if let Some(name) = self.given.first() {
            return Err(Failure::Usage(match inventory {
                true => format!(
                    "{name} belongs to a run through the wrapper, and the scenario has a parameter of the type Inventory"
                ),
                false => format!("{name} needs --inventory"),
            }));
        }
        if !inventory && has_option(program, "--limit") {
            return Err(Failure::Usage("--limit needs --inventory".to_owned()));
        }
        Ok(())
    }

    /// The options of the program of `wrapper` that no option of the
    /// command line gives: the source of the key.
    pub fn arguments(&self, wrapper: &rcl_project::Wrapper) -> Vec<String> {
        match &self.identity {
            Some(path) => vec![format!("--secret-file={}={path}", wrapper.identity)],
            None => Vec::new(),
        }
    }
}

/// Whether `args` give the option `name` before a `--`.
pub fn has_option(args: &[&str], name: &str) -> bool {
    args.iter()
        .take_while(|a| **a != "--")
        .any(|a| *a == name || a.strip_prefix(name).is_some_and(|r| r.starts_with('=')))
}
