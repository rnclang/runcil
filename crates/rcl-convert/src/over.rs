//! A run of a file of Ansible over the hosts of an inventory (inventory.md,
//! section 8). The inventory is one of Ansible, which is converted in memory,
//! or an inventory file of Runcil.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::roles::Project;
use crate::vaults::is_sealed;
use crate::yaml::{self, Node};
use crate::{Error, Hosts, Line, Origin, inventory};

/// The inventory of a run, and what the options of the run give its hosts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Given {
    /// Its path, as a person gave it. `-` is standard input.
    pub path: PathBuf,
    /// Its text.
    pub text: String,
    /// The program only shows its options or its tags. The inventory is not
    /// read then, and has no hosts.
    pub shows: bool,
    /// `--become`.
    pub sudo: bool,
    /// `--become-user`.
    pub sudo_user: Option<String>,
    /// `--ask-become-password`.
    pub sudo_password: bool,
    /// `--ask-password`.
    pub password: bool,
    /// `--identity-file`.
    pub identity: bool,
}

/// An inventory for a run.
#[derive(Debug, Clone, Default)]
pub struct Inventory {
    /// An inventory file of Runcil.
    pub text: String,
    /// Where the lines of the text come from. Empty for an inventory file of a
    /// person.
    pub places: Vec<Origin>,
    /// The hosts, each with all groups that it is in.
    pub hosts: BTreeMap<String, BTreeSet<String>>,
    /// The hosts that Ansible adds for the plays on this machine. No group has
    /// one, and only a play that names it works there.
    pub local: BTreeSet<String>,
    /// The groups, also those without a host.
    pub groups: BTreeSet<String>,
    /// What the converter says about it.
    pub report: Vec<Line>,
    /// The files of Ansible that it comes from.
    pub files: Vec<PathBuf>,
    /// The file and the line of an `ansible_become_user` that the run takes.
    pub user: Option<(String, usize)>,
}

/// Which steps of an entry work through `sudo`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sudo {
    /// A task has `become: true`, its own or that of its play.
    pub used: bool,
    /// Tasks that do not, the first one for each combination of keywords.
    pub without: Vec<Without>,
    /// The first task with `become: true` that works as another user than
    /// root.
    pub other: Option<Without>,
}

/// A task that works as the user of the login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Without {
    /// The file.
    pub file: String,
    /// The line in it.
    pub line: usize,
    /// What the task says about it.
    pub why: Why,
}

/// What a task that does not work through `sudo` says about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// Nothing.
    Silent,
    /// `become: false` stands there or around it.
    Written,
    /// `become_user` with this name.
    User(String),
    /// It has `delegate_to: localhost`, and nothing says `become`.
    Local,
}

impl Given {
    /// Whether the inventory is one of Ansible: a file without an ending of
    /// YAML or JSON, or a mapping of groups.
    fn is_of_ansible(&self) -> bool {
        if self.path == Path::new("-") {
            return false;
        }
        match self.path.extension().and_then(|e| e.to_str()) {
            Some("yml" | "yaml" | "json") => {
                let own = yaml::parse(&self.text).is_ok_and(|doc| doc.get("hosts").is_some());
                !own && inventory::holds_groups(&self.text)
            }
            _ => true,
        }
    }

    /// A named local host requires explicit consent and an unambiguous
    /// inventory of Ansible. Never reinterpret a remote host as local.
    pub(crate) fn local(
        &self,
        project: &Project,
        dirs: &[PathBuf],
    ) -> Result<inventory::Local, Error> {
        if self.path == Path::new("-")
            || is_sealed(&self.text)
            || self.text.starts_with("#!")
            || !self.is_of_ansible()
        {
            return Err(Error::new(
                "--allow-local-inventory needs a static Ansible inventory file",
            ));
        }
        inventory::convert(project, &self.path, &self.text, dirs, false)?.ok_or_else(|| {
            Error::new(
                "--allow-local-inventory needs exactly one host with ansible_connection: local",
            )
        })
    }

