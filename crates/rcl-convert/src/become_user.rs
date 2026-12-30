//! The user that a task works as. Ansible inherits `become` and `become_user`
//! each on its own, from the play down to the task, also through roles and
//! imported files. A module runs as its caller does, so what a task inside of
//! it needs depends on where the module is invoked.

use crate::args::Arg;
use crate::jinja::{self, Expr, Piece};
use crate::play::{Inherit, Play, Reason};
use crate::roles::Module;
use crate::source::string;
use crate::typed::Ty;
use crate::value::Scalar;
use crate::{Sudo, Why, Without};

/// The keywords `become` and `become_user` of a place of the input.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Elevation {
    /// `None` where nothing says it, as in a role without its play.
    pub on: Option<bool>,
    pub user: Option<Arg>,
}

impl Elevation {
    /// What holds around a play.
    pub fn outside() -> Elevation {
        Elevation {
            on: Some(false),
            user: None,
        }
    }

    /// The keywords that hold here, where `outer` holds around the place. If
    /// nothing says `become`, a `become_user` is taken for one.
    pub fn within(&self, outer: &Elevation) -> Elevation {
        let named = self.user.is_some().then_some(true);
        Elevation {
            on: self.on.or(outer.on).or(named),
            user: self.user.clone().or_else(|| outer.user.clone()),
        }
    }

    /// Whether `become` changes to a user that has not the rights of root.
    pub fn is_another_than_root(&self) -> bool {
        self.target() != Ok(None) && self.target() != Ok(Some("root"))
    }

    /// The user that `become` changes to, or `None` for that of the
    /// connection.
    fn target(&self) -> Result<Option<&str>, Reason> {
        match &self.user {
            _ if self.on != Some(true) => Ok(None),
            None => Ok(Some("root")),
            Some(user) => match user.literal_text() {
                Some(user) => Ok(Some(user)),
                None => Err("a become_user that is not literal is not converted".into()),
            },
        }
    }
}

/// The session of a step, seen from the file that holds it.
#[derive(Debug, Clone, PartialEq)]
enum Seat {
    /// That of the file.
    Own,
    /// The user of the connection, in a file that runs as another one.
    Login,
    /// `sudo`.
    Root,
    /// A declared session for this user.
    User(String),
    /// The name of a parameter in this file, before renaming.
    Parameter(String),
}

/// The session for the keywords `own` in a file around which `outer` holds.
fn seat(own: &Elevation, outer: &Elevation) -> Result<Seat, Reason> {
    if *own == Elevation::default() {
        return Ok(Seat::Own);
    }
    let here = own.within(outer);
    // The invocation of a file for a user without a literal name is reported.
    let file = outer.target().unwrap_or_default();
    // A reference belongs to this task's file. Never apply the caller's
    // expression in a module, or change between two unprivileged users.
    if own.on.or(outer.on) == Some(true)
        && matches!(outer.target(), Ok(None | Some("root")))
        && let Some(Scalar::Template(text)) = own.user.as_ref().and_then(Arg::scalar)
        && let Ok(parts) = jinja::pieces(text)
        && let [Piece::Insert(Expr::Name(name))] = parts.as_slice()
    {
        return Ok(Seat::Parameter(name.clone()));
    }
    let Some(user) = here.target()? else {
        return Ok(if file.is_none() {
            Seat::Own
        } else {
            Seat::Login
        });
    };
    Ok(match file {
        // Root to root changes nothing, and is right for other callers too.
        None | Some("root") if user == "root" => Seat::Root,
        None | Some("root") => Seat::User(user.to_owned()),
        Some(file) if file == user => Seat::Own,
        Some(file) => {
            return Err(format!(
                "a task for {user} in a file whose tasks run as {file} is not converted: Ansible changes to {user} from the user of the connection, and the module from {file}. Write become_user on the tasks and not around the file"
            ));
        }
    })
}

/// A step of a file: the keywords of the invocations on the way to it, its own
/// at the end.
#[derive(Debug, Clone)]
pub(crate) struct Ask {
    way: Vec<Elevation>,
    /// It has `delegate_to: localhost`, or its play works on this machine and
    /// is one of several.
    pub(crate) local: bool,
    /// The file and the line of the first such step.
    at: (String, usize),
}

/// Which steps of an entry work through `sudo`, where `outside` holds around
/// the entry.
pub(crate) fn sudo(asks: &[Ask], outside: &Elevation) -> Sudo {
    let mut out = Sudo::default();
    for ask in asks {
        let here = ask
            .way
            .iter()
            .fold(outside.clone(), |outer, own| own.within(&outer));
        let user = here.user.as_ref().map(|user| match user {
            Arg::Scalar { raw, .. } => raw.clone(),
            _ => String::new(),
        });
        let at = |why| Without {
            file: ask.at.0.clone(),
            line: ask.at.1,
            why,
        };
        let written = ask.way.iter().any(|own| own.on.is_some());
        if ask.local {
            // Without --become both work as the user of the tool.
            if !written {
                out.without.push(at(Why::Local));
            }
        } else if here.on == Some(true) {
            out.used = true;
            if let Some(user) = user.filter(|user| user != "root") {
                out.other.get_or_insert(at(Why::User(user)));
            }
        } else if written {
            out.without.push(at(Why::Written));
        } else {
            out.without.push(at(user.map_or(Why::Silent, Why::User)));
        }
    }
    out
}

