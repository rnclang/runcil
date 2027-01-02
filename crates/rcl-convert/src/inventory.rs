//! Inventories of Ansible in the INI and in the YAML form, with the files of
//! `group_vars/` and `host_vars/`, as an inventory file of Runcil
//! (spec/inventory.md).
//!
//! Ansible merges the variables of the groups of a host by the depth of the
//! groups, and Runcil by their names. Where the two orders give another
//! value, the host gets the value of Ansible itself.

mod references;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crate::args::{Arg, Key, plain_words};
use crate::over::{self, Given};
use crate::roles::{Give, Project};
use crate::source;
use crate::typed::Ty;
use crate::value::{Scalar, is_name};
use crate::vaults::{SEALED, is_sealed, vaulted};
use crate::yaml::{self, Node};
use crate::{Error, Kind, Line, Origin, disk};

/// A value with its place.
#[derive(Debug, Clone, PartialEq)]
struct Var {
    value: Arg,
    file: String,
    line: usize,
}

type Vars = BTreeMap<String, Var>;

#[derive(Debug, Clone, Default)]
struct Group {
    vars: Vars,
    /// Each child and the line that names it.
    children: BTreeMap<String, usize>,
    hosts: BTreeSet<String>,
    /// First appearance in this group, independent of the other groups.
    order: Vec<String>,
    /// The first line that names the group.
    line: usize,
}

/// An inventory as Ansible reads it.
#[derive(Debug, Default)]
struct Inventory<'a> {
    groups: BTreeMap<String, Group>,
    /// YAML merge keys can change where a member first appears.
    merged_keys: bool,
    /// The hosts with their own variables and the place of each.
    hosts: BTreeMap<String, (Vars, usize)>,
    lines: Vec<Line>,
    shown: String,
    /// The variables that the result holds, with the types of their values.
    names: Vec<(String, Option<Ty>)>,
    /// The variables that need a value under a vault.
    secrets: HashSet<String>,
    /// A file of variables is under a vault as a whole.
    sealed: bool,
    /// The keys of the variables in the result.
    keys: BTreeMap<String, String>,
    /// The hosts that the result does not have.
    left_out: BTreeSet<String>,
    /// Hosts for which an SSH session with an explicit inventory login
    /// and the agent alone would not reproduce the requested connection.
    other_login: BTreeSet<String>,
    /// See [`over::Inventory::local`].
    local: BTreeSet<String>,
    /// The files with the variables.
    files: Vec<PathBuf>,
    /// The place of an `ansible_become_user` that the run takes.
    user: Option<(String, usize)>,
    /// The run that gets the result. Without one, the result is a file.
    run: Option<&'a Given>,
}

/// A variable of the result: its line, and its place in the input.
type Shown = (String, (String, usize));

/// The text of an inventory file with the origins of its lines.
#[derive(Default)]
struct Out {
    text: String,
    /// The number of the last line.
    line: u32,
    places: Vec<Origin>,
    /// Every variable has a line of its own.
    long: bool,
    arguments: Option<Local>,
}

impl Out {
    /// Adds a line that comes from the line `at` of `file`.
    fn line(&mut self, text: &str, (file, at): (&str, usize)) {
        self.text.push_str(text);
        self.text.push('\n');
        self.line += 1;
        self.places.push(Origin {
            line: self.line,
            file: file.into(),
            at: at.max(1) as u32,
        });
    }

    /// The entry of a host or of a group: on one line if it is short.
    fn entry(&mut self, name: &str, mut fields: Vec<String>, vars: &[Shown], at: (&str, usize)) {
        let mut line = fields.clone();
        if !vars.is_empty() {
            let vars: Vec<&str> = vars.iter().map(|(text, _)| text.as_str()).collect();
            line.push(format!("vars: {{{}}}", vars.join(", ")));
        }
        let name = quoted(name);
        let line = format!("  {name}: {{{}}}", line.join(", "));
        if line.len() < 90 && !(self.long && !vars.is_empty()) {
            return self.line(&line, at);
        }
        self.line(&format!("  {name}:"), at);
        if !vars.is_empty() {
            fields.push("vars:".into());
        }
        for field in fields {
            self.line(&format!("    {field}"), at);
        }
        for (var, (file, line)) in vars {
            self.line(&format!("      {var}"), (file, *line));
        }
    }
}

/// The variables of `group_vars/` or `host_vars/` of one directory.
type Files = BTreeMap<String, Vars>;

/// The endings of a file of variables, in the order in which Ansible tries
/// them.
const ENDINGS: [&str; 3] = [".yml", ".yaml", ".json"];

/// A single explicitly local host is a set of arguments, never an SSH
/// destination. This form is only available to file conversion.
pub(crate) struct Local {
    path: PathBuf,
    host: String,
    user: Option<String>,
    groups: BTreeSet<String>,
    values: BTreeMap<String, String>,
}

impl Local {
    pub(crate) fn check(&self, path: &str, plays: &[Node]) -> Result<(), Error> {
        let [play] = plays else {
            return Err(Error::new(
                "local arguments need exactly one play".to_owned(),
            ));
        };
        let matches_host =
            |target: &str| target == self.host || target == "all" || self.groups.contains(target);
        let hosts = play.get("hosts").map(Arg::of);
        let target = match hosts.as_ref() {
            Some(Arg::List(items)) => match items.as_slice() {
                [only] => only.literal_text(),
                _ => None,
            },
            other => other.and_then(Arg::literal_text),
        };
        if !target.is_some_and(matches_host)
            || play
                .get("connection")
                .is_some_and(|c| c.text() != Some("local"))
        {
            return Err(Error::at(
                path,
                play.line,
                format!(
                    "the play must select the local host {} without a remote connection",
                    self.host
                ),
            ));
        }
        Ok(())
    }

    pub(crate) fn export(
        &self,
        project: &Project,
        play: Option<&crate::plays::Done>,
    ) -> Result<(), Error> {
        let text = self.arguments(project, play)?;
        project.add(self.path.clone(), text.into_bytes())
    }

    /// The public arguments of the selected host, before any task starts.
    pub(crate) fn arguments(
        &self,
        project: &Project,
        play: Option<&crate::plays::Done>,
    ) -> Result<String, Error> {
        // An argument file must have no unknown keys. A play may also
        // override a variable or give its parameter a different name.
        if self.user.is_some()
            && (!project.reads_login.get()
                || play.is_none_or(|p| !p.takes.iter().any(|(t, _)| t.give == Give::Host)))
        {
            return Err(Error::new(
                "a local login needs a play that reads ansible_user or ansible_ssh_user as data"
                    .to_owned(),
            ));
        }
        let mut values = BTreeMap::new();
        if let Some(play) = play {
            for (take, param) in &play.takes {
                if take.give == Give::Host {
                    // A role can embed its parameter record in the play.
                    // Its host field then has no top-level declaration.
                    let groups = self
                        .groups
                        .iter()
                        .map(|g| quoted(g))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let user = self
                        .user
                        .as_ref()
                        .map(|u| format!(", user: {u}"))
                        .unwrap_or_default();
                    let host =
                        format!("{{name: {}{user}, groups: [{groups}]}}", quoted(&self.host));
                    values.insert(take.ident.clone(), host);
                    continue;
                }
                let Some(value) = self.values.get(&take.name) else {
                    continue;
                };
                if take.give == Give::Secret || param.as_ref().is_some_and(|p| p.secret) {
                    return Err(Error::new(format!(
                        "the local host cannot supply {} as a public argument",
                        take.name
                    )));
                }
                // An embedded role contributes its public fields directly to
                // the scenario's Params, without a separate declaration.
                if matches!(take.give, Give::Value | Give::Omitted) {
                    values.insert(take.ident.clone(), value.clone());
                }
            }
        } else {
            for (name, value) in &self.values {
                if let Some(key) = project.key(name) {
                    values.insert(key, value.clone());
                }
            }
        }
        let mut text = format!(
            "# Local arguments for {}. Pass with --args-file.\n",
            self.host
        );
        if values.is_empty() {
            text.push_str("{}\n");
        }
        for (key, value) in values {
            text.push_str(&format!("{key}: {value}\n"));
        }
        Ok(text)
    }
}

