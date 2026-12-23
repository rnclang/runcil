//! Sessions: the declarations of a sequence, the settings of a session, and
//! the places that name one (`sessions.md`, sections 1 to 3, and
//! `design/runtime.md`, sections 13.15 and 13.16, in rnclang/rnclang).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Arg, Error, Handler, Plan, Pos, Scenario, Sequence, Step};

/// The identifier of a [`Session`]: unique in its scenario.
pub type SessionId = u32;

/// A session of a sequence. A run of the sequence has one session for each.
///
/// The sessions of a sequence stand in the order in which they count as
/// declared: the managed and the required ones in the order of their
/// declarations, then the undeclared ones in the order of their first use.
/// An undeclared session that a setting names stands before the session
/// with that setting. The sessions are closed in the reverse order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    /// The identifier that [`crate::Operation::target`], [`On`], [`Bound`],
    /// [`Settings`] and [`Session::via`] name.
    pub id: SessionId,
    /// Who declares and who owns the session.
    pub kind: SessionKind,
    /// The name of the session. An undeclared one has the name of its type.
    pub name: String,
    /// The session type by its contract, such as `ssh/ssh`. For a required
    /// session, it can be an interface, such as `core/host`.
    #[serde(rename = "type")]
    pub ty: String,
    /// The session that a setting names, such as `via` of `sudo`: one that
    /// stands before this one, or one of a sequence around. `None` if the
    /// setting is not given, and for the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<SessionId>,
    /// The name of the profile of the machine, for a type whose contract
    /// names it with a setting, such as `os` of `ssh` (`sessions.md`,
    /// section 1.3). The profile of every other session is that of another
    /// session or of the program, and in a module it can differ from one
    /// invocation to the next.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The kernel of that profile, as `uname -s` prints it. When the
    /// session opens, the run compares it with that of the machine
    /// (`sessions.md`, section 4.2). Without it nothing is compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<String>,
    /// The name in the declaration, or the first use of an undeclared
    /// session.
    pub at: Pos,
}

/// Who declares a [`Session`], and who opens and closes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// An entry of a `sessions` block, of the file or of a group. A
    /// [`Step::Session`] of the same sequence binds its settings.
    Managed,
    /// `session name: type`: the caller of the module binds and owns it.
    Required,
    /// A session type that stands for a session, such as `sudo` in
    /// `sudo.exec`. Its settings have their defaults.
    Undeclared,
}

/// The settings of a managed session, bound where the run reaches the
/// declaration (`sessions.md`, section 2.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// A managed session of the sequence of this step.
    pub session: SessionId,
    /// The settings that the declaration gives, by the names of the
    /// contract. A setting that is a session is [`Session::via`] instead.
    pub args: Vec<Arg>,
}

/// `on` of a group: the target of its steps, its handlers and its hooks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct On {
    /// The session, also a managed one of the group itself.
    pub session: SessionId,
    /// The value of `on`.
    pub at: Pos,
}

/// The session that an invocation binds to a required session of a module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bound {
    /// The name of the required session.
    pub name: String,
    /// The session of the caller, or `None` for its target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// The name of the session in `using`.
    pub at: Pos,
}

macro_rules! fail {
    ($($arg:tt)*) => {
        return Err(Error(format!($($arg)*)))
    };
}

/// Checks the sessions of a scenario and every place that names one: a place
/// names a session of its own sequence or of one around it.
pub(crate) fn validate(plan: &Plan, scenario: &Scenario) -> Result<(), Error> {
    let mut check = Check {
        plan,
        seen: BTreeSet::new(),
        visible: Vec::new(),
    };
    check.sequence(
        &scenario.sessions,
        &scenario.steps,
        &scenario.handlers,
        &[
            SessionKind::Managed,
            SessionKind::Required,
            SessionKind::Undeclared,
        ],
    )
}

struct Check<'a> {
    plan: &'a Plan,
    /// The identifiers so far.
    seen: BTreeSet<SessionId>,
    /// The sessions of the sequences that are open.
    visible: Vec<SessionId>,
}