impl Ask {
    /// The sessions on the way in a file around which `outer` holds.
    fn seats(&self, outer: &Elevation) -> Vec<Result<Seat, Reason>> {
        let mut outer = outer.clone();
        let mut out = Vec::new();
        for (i, own) in self.way.iter().enumerate() {
            let last = i + 1 == self.way.len();
            out.push(if self.local && last {
                local(own, &outer).map(|()| Seat::Own)
            } else {
                seat(own, &outer)
            });
            outer = own.within(&outer);
        }
        out
    }
}

/// An error for `delegate_to: localhost` under `become`: Ansible works through
/// sudo on the control machine.
fn local(own: &Elevation, outer: &Elevation) -> Result<(), Reason> {
    if own.within(outer).on == Some(true) {
        return Err("delegate_to localhost with become is not converted".into());
    }
    Ok(())
}

impl Module {
    /// Why the steps of the module do not work as those of Ansible where
    /// `here` holds around it.
    pub(crate) fn misplaced(&self, here: &Elevation) -> Option<Reason> {
        let name = &self.name;
        self.asks.iter().find_map(|ask| {
            let seats = ask.seats(here);
            if seats.contains(&Ok(Seat::Login)) {
                return Some(format!(
                    "a task of {name} has become: false, and the module runs as a whole through sudo: write become on the tasks of the role"
                ));
            }
            // What differs in both places is reported in the module.
            if seats == ask.seats(&self.run) {
                return None;
            }
            Some(if ask.local {
                format!(
                    "a task of {name} has delegate_to localhost, and the module was converted for a place with another become: write become: false on the task"
                )
            } else {
                format!(
                    "a task of {name} takes become or become_user from the place that runs {name}, and the module was converted for a place with others: write both on the task"
                )
            })
        })
    }
}

impl Play<'_> {
    /// The session of the task `inh` on a host: `sudo`, a declared `sudo`
    /// session for another user, or none.
    pub(crate) fn session(&mut self, inh: &Inherit, line: usize) -> Result<Option<String>, Reason> {
        self.ask(Ask {
            way: vec![inh.elevation.clone()],
            local: false,
            at: (self.input.path.to_string(), line),
        });
        self.seat(inh, line)
    }

    /// The session of a step, a task or the invocation of a module. What the
    /// steps of the module need is in [`Play::ask_for`].
    pub(crate) fn seat(&mut self, inh: &Inherit, line: usize) -> Result<Option<String>, Reason> {
        let own = &inh.elevation.clone();
        let outer = self.outer.run.clone();
        let user = match seat(own, &outer)? {
            Seat::Own | Seat::Login => return Ok(None),
            Seat::Root => "root".to_owned(),
            Seat::User(user) => user,
            Seat::Parameter(name) => {
                let t = self.named(&name, Some(&Ty::Str), line)?.present()?;
                if t.ty != Ty::Str
                    || t.secret
                    || !self
                        .st
                        .file
                        .params
                        .iter()
                        .any(|p| p.name == t.code && p.default.is_some() && !p.secret)
                {
                    return Err("become_user needs a text parameter with a default".into());
                }
                return Ok(Some(self.user_session(&name, t.code, line)));
            }
        };
        if own.on.is_none() && outer.on.is_none() {
            self.note(
                line,
                format!(
                    "become_user without become: the step always runs as {user}, and in Ansible only where the play or the role has become"
                ),
            );
        }
        if user == "root" {
            return Ok(Some("sudo".into()));
        }
        Ok(Some(self.user_session(&user, string(&user), line)))
    }

    fn user_session(&mut self, hint: &str, user: String, line: usize) -> String {
        if let Some((name, _)) = self.st.file.sessions.iter().find(|(_, u)| *u == user) {
            return name.clone();
        }
        let name = self.fresh(&format!("become_{hint}"), line, "session");
        self.st.file.sessions.push((name.clone(), user));
        name
    }

    /// The session of the steps of `inh` with `delegate_to: localhost`.
    pub(crate) fn local_session(&mut self, inh: &Inherit, line: usize) -> Result<String, Reason> {
        self.ask(Ask {
            way: vec![inh.elevation.clone()],
            local: true,
            at: (self.input.path.to_string(), line),
        });
        local(&inh.elevation, &self.outer.run)?;
        if inh.elevation.within(&self.outer.run).on.is_none() {
            self.note(
                line,
                "delegate_to localhost runs without sudo, and in Ansible with it where the play or the role has become".into(),
            );
        }
        Ok("local".to_owned())
    }

    /// Takes over what the steps of a module need, which `inh` invokes.
    pub(crate) fn ask_for(&mut self, module: &Module, inh: &Inherit) {
        for ask in &module.asks {
            let mut ask = ask.clone();
            ask.way.insert(0, inh.elevation.clone());
            self.ask(ask);
        }
    }

    fn ask(&mut self, ask: Ask) {
        let known = |a: &Ask| a.way == ask.way && a.local == ask.local;
        if !self.asks.iter().any(known) {
            self.asks.push(ask);
        }
    }
}
