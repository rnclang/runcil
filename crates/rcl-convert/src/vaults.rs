//! Values under a vault in an inventory. Nothing is decrypted: such a value
//! becomes a secret of the scenario, or the report says where it stands.

use std::collections::{HashMap, HashSet};

use crate::args::Arg;
use crate::play::{Reason, magic, names_in};
use crate::value::Scalar;

/// The line of the report for a file that is under a vault as a whole.
pub(crate) const SEALED: &str = "the file is under a vault, and nothing decrypts it here: declare each variable that it sets as a secret, and give its value";

/// How the documentation of Ansible names the variables of a file that is
/// under a vault as a whole.
pub(crate) const PREFIX: &str = "vault_";

/// Whether the text of a file is under a vault as a whole.
pub(crate) fn is_sealed(text: &str) -> bool {
    text.starts_with("$ANSIBLE_VAULT")
}

/// The variables of an inventory that need a value under a vault: `None` for
/// a value that is a secret as a whole, or why a part of one cannot be given.
/// `values` are all values of all variables, and `sealed` says that a file is
/// under a vault as a whole, so that its names are not known.
pub(crate) fn vaulted<'a>(
    values: impl Iterator<Item = (&'a str, &'a Arg)>,
    sealed: bool,
) -> HashMap<String, Option<Reason>> {
    let mut all: HashMap<&str, Vec<&Arg>> = HashMap::new();
    for (name, value) in values.filter(|(n, _)| !magic(n)) {
        all.entry(name).or_default().push(value);
    }
    let mut secret: HashSet<String> = HashSet::new();
    if sealed {
        // Another name that no file sets can be a filter or a variable of a
        // role, so only the usual names of such a file count.
        let read = all.values().flatten().flat_map(|v| reads(v));
        secret.extend(read.filter(|n| n.starts_with(PREFIX) && !all.contains_key(n.as_str())));
    }
    // A value can read another one that reads the vault.
    loop {
        let found: Vec<String> = all
            .iter()
            .filter(|(name, values)| {
                !secret.contains(**name) && values.iter().any(|v| whole(v, &secret))
            })
            .map(|(name, _)| (*name).to_owned())
            .collect();
        if found.is_empty() {
            break;
        }
        secret.extend(found);
    }
    let mut out: HashMap<String, Option<Reason>> = HashMap::new();
    for (name, values) in &all {
        if !secret.contains(*name) && values.iter().any(|v| holds(v, &secret)) {
            let reason = format!(
                "a part of {name} in the inventory is under a vault: write that part into a variable of its own"
            );
            out.insert((*name).to_owned(), Some(reason));
        }
    }
    let set = secret.into_iter().filter(|n| all.contains_key(n.as_str()));
    out.extend(set.map(|name| (name, None)));
    out
}

/// Whether the value is one text that needs the vault.
fn whole(value: &Arg, secret: &HashSet<String>) -> bool {
    match value.scalar() {
        Some(Scalar::Vault) => true,
        Some(Scalar::Template(_)) => reads(value).any(|n| secret.contains(&n)),
        _ => false,
    }
}

/// Whether any part of the value needs the vault.
fn holds(value: &Arg, secret: &HashSet<String>) -> bool {
    match value {
        Arg::Scalar { .. } => whole(value, secret),
        Arg::List(items) => items.iter().any(|v| holds(v, secret)),
        Arg::Map(entries) => entries.iter().any(|(_, v)| holds(v, secret)),
    }
}

/// The words between `{{` and `}}` that can be names.
fn reads(value: &Arg) -> impl Iterator<Item = String> + use<> {
    let mut out = Vec::new();
    let mut todo = vec![value];
    while let Some(value) = todo.pop() {
        match value {
            Arg::Scalar {
                value: Scalar::Template(text),
                ..
            } => {
                for part in text.split("{{").skip(1) {
                    names_in(part.split("}}").next().unwrap_or_default(), &mut out);
                }
            }
            Arg::Scalar { .. } => {}
            Arg::List(items) => todo.extend(items),
            Arg::Map(entries) => todo.extend(entries.iter().map(|(_, v)| v)),
        }
    }
    out.into_iter()
}