/// Converts the inventory `text` of the file `path`. `playbooks` are the
/// directories of the playbooks, whose variable files count too.
pub fn convert(
    project: &Project,
    path: &Path,
    text: &str,
    playbooks: &[PathBuf],
    paired: bool,
) -> Result<Option<Local>, Error> {
    let (mut inv, out) = read(project, path, text, playbooks, None, paired)?;
    if paired {
        inv.remember_order(project, out.arguments.is_none());
    }
    if let Some(args) = out.arguments {
        if let Some(bad) = inv
            .lines
            .iter()
            .find(|line| line.kind == Kind::NotConverted)
        {
            return Err(Error::at(&bad.file, bad.line, bad.text.clone()));
        }
        project.report(&mut inv.lines);
        return Ok(Some(args));
    }
    project.report(&mut inv.lines);
    // `hosts`, `hosts.ini` and `production.yml` become a file of YAML.
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "hosts".to_owned());
    project.add(PathBuf::from(format!("{stem}.yaml")), out.text.into_bytes())?;
    Ok(None)
}

/// The inventory of a run.
pub fn for_run(
    project: &Project,
    given: &Given,
    playbooks: &[PathBuf],
    local: &BTreeSet<String>,
) -> Result<over::Inventory, Error> {
    let run = Some((given, local));
    let (inv, out) = read(project, &given.path, &given.text, playbooks, run, true)?;
    inv.remember_order(project, true);
    let groups = inv.groups.keys().cloned().collect();
    let kept = inv
        .hosts
        .keys()
        .filter(|host| !inv.left_out.contains(*host));
    let hosts = kept.map(|host| match inv.local.contains(host) {
        true => (host.clone(), BTreeSet::new()),
        false => (host.clone(), inv.or_ungrouped(host)),
    });
    let mut files = vec![given.path.clone()];
    files.extend(inv.files.iter().cloned());
    Ok(over::Inventory {
        hosts: hosts.collect(),
        local: inv.local.clone(),
        text: out.text,
        places: out.places,
        groups,
        report: inv.lines,
        files,
        user: inv.user,
    })
}

fn read<'a>(
    project: &Project,
    path: &Path,
    text: &str,
    playbooks: &[PathBuf],
    run: Option<(&'a Given, &BTreeSet<String>)>,
    paired: bool,
) -> Result<(Inventory<'a>, Out), Error> {
    let mut inv = Inventory {
        shown: path.to_string_lossy().into_owned(),
        run: run.map(|(given, _)| given),
        ..Inventory::default()
    };
    // Ansible has these two groups in every inventory.
    for name in ["all", "ungrouped"] {
        inv.groups.entry(name.into()).or_default();
    }
    // Ansible tries YAML first where the name has no ending.
    let yaml = match path.extension().and_then(|e| e.to_str()) {
        Some("yml" | "yaml" | "json") => true,
        None => holds_groups(text),
        Some(_) => false,
    };
    if yaml {
        inv.read_yaml(text)?;
    } else {
        inv.read_ini(text)?;
    }
    let depths = inv.depths()?;
    for name in run.iter().flat_map(|(_, local)| local.iter()) {
        if !inv.hosts.contains_key(name) {
            inv.hosts.insert(name.clone(), (Vars::new(), 1));
            inv.local.insert(name.clone());
        }
    }
    let own = path.parent().unwrap_or(Path::new("."));
    let mut dirs = vec![own.to_path_buf()];
    let same = |a: &Path, b: &Path| {
        let real = |dir: &Path| {
            if dir == Path::new("") {
                Path::new(".")
            } else {
                dir
            }
            .canonicalize()
        };
        a == b || real(a).is_ok_and(|a| real(b).is_ok_and(|b| a == b))
    };
    dirs.extend(playbooks.iter().filter(|d| !same(d, own)).cloned());
    project.has_variables(&dirs);
    let mut group_files = Vec::new();
    let mut host_files = Vec::new();
    let groups: HashSet<String> = inv.groups.keys().cloned().collect();
    let hosts: HashSet<String> = inv.hosts.keys().cloned().collect();
    for dir in &dirs {
        let known = |n: &str| groups.contains(n);
        group_files.push(inv.files(project, &dir.join("group_vars"), "group", known)?);
        let known = |n: &str| hosts.contains(n);
        host_files.push(inv.files(project, &dir.join("host_vars"), "host", known)?);
    }
    for (name, part) in inv.vaulted(&group_files, &host_files) {
        if part.is_none() {
            inv.secrets.insert(name.clone());
        }
        project.set_by_vault(&name, part);
    }
    let vars = inv.all_vars(&group_files, &host_files);
    let names = vars.flat_map(|vars| vars.keys().map(String::as_str));
    inv.keys = project.set_keys(names.filter(|n| is_name(n) && !n.starts_with("ansible_")));
    if paired {
        let _ = project.inventory_groups.set(groups);
    }
    let out = inv.write(project, &group_files, &host_files, &depths)?;
    for (name, ty) in inv.names.drain(..) {
        project.set_by_inventory(&name, ty);
    }
    inv.lines
        .sort_by(|a, b| (&a.file, a.line, &a.text).cmp(&(&b.file, b.line, &b.text)));
    inv.lines.dedup();
    Ok((inv, out))
}

/// Whether a text of YAML is an inventory: a mapping of groups.
pub fn holds_groups(text: &str) -> bool {
    yaml::parse(text).is_ok_and(|doc| {
        doc.entries().is_some_and(|groups| {
            groups.iter().any(|(_, group)| {
                ["hosts", "children", "vars"]
                    .iter()
                    .any(|k| group.get(k).is_some())
            })
        })
    })
}