    /// The inventory for a run of the playbooks in the directories `dirs`,
    /// which have plays on this machine for the hosts `local`.
    pub(crate) fn read(
        &self,
        project: &Project,
        dirs: &[PathBuf],
        local: &BTreeSet<String>,
    ) -> Result<Inventory, Error> {
        if self.shows {
            return Ok(Inventory::default());
        }
        let shown = self.path.to_string_lossy();
        if is_sealed(&self.text) {
            return Err(Error::new(format!(
                "{shown}: the file is under a vault, and nothing decrypts it here: name a copy of it in plain text"
            )));
        }
        if self.text.starts_with("#!") {
            return Err(Error::new(format!(
                "{shown}: a program that writes an inventory is not run: name a file with its output"
            )));
        }
        if self.is_of_ansible() {
            return inventory::for_run(project, self, dirs, local);
        }
        for dir in dirs {
            for name in ["group_vars", "host_vars"] {
                let path = dir.join(name);
                if path.is_dir() {
                    return Err(Error::new(format!(
                        "{shown}: an inventory file of Runcil has no {name}, so the run would leave out the values of {}: name an inventory of Ansible, or convert this one with the playbook",
                        path.display()
                    )));
                }
            }
        }
        let mut out = self.names(&shown)?;
        for name in local {
            if !out.hosts.contains_key(name) {
                out.hosts.insert(name.clone(), BTreeSet::new());
                out.local.insert(name.clone());
            }
        }
        Ok(out)
    }

    /// The hosts and the groups of an inventory file of Runcil. The program of
    /// the run reads it and reports its errors.
    fn names(&self, shown: &str) -> Result<Inventory, Error> {
        let doc = yaml::parse(&self.text).map_err(|e| Error::at(shown, e.line, e.message))?;
        let entries = |key: &str| {
            let entries = doc.get(key).and_then(Node::entries).unwrap_or_default();
            let names = entries
                .iter()
                .map(|(k, v)| (k.text().unwrap_or_default(), v));
            names.map(|(k, v)| (k.to_owned(), v)).collect::<Vec<_>>()
        };
        let mut out = Inventory {
            text: self.text.clone(),
            groups: entries("groups").into_iter().map(|(k, _)| k).collect(),
            ..Inventory::default()
        };
        for (host, node) in entries("hosts") {
            let groups = node.get("groups").and_then(Node::items).unwrap_or_default();
            let groups: BTreeSet<String> = groups
                .iter()
                .filter_map(|g| Some(g.text()?.to_owned()))
                .collect();
            out.groups.extend(groups.iter().cloned());
            out.hosts.insert(host, groups);
        }
        Ok(out)
    }
}

/// The hosts that a play selects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selected {
    /// Their names.
    pub hosts: BTreeSet<String>,
    /// The names in `hosts` of the play that the inventory does not have.
    pub unknown: Vec<String>,
}

