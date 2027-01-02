//! A play with a single host per batch. Only the converter knows the
//! original order. Give it to the scenario, and let the ordinary inventory
//! decide which hosts remain after the limit.

use std::collections::BTreeMap;
use std::path::Path;

use crate::plays::Done;
use crate::roles::{Give, Project};
use crate::source::{File, string};
use crate::yaml::Node;
use crate::{Error, Hosts, Kind, Line};

/// A known enumeration does not imply a known SSH configuration.
#[derive(Default)]
pub(crate) struct Order {
    groups: BTreeMap<String, Members>,
}

struct Members {
    names: Vec<String>,
    can_roll_out: bool,
}

pub(crate) struct Rollout<'a> {
    group: &'a str,
    names: &'a [String],
    line: usize,
}

impl Order {
    pub(crate) fn record(&mut self, group: &str, names: &[String], can_roll_out: bool) {
        self.groups.insert(
            group.to_owned(),
            Members {
                names: names.to_vec(),
                can_roll_out,
            },
        );
    }

    /// Membership is read from the entire original group, before --limit.
    pub(crate) fn names(&self, group: &str) -> Option<&[String]> {
        Some(&self.groups.get(group)?.names)
    }

    /// An alternative strategy or failure threshold can continue past a
    /// failed batch. Do not combine them with a sequential group.
    pub(crate) fn select(&self, play: &Node, hosts: &Hosts) -> Option<Rollout<'_>> {
        let serial = play.get("serial")?;
        if serial.text()? != "1"
            || hosts.local
            || play
                .get("connection")
                .is_some_and(|c| !matches!(c.text(), Some("ssh" | "smart")))
            || [
                "order",
                "strategy",
                "any_errors_fatal",
                "max_fail_percentage",
                "remote_user",
                "port",
                "throttle",
                "force_handlers",
                "ignore_unreachable",
            ]
            .iter()
            .any(|key| play.get(key).is_some())
        {
            return None;
        }
        let [name] = hosts.entries.as_deref()? else {
            return None;
        };
        let name = if name == "*" { "all" } else { name };
        let (group, members) = self.groups.get_key_value(name)?;
        if !members.can_roll_out {
            return None;
        }
        Some(Rollout {
            group,
            names: &members.names,
            line: serial.line,
        })
    }
}

/// Each invocation has its own scope, including the handlers. The entry
/// never opens a session on the next host until this invocation succeeds.
impl Rollout<'_> {
    pub(crate) fn write(
        &self,
        project: &Project,
        name: &Path,
        file: &File,
        done: &Done,
        shown: &str,
        protected: bool,
    ) -> Result<(), Error> {
        if done.parameters().any(|(take, _)| take.give == Give::Secret)
            || file.params.iter().any(|p| p.secret)
        {
            let reason =
                "serial: 1 cannot supply a secret for each host from public inventory data";
            project.report(&mut vec![Line {
                file: shown.to_owned(),
                line: self.line,
                kind: Kind::NotConverted,
                text: reason.into(),
            }]);
            return self.entry(
                project,
                name,
                shown,
                &format!("param inventory: Inventory\n\n@tags(always)\nfail \"Not converted: {reason}\"\n"),
            );
        }
        project.report(&mut vec![Line {
            file: shown.to_owned(),
            line: self.line,
            kind: Kind::Note,
            text: "serial: 1 keeps the original host order. Use the paired inventory \
                and an SSH agent. Convert again if the selection or its order changes"
                .into(),
        }]);
        let order = self
            .names
            .iter()
            .map(|n| string(n))
            .collect::<Vec<_>>()
            .join(", ");
        let filter = match self.group {
            "all" => String::new(),
            group => format!("\n        when: {} in h.groups", string(group)),
        };
        let selection = format!(
            r#"param inventory: Inventory

values:
    order: [{order}]
    selected: collect
        each: h in inventory.hosts{filter}
        key: h.name
        item: h
    targets: flatten([values(pick(selected, [n])) for n in order])
    ready: len(targets) == len(selected) and len([h for h in targets when (h.user ?? "") == ""]) == 0

@tags(always)
fail "A selected host has no original position or login. Convert the play with its inventory again":
    when: not ready
"#
        );
        // A module without a scenario cannot be called. An empty play
        // still checks its selection and has no reason to open a session.
        if !file.has_steps() {
            return self.entry(project, name, shown, &selection);
        }
        let stem = name.file_stem().unwrap_or_default().to_string_lossy();
        let body = format!("{stem}-host.rcl");
        project.write(&name.with_file_name(&body), file)?;
        let import = string(&format!("./{body}"));
        let params = arguments(done);
        let call = if params.is_empty() {
            "play"
        } else if !protected {
            "play:\n            forward hostArgs"
        } else {
            // A Host can carry every inventory variable, also the ones a
            // nested role reads under no_log. The caller uses no result.
            project.report(&mut vec![Line {
                file: shown.to_owned(),
                line: self.line,
                kind: Kind::Note,
                text: "serial: 1 passes inventory data that may be protected by no_log. Adding sensitive: true hides all arguments and the unused result of the per-host call".into(),
            }]);
            "play:\n            forward hostArgs\n            sensitive: true"
        };
        let text = format!(
            r#"import {import} as play

{selection}
group "One host at a time":
    each: node in targets if ready else []
    concurrency: 1
    maxFailures: 1
{params}
    sessions:
        remote: ssh:
            host: node.address ?? node.name
            port: node.port
            user: node.user ?? ""
            agent: true
            verify: "known"

    on: remote

    steps:
        {call}
"#
        );
        self.entry(project, name, shown, &text)
    }

    fn entry(&self, project: &Project, name: &Path, shown: &str, text: &str) -> Result<(), Error> {
        let formatted =
            rcl_fmt::format(&name.to_string_lossy(), text.as_bytes()).map_err(|why| {
                Error::at(
                    shown,
                    self.line,
                    format!("invalid rollout scenario: {why:?}"),
                )
            })?;
        project.origin(
            name.to_owned(),
            Path::new(shown),
            &vec![self.line; formatted.lines().count()],
        );
        project.add(name.to_owned(), formatted.into_bytes())
    }
}

/// A Host parameter always receives the host itself. Other parameters get
/// their values from its variables and keep the module's defaults.
fn arguments(done: &Done) -> String {
    let (hosts, names): (Vec<_>, Vec<_>) = done
        .parameters()
        .map(|(take, _)| take)
        .partition(|take| take.give == Give::Host);
    let mut parts = Vec::new();
    if !names.is_empty() {
        let keys = names
            .iter()
            .map(|p| string(&p.ident))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("pick(node.vars, [{keys}])"));
    }
    if !hosts.is_empty() {
        let entries = hosts
            .iter()
            .map(|p| format!("{}: node", p.ident))
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("{{{entries}}}"));
    }
    let map = match parts.as_slice() {
        [] => return String::new(),
        [one] => one.clone(),
        _ => format!("merge({})", parts.join(", ")),
    };
    format!("\n    values:\n        hostArgs: bind[play.Args]({map})\n")
}
