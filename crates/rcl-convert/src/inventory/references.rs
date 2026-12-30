//! Evaluate plain inventory references against the variables of one host.
//! No Jinja execution, filters, lookups or access to the environment.

use super::{Arg, HashSet, Scalar, Vars, is_name};
use crate::play::magic;

pub(super) fn has_template(value: &Arg) -> bool {
    match value {
        Arg::Scalar { value, .. } => matches!(value, Scalar::Template(_)),
        Arg::List(values) => values.iter().any(has_template),
        Arg::Map(entries) => entries.iter().any(|(_, v)| has_template(v)),
    }
}

/// Keep a reference that is not plain data for the regular diagnostic.
/// Limit both nesting and total work, including repeated use of the same
/// variable. A short sequence of doubling references can grow very large.
pub(super) fn resolve(value: &Arg, vars: &Vars, secrets: &HashSet<String>) -> Option<Arg> {
    let mut reader = Reader {
        vars,
        secrets,
        active: Vec::new(),
        nodes: 4096,
        bytes: 1024 * 1024,
    };
    reader.read(value, 0)
}

struct Reader<'a> {
    vars: &'a Vars,
    secrets: &'a HashSet<String>,
    active: Vec<String>,
    nodes: usize,
    bytes: usize,
}

impl Reader<'_> {
    fn read(&mut self, arg: &Arg, depth: usize) -> Option<Arg> {
        self.nodes = self.nodes.checked_sub(1)?;
        if depth >= 32 {
            return None;
        }
        match arg {
            Arg::Scalar {
                value: Scalar::Template(s),
                ..
            } => self.template(s, depth + 1),
            Arg::Scalar { value, raw, .. } => {
                match value {
                    Scalar::Vault | Scalar::Other(_) => return None,
                    Scalar::Float(f) if !f.is_finite() => return None,
                    _ => {}
                }
                self.bytes = self.bytes.checked_sub(raw.len())?;
                Some(arg.clone())
            }
            Arg::List(values) => values
                .iter()
                .map(|v| self.read(v, depth + 1))
                .collect::<Option<_>>()
                .map(Arg::List),
            Arg::Map(entries) => entries
                .iter()
                .map(|(key, value)| {
                    self.bytes = self.bytes.checked_sub(key.text.len())?;
                    Some((key.clone(), self.read(value, depth + 1)?))
                })
                .collect::<Option<_>>()
                .map(Arg::Map),
        }
    }

    fn reference(&mut self, name: &str, depth: usize) -> Option<Arg> {
        let name = name.trim();
        if !is_name(name)
            || magic(name)
            || matches!(name, "true" | "True" | "false" | "False" | "none" | "None")
            || self.secrets.contains(name)
            || self.active.iter().any(|n| n == name)
        {
            return None;
        }
        let var = self.vars.get(name)?;
        self.active.push(name.to_owned());
        let value = self.read(&var.value, depth);
        self.active.pop();
        value
    }

    fn template(&mut self, text: &str, depth: usize) -> Option<Arg> {
        self.bytes = self.bytes.checked_sub(text.len())?;
        if text.contains("{%") || text.contains("{#") || text.starts_with("#jinja2:") {
            return None;
        }
        let mut rest = text;
        let mut out = String::new();
        while let Some((prefix, tail)) = rest.split_once("{{") {
            let (name, suffix) = tail.split_once("}}")?;
            let value = self.reference(name, depth)?;
            if rest.len() == text.len() && prefix.is_empty() && suffix.is_empty() {
                return Some(value);
            }
            out.push_str(prefix);
            out.push_str(value.literal_text()?);
            rest = suffix;
        }
        if rest.len() == text.len() {
            return None;
        }
        out.push_str(rest);
        Some(Arg::plain(Scalar::Str(out)))
    }
}

/// A computed destination must be one literal host or IP address.
pub(super) fn is_address(value: &Arg) -> bool {
    matches!(value.scalar(), Some(Scalar::Str(s)) if
        (super::valid_name(s) && !s.starts_with('-')) || s.parse::<std::net::IpAddr>().is_ok())
}
