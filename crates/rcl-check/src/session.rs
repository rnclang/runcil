//! Sessions: the declarations of a file, the profile of each session, and
//! the session before the head of an invocation (sessions.md, sections 1
//! to 4 and 8; language.md, chapter 25).

use std::collections::HashMap;

use rcl_contract::{Argument, Profile, SessionProfile, SessionType};
use rcl_diag::{Code, Span};
use rcl_plan::Type;
use rcl_syntax::ast;

use crate::{Checker, PREDECLARED, Place};

/// The names that only the prelude gives to a session. No value, session
/// or alias has one (sessions.md, section 8).
pub(crate) const RESERVED: [&str; 4] = ["local", "sudo", "ssh", "target"];

/// A session that a step can name.
#[derive(Debug, Clone)]
pub(crate) struct Session<'a> {
    /// The session type, if the check knows it.
    pub ty: Option<String>,
    /// The interfaces that the session implements.
    pub implements: Vec<String>,
    /// The profile of its machine.
    pub profile: &'a Profile,
}

impl<'a> Checker<'a> {
    /// The profile of the target of an entry file: the profile that a tool
    /// gives it, or that of the program for the session `local`.
    pub(crate) fn target_profile(&self) -> &'a Profile {
        let profiles: &'a rcl_contract::Profiles = self.profiles;
        profiles
            .target
            .as_deref()
            .and_then(|name| profiles.named(name))
            .unwrap_or(&profiles.program)
    }

    /// The session type of the prelude or of a contract with this name.
    fn session_type(&self, name: &str) -> Option<(&'a str, &'a SessionType)> {
        let contracts: &'a [rcl_contract::Contract] = self.contracts;
        contracts.iter().find_map(|c| {
            c.sessions
                .iter()
                .find(|s| s.name == name)
                .map(|s| (c.name.as_str(), s))
        })
    }

    /// Checks the required sessions and the sessions blocks of a file, in
    /// their order. A setting can name only a session before its own.
    pub(crate) fn session_declarations(&mut self, declarations: &[ast::Decl]) {
        let entries: Vec<(&ast::Session, bool)> = declarations
            .iter()
            .flat_map(|d| match d {
                ast::Decl::Session(s) => vec![(s.as_ref(), true)],
                ast::Decl::Sessions(_, entries) => entries.iter().map(|s| (s, false)).collect(),
                _ => Vec::new(),
            })
            .collect();
        let later: Vec<&str> = entries.iter().map(|(s, _)| s.name.name.as_str()).collect();
        for (index, (session, required)) in entries.into_iter().enumerate() {
            let name = &session.name;
            let checked = if required {
                self.required_session(session)
            } else {
                self.configured_session(session, &later[index..])
            };
            if RESERVED.contains(&name.name.as_str())
                || PREDECLARED.contains(&name.name.as_str())
                || self.names.contains_key(&name.name)
                || self.sessions.contains_key(&name.name)
            {
                self.error(
                    Code::DuplicateDeclaration,
                    name.span,
                    format!("the name {} is already declared", name.name),
                );
                continue;
            }
            if let Some(checked) = checked {
                // The run compares the kernel of the profile with the one
                // that the machine reports (sessions.md, section 4.2).
                self.plan_sessions.push(rcl_plan::Session {
                    name: name.name.clone(),
                    ty: session.ty.name.clone(),
                    required,
                    profile: checked.profile.name.clone(),
                    kernel: checked.profile.kernel.clone(),
                    at: self.pos(name.span),
                });
                self.sessions.insert(name.name.clone(), checked);
            }
        }
    }

    /// `session name: type`: the caller binds it. In an entry file it has
    /// the profile of the target (sessions.md, section 1.3).
    fn required_session(&mut self, session: &ast::Session) -> Option<Session<'a>> {
        let ty = &session.ty.name;
        let contracts: &'a [rcl_contract::Contract] = self.contracts;
        let (known, implements) = if contracts.iter().any(|c| c.interface(ty).is_some()) {
            (None, vec![ty.clone()])
        } else if let Some((_, found)) = self.session_type(ty) {
            (Some(ty.clone()), found.implements.clone())
        } else {
            self.error(
                Code::UnknownType,
                session.ty.span,
                format!("no session type or interface has the name {ty}"),
            );
            return None;
        };
        Some(Session {
            ty: known,
            implements,
            profile: self.target_profile(),
        })
    }

    /// An entry of a sessions block. `later` holds its own name and the
    /// names of the sessions after it.
    fn configured_session(
        &mut self,
        session: &ast::Session,
        later: &[&str],
    ) -> Option<Session<'a>> {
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
        let mut given: HashMap<&str, &ast::Field> = HashMap::new();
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
            failed |= self.setting(arg, &field.value, later).is_none();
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
        let (lookup, profile) = match &ty.profile {
            SessionProfile::Build => (&profiles.program, &profiles.program),
            SessionProfile::Session(setting) => {
                let through = match given.get(setting.as_str()).map(|f| &f.value) {
                    Some(ast::Expr::Name(id)) => self.named_session(id)?.profile,
                    Some(_) => return None,
                    None => self.target_profile(),
                };
                (through, through)
            }
            SessionProfile::Argument(setting) => {
                let profile = match given.get(setting.as_str()) {
                    Some(field) => self.named_profile(&field.value)?,
                    None => {
                        let default = ty.arg(setting).and_then(|a| a.default.as_deref());
                        default.and_then(|d| profiles.named(d))?
                    }
                };
                (&profiles.program, profile)
            }
        };
        if !lookup.has_session(contract, name) {
            self.error(
                Code::NotSupported,
                session.ty.span,
                format!(
                    "the profile {} does not provide the session type {name}",
                    lookup.name
                ),
            );
            return None;
        }
        Some(Session {
            ty: Some(name.clone()),
            implements: ty.implements.clone(),
            profile,
        })
    }

    /// A setting of a session: a session for a type `session[...]`, and a
    /// value of the type of the setting otherwise.
    fn setting(&mut self, arg: &Argument, value: &ast::Expr, later: &[&str]) -> Option<()> {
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
            if later.contains(&id.name.as_str()) {
                self.error(
                    Code::NotVisible,
                    id.span,
                    format!("the session {} is declared later", id.name),
                );
                return None;
            }
            let session = self.named_session(id)?;
            let fits = session.implements.iter().any(|i| i == interface)
                || session.ty.as_deref() == Some(interface);
            if !fits {
                self.error(
                    Code::TypeMismatch,
                    id.span,
                    format!("the session {} is no session[{interface}]", id.name),
                );
                return None;
            }
            return Some(());
        }
        let ty = self.contract_type(&arg.ty)?;
        let mut checked = self.value(value, Place::Item(0), Some(&ty))?;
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
        Some(())
    }

    /// The profile that the setting of a session type of the form
    /// `{argument: a}` names. The setting is a constant expression.
    fn named_profile(&mut self, value: &ast::Expr) -> Option<&'a Profile> {
        let mut checked = self.value(value, Place::Item(0), Some(&Type::String))?;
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
    /// session type of the prelude whose settings all have defaults.
    pub(crate) fn named_session(&mut self, id: &ast::Ident) -> Option<Session<'a>> {
        if let Some(session) = self.sessions.get(&id.name) {
            return Some(session.clone());
        }
        if id.name == "target" {
            return Some(Session {
                ty: None,
                implements: vec!["host".to_owned()],
                profile: self.target_profile(),
            });
        }
        let Some((contract, ty)) = self.session_type(&id.name) else {
            self.error(
                Code::UnknownName,
                id.span,
                format!("no session has the name {}", id.name),
            );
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
        let (lookup, profile) = match &ty.profile {
            SessionProfile::Build => (&profiles.program, &profiles.program),
            SessionProfile::Session(_) => (self.target_profile(), self.target_profile()),
            SessionProfile::Argument(setting) => {
                let default = ty.arg(setting).and_then(|a| a.default.as_deref());
                (&profiles.program, default.and_then(|d| profiles.named(d))?)
            }
        };
        if !lookup.has_session(contract, &id.name) {
            self.error(
                Code::NotSupported,
                id.span,
                format!(
                    "the profile {} does not provide the session type {}",
                    lookup.name, id.name
                ),
            );
            return None;
        }
        Some(Session {
            ty: Some(id.name.clone()),
            implements: ty.implements.clone(),
            profile,
        })
    }

    /// Whether the first part of a head names a session rather than the
    /// start of an operation.
    pub(crate) fn names_session(&self, head: &[ast::Ident]) -> bool {
        let [first, _, ..] = head else {
            return false;
        };
        self.sessions.contains_key(&first.name) || self.session_type(&first.name).is_some()
    }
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
