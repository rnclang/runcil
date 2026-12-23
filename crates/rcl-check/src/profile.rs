//! What the steps of a file need of the profiles of their machines
//! (sessions.md, section 1.3; profiles/README.md, section "The check").
//!
//! A module does not know the machines of its target and of its required
//! sessions, because each of its invocations gives them. The check of a
//! module notes what it needs of them, and [`check`] looks it up when the
//! invocations of all files are known.

use std::collections::HashMap;

use rcl_contract::Profile;
use rcl_diag::{Code, Diagnostic, Position, Span};
use rcl_plan::ModuleId;

use crate::Checker;

/// The machine that a step works on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Machine<'a> {
    /// Its profile is known.
    Known(Known<'a>),
    /// Each invocation of the module gives it: 0 is the target, and the
    /// required sessions follow in the order of their declarations.
    Given(usize),
    /// The session has an error, so a step on it gets no second one.
    Unknown,
}

impl<'a> Machine<'a> {
    /// The machine of a session with this profile.
    pub(crate) fn session(profile: &'a Profile) -> Self {
        Self::Known(Known {
            profile,
            named: true,
        })
    }
}

/// A machine with a known profile.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Known<'a> {
    /// The profile of its system.
    pub profile: &'a Profile,
    /// Whether a declaration, a name or a tool gives the session. Otherwise
    /// it is `local`, which the program needs for it.
    pub named: bool,
}

/// What a step or a session needs of the profile of a machine. A pair is the
/// name of a contract and that of a member of it.
#[derive(Debug, Clone)]
pub(crate) enum Need {
    /// An operation.
    Operation(String, String),
    /// An operation of the prelude that is a module, by its name.
    Prelude(String),
    /// A session type.
    Session(String, String),
    /// The session type of a target that nothing names.
    Unnamed(String, String),
}

impl Need {
    /// The message if the profile does not have it.
    fn lacking(&self, machine: Known<'_>) -> Option<String> {
        let Known { profile, named } = machine;
        let (has, what) = match self {
            Self::Operation(contract, name) => {
                (profile.has_operation(contract, name), name.clone())
            }
            Self::Prelude(name) => (profile.prelude.contains(name), name.clone()),
            Self::Session(contract, name) => (
                profile.has_session(contract, name),
                format!("the session type {name}"),
            ),
            Self::Unnamed(contract, name) => (
                named || profile.has_session(contract, name),
                format!("the session type {name}"),
            ),
        };
        (!has).then(|| format!("the profile {} does not provide {what}", profile.name))
    }
}

/// What a file needs of the machines that its invocations give it, and the
/// machines that it gives to the modules that it invokes.
#[derive(Debug, Clone, Default)]
pub(crate) struct Uses<'a> {
    needs: Vec<(usize, Position, Need)>,
    calls: Vec<(ModuleId, Vec<Machine<'a>>)>,
}

impl<'a> Checker<'a> {
    /// Reports `RCL2104` at `at` if the profile of the machine lacks what a
    /// step or a session needs. A module notes the need if its invocations
    /// give the machine. False after an error.
    ///
    /// A module of the prelude needs nothing: a profile lists its operation
    /// only together with every operation that the module reaches.
    pub(crate) fn need(&mut self, machine: Machine<'a>, at: Span, need: Need) -> bool {
        if self.prelude_body {
            return true;
        }
        match machine {
            Machine::Known(known) => {
                let Some(message) = need.lacking(known) else {
                    return true;
                };
                self.error(Code::NotSupported, at, message);
                false
            }
            Machine::Given(index) => {
                let position = self.source.position(at.start);
                self.uses.needs.push((index, position, need));
                true
            }
            Machine::Unknown => true,
        }
    }

    /// Notes the machines of an invocation of a module: its target and the
    /// sessions that it binds, in the order of the module.
    pub(crate) fn give(&mut self, module: ModuleId, machines: Vec<Machine<'a>>) {
        self.uses.calls.push((module, machines));
    }
}

/// Checks each module with the profiles that its invocations give it. The
/// uses of the modules stand at their identifiers.
///
/// Every need is one of a single machine, so the profiles of each machine
/// are collected on their own. That finds the same errors as a check for
/// each combination of profiles, whose number can grow with every module.
///
/// Each file is checked whether the entry reaches it or not, so an
/// invocation in a module without invocations counts too.
pub(crate) fn check(entry: &Uses<'_>, modules: &[Uses<'_>]) -> Vec<Diagnostic> {
    let mut given: HashMap<(usize, usize), Vec<Known<'_>>> = HashMap::new();
    let mut work = Vec::new();
    for (module, machines) in modules.iter().chain([entry]).flat_map(|uses| &uses.calls) {
        for (index, machine) in machines.iter().enumerate() {
            if let Machine::Known(known) = machine {
                work.push(((*module as usize, index), *known));
            }
        }
    }
    while let Some((machine, known)) = work.pop() {
        let profiles = given.entry(machine).or_default();
        if profiles
            .iter()
            .any(|p| p.named == known.named && p.profile.name == known.profile.name)
        {
            continue;
        }
        profiles.push(known);
        for (module, machines) in &modules[machine.0].calls {
            for (index, passed) in machines.iter().enumerate() {
                if matches!(passed, Machine::Given(from) if *from == machine.1) {
                    work.push(((*module as usize, index), known));
                }
            }
        }
    }
    let mut diags = Vec::new();
    for (module, uses) in modules.iter().enumerate() {
        for (index, position, need) in &uses.needs {
            let profiles = given.get(&(module, *index));
            if let Some(message) = profiles
                .into_iter()
                .flatten()
                .find_map(|known| need.lacking(*known))
            {
                diags.push(Diagnostic::new(
                    Code::NotSupported,
                    position.clone(),
                    message,
                ));
            }
        }
    }
    // An operation can lack in the profile together with the session type of
    // its target. The first one is reported.
    diags.dedup_by(|b, a| a.position == b.position);
    diags
}