impl Inventory<'_> {
    /// Ansible enumerates a group's own hosts before visiting its children.
    /// Its implicit `all` can visit the same groups in a different order
    /// for INI and YAML. Only one populated group can prove that order here.
    fn remember_order(&self, project: &Project, remote: bool) {
        if self.merged_keys
            || self.lines.iter().any(Line::is_gap)
            || !self.local.is_empty()
            || !self.left_out.is_empty()
        {
            return;
        }
        let mut order = crate::rollout::Order::default();
        let populated = self.groups.values().filter(|g| !g.hosts.is_empty()).count();
        for (name, group) in &self.groups {
            if group.order.is_empty() {
                continue;
            }
            // A single explicitly local host has a known position too.
            // Its local arguments cannot drive an SSH rollout.
            let can_roll_out = remote && group.hosts.is_disjoint(&self.other_login);
            if !matches!(name.as_str(), "all" | "ungrouped") && group.children.is_empty() {
                order.record(name, &group.order, can_roll_out);
            }
            if populated == 1
                && group.hosts.len() == self.hosts.len()
                && self
                    .groups
                    .iter()
                    .all(|(n, g)| n == "all" || g.children.is_empty())
            {
                order.record("all", &group.order, can_roll_out);
            }
        }
        let _ = project.order.set(order);
    }

    fn error(&self, line: usize, text: impl std::fmt::Display) -> Error {
        Error::at(&self.shown, line, text.to_string())
    }

    fn say(&mut self, var: &Var, kind: Kind, text: String) {
        self.lines.push(Line {
            file: var.file.clone(),
            line: var.line,
            kind,
            text,
        });
    }

    /// The group `name`, which the line `line` names.
    fn group(&mut self, name: &str, line: usize) -> &mut Group {
        let group = self.groups.entry(name.to_owned()).or_default();
        if group.line == 0 {
            group.line = line;
        }
        group
    }

    fn var(&self, value: Arg, line: usize) -> Var {
        Var {
            value,
            file: self.shown.clone(),
            line,
        }
    }

    /// Adds the hosts of a pattern such as `web[01:03].example.com:2222`.
    fn add_hosts(
        &mut self,
        group: &str,
        pattern: &str,
        vars: Vec<(String, Arg, usize)>,
        line: usize,
    ) -> Result<(), Error> {
        let (names, port) = match pattern.rsplit_once(':') {
            Some((name, port))
                if !port.is_empty()
                    && port.bytes().all(|b| b.is_ascii_digit())
                    && !name.contains(':')
                    && name.matches('[').count() == name.matches(']').count() =>
            {
                (name, Some(port))
            }
            _ => (pattern, None),
        };
        for name in ranges(names, 0).map_err(|e| self.error(line, e))? {
            let mut own: Vec<(String, Var)> = vars
                .iter()
                .map(|(k, v, line)| (k.clone(), self.var(v.clone(), *line)))
                .collect();
            if let Some(port) = port {
                own.insert(0, ("ansible_port".into(), self.var(python(port), line)));
            }
            let host = self
                .hosts
                .entry(name.clone())
                .or_insert((Vars::new(), line));
            host.0.extend(own);
            let group = self.group(group, line);
            if group.hosts.insert(name.clone()) {
                group.order.push(name);
            }
        }
        Ok(())
    }

    fn read_ini(&mut self, text: &str) -> Result<(), Error> {
        let mut group = "ungrouped".to_owned();
        let mut section = "hosts".to_owned();
        // A vars section can precede a group but cannot declare one.
        let mut pending = BTreeMap::new();
        for (i, raw) in text.lines().enumerate() {
            let at = i + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[')
                && let Some((name, after)) = rest.split_once(']')
                && (after.trim().is_empty() || after.trim().starts_with('#'))
                && !name.contains(char::is_whitespace)
            {
                let (name, kind) = name.split_once(':').unwrap_or((name, "hosts"));
                if !matches!(kind, "hosts" | "children" | "vars") || name.is_empty() {
                    return Err(
                        self.error(at, format!("[{name}:{kind}] is no section of an inventory"))
                    );
                }
                group = name.to_owned();
                section = kind.to_owned();
                if kind != "vars" {
                    pending.remove(name);
                } else if !self.groups.contains_key(name) {
                    pending.insert(name, at);
                }
                self.group(&group, at);
                continue;
            }
            match section.as_str() {
                "vars" => {
                    let (key, value) = line
                        .split_once('=')
                        .ok_or_else(|| self.error(at, "a variable has the form key=value"))?;
                    let var = self.var(python(value.trim()), at);
                    let vars = &mut self.group(&group, at).vars;
                    vars.insert(key.trim().to_owned(), var);
                }
                "children" => {
                    // A trailing comment starts with # at a word boundary.
                    // The child may have a section later in the file.
                    let mut words = line.split_whitespace();
                    let Some(child) = words.next() else { continue };
                    if words.next().is_some_and(|word| !word.starts_with('#')) {
                        return Err(self.error(at, "expected one child group on this line"));
                    }
                    self.group(&group, at).children.insert(child.to_owned(), at);
                }
                _ => {
                    let words = plain_words(uncommented(line))
                        .ok_or_else(|| self.error(at, "a quote is not closed"))?;
                    let Some((host, rest)) = words.split_first() else {
                        continue;
                    };
                    let mut vars = Vec::new();
                    for word in rest {
                        let (key, value) = word.split_once('=').ok_or_else(|| {
                            self.error(at, format!("{word:?} has not the form key=value"))
                        })?;
                        vars.push((key.to_owned(), python(value), at));
                    }
                    self.add_hosts(&group, host, vars, at)?;
                }
            }
        }
        if let Some((name, line)) = pending.into_iter().next() {
            return Err(self.error(line, format!("vars of undefined group {name:?}")));
        }
        Ok(())
    }

    fn read_yaml(&mut self, text: &str) -> Result<(), Error> {
        let (doc, merged) =
            yaml::strict_with_merges(text).map_err(|e| self.error(e.line, e.message))?;
        self.merged_keys = merged;
        for (name, group) in doc.entries().unwrap_or_default() {
            let group_name = self.yaml_name(name)?;
            self.group(group_name, name.line);
            self.yaml_group(group_name, group, 0)?;
        }
        Ok(())
    }

    /// Validate names before using their spelling as a host or group.
    /// Ansible can stop reading the inventory at a key of the wrong type.
    fn yaml_name<'n>(&self, node: &'n Node) -> Result<&'n str, Error> {
        let invalid = || {
            self.error(
                node.line,
                "a host or group name must be text: put the name in quotes without a type tag",
            )
        };
        let s = node.scalar().ok_or_else(invalid)?;
        match s.tag.as_deref() {
            Some("!!str") => return Ok(&s.text),
            None if !s.plain => return Ok(&s.text),
            // Ansible resolves these tags even on quoted names.
            None | Some("!" | "!unsafe") => {}
            _ => return Err(invalid()),
        }
        // A date remains unchanged as text in a template, but the
        // inventory reader needs a string key, not a date.
        let date = s.text.split('-').map(str::len).eq([4, 2, 2])
            && s.text.bytes().all(|b| b.is_ascii_digit() || b == b'-');
        if date || !matches!(crate::value::plain(&s.text), Scalar::Str(_)) {
            return Err(invalid());
        }
        Ok(&s.text)
    }

    fn yaml_group(&mut self, name: &str, node: &Node, depth: usize) -> Result<(), Error> {
        if depth > 64 {
            return Err(self.error(node.line, "the groups are nested too deeply"));
        }
        // The scalar reader also recognizes an explicit YAML `!!null`.
        let empty = |n: &Node| matches!(crate::value::scalar(n), Some(Scalar::Null));
        if node.entries().is_none() && !empty(node) {
            return Err(self.error(node.line, "a group needs a mapping or an empty value"));
        }
        for (key, value) in node.entries().unwrap_or_default() {
            let section = key.text().unwrap_or_default();
            if empty(value) {
                continue;
            }
            // A single name can stand in the place of a mapping.
            let names = matches!(section, "hosts" | "children");
            let entries: Vec<_> = match value.entries() {
                Some(list) => list.iter().map(|(key, item)| (key, Some(item))).collect(),
                None if names && value.scalar().is_some() => vec![(value, None)],
                None => {
                    return Err(self.error(
                        value.line,
                        format!("the {section} section of a group needs a mapping"),
                    ));
                }
            };
            for (key, value) in entries {
                let line = key.line;
                let entry = if names {
                    self.yaml_name(key)?
                } else {
                    key.text().unwrap_or_default()
                }
                .to_owned();
                match section {
                    "vars" => {
                        if let Some(value) = value {
                            let var = self.var(Arg::of(value), line);
                            self.group(name, line).vars.insert(entry, var);
                        }
                    }
                    "children" => {
                        self.group(&entry, line);
                        if let Some(value) = value {
                            self.yaml_group(&entry, value, depth + 1)?;
                        }
                        self.group(name, line).children.insert(entry, line);
                    }
                    "hosts" => {
                        if let Some(v) = value
                            && v.entries().is_none()
                            && !empty_host_vars(v)
                        {
                            return Err(
                                self.error(v.line, "a host needs a mapping or an empty value")
                            );
                        }
                        let vars = value.and_then(Node::entries).unwrap_or_default();
                        let vars = vars
                            .iter()
                            .map(|(k, v)| {
                                let name = k.text().unwrap_or_default().to_owned();
                                (name, Arg::of(v), k.line)
                            })
                            .collect();
                        self.add_hosts(name, &entry, vars, line)?;
                    }
                    other => {
                        let var = self.var(Arg::string(""), key.line);
                        let text = format!("the key {other} of the group {name} is not converted");
                        self.say(&var, Kind::NotConverted, text);
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// The variable files of a directory, by the names of their groups or
    /// hosts. `known` says which names the inventory has.
    fn files(
        &mut self,
        project: &Project,
        dir: &Path,
        what: &str,
        known: impl Fn(&str) -> bool,
    ) -> Result<Files, Error> {
        // Ansible looks for the name alone, which can be a directory, and then
        // with each ending, and takes the first that is there.
        let mut found: BTreeMap<String, (usize, PathBuf)> = BTreeMap::new();
        for path in sorted(dir)? {
            let file = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let ending = ENDINGS.iter().enumerate().find_map(|(i, e)| {
                let name = file.strip_suffix(e)?;
                Some((i + 1, name.to_owned()))
            });
            let (rank, name) = ending.unwrap_or((0, file));
            let left = match found.get(&name) {
                _ if !known(&name) => Some((
                    path,
                    format!("no {what} of {} has the name {name}", self.shown),
                )),
                Some((before, _)) if *before < rank => {
                    let used = found[&name].1.display();
                    Some((path, format!("Ansible reads {used} for {name}")))
                }
                Some(_) => {
                    let used = path.display().to_string();
                    let (_, before) = found.insert(name.clone(), (rank, path)).expect("a file");
                    Some((before, format!("Ansible reads {used} for {name}")))
                }
                None => {
                    found.insert(name, (rank, path));
                    None
                }
            };
            if let Some((path, reason)) = left {
                // A directory stands in the report with its first file.
                let first = if disk::is_dir(&path) {
                    files_below(&path)?.into_iter().next()
                } else {
                    None
                };
                let shown = first.unwrap_or(path).to_string_lossy().into_owned();
                project.read(&shown);
                let place = Var {
                    value: Arg::string(""),
                    file: shown,
                    line: 1,
                };
                self.say(
                    &place,
                    Kind::Note,
                    format!("the file is left out: {reason}"),
                );
            }
        }
        let mut out = Files::new();
        for (name, (_, path)) in found {
            let files = if disk::is_dir(&path) {
                files_below(&path)?
            } else {
                vec![path]
            };
            let vars = out.entry(name).or_default();
            for file in &files {
                self.file(project, file, vars)?;
            }
        }
        Ok(out)
    }

    /// Reads a file of variables into `vars`.
    fn file(&mut self, project: &Project, file: &Path, vars: &mut Vars) -> Result<(), Error> {
        let shown = file.to_string_lossy().into_owned();
        project.read(&shown);
        self.files.push(file.to_owned());
        let text = disk::text(file).map_err(|e| Error::new(format!("{shown}: {e}")))?;
        if is_sealed(&text) {
            self.sealed = true;
            project.seal(&shown);
            let var = Var {
                value: Arg::string(""),
                file: shown,
                line: 1,
            };
            self.say(&var, Kind::NotConverted, SEALED.into());
            return Ok(());
        }
        let doc = yaml::strict(&text).map_err(|e| Error::at(&shown, e.line, e.message))?;
        for (k, v) in doc.entries().unwrap_or_default() {
            let var = Var {
                value: Arg::of(v),
                file: shown.clone(),
                line: k.line,
            };
            vars.insert(k.text().unwrap_or_default().to_owned(), var);
        }
        Ok(())
    }

    /// The variables of all groups, hosts and files.
    fn all_vars<'v>(
        &'v self,
        group_files: &'v [Files],
        host_files: &'v [Files],
    ) -> impl Iterator<Item = &'v Vars> {
        let groups = self.groups.values().map(|g| &g.vars);
        let hosts = self.hosts.values().map(|(vars, _)| vars);
        let files = group_files.iter().chain(host_files);
        groups.chain(hosts).chain(files.flat_map(BTreeMap::values))
    }

    /// The variables of the inventory and of its files that need a value under
    /// a vault.
    fn vaulted(
        &self,
        group_files: &[Files],
        host_files: &[Files],
    ) -> HashMap<String, Option<String>> {
        let all = self.all_vars(group_files, host_files);
        let values = all.flat_map(|vars| vars.iter().map(|(n, v)| (n.as_str(), &v.value)));
        vaulted(values, self.sealed)
    }

    /// The distance of every group from `all`, over its longest way.
    fn depths(&self) -> Result<BTreeMap<String, usize>, Error> {
        let mut parents: BTreeMap<_, _> = self.groups.keys().map(|name| (name, 0usize)).collect();
        for (name, group) in &self.groups {
            for (child, &line) in &group.children {
                // Ansible already puts ungrouped directly under all.
                if child == "all" || (child == "ungrouped" && name != "all") {
                    return Err(self.error(line, format!("cannot use {child:?} as a child group")));
                }
                if name == "ungrouped" {
                    return Err(self.error(
                        line,
                        "ungrouped cannot have children in a converted inventory",
                    ));
                }
                let Some(count) = parents.get_mut(child) else {
                    return Err(self.error(
                        line,
                        format!("undefined group {child:?} in the children of {name:?}"),
                    ));
                };
                *count += 1;
            }
        }
        let mut depth: BTreeMap<String, usize> = self
            .groups
            .keys()
            .map(|g| (g.clone(), usize::from(g != "all")))
            .collect();
        // Visit a group only once every parent has given it a depth.
        // A shared child is valid. A cycle never becomes ready.
        let mut ready: Vec<_> = parents
            .iter()
            .filter_map(|(&name, &count)| (count == 0).then_some(name))
            .collect();
        while let Some(name) = ready.pop() {
            let next = depth[name] + 1;
            for child in self.groups[name].children.keys() {
                let value = depth.get_mut(child).expect("checked child group");
                *value = (*value).max(next);
                let count = parents.get_mut(child).expect("checked child group");
                *count -= 1;
                if *count == 0 {
                    ready.push(child);
                }
            }
        }
        if let Some((name, _)) = parents.into_iter().find(|(_, count)| *count != 0) {
            return Err(self.error(
                self.groups[name].line,
                format!("a cycle of inventory groups prevents resolving {name:?}"),
            ));
        }
        Ok(depth)
    }

    /// The groups of a host with every group above them, without `all`.
    fn groups_of(&self, host: &str) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = self
            .groups
            .iter()
            .filter(|(_, g)| g.hosts.contains(host))
            .map(|(n, _)| n.clone())
            .collect();
        loop {
            let above: Vec<String> = self
                .groups
                .iter()
                .filter(|(n, g)| !out.contains(*n) && g.children.keys().any(|c| out.contains(c)))
                .map(|(n, _)| n.clone())
                .collect();
            if above.is_empty() {
                break;
            }
            out.extend(above);
        }
        out.remove("all");
        out.remove("ungrouped");
        out
    }

    /// The groups of a host without `all`, as Ansible names them.
    fn or_ungrouped(&self, host: &str) -> BTreeSet<String> {
        let mut groups = self.groups_of(host);
        if groups.is_empty() {
            groups.insert("ungrouped".into());
        }
        groups
    }

    fn write(
        &mut self,
        project: &Project,
        group_files: &[Files],
        host_files: &[Files],
        depths: &BTreeMap<String, usize>,
    ) -> Result<Out, Error> {
        // Ansible reads it in the inventory only, and not in group_vars.
        let priority = |vars: &Vars| match vars.get("ansible_group_priority").map(|v| &v.value) {
            Some(Arg::Scalar {
                value: Scalar::Int(n),
                ..
            }) => *n,
            _ => 1,
        };
        // The variables of each group: its own and those of its files.
        let mut merged: BTreeMap<String, Vars> = BTreeMap::new();
        for (name, group) in &self.groups {
            let mut vars = group.vars.clone();
            for files in group_files {
                vars.extend(files.get(name).cloned().unwrap_or_default());
            }
            merged.insert(name.clone(), vars);
        }
        // A group template can have a different value on each host. Move
        // each effective instance to its host, including unresolved instances
        // so that no failed reference disappears with the group default.
        let mut moved = BTreeSet::new();
        let mut hosts = Vec::new();
        for (host, (own, line)) in self.hosts.clone() {
            let place = Var {
                value: Arg::string(""),
                file: self.shown.clone(),
                line,
            };
            if !valid_name(&host) {
                let text = format!(
                    "the host {host} is not converted: a name holds only letters, digits, \".\", \"-\" and \"_\""
                );
                self.say(&place, Kind::NotConverted, text);
                self.left_out.insert(host);
                continue;
            }
            if self.groups.contains_key(&host) {
                let text = format!("the host {host} is not converted: a group has the same name");
                self.say(&place, Kind::NotConverted, text);
                self.left_out.insert(host);
                continue;
            }
            let groups = self.groups_of(&host);
            let mut order: Vec<&String> = groups.iter().collect();
            // The hosts without another group are in this one. A file has no
            // such group, so the host gets its variables.
            let ungrouped = "ungrouped".to_owned();
            if order.is_empty() && !self.local.contains(&host) {
                order.push(&ungrouped);
            }
            order.sort_by_key(|g| (depths[*g], priority(&self.groups[*g].vars), (*g).clone()));
            // What Ansible gives the host.
            let mut ansible = self.groups["all"].vars.clone();
            for g in &order {
                ansible.extend(self.groups[*g].vars.clone());
            }
            for files in group_files {
                ansible.extend(files.get("all").cloned().unwrap_or_default());
            }
            for files in group_files {
                for g in &order {
                    ansible.extend(files.get(*g).cloned().unwrap_or_default());
                }
            }
            let mut own = own;
            for files in host_files {
                own.extend(files.get(&host).cloned().unwrap_or_default());
            }
            ansible.extend(own.clone());
            // Compare effective values, after all group and host overrides.
            check_login(&host, &ansible)?;
            if !ordered_login(&ansible) {
                self.other_login.insert(host.clone());
            }
            // What Runcil gives it: the groups by their names, then the host.
            let mut runcil = Vars::new();
            let mut names: BTreeSet<&str> = groups.iter().map(String::as_str).collect();
            // An implicit localhost still inherits variables of all. Move
            // them onto the host because the group itself will be absent.
            if !self.local.contains(&host) {
                names.insert("all");
            }
            for g in names {
                runcil.extend(merged[g].clone());
            }
            for (name, var) in &ansible {
                let address = ADDRESS.contains(&name.as_str());
                if (address || !name.starts_with("ansible_"))
                    && !self.secrets.contains(name)
                    && references::has_template(&var.value)
                {
                    moved.insert((name.clone(), var.file.clone(), var.line));
                    let mut entry = var.clone();
                    if let Some(value) = references::resolve(&var.value, &ansible, &self.secrets)
                        && (!address || references::is_address(&value))
                    {
                        entry.value = value;
                    }
                    own.insert(name.clone(), entry);
                } else if runcil.get(name) != Some(var) {
                    own.insert(name.clone(), var.clone());
                }
            }
            // The address is read from the complete inventory, not from
            // the list of ordinary variables written for this host.
            for key in ADDRESS {
                if let Some(entry) = own.get(key) {
                    ansible.insert(key.into(), entry.clone());
                }
            }
            hosts.push((host, own, groups, ansible));
        }
        for vars in merged.values_mut() {
            vars.retain(|name, var| {
                !references::has_template(&var.value)
                    || !moved.contains(&(name.clone(), var.file.clone(), var.line))
            });
        }
        Ok(self.text(project, &merged, hosts))
    }

    /// Use the same precedence and resolved references as normal hosts.
    /// Require one unambiguous transport and refuse partial argument files.
    fn local_inputs(
        &mut self,
        host: &str,
        groups: &BTreeSet<String>,
        mut vars: Vars,
    ) -> Option<Local> {
        let transport = vars.remove("ansible_connection")?;
        let file = Path::new(&self.shown).file_stem()?.to_str()?;
        let path = PathBuf::from(format!("{file}.args.yaml"));
        self.say(
            &transport,
            Kind::Note,
            format!(
                "the host {host} is local. Pass {} with --args-file when running on this machine",
                path.display()
            ),
        );
        if let Some(var) = vars.remove("ansible_python_interpreter") {
            self.connection_note("ansible_python_interpreter", &var);
        }
        if self.sealed || !self.secrets.is_empty() {
            self.say(
                &transport,
                Kind::NotConverted,
                "a local argument file cannot contain vaulted variables".to_owned(),
            );
        }
        // This is a public field of Host. It does not change where a
        // local play runs or the account of the process that runs it.
        let user = connection(&vars, &USER).map(|u| inline(&u, true));
        for key in USER {
            vars.remove(key);
        }
        let mut values = BTreeMap::new();
        for (name, var) in vars {
            if !is_name(&name)
                || name.starts_with("ansible_")
                || not_data(&var.value).is_some()
                || protected(&var.value)
            {
                self.say(
                    &var,
                    Kind::NotConverted,
                    format!("the local host cannot supply {name} as a public argument"),
                );
                continue;
            }
            self.names.push((name.clone(), Ty::of(&var.value)));
            values.insert(name, inline(&var.value, false));
        }
        Some(Local {
            path,
            host: host.to_owned(),
            user,
            groups: groups.clone(),
            values,
        })
    }

    fn text(
        &mut self,
        project: &Project,
        merged: &BTreeMap<String, Vars>,
        hosts: Vec<(String, Vars, BTreeSet<String>, Vars)>,
    ) -> Out {
        for (host, own, _, all) in &hosts {
            let mut names = BTreeSet::from([host.clone()]);
            // An implicit localhost is in no group.
            if !self.local.contains(host) {
                names.extend(self.or_ungrouped(host));
                names.insert("all".into());
            }
            let connection = all.get("ansible_connection");
            let local = self.run.is_none()
                && self.hosts.len() == 1
                && connection.is_some_and(|var| var.value.literal_text() == Some("local"));
            let mut vars = all.clone();
            vars.extend(own.clone());
            for (name, var) in &vars {
                let value = &var.value;
                let data = not_data(value).is_none() && !protected(value);
                if is_name(name) && !name.starts_with("ansible_") && data {
                    project.host_has(name, value, &names, local);
                }
            }
        }
        let paired = project.inventory_groups.get().is_some();
        if self.run.is_none()
            && self.hosts.len() == 1
            && let [(host, own, _, all)] = hosts.as_slice()
            && all
                .get("ansible_connection")
                .is_some_and(|var| var.value.literal_text() == Some("local"))
        {
            let mut vars = all.clone();
            vars.extend(own.clone());
            let mut names = self.or_ungrouped(host);
            if paired {
                names.insert("all".into());
                project.set_all_group();
            }
            let arguments = self.local_inputs(host, &names, vars);
            return Out {
                arguments,
                ..Out::default()
            };
        }
        let mut groups: BTreeMap<String, Vec<Shown>> = BTreeMap::new();
        for (name, vars) in merged {
            if name == "ungrouped" {
                // Each of its hosts has the variables already.
                if paired {
                    groups.insert(name.clone(), Vec::new());
                }
                continue;
            }
            if !valid_name(name) {
                let var = self.var(Arg::string(""), self.groups[name].line);
                let text = format!(
                    "the group {name} is not converted: a name holds only letters, digits, \".\", \"-\" and \"_\""
                );
                self.say(&var, Kind::NotConverted, text);
                continue;
            }
            groups.insert(name.clone(), self.vars_text(vars));
        }
        // The user and the port that every host has are defaults.
        let same = |key: &[&str]| {
            let mut values = hosts.iter().map(|(_, _, _, vars)| connection(vars, key));
            let first = values.next().flatten()?;
            values.all(|v| v.as_ref() == Some(&first)).then_some(first)
        };
        let user = same(&USER).filter(|_| hosts.len() > 1);
        let port = same(&PORT).filter(|_| hosts.len() > 1);
        let shown = self.shown.clone();
        let top = (shown.as_str(), 1);
        let mut out = Out {
            long: self.run.is_some(),
            ..Out::default()
        };
        // A path can have a line break.
        let name = shown.replace(|c: char| c.is_control(), "?");
        out.line(&format!("# Converted from {name}."), top);
        if user.is_some() || port.is_some() {
            out.line("defaults:", top);
            for (key, value) in [("port", &port), ("user", &user)] {
                if let Some(v) = value {
                    out.line(&format!("  {key}: {}", inline(v, key == "user")), top);
                }
            }
            out.line("", top);
        }
        out.line(
            if hosts.is_empty() {
                "hosts: {}"
            } else {
                "hosts:"
            },
            top,
        );
        // A paired play can test membership even when the group has no variables.
        let with_all = paired || !groups.get("all").is_none_or(Vec::is_empty);
        if with_all {
            project.set_all_group();
        }
        for (host, own, mut names, all) in hosts {
            let mut fields = Vec::new();
            if let Some(v) = connection(&all, &ADDRESS)
                && v.literal_text() != Some(host.as_str())
            {
                fields.push(format!("address: {}", inline(&v, true)));
            }
            for (key, names, default) in [("port", &PORT, &port), ("user", &USER, &user)] {
                if let Some(v) = connection(&all, names).filter(|_| default.is_none()) {
                    fields.push(format!("{key}: {}", inline(&v, key == "user")));
                }
            }
            // An implicit localhost belongs to no inventory group.
            if !self.local.contains(&host) {
                if paired && names.is_empty() {
                    names.insert("ungrouped".into());
                }
                if with_all {
                    names.insert("all".into());
                }
            }
            names.retain(|n| valid_name(n));
            if !names.is_empty() {
                let list: Vec<String> = names.iter().map(|n| quoted(n)).collect();
                fields.push(format!("groups: [{}]", list.join(", ")));
            }
            let vars = self.vars_text(&own);
            let line = self.hosts[&host].1;
            out.entry(&host, fields, &vars, (&shown, line));
        }
        groups.retain(|_, vars| paired || !vars.is_empty());
        if !groups.is_empty() {
            out.line("", top);
            out.line("groups:", top);
            for (name, vars) in groups {
                let line = self.groups[&name].line;
                out.entry(&name, Vec::new(), &vars, (&shown, line));
            }
        }
        out
    }

    /// The variables that a scenario can read, one entry for each. The
    /// variables of the connection stand in fields of the host.
    fn vars_text(&mut self, vars: &Vars) -> Vec<Shown> {
        let mut out = Vec::new();
        for (name, var) in vars {
            if name.starts_with("ansible_") {
                self.connection_note(name, var);
                continue;
            }
            // The secret of the scenario has one value for all hosts.
            if self.run.is_some() && matches!(var.value.scalar(), Some(Scalar::Vault)) {
                continue;
            }
            let secret = self
                .secrets
                .contains(name)
                .then(|| match var.value.scalar() {
                    Some(Scalar::Vault) => "it is under !vault; give it as a secret".to_owned(),
                    Some(Scalar::Template(_)) => {
                        "it reads a value under a vault; give it as a secret".to_owned()
                    }
                    _ => "another value of it is under a vault, so it is a secret".to_owned(),
                });
            let data = || {
                let reason = not_data(&var.value)?;
                let vault = self.sealed && matches!(var.value.scalar(), Some(Scalar::Template(_)));
                Some(if vault {
                    format!("{reason}, or give it as a secret if it reads a value under a vault")
                } else {
                    reason
                })
            };
            let reason = secret.or_else(data).or_else(|| {
                (!is_name(name)).then(|| "no expression can read a variable with this name".into())
            });
            if let Some(reason) = reason {
                let text = format!("the value of {name} is not converted: {reason}");
                self.say(var, Kind::NotConverted, text);
                continue;
            }
            let key = self.keys[name].clone();
            if key != *name && self.run.is_none() {
                self.say(
                    var,
                    Kind::Note,
                    format!("the variable {name} is named {key}, as the parameter of a scenario"),
                );
            }
            self.names.push((name.clone(), Ty::of(&var.value)));
            let text = format!("{key}: {}", inline(&var.value, false));
            out.push((text, (var.file.clone(), var.line)));
        }
        out
    }

    fn connection_note(&mut self, name: &str, var: &Var) {
        let short = name.trim_start_matches("ansible_");
        if let Some(given) = self.run
            && let Some(answer) = for_a_run(given, name, short, &var.value)
        {
            if let Err(text) = answer {
                self.say(var, Kind::NotConverted, text);
            } else if short == "become_user" {
                let place = (var.file.clone(), var.line);
                self.user.get_or_insert(place);
            }
            return;
        }
        let (kind, text) = match short {
            "group_priority" => return,
            "host" | "ssh_host" | "port" | "ssh_port" | "user" | "ssh_user" => {
                let reason = match not_data(&var.value) {
                    Some(reason) => reason,
                    None if short.ends_with("port") && port_of(&var.value).is_none() => {
                        "it is no number of a port".to_owned()
                    }
                    None => return,
                };
                (
                    Kind::NotConverted,
                    format!("the value of {name} is not converted: {reason}"),
                )
            }
            "connection" if matches!(var.value.literal_text(), Some("ssh" | "smart")) => return,
            "ssh_private_key_file" | "private_key_file" => (
                Kind::Note,
                format!(
                    "give the key {} to the run with --identity-file",
                    var.value.literal_text().unwrap_or_default()
                ),
            ),
            "python_interpreter" => (
                Kind::Note,
                "ansible_python_interpreter is left out: Runcil needs no Python".to_owned(),
            ),
            "become" | "become_user" | "become_method" => (
                Kind::Note,
                format!(
                    "{name} is left out: the scenario works through sudo, or the run with --become"
                ),
            ),
            "password" | "ssh_pass" | "ssh_password" | "become_pass" | "become_password" => (
                Kind::NotConverted,
                format!(
                    "{name} is not converted: the run asks for it with --ask-password or --ask-become-password"
                ),
            ),
            _ => (
                Kind::NotConverted,
                format!("{name} is not converted: an inventory has no field for it"),
            ),
        };
        self.say(var, kind, text);
    }
}

/// What a run with these options does with the variable `name` of a host, where
/// that differs from a conversion into a file: nothing, or an error. These
/// variables win over the keywords of a play in Ansible, and a run has one
/// answer for all hosts.
fn for_a_run(given: &Given, name: &str, short: &str, value: &Arg) -> Option<Result<(), String>> {
    let on = || match value.scalar() {
        Some(Scalar::Bool(on)) => *on,
        _ => {
            let text = value.literal_text().unwrap_or_default();
            matches!(&*text.to_ascii_lowercase(), "yes" | "true" | "on" | "1")
        }
    };
    let user = given.sudo_user.as_deref();
    let (fits, advice) = match short {
        "become" => (
            on() && given.sudo,
            "give the run --become if it is true for every host, or write become in the playbook",
        ),
        "become_user" => (
            value.literal_text() == Some(user.unwrap_or("root")),
            "give the run --become-user if it is the same for every host, or write become_user in the playbook",
        ),
        "become_method" => (
            value.literal_text() == Some("sudo"),
            "the run knows only sudo",
        ),
        "become_pass" | "become_password" => {
            return given.sudo_password.then_some(Ok(()));
        }
        "password" | "ssh_pass" | "ssh_password" => return given.password.then_some(Ok(())),
        "ssh_private_key_file" | "private_key_file" => return given.identity.then_some(Ok(())),
        "python_interpreter" => return Some(Ok(())),
        _ => return None,
    };
    Some(if fits {
        Ok(())
    } else {
        Err(format!("{name} is not converted: {advice}"))
    })
}

// The first one wins, as in the connection `ssh` of Ansible.
const ADDRESS: [&str; 2] = ["ansible_ssh_host", "ansible_host"];
const PORT: [&str; 2] = ["ansible_ssh_port", "ansible_port"];
const USER: [&str; 2] = ["ansible_ssh_user", "ansible_user"];

/// A typed inventory cannot take the options that the CLI normally passes
/// to the host wrapper. Keep only the options the generated session uses.
fn ordered_login(vars: &Vars) -> bool {
    let Some(user) = connection(vars, &USER) else {
        return false;
    };
    user.literal_text().is_some_and(|s| !s.trim().is_empty())
        && vars.iter().all(|(key, var)| {
            let key = key.as_str();
            !key.starts_with("ansible_")
                || ADDRESS.contains(&key)
                || PORT.contains(&key)
                || USER.contains(&key)
                || matches!(key, "ansible_python_interpreter" | "ansible_group_priority")
                || (key == "ansible_connection"
                    && matches!(var.value.literal_text(), Some("ssh" | "smart")))
        })
}

/// Either spelling reads the same optional field of the inventory host.
pub(crate) fn is_login(name: &str) -> bool {
    USER.contains(&name)
}

/// Host has one login field. Do not select one identity for the connection
/// and silently reuse it for a path that refers to a different identity.
fn check_login(host: &str, vars: &Vars) -> Result<(), Error> {
    let mut previous = None;
    for name in USER {
        let Some(var) = vars.get(name) else { continue };
        let login = match var.value.scalar() {
            Some(Scalar::Str(s)) if !s.trim().is_empty() && !protected(&var.value) => s.clone(),
            // As for the connection, a numeric account is written as text.
            Some(Scalar::Int(id)) => id.to_string(),
            _ => {
                return Err(Error::at(
                    &var.file,
                    var.line,
                    format!(
                        "give {name} of host {host} a nonempty literal login or omit the variable"
                    ),
                ));
            }
        };
        if previous.is_some_and(|other| other != login) {
            return Err(Error::at(
                &var.file,
                var.line,
                format!(
                    "ansible_user and ansible_ssh_user disagree for host {host}: give one login"
                ),
            ));
        }
        previous = Some(login);
    }
    Ok(())
}

/// The value of the first of `names`, if it is data.
fn connection(vars: &Vars, names: &[&str]) -> Option<Arg> {
    let var = names.iter().find_map(|n| vars.get(*n))?;
    if names == PORT {
        return port_of(&var.value).map(|n| Arg::plain(Scalar::Int(n)));
    }
    not_data(&var.value).is_none().then(|| var.value.clone())
}

/// The number of a port, which can stand in quotes.
fn port_of(a: &Arg) -> Option<i64> {
    let n = match a.scalar()? {
        Scalar::Int(n) => *n,
        Scalar::Str(s) => s.parse().ok()?,
        _ => return None,
    };
    (1..=65535).contains(&n).then_some(n)
}

/// At a host key Ansible treats a false value as an empty variable map.
/// A nonempty string, including the text "false", is not such a value.
fn empty_host_vars(node: &Node) -> bool {
    if let Some(items) = node.items() {
        return items.is_empty();
    }
    let value = match node.scalar() {
        Some(s) if matches!(s.tag.as_deref(), Some("!" | "!unsafe")) => {
            Some(crate::value::plain(&s.text))
        }
        _ => crate::value::scalar(node),
    };
    match value {
        Some(Scalar::Bool(false) | Scalar::Int(0) | Scalar::Float(0.0) | Scalar::Null) => true,
        Some(Scalar::Str(text)) => text.is_empty(),
        _ => false,
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}

/// The files and directories that Ansible sees in `dir`, or none if there is
/// no such directory.
pub(crate) fn sorted(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let entries = match disk::read_dir(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.and_then(Iterator::collect::<io::Result<Vec<_>>>),
    };
    let entries = entries.map_err(|e| Error::new(format!("{}: {e}", dir.display())))?;
    let names = entries.iter().map(|e| e.file_name());
    let mut out: Vec<PathBuf> = names
        .filter(|name| {
            let name = name.to_string_lossy();
            !name.starts_with('.') && !name.ends_with('~')
        })
        .map(|name| dir.join(name))
        .collect();
    out.sort();
    Ok(out)
}

/// The files with the variables of the host or the group `name` in `dir`, in
/// the order in which Ansible reads them. It looks for the name alone, which
/// can be a directory, and then with each ending, and takes the first that is
/// there.
pub(crate) fn variable_files(dir: &Path, name: &str) -> Result<Vec<PathBuf>, Error> {
    let endings = std::iter::once("").chain(ENDINGS);
    let mut paths = endings.map(|ending| dir.join(format!("{name}{ending}")));
    selected_variables(paths.find(|p| disk::is_dir(p) || disk::is_file(p)))
}

/// A role tries the usual extensions before the bare name, unlike a host
/// or group. Once a directory wins, all three use the same traversal.
pub(crate) fn role_variable_files(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut paths = ENDINGS
        .into_iter()
        .chain([""])
        .map(|ending| dir.join(format!("main{ending}")));
    selected_variables(paths.find(|p| disk::exists(p)))
}

fn selected_variables(path: Option<PathBuf>) -> Result<Vec<PathBuf>, Error> {
    match path {
        Some(path) if disk::is_dir(&path) => files_below(&path),
        Some(path) => Ok(vec![path]),
        None => Ok(Vec::new()),
    }
}

/// The files that Ansible reads in a directory of variables, in its order:
/// those with an ending of `ENDINGS` or without one, also in the directories
/// below whose names have no ending.
fn files_below(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut out = Vec::new();
    add_files_below(dir, &mut Vec::new(), &mut out)?;
    Ok(out)
}

/// Adds the files below `dir` to `out`. `around` are the directories on the
/// way to it, without links.
fn add_files_below(
    dir: &Path,
    around: &mut Vec<PathBuf>,
    out: &mut Vec<PathBuf>,
) -> Result<(), Error> {
    let real = disk::canonicalize(dir);
    let real = real.map_err(|e| Error::new(format!("{}: {e}", dir.display())))?;
    if around.contains(&real) {
        return Err(Error::new(format!(
            "{}: the link leads to a directory that it is in",
            dir.display()
        )));
    }
    around.push(real);
    for path in sorted(dir)? {
        let ending = path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()));
        if disk::is_dir(&path) {
            if ending.is_none() {
                add_files_below(&path, around, out)?;
            }
        } else if ending.is_none_or(|e| ENDINGS.contains(&e.as_str())) {
            out.push(path);
        }
    }
    around.pop();
    Ok(())
}

