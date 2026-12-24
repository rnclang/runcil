//! Sessions: the declarations of a file and of a group, the profile of each
//! session, and the places that name one: the head of an invocation, `on`,
//! `using` and a setting (sessions.md, sections 1 to 4 and 8; language.md,
//! chapter 25).

use std::collections::{HashMap, HashSet};

use rcl_contract::{Argument, Profile, SessionProfile, SessionType};
use rcl_diag::{Code, Span};
use rcl_plan::{Arg, SessionId, SessionKind, Settings, Type};
use rcl_syntax::ast;

use crate::{
    Checker, PREDECLARED, Place,
    profile::{Known, Machine, Need},
};

/// The sessions of every scenario, which are names of the language. No
/// value, session or alias has one (sessions.md, section 8).
pub(crate) const RESERVED: [&str; 2] = ["local", "target"];

/// The interface of a machine, which every target implements.
pub(crate) const HOST: &str = "host";

/// A session that a step can name.
#[derive(Debug, Clone)]
pub(crate) struct Session<'a> {
    /// Its row in the plan, or `None` for the target of the scope.
    pub id: Option<SessionId>,
    /// The session type, if the check knows it.
    pub ty: Option<String>,
    /// The interfaces that the session implements.
    pub implements: Vec<String>,
    /// Its machine.
    pub machine: Machine<'a>,
}

impl Session<'_> {
    /// Whether the session is accepted where a session of the type or the
    /// interface `ty` is required (language.md, section 25.8).
    pub(crate) fn fits(&self, ty: &str) -> bool {
        self.ty.as_deref() == Some(ty) || self.implements.iter().any(|i| i == ty)
    }
}

/// The name of a session that a file or a group declares.
#[derive(Debug, Clone)]
pub(crate) struct Declared<'a> {
    /// The open sequence that declares it, an index of [`Checker::levels`].
    level: usize,
    /// The name in the declaration.
    span: Span,
    state: State<'a>,
}

#[derive(Debug, Clone)]
enum State<'a> {
    /// The check did not reach the declaration yet.
    Later,
    /// The declaration has an error, so a use of the session gives no
    /// second diagnostic.
    Failed,
    Checked(Session<'a>),
}

/// The names of the sessions that groups declare, also inside groups, cases
/// and hooks.
pub(crate) fn group_sessions(items: &[ast::Item], names: &mut HashSet<String>) {
    let hooks = |props: &[ast::Property], names: &mut HashSet<String>| {
        for prop in props {
            if let ast::Property::Hook { body, .. } = prop {
                group_sessions(&body.items, names);
            }
        }
    };
    for item in items {
        match item {
            ast::Item::Values(_) => {}
            ast::Item::Invoke(inv) => hooks(&inv.properties(), names),
            ast::Item::Group(group) => {
                hooks(&group.properties(), names);
                for part in &group.parts {
                    match part {
                        ast::GroupPart::Sessions(_, sessions) => {
                            names.extend(sessions.iter().map(|s| s.name.name.clone()));
                        }
                        ast::GroupPart::Steps(body) => group_sessions(&body.items, names),
                        ast::GroupPart::Handler(handler) => {
                            group_sessions(&handler.body.items, names);
                        }
                        _ => {}
                    }
                }
            }
            ast::Item::Match(step) => {
                for case in &step.cases {
                    group_sessions(&case.items, names);
                }
            }
        }
    }
}