impl Inventory {
    /// The hosts that `hosts` of a play selects, or why nothing says which. An
    /// entry without a play, `None`, is for every host.
    pub fn select(&self, play: Option<&Hosts>) -> Result<Selected, String> {
        let Some(play) = play else {
            return Ok(Selected {
                hosts: self.hosts.keys().cloned().collect(),
                unknown: Vec::new(),
            });
        };
        let entries = play.entries.as_deref().unwrap_or_default();
        if entries.is_empty() {
            return Err("hosts is no list of literal names, so the run has no hosts".into());
        }
        let every = self.hosts.keys().filter(|host| !self.local.contains(*host));
        let every: BTreeSet<&str> = every.map(String::as_str).collect();
        // Another play has no session for such a host.
        let known =
            |name: &str| self.hosts.contains_key(name) && (play.local || every.contains(name));
        let mut selected = BTreeSet::new();
        let mut excluded = BTreeSet::new();
        let mut kept = every.clone();
        let mut selects = false;
        let mut unknown = Vec::new();
        for entry in entries {
            let name = entry.trim_start_matches(['!', '&']);
            // Ansible splits such an entry too, but only if the list has no
            // comma and no colon.
            if name.contains(char::is_whitespace) {
                return Err(format!(
                    "hosts has {entry:?}: write a comma between two entries"
                ));
            }
            let found: BTreeSet<&str> = match name {
                "all" | "*" => every.clone(),
                _ if known(name) => [name].into(),
                _ => {
                    let within = |(_, groups): &(&String, &BTreeSet<String>)| groups.contains(name);
                    let hosts = self.hosts.iter().filter(within);
                    hosts.map(|(host, _)| host.as_str()).collect()
                }
            };
            let empty = found.is_empty() && !self.groups.contains(name);
            if empty && name != "all" && name != "*" {
                // Between two entries `:` has no other meaning, so what stands
                // behind an address looks like a name.
                let number = name.bytes().all(|b| b.is_ascii_digit());
                if number || name.contains(|c: char| "~*?[]{}()|^$".contains(c)) {
                    return Err(format!(
                        "hosts has {entry:?}: a run takes the names of hosts and groups, all, and a name with ! or & before it"
                    ));
                }
                unknown.push(name.to_owned());
            }
            match entry.chars().next() {
                Some('!') => excluded.extend(found),
                Some('&') => kept.retain(|host| found.contains(host)),
                _ => {
                    selects = true;
                    selected.extend(found);
                }
            }
        }
        if !selects {
            selected = every;
        }
        let hosts = selected.into_iter();
        let hosts = hosts.filter(|host| {
            let kept = kept.contains(host) || self.local.contains(*host);
            kept && !excluded.contains(host)
        });
        Ok(Selected {
            hosts: hosts.map(str::to_owned).collect(),
            unknown,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inventory() -> Inventory {
        let hosts = [
            ("db1", vec!["db", "eu"]),
            ("web1", vec!["web", "eu"]),
            ("web2", vec!["web"]),
        ];
        let hosts = hosts.map(|(host, groups)| {
            let groups = groups.into_iter().map(str::to_owned).collect();
            (host.to_owned(), groups)
        });
        Inventory {
            hosts: hosts.into(),
            groups: ["db", "eu", "web", "empty"].map(str::to_owned).into(),
            ..Inventory::default()
        }
    }

    /// The table of inventory.md, section 8.2.
    #[test]
    fn the_hosts_of_a_play() {
        for (entries, hosts, unknown) in [
            ("all", "db1 web1 web2", ""),
            ("*", "db1 web1 web2", ""),
            ("web", "web1 web2", ""),
            ("web1 db", "db1 web1", ""),
            ("web &eu", "web1", ""),
            ("&eu web", "web1", ""),
            ("all !web", "db1", ""),
            ("!web1 all", "db1 web2", ""),
            ("!web", "db1", ""),
            ("&eu", "db1 web1", ""),
            ("web !all", "", ""),
            ("empty", "", ""),
            ("web4", "", "web4"),
            ("web !old", "web1 web2", "old"),
            ("web &old", "", "old"),
        ] {
            let play = Hosts {
                entries: Some(entries.split(' ').map(str::to_owned).collect()),
                ..Hosts::default()
            };
            let selected = inventory().select(Some(&play)).unwrap();
            let names: Vec<String> = selected.hosts.into_iter().collect();
            assert_eq!(names.join(" "), hosts, "{entries}");
            assert_eq!(selected.unknown.join(" "), unknown, "{entries}");
        }
        assert_eq!(inventory().select(None).unwrap().hosts.len(), 3);
    }

    #[test]
    fn hosts_that_no_run_takes() {
        for entries in ["web*", "~web.*", "web[0]", "web1 2222", "192.0.2.1 22", ""] {
            let play = Hosts {
                entries: Some(entries.split_whitespace().map(str::to_owned).collect()),
                ..Hosts::default()
            };
            assert!(inventory().select(Some(&play)).is_err(), "{entries}");
        }
        assert!(inventory().select(Some(&Hosts::default())).is_err());
    }
}