/// The line without a comment: a `#` at the start of a word, outside quotes.
fn uncommented(line: &str) -> &str {
    let mut quote = None;
    let mut before = ' ';
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) if c == q && before != '\\' => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c == '#' => return &line[..i],
            None => {}
        }
        before = c;
    }
    line
}

/// The names of a pattern with ranges such as `[01:10]`, `[a:f]` or
/// `[1:9:2]`.
fn ranges(pattern: &str, depth: usize) -> Result<Vec<String>, String> {
    let Some((head, rest)) = pattern.split_once('[') else {
        return Ok(vec![pattern.to_owned()]);
    };
    let bad = || format!("the range of {pattern} is not converted");
    let (range, tail) = rest.split_once(']').ok_or_else(bad)?;
    let bounds: Vec<&str> = range.split(':').collect();
    let (first, last, step) = match bounds.as_slice() {
        [a, b] => (*a, *b, 1),
        [a, b, step] => (*a, *b, step.parse::<usize>().map_err(|_| bad())?),
        _ => return Err(bad()),
    };
    let first = if first.is_empty() { "0" } else { first };
    let middle: Vec<String> = match (first.as_bytes(), last.as_bytes()) {
        ([a], [b]) if a.is_ascii_alphabetic() && b.is_ascii_alphabetic() => {
            // The order of string.ascii_letters puts A immediately after z.
            const LETTERS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
            let index = |c: u8| LETTERS.find(char::from(c)).ok_or_else(bad);
            let (start, end) = (index(*a)?, index(*b)?);
            if start > end {
                return Err(bad());
            }
            LETTERS[start..=end].chars().map(String::from).collect()
        }
        _ => {
            let (a, b): (usize, usize) = (
                first.parse().map_err(|_| bad())?,
                last.parse().map_err(|_| bad())?,
            );
            let width = if first.len() > 1 && first.starts_with('0') {
                if last.len() != first.len() {
                    return Err(format!(
                        "{}: use the same width for both ends of a padded range",
                        bad()
                    ));
                }
                first.len()
            } else {
                0
            };
            if b.saturating_sub(a) > 10_000 {
                return Err(bad());
            }
            (a..=b).map(|n| format!("{n:0width$}")).collect()
        }
    };
    if step == 0 || depth > 4 {
        return Err(bad());
    }
    let mut out = Vec::new();
    for part in middle.iter().step_by(step) {
        out.extend(ranges(&format!("{head}{part}{tail}"), depth + 1)?);
        if out.len() > 100_000 {
            return Err(bad());
        }
    }
    Ok(out)
}