impl Check<'_> {
    fn sequence(
        &mut self,
        sessions: &[Session],
        steps: &[Step],
        handlers: &[Handler],
        kinds: &[SessionKind],
    ) -> Result<(), Error> {
        let outer = self.visible.len();
        self.open(sessions, steps, kinds)?;
        self.steps(steps, handlers)?;
        self.visible.truncate(outer);
        Ok(())
    }

    /// Makes the sessions of a sequence visible.
    fn open(
        &mut self,
        sessions: &[Session],
        steps: &[Step],
        kinds: &[SessionKind],
    ) -> Result<(), Error> {
        for session in sessions {
            if !kinds.contains(&session.kind) {
                fail!("{} declares a session of another sequence", session.at);
            }
            if session
                .ty
                .split_once('/')
                .is_none_or(|(c, n)| c.is_empty() || n.is_empty())
            {
                fail!("{:?} is no name of a session type", session.ty);
            }
            if session.profile.is_none() && session.kernel.is_some() {
                fail!("{} has a kernel without a profile", session.at);
            }
            if session.kind != SessionKind::Managed && session.via.is_some() {
                fail!(
                    "{} works through a session without a declaration",
                    session.at
                );
            }
            self.name(session.via, &session.at)?;
            if !self.seen.insert(session.id) {
                fail!("{} has the identifier of another session", session.at);
            }
            self.visible.push(session.id);
        }
        let managed = sessions
            .iter()
            .filter(|s| s.kind == SessionKind::Managed)
            .map(|s| s.id);
        let bound = steps.iter().filter_map(|step| match step {
            Step::Session(settings) => Some(settings.session),
            _ => None,
        });
        if !managed.eq(bound) {
            fail!("the settings of a sequence do not fit its sessions");
        }
        Ok(())
    }

    fn name(&self, session: Option<SessionId>, at: &Pos) -> Result<(), Error> {
        match session {
            Some(id) if !self.visible.contains(&id) => {
                fail!("{at} names the session {id}, which is not visible")
            }
            _ => Ok(()),
        }
    }

    fn steps(&mut self, steps: &[Step], handlers: &[Handler]) -> Result<(), Error> {
        for step in steps {
            match step {
                Step::Values(_) | Step::Session(_) => {}
                Step::Operation(op) => {
                    self.name(op.target, &op.at)?;
                    let module = op
                        .module
                        .as_ref()
                        .and_then(|m| self.plan.modules.get(m.module as usize));
                    let required = module
                        .iter()
                        .flat_map(|m| &m.scenario.sessions)
                        .filter(|s| s.kind == SessionKind::Required)
                        .map(|s| s.name.as_str());
                    if !required.eq(op.sessions.iter().map(|s| s.name.as_str())) {
                        fail!("{} does not bind the sessions of the module", op.at);
                    }
                    for bound in &op.sessions {
                        self.name(bound.session, &bound.at)?;
                    }
                    self.hooks(op.hooks.as_ref())?;
                }
                Step::Group(group) => {
                    let outer = self.visible.len();
                    let seq = &group.steps;
                    self.open(
                        &seq.sessions,
                        &seq.steps,
                        &[SessionKind::Managed, SessionKind::Undeclared],
                    )?;
                    if let Some(on) = &group.on {
                        self.name(Some(on.session), &on.at)?;
                    }
                    self.steps(&seq.steps, &seq.handlers)?;
                    self.visible.truncate(outer);
                    self.hooks(group.hooks.as_ref())?;
                }
                Step::Match(step) => {
                    let cases = step.cases.iter().map(|c| &c.steps);
                    for seq in cases.chain(&step.fallback) {
                        self.sequence(&seq.sessions, &seq.steps, &seq.handlers, &[])?;
                    }
                }
            }
        }
        for handler in handlers {
            self.undeclared(&handler.steps)?;
        }
        Ok(())
    }

    fn hooks(&mut self, hooks: Option<&crate::Hooks>) -> Result<(), Error> {
        for seq in hooks
            .iter()
            .flat_map(|h| h.on_failure.iter().chain(&h.always))
        {
            self.undeclared(seq)?;
        }
        Ok(())
    }

    /// A hook or a handler, which declares no session.
    fn undeclared(&mut self, seq: &Sequence) -> Result<(), Error> {
        self.sequence(
            &seq.sessions,
            &seq.steps,
            &seq.handlers,
            &[SessionKind::Undeclared],
        )
    }
}