impl<'a> Checker<'a> {
    /// The target of the innermost open sequence. That of an entry file is
    /// the session `local`, unless a tool gives it a profile, and that of a
    /// module comes from its invocations.
    pub(crate) fn target(&self) -> Machine<'a> {
        if let Some(target) = self.levels.iter().rev().find_map(|level| level.target) {
            return target;
        }
        if !self.entry {
            return Machine::Given(0);
        }
        let profiles: &'a rcl_contract::Profiles = self.profiles;
        Machine::Known(Known {
            profile: profiles
                .target
                .as_deref()
                .and_then(|name| profiles.named(name))
                .unwrap_or(&profiles.program),
            named: profiles.target.is_some(),
        })
    }

    /// The session type of the prelude or of a contract with this name.
    pub(crate) fn session_type(&self, name: &str) -> Option<(&'a str, &'a SessionType)> {
        let contracts: &'a [rcl_contract::Contract] = self.contracts;
        contracts.iter().find_map(|c| {
            c.sessions
                .iter()
                .find(|s| s.name == name)
                .map(|s| (c.name.as_str(), s))
        })
    }

    /// The code of a session name that hides or repeats a visible one:
    /// `RCL2006` in the scope of that name, and `RCL2007` in a scope inside
    /// it (language.md, section 28.8).
    fn clash(&self, level: usize) -> Code {
        if level + 1 == self.levels.len() {
            Code::DuplicateDeclaration
        } else {
            Code::Shadowing
        }
    }

    /// Declares the name of a session of the open sequence, at the index
    /// `item`. The session itself is checked where the run reaches its
    /// declaration.
    pub(crate) fn declare_session(&mut self, name: &ast::Ident, item: usize) {
        let key = name.name.as_str();
        let code = if RESERVED.contains(&key) || PREDECLARED.contains(&key) {
            Some(self.clash(0))
        } else if self.alias(key) {
            Some(self.alias_clash())
        } else if let Some(other) = self.sessions.get(key) {
            Some(self.clash(other.level))
        } else {
            let value = self.names.get(key).copied();
            value
                .filter(|v| v.level + 1 == self.levels.len() || self.visible(v, Place::Item(item)))
                .map(|v| self.clash(v.level))
        };
        if let Some(code) = code {
            self.error(
                code,
                name.span,
                format!("the name {key} is already declared"),
            );
            return;
        }
        let declared = Declared {
            level: self.levels.len() - 1,
            span: name.span,
            state: State::Later,
        };
        self.sessions.insert(name.name.clone(), declared);
    }

    /// Forgets the names of the sessions of sequences that are closed.
    pub(crate) fn hide_sessions(&mut self) {
        let open = self.levels.len();
        self.sessions.retain(|_, session| session.level < open);
    }

    /// Reports a value with the name of a session that is visible: the
    /// later one of two in one scope, and the value in a scope inside that
    /// of the session. Whether there is such a session.
    pub(crate) fn session_clash(&mut self, name: &ast::Ident) -> bool {
        let Some(session) = self.sessions.get(&name.name) else {
            return false;
        };
        let code = self.clash(session.level);
        let at = if code == Code::DuplicateDeclaration && session.span.start > name.span.start {
            session.span
        } else {
            name.span
        };
        self.error(
            code,
            at,
            format!("the name {} is already declared", name.name),
        );
        true
    }

    /// Checks the required sessions and the sessions blocks of a file, in
    /// their order. Returns the settings of the managed ones.
    pub(crate) fn session_declarations(&mut self, declarations: &[ast::Decl]) -> Vec<Settings> {
        let mut settings = Vec::new();
        for declaration in declarations {
            match declaration {
                ast::Decl::Session(session) => {
                    let checked = self.required_session(session);
                    self.declared(session, checked);
                }
                ast::Decl::Sessions(_, sessions) => {
                    settings.extend(self.managed_sessions(sessions, 0));
                }
                _ => {}
            }
        }
        settings
    }

    /// Checks the entries of a sessions block at the index `item` of the
    /// open sequence. Returns their settings.
    pub(crate) fn managed_sessions(
        &mut self,
        sessions: &[ast::Session],
        item: usize,
    ) -> Vec<Settings> {
        let mut settings = Vec::new();
        for session in sessions {
            let (row, args) = self.managed_session(session, item).unzip();
            if let Some(id) = self.declared(session, row) {
                settings.push(Settings {
                    session: id,
                    args: args.unwrap_or_default(),
                });
            }
        }
        settings
    }

    /// Enters a session of a declaration, `None` after an error in it, into
    /// the plan. A step can name it from here on.
    fn declared(
        &mut self,
        session: &ast::Session,
        checked: Option<(rcl_plan::Session, Session<'a>)>,
    ) -> Option<SessionId> {
        let name = &session.name;
        // A name that is already declared belongs to another session.
        let declared = self
            .sessions
            .get_mut(&name.name)
            .filter(|d| d.span == name.span)?;
        let Some((mut row, mut session)) = checked else {
            declared.state = State::Failed;
            return None;
        };
        let id = self.next_session;
        self.next_session += 1;
        row.id = id;
        session.id = Some(id);
        declared.state = State::Checked(session);
        self.levels.last_mut()?.sessions.push(row);
        Some(id)
    }

    /// `session name: type`: the caller binds it. In an entry file it has
    /// the profile of the target (sessions.md, section 1.3).
    fn required_session(
        &mut self,
        session: &ast::Session,
    ) -> Option<(rcl_plan::Session, Session<'a>)> {
        let ty = &session.ty.name;
        let contracts: &'a [rcl_contract::Contract] = self.contracts;
        let interface = contracts.iter().find(|c| c.interface(ty).is_some());
        let (contract, known, implements) = if let Some(contract) = interface {
            (contract.name.as_str(), None, vec![ty.clone()])
        } else if let Some((contract, found)) = self.session_type(ty) {
            (contract, Some(ty.clone()), found.implements.clone())
        } else {
            self.error(
                Code::UnknownType,
                session.ty.span,
                format!("no session type or interface has the name {ty}"),
            );
            return None;
        };
        let row = self.row(SessionKind::Required, contract, ty, &session.name);
        let machine = if self.entry {
            self.target()
        } else {
            let before = self.levels[0]
                .sessions
                .iter()
                .filter(|s| s.kind == SessionKind::Required);
            Machine::Given(1 + before.count())
        };
        let checked = Session {
            id: None,
            ty: known,
            implements,
            machine,
        };
        Some((row, checked))
    }

    /// A row of the plan for the session that `at` names, without an
    /// identifier. The profile of a required and of an undeclared session
    /// is that of another session, which can differ from one invocation of
    /// a module to the next, so the row does not hold it.
    fn row(
        &self,
        kind: SessionKind,
        contract: &str,
        ty: &str,
        name: &ast::Ident,
    ) -> rcl_plan::Session {
        rcl_plan::Session {
            id: 0,
            kind,
            name: name.name.clone(),
            ty: format!("{contract}/{ty}"),
            via: None,
            profile: None,
            kernel: None,
            at: self.pos(name.span),
        }
    }

    /// An entry of a sessions block at the index `item`, with the settings
    /// that the declaration gives.
    fn managed_session(
        &mut self,
        session: &ast::Session,
        item: usize,
    ) -> Option<((rcl_plan::Session, Session<'a>), Vec<Arg>)> {
        let name = &session.ty.name;
        let Some((contract, ty)) = self.session_type(name) else {
            self.error(
                Code::UnknownType,
                session.ty.span,
                format!("no session type has the name {name}"),
            );
            return None;
        };
        let fields: &[ast::Field] = session.settings.as_ref().map_or(&[], |s| &s.fields);
        let mut row = self.row(SessionKind::Managed, contract, name, &session.name);
        let mut given: HashMap<&str, &ast::Field> = HashMap::new();
        let mut args = Vec::new();
        let mut through = None;
        let mut failed = false;
        for field in fields {
            let ast::Key::Name(key) = &field.key else {
                self.error(
                    Code::UnknownArgument,
                    field.key.span(),
                    "the name of a setting is an identifier",
                );
                failed = true;
                continue;
            };
            let Some(arg) = ty.arg(&key.name) else {
                self.error(
                    Code::UnknownArgument,
                    key.span,
                    format!("{name} has no setting {}", key.name),
                );
                failed = true;
                continue;
            };
            if given.insert(&key.name, field).is_some() {
                self.error(
                    Code::DuplicateBinding,
                    key.span,
                    format!("the setting {} is already given", key.name),
                );
                failed = true;
                continue;
            }
            match self.setting(arg, &field.value, item) {
                Some(Setting::Session(session)) => through = Some(session),
                Some(Setting::Value(value)) => args.push(Arg {
                    name: arg.name.clone(),
                    at: self.pos(field.value.span()),
                    value,
                }),
                None => failed = true,
            }
        }
        if let Some(missing) = ty
            .args
            .iter()
            .find(|a| a.required && !given.contains_key(a.name.as_str()))
        {
            self.error(
                Code::MissingArgument,
                session.name.span,
                format!("the setting {} of {name} is not given", missing.name),
            );
            return None;
        }
        if name == "ssh"
            && !["identity", "agent", "password"]
                .iter()
                .any(|k| given.contains_key(k))
        {
            // sessions.md, section 4.2: a way to log in.
            self.error(
                Code::MissingArgument,
                session.name.span,
                "ssh needs identity, agent or password",
            );
            return None;
        }
        if failed {
            return None;
        }
        // Where the session type is looked up, and the profile of the session.
        let profiles: &'a rcl_contract::Profiles = self.profiles;
        let program = Machine::session(&profiles.program);
        let (lookup, machine) = match &ty.profile {
            SessionProfile::Build => (program, program),
            SessionProfile::Session(_) => {
                let below = through
                    .as_ref()
                    .map_or_else(|| self.target(), |s| s.machine);
                (below, below)
            }
            SessionProfile::Argument(setting) => {
                let profile = match given.get(setting.as_str()) {
                    Some(field) => self.named_profile(&field.value, item)?,
                    None => {
                        let default = ty.arg(setting).and_then(|a| a.default.as_ref()?.as_str());
                        default.and_then(|d| profiles.named(d))?
                    }
                };
                // The run compares the kernel of the profile with the one
                // that the machine reports (sessions.md, section 4.2).
                row.profile = Some(profile.name.clone());
                row.kernel.clone_from(&profile.kernel);
                (program, Machine::session(profile))
            }
        };
        let need = Need::Session(contract.to_owned(), name.clone());
        if !self.need(lookup, session.ty.span, need) {
            return None;
        }
        row.via = through.and_then(|s| s.id);
        let checked = Session {
            id: None,
            ty: Some(name.clone()),
            implements: ty.implements.clone(),
            machine,
        };
        Some(((row, checked), args))
    }

    /// A setting of a session: a session for a type `session[...]`, and a
    /// value of the type of the setting otherwise.
    fn setting(&mut self, arg: &Argument, value: &ast::Expr, item: usize) -> Option<Setting<'a>> {
        if let Some(interface) = arg
            .ty
            .strip_prefix("session[")
            .and_then(|t| t.strip_suffix(']'))
        {
            let ast::Expr::Name(id) = value else {
                self.error(
                    Code::TypeMismatch,
                    value.span(),
                    format!("{} is a session", arg.name),
                );
                return None;
            };
            let session = self.named_session(id, Code::UnknownName)?;
            if !session.fits(interface) {
                self.error(
                    Code::TypeMismatch,
                    id.span,
                    format!("the session {} is no session[{interface}]", id.name),
                );
                return None;
            }
            return Some(Setting::Session(session));
        }
        let ty = self.contract_type(&arg.ty)?;
        let mut checked = self.value(value, Place::Before(item), Some(&ty))?;
        // The contract of the session type gives the class of each setting
        // (secrets.md, section 4).
        if !self.sink(
            arg.sensitive,
            crate::secret::Written::Expr(value),
            &mut checked,
        ) {
            return None;
        }
        if let Some(constant) = self.constant(&mut checked) {
            self.limits(arg, &constant, value.span())?;
        }
        Some(Setting::Value(checked))
    }

    /// The profile that the setting of a session type of the form
    /// `{argument: a}` names. The setting is a constant expression.
    fn named_profile(&mut self, value: &ast::Expr, item: usize) -> Option<&'a Profile> {
        let mut checked = self.value(value, Place::Before(item), Some(&Type::String))?;
        if !rcl_fold::is_constant(&checked) {
            self.error(
                Code::NotConstant,
                first_name(value).unwrap_or(value.span()),
                "the profile of a session is a constant expression",
            );
            return None;
        }
        let constant = self.constant(&mut checked)?;
        let profiles: &'a rcl_contract::Profiles = self.profiles;
        let found = constant.as_str().and_then(|name| profiles.named(name));
        if found.is_none() {
            self.error(
                Code::InvalidArgument,
                value.span(),
                "the value names no profile",
            );
        }
        found
    }

    /// The session that a name stands for: a declared one, `target`, or a
    /// session type of the prelude whose settings all have defaults. A name
    /// that is no session is an error with `code`.
    pub(crate) fn named_session(&mut self, id: &ast::Ident, code: Code) -> Option<Session<'a>> {
        if let Some(declared) = self.sessions.get(&id.name) {
            return match &declared.state {
                State::Checked(session) => Some(session.clone()),
                State::Failed => None,
                State::Later => {
                    self.error(
                        Code::NotVisible,
                        id.span,
                        format!("the session {} is declared later", id.name),
                    );
                    None
                }
            };
        }
        if id.name == "target" {
            return Some(Session {
                id: None,
                ty: None,
                implements: vec![HOST.to_owned()],
                machine: self.target(),
            });
        }
        // A name that the file declares comes before one of the prelude
        // (language.md, section 25.12).
        let given = self
            .session_type(&id.name)
            .filter(|_| !self.hidden(&id.name));
        let Some((contract, ty)) = given else {
            if self.outer.contains(&id.name) && !self.names.contains_key(&id.name) {
                self.error(
                    Code::NotVisible,
                    id.span,
                    format!(
                        "{} belongs to the scenario of the file: an operation requires its \
                         own sessions",
                        id.name
                    ),
                );
            } else if self.hidden_sessions.contains(&id.name) && !self.names.contains_key(&id.name)
            {
                self.error(
                    Code::NotVisible,
                    id.span,
                    format!("the session {} is not visible outside its group", id.name),
                );
            } else {
                self.error(
                    code,
                    id.span,
                    format!("no session has the name {}", id.name),
                );
            }
            return None;
        };
        if ty.args.iter().any(|a| a.required) {
            self.error(
                Code::MissingArgument,
                id.span,
                format!("{} has settings without a default", id.name),
            );
            return None;
        }
        let profiles: &'a rcl_contract::Profiles = self.profiles;
        let program = Machine::session(&profiles.program);
        let (lookup, machine) = match &ty.profile {
            SessionProfile::Build => (program, program),
            SessionProfile::Session(_) => (self.target(), self.target()),
            SessionProfile::Argument(setting) => {
                let default = ty.arg(setting).and_then(|a| a.default.as_ref()?.as_str());
                let profile = default.and_then(|d| profiles.named(d))?;
                (program, Machine::session(profile))
            }
        };
        let need = Need::Session(contract.to_owned(), id.name.clone());
        if !self.need(lookup, id.span, need) {
            return None;
        }
        Some(Session {
            id: Some(self.undeclared(contract, id)),
            ty: Some(id.name.clone()),
            implements: ty.implements.clone(),
            machine,
        })
    }

    /// The session without a declaration of the session type that `name`
    /// names: one for every use in the innermost sequence that holds such
    /// sessions (sessions.md, section 1.2). Its first use enters it.
    fn undeclared(&mut self, contract: &str, name: &ast::Ident) -> SessionId {
        // The steps of a scenario always hold them.
        let holder = self
            .levels
            .iter()
            .rposition(|level| level.target.is_some())
            .unwrap_or(0);
        let known = self.levels[holder]
            .sessions
            .iter()
            .find(|s| s.kind == SessionKind::Undeclared && s.name == name.name);
        if let Some(row) = known {
            return row.id;
        }
        let mut row = self.row(SessionKind::Undeclared, contract, &name.name, name);
        row.id = self.next_session;
        self.next_session += 1;
        let id = row.id;
        self.levels[holder].sessions.push(row);
        id
    }

    /// The value of `on`: the session that is the target of a group
    /// (language.md, section 25.11).
    pub(crate) fn on(&mut self, on: &ast::On) -> Option<Session<'a>> {
        let session = match &on.value {
            ast::Expr::Name(id) => self.named_session(id, Code::TypeMismatch)?,
            value => {
                self.error(Code::TypeMismatch, value.span(), "on names a session");
                return None;
            }
        };
        if !session.fits(HOST) {
            self.error(
                Code::TypeMismatch,
                on.value.span(),
                "the session is no machine: its type does not implement host",
            );
            return None;
        }
        Some(session)
    }

    /// The session that `using` binds to a required session of the type or
    /// the interface `ty`.
    pub(crate) fn bound_session(&mut self, value: &ast::Expr, ty: &str) -> Option<Session<'a>> {
        let session = match value {
            ast::Expr::Name(id) => self.named_session(id, Code::TypeMismatch)?,
            _ => {
                self.error(
                    Code::TypeMismatch,
                    value.span(),
                    "a session of the module is bound to a session",
                );
                return None;
            }
        };
        if !session.fits(ty) {
            self.error(
                Code::TypeMismatch,
                value.span(),
                format!("the module requires a session[{ty}]"),
            );
            return None;
        }
        Some(session)
    }

    /// Whether the first part of a head names a session rather than the
    /// start of an operation.
    pub(crate) fn names_session(&self, head: &[ast::Ident]) -> bool {
        let [first, _, ..] = head else {
            return false;
        };
        self.sessions.contains_key(&first.name)
            || (!self.hidden(&first.name)
                && (first.name == "target" || self.session_type(&first.name).is_some()))
    }

    /// Whether the name is the alias of an import or an operation that the
    /// file declares.
    pub(crate) fn alias(&self, name: &str) -> bool {
        self.imports.contains_key(name)
            || self.packages.contains_key(name)
            || self.prelude_aliases.contains(name)
            || self.operations.contains(name)
    }

    /// The code of a declaration with the name of an alias or of an operation
    /// of the file. In the block of an operation, the name of the file is
    /// visible from an outer scope (language.md, section 13.17).
    pub(crate) fn alias_clash(&self) -> Code {
        if self.operation.is_some() {
            Code::Shadowing
        } else {
            Code::DuplicateDeclaration
        }
    }

    /// Whether a value, a result, a parameter or an alias of the file hides
    /// the session without a declaration that has the name, in the scope at
    /// hand (language.md, section 25.12).
    fn hidden(&self, name: &str) -> bool {
        self.names.contains_key(name) || self.alias(name)
    }
}

/// The value of a setting.
enum Setting<'a> {
    /// The session that the new one works through.
    Session(Session<'a>),
    Value(rcl_plan::Expr),
}

/// The first name or call of an expression, where a value that is not
/// constant is reported.
pub(crate) fn first_name(expr: &ast::Expr) -> Option<Span> {
    match expr {
        ast::Expr::Name(id) => Some(id.span),
        ast::Expr::Call(_) => Some(expr.span()),
        _ => None,
    }
}