/// A value of the INI form: a literal of Python, or else the text. Ansible
/// gives it to `ast.literal_eval`.
fn python(text: &str) -> Arg {
    let t = text.trim();
    // Python does not read a comment after the literal.
    for part in [t, uncommented(t).trim_end()] {
        match literal(part) {
            Literal::Value(v) => return v,
            Literal::Unknown(reason) => {
                return Arg::plain(Scalar::Other(format!("{reason}; write it in YAML")));
            }
            Literal::Text => {}
        }
    }
    Arg::string(text)
}

enum Literal {
    Value(Arg),
    /// It is no literal, so Ansible keeps the text.
    Text,
    /// A literal, or something that can be one, that has no form here.
    Unknown(String),
}

fn literal(t: &str) -> Literal {
    let value = |v: Scalar| Literal::Value(Arg::plain(v));
    match t {
        "True" => return value(Scalar::Bool(true)),
        "False" => return value(Scalar::Bool(false)),
        "None" => return value(Scalar::Null),
        // The value is empty or a template, which Python does not know.
        "" => return Literal::Text,
        _ if t.contains("{{") || t.contains("{%") => return Literal::Text,
        _ => {}
    }
    let unknown = |what: &str| Literal::Unknown(format!("Python reads {t} as {what}"));
    if let Some(n) = number(t) {
        return n;
    }
    // `80,443` is a tuple, and `a,b` is not one: the names have no value.
    let parts: Vec<&str> = t.split(',').map(str::trim).collect();
    let plain = |p: &&str| {
        number(p).is_some() || matches!(*p, "True" | "False" | "None") || p.starts_with(['\'', '"'])
    };
    let filled = parts.iter().filter(|p| !p.is_empty()).count();
    if parts.len() > 1 && filled > 0 && parts.iter().filter(|p| !p.is_empty()).all(plain) {
        return unknown("a tuple");
    }
    let first = t.chars().next().unwrap_or(' ');
    let start = t.find(['\'', '"']).unwrap_or(t.len());
    let prefix = start <= 2 && t[..start].chars().all(|c| "bBrRuUfF".contains(c));
    match first {
        '\'' | '"' => {
            let inner = t
                .strip_prefix(first)
                .and_then(|rest| rest.strip_suffix(first));
            match inner {
                Some(i) if !i.contains([first, '\\']) => Literal::Value(Arg::string(i)),
                _ => unknown("a string with an escape, or as no value at all"),
            }
        }
        '[' | '{' => {
            // Python has other names for these values.
            let words = |w: &str| {
                t.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|p| p == w)
            };
            if words("true") || words("false") || words("none") {
                return unknown("a text, where true, false and none have another meaning");
            }
            match crate::jinja::parse(t) {
                Ok(e) => match data(&e) {
                    Some(v) => Literal::Value(v),
                    None if constant(&e) => unknown("a mapping whose keys are no names"),
                    None => Literal::Text,
                },
                Err(_) => unknown("a value of its own, or as a text"),
            }
        }
        '(' => unknown("a tuple"),
        _ if t == "..." || t == "set()" => unknown("a value of its own"),
        _ if start < t.len() && prefix => unknown("a string with a prefix"),
        _ => Literal::Text,
    }
}

