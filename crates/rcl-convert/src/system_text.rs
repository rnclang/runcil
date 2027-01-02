//! The strings that Ansible uses in a file or message. A comparison can use
//! the native ID directly. Never invent a spelling from its capitalization.

use crate::expr::{DISTRIBUTIONS, FAMILIES};
use crate::play::{FactSource, Play, Reason};
use crate::roles::Give;
use crate::source::{self, Item, Value};
use crate::typed::{Given, Ty, Typed, level};

/// A fact whose spelling in text can differ from its ID.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SystemName {
    /// The distribution, such as RedHat.
    Distribution,
    /// The family, such as Suse.
    Family,
}

impl SystemName {
    fn key(self) -> &'static str {
        match self {
            Self::Distribution => "id",
            Self::Family => "family",
        }
    }

    fn field(self) -> &'static str {
        match self {
            Self::Distribution => "distribution",
            Self::Family => "os_family",
        }
    }

    fn names(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Distribution => &DISTRIBUTIONS,
            Self::Family => &FAMILIES,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Distribution => "distributionName",
            Self::Family => "familyName",
        }
    }
}

impl Play<'_> {
    /// A role receives an ID, not a preselected name. Its tasks can skip
    /// the lookup even when the caller has no spelling for the ID.
    pub(crate) fn system_id(&mut self, field: SystemName) -> Result<String, Reason> {
        if let Some(id) = self.st.system_ids.get(&field) {
            return Ok(id.clone());
        }
        let id = match self.st.gathering {
            FactSource::Observe if self.st.gather_subset => {
                return Err(format!(
                    "gather_subset can omit {}. Give its name explicitly",
                    field.field()
                ));
            }
            FactSource::Unavailable => {
                return Err(format!(
                    "the text of {} needs gather_facts at the start of the play",
                    field.field()
                ));
            }
            FactSource::Observe => format!("{}.os.{}", self.facts(), field.key()),
            FactSource::FromCaller => {
                let (base, description) = match field {
                    SystemName::Distribution => (
                        "distributionId",
                        "The distribution ID at the start of the play.",
                    ),
                    SystemName::Family => {
                        ("familyId", "The OS family ID at the start of the play.")
                    }
                };
                let name = self.free_ident(base);
                self.observed_parameter(field.field(), &name, description, Give::SystemId(field));
                name
            }
        };
        self.st.system_ids.insert(field, id.clone());
        Ok(id)
    }

    /// Resolve shadowing and type before deciding whether a text uses an
    /// OS name. Comparisons keep their usual ID and need no spelling table.
    pub(crate) fn system_text(
        &mut self,
        line: usize,
        read: impl FnOnce(&mut Self) -> Result<Typed, Reason>,
    ) -> Result<Typed, Reason> {
        let local = self.st.facts.is_some();
        let t = read(self)?;
        self.system_value(t, line, local)
    }

    /// Convert a name after filters that work directly on an ID had a
    /// chance to handle it.
    pub(crate) fn system_value(
        &mut self,
        t: Typed,
        line: usize,
        local: bool,
    ) -> Result<Typed, Reason> {
        let field = match t.ty {
            Ty::Distribution => SystemName::Distribution,
            Ty::Family => SystemName::Family,
            _ => return Ok(t),
        };
        let t = t.present()?;
        let direct = self
            .st
            .facts
            .as_ref()
            .is_some_and(|id| t.code == format!("{id}.os.{}", field.key()));
        if !direct || self.st.render.is_some() {
            return Err(format!(
                "the text of {} here is not converted. Pass its name explicitly",
                field.field()
            ));
        }
        // Ansible expands aliases at their use. A value of a play or an
        // argument of a role could look up an unknown ID even if the only
        // task that reads the alias is skipped.
        if self.typed || !self.st.pending.is_empty() {
            return Err(format!(
                "looking up the name of {} before the task could fail even when it is skipped. Read the name in the task instead",
                field.field()
            ));
        }
        // The direct read is replaced by a parameter in a role. Do not
        // leave a second target observation behind just for that read.
        if !local
            && self.st.gathering == FactSource::FromCaller
            && let Some(id) = self.st.facts.take()
        {
            self.st.used.remove(&id);
        }
        let name = if let Some(name) = self.st.system_names.get(&field) {
            name.clone()
        } else {
            self.system_id(field)?;
            let name = self.free_ident(field.label());
            self.st.system_names.insert(field, name.clone());
            self.note(line, format!(
                "the text of {} uses the system names in {name}. On an unknown ID the first task that reads {name}[0] stops before running (RCL4004)",
                field.field()
            ));
            name
        };
        let given = field
            .names()
            .iter()
            .map(|(name, _)| Given::text(name))
            .reduce(Given::or)
            .unwrap_or_default();
        Ok(Typed {
            given,
            secret: t.secret,
            ..Typed::new(format!("{name}[0]"), Ty::Str, level::ATOM)
        })
    }

    /// Bind the known names once. A missing case in a bare `match` would
    /// stop a play even if the task that reads the name is skipped.
    pub(crate) fn system_spellings(&self) -> Option<Item> {
        let mut entries = Vec::new();
        for (field, name) in &self.st.system_names {
            let id = self.st.system_ids[field].clone();
            let mut cases: Vec<_> = field
                .names()
                .iter()
                .map(|(text, key)| {
                    (
                        source::string(key),
                        Value::Expr(format!("[{}]", source::string(text))),
                    )
                })
                .collect();
            cases.push(("else".into(), Value::Expr("[]".into())));
            entries.push((name.clone(), Value::Match(id, cases)));
        }
        (!entries.is_empty()).then_some(Item::Values(Vec::new(), entries))
    }
}