/// A number by the grammar of Python: `1_000`, `0x1f`, `1e3`, but not `007`.
fn number(t: &str) -> Option<Literal> {
    let (sign, digits) = match t.strip_prefix('-') {
        Some(rest) => (-1, rest.trim_start()),
        None => (1, t.strip_prefix('+').unwrap_or(t).trim_start()),
    };
    let group = |s: &str, base: u32| {
        !s.is_empty()
            && s.split('_')
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_digit(base)))
    };
    let int = |s: &str, base: u32| match i64::from_str_radix(&s.replace('_', ""), base) {
        Ok(n) => Literal::Value(Arg::plain(Scalar::Int(sign * n))),
        Err(_) => Literal::Unknown(format!("{t} is no 64-bit number")),
    };
    let lower = digits.to_ascii_lowercase();
    for (mark, base) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(rest) = lower.strip_prefix(mark) {
            let rest = rest.strip_prefix('_').unwrap_or(rest);
            return group(rest, base).then(|| int(rest, base));
        }
    }
    if group(digits, 10) {
        let zeros = digits.chars().all(|c| c == '0' || c == '_');
        return (zeros || !digits.starts_with('0')).then(|| int(digits, 10));
    }
    if let Some(rest) = lower.strip_suffix('j')
        && (group(rest, 10) || rest.parse::<f64>().is_ok())
    {
        return Some(Literal::Unknown(format!(
            "Python reads {t} as a complex number"
        )));
    }
    let (mantissa, exponent) = match lower.split_once('e') {
        Some((m, e)) => (m, Some(e.strip_prefix(['+', '-']).unwrap_or(e))),
        None => (lower.as_str(), None),
    };
    let (whole, part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let float = (mantissa.contains('.') || exponent.is_some())
        && (whole.is_empty() || group(whole, 10))
        && (part.is_empty() || group(part, 10))
        && !(whole.is_empty() && part.is_empty())
        && exponent.is_none_or(|e| group(e, 10));
    if !float {
        return None;
    }
    let f: f64 = lower.replace('_', "").parse().ok()?;
    Some(Literal::Value(Arg::plain(Scalar::Float(
        f64::from(sign as i32) * f,
    ))))
}

/// Whether an expression holds only literals, so that Python has a value for
/// it.
fn constant(e: &crate::jinja::Expr) -> bool {
    use crate::jinja::Expr;
    match e {
        Expr::Str(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::None => true,
        Expr::Neg(e) => matches!(e.as_ref(), Expr::Int(_) | Expr::Float(_)),
        Expr::List(items) => items.iter().all(constant),
        Expr::Dict(entries) => entries.iter().all(|(k, v)| constant(k) && constant(v)),
        _ => false,
    }
}

/// The value of a list or a mapping of Python.
fn data(e: &crate::jinja::Expr) -> Option<Arg> {
    use crate::jinja::Expr;
    Some(match e {
        Expr::Str(s) => Arg::string(s),
        Expr::Int(n) => Arg::plain(Scalar::Int(*n)),
        Expr::Float(f) => Arg::plain(Scalar::Float(*f)),
        Expr::Neg(e) => match e.as_ref() {
            Expr::Int(n) => Arg::plain(Scalar::Int(n.checked_neg()?)),
            Expr::Float(f) => Arg::plain(Scalar::Float(-f)),
            _ => return None,
        },
        Expr::Bool(b) => Arg::plain(Scalar::Bool(*b)),
        Expr::None => Arg::plain(Scalar::Null),
        Expr::List(items) => Arg::List(items.iter().map(data).collect::<Option<_>>()?),
        Expr::Dict(entries) => Arg::Map(
            entries
                .iter()
                .map(|(k, v)| match k {
                    Expr::Str(k) => Some((
                        Key {
                            text: k.clone(),
                            string: true,
                        },
                        data(v)?,
                    )),
                    _ => None,
                })
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    })
}

/// An external secret source can leave an envelope in an ordinary YAML
/// string. Do not copy these strings into a public argument file.
/// Reject non-string keys too. They cannot round-trip in an argument map.
fn protected(a: &Arg) -> bool {
    let envelope = |s: &str| s.contains("ENC[AES256_GCM,") || s.contains("$ANSIBLE_VAULT;");
    match a {
        Arg::List(items) => items.iter().any(protected),
        Arg::Map(entries) => entries
            .iter()
            .any(|(k, v)| !k.string || envelope(&k.text) || protected(v)),
        Arg::Scalar { .. } => a.literal_text().is_some_and(envelope),
    }
}

/// Why a value cannot stand in an inventory.
fn not_data(a: &Arg) -> Option<String> {
    match a {
        Arg::Scalar { value, .. } => match value {
            Scalar::Template(t) => Some(format!(
                "an inventory holds no expression such as {t:?}; write the value"
            )),
            Scalar::Vault => Some("it is under !vault; give it as a secret".into()),
            Scalar::Other(reason) => Some(reason.clone()),
            Scalar::Float(f) if !f.is_finite() => Some("it is no finite number".into()),
            _ => None,
        },
        Arg::List(items) => items.iter().find_map(not_data),
        Arg::Map(entries) => entries.iter().find_map(|(_, v)| not_data(v)),
    }
}

/// A value in the flow form of YAML. Strings are quoted, so that each value
/// keeps its type; `text` writes a number as a string too.
fn inline(a: &Arg, text: bool) -> String {
    match a {
        Arg::Scalar { value, .. } => match value {
            Scalar::Int(n) if !text => n.to_string(),
            Scalar::Float(f) if !text => format!("{f:?}"),
            Scalar::Bool(b) if !text => b.to_string(),
            Scalar::Null => "null".into(),
            v => quoted(&v.text().unwrap_or_default()),
        },
        Arg::List(items) => {
            let items: Vec<String> = items.iter().map(|i| inline(i, false)).collect();
            format!("[{}]", items.join(", "))
        }
        Arg::Map(entries) => {
            let entries: Vec<String> = entries
                .iter()
                .map(|(k, v)| {
                    let key = quoted(&k.text);
                    format!("{key}: {}", inline(v, false))
                })
                .collect();
            format!("{{{}}}", entries.join(", "))
        }
    }
}

/// A string of YAML: a plain word where nothing else can be meant.
fn quoted(s: &str) -> String {
    let word = s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b))
        && !matches!(
            s.to_ascii_lowercase().as_str(),
            "yes" | "no" | "true" | "false" | "on" | "off" | "null" | "y" | "n"
        );
    if word {
        return s.to_owned();
    }
    // The escapes of a string of Runcil are escapes of YAML too, but a dollar
    // sign is no sign there.
    format!("\"{}\"", source::escape(s).replace("$$", "$"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_expand() {
        let rows: [(&str, &[&str]); 9] = [
            ("web", &["web"]),
            ("web[1:3]", &["web1", "web2", "web3"]),
            ("db[08:10].x", &["db08.x", "db09.x", "db10.x"]),
            ("db[1:03]", &["db1", "db2", "db3"]),
            ("db[01:05:2]", &["db01", "db03", "db05"]),
            ("n[a:c]", &["na", "nb", "nc"]),
            ("n[y:B]", &["ny", "nz", "nA", "nB"]),
            ("n[z:C:2]", &["nz", "nB"]),
            (
                "r[1:5:2]-[0:1]",
                &["r1-0", "r1-1", "r3-0", "r3-1", "r5-0", "r5-1"],
            ),
        ];
        for (pattern, want) in rows {
            assert_eq!(ranges(pattern, 0).unwrap(), want, "{pattern}");
        }
        for bad in [
            "a[1",
            "a[1:x]",
            "a[1:9:0]",
            "a[1]",
            "a[01:3]",
            "a[00:001]",
            "a[1:2][02:9:2]",
            "a[A:b:5]",
            "a[A:z]",
        ] {
            assert!(ranges(bad, 0).is_err(), "{bad}");
        }
    }

    #[test]
    fn values_of_the_ini_form_are_literals_of_python() {
        let rows = [
            ("80", "80"),
            ("0644", "\"0644\""),
            ("1.10", "1.1"),
            ("10.0.0.1", "\"10.0.0.1\""),
            ("True", "true"),
            ("true", "\"true\""),
            ("yes", "\"yes\""),
            ("'a b'", "\"a b\""),
            ("['a', 1]", "[a, 1]"),
            ("{'a': None}", "{a: null}"),
            ("C:\\x $5", "\"C:\\\\x $5\""),
            ("80 # the port", "80"),
            ("web # one", "\"web # one\""),
            ("'a # b'", "\"a # b\""),
            ("1_000", "1000"),
            ("0x1F", "31"),
            ("00", "0"),
            ("-5", "-5"),
            ("1e3", "1000.0"),
            ("2024-01-01", "\"2024-01-01\""),
            ("80/tcp", "\"80/tcp\""),
            ("a,b", "\"a,b\""),
            ("[a, b]", "\"[a, b]\""),
            ("[-1, 2]", "[-1, 2]"),
            ("[1 + 1]", "\"[1 + 1]\""),
            ("web", "web"),
        ];
        for (text, want) in rows {
            assert_eq!(inline(&python(text), false), want, "{text}");
        }
        for text in [
            "80,443",
            "'a', 'b'",
            "(1, 2)",
            "u'x'",
            "'a\\n'",
            "{'a': true}",
            "{'a'}",
            "{1: 'a'}",
            "1j",
        ] {
            assert!(not_data(&python(text)).is_some(), "{text}");
        }
    }
}
