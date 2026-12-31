//! The variables of a play that works on the machine of the tool. A run of its
//! playbook reads `host_vars/localhost` and `group_vars/all` next to it, as
//! Ansible does for a host that no inventory names (tool.md, section "Files of
//! Ansible as the entry"). They become the defaults of parameters.

use std::collections::HashSet;
use std::path::Path;

use crate::args::Arg;
use crate::inventory::{sorted, variable_files};
use crate::play::{Input, Play, Reason, names_read};
use crate::roles::{RoleCall, role_names, run_roles};
use crate::source::Value;
use crate::vaults::is_sealed;
use crate::yaml::Node;
use crate::{Kind, is_here};

/// A variable with the file and the line of its name.
pub(crate) type Var = (Input, usize, String, Arg);

/// What a variable of Ansible about the way to a host does: `None` for another
/// variable, and an error for one that would be lost. `here` says that the play
/// works on the machine of the tool, where no session has options.
pub(crate) fn connection(name: &str, value: &Arg, here: bool) -> Option<Result<(), Reason>> {
    let reason = match name.strip_prefix("ansible_")? {
        "python_interpreter" | "remote_tmp" | "pipelining" | "ssh_pipelining" => {
            return Some(Ok(()));
        }
        "connection" if here && value.literal_text() == Some("local") => return Some(Ok(())),
        "connection" if here => "the play works on this machine",
        "connection" => {
            "write connection: local on the play or delegate_to: localhost on the task. The sessions say every other way to a host"
        }
        "host" | "ssh_host" if here && value.literal_text().is_some_and(is_here) => {
            return Some(Ok(()));
        }
        "host" | "ssh_host" if here => {
            "the play works on this machine, and a host of another name needs a play and an inventory of its own"
        }
        "host" | "ssh_host" => "the inventory has the addresses of the hosts",
        "become" | "become_user" | "become_method" => {
            "write the become of the play or of its tasks"
        }
        "become_pass" | "become_password" if here => {
            "a run on this machine gives no password to sudo"
        }
        "become_pass" | "become_password" => "the run asks for it with --ask-become-password",
        "become_exe" | "become_flags" | "shell_type" | "shell_executable" => {
            "the steps have no such option"
        }
        "user"
        | "ssh_user"
        | "port"
        | "ssh_port"
        | "password"
        | "ssh_pass"
        | "ssh_password"
        | "private_key_file"
        | "ssh_private_key_file"
        | "ssh_args"
        | "ssh_common_args"
        | "ssh_extra_args"
        | "ssh_executable"
        | "scp_extra_args"
        | "sftp_extra_args"
        | "host_key_checking"
        | "ssh_host_key_checking" => {
            if here {
                return Some(Ok(()));
            }
            "the inventory and the options of the run say how to reach a host"
        }
        _ => return None,
    };
    Some(Err(format!("{name} is not converted: {reason}")))
}

impl Play<'_> {
    /// Declares the variables next to the playbook that the play `node` can
    /// read. `own` are the variables that the play sets itself. The result has
    /// the values that no parameter can take as its default.
    pub(crate) fn local_vars(&mut self, node: &Node, own: &[String]) -> Vec<(String, Value)> {
        let before = self.st.lines.len();
        let mut vars: Vec<Var> = Vec::new();
        let host = self.project.host();
        if host.is_none() {
            self.other_hosts(node);
        }
        let places = host.iter().map(|name| ("host_vars", name.as_str()));
        for (dir, name) in places.chain([("group_vars", "all")]) {
            let files = variable_files(&self.dir.join(dir), name);
            let files = self.project.or_fail(files);
            let mut found: Vec<Var> = Vec::new();
            // The last file that sets a variable wins.
            for (input, node) in files.iter().rev().filter_map(|f| self.project.load(f)) {
                let sealed = input.lines.first().is_some_and(|line| is_sealed(line));
                if node.entries().is_none() && !node.is_null() && !sealed {
                    let text = "the variables are not a mapping".to_owned();
                    self.reading(&input, |p| p.report(node.line, text));
                }
                for (k, v) in node.entries().unwrap_or_default().iter().rev() {
                    let name = k.text().unwrap_or_default();
                    if !vars.iter().chain(&found).any(|v| v.2 == name) {
                        found.insert(0, (input.clone(), k.line, name.to_owned(), Arg::of(v)));
                    }
                }
            }
            vars.extend(found);
        }
        for (input, line, name, value) in &vars {
            if let Some(Err(text)) = connection(name, value, true) {
                self.reading(input, |p| p.report(*line, text));
            }
        }
        vars.retain(|(_, _, name, _)| !name.starts_with("ansible_") && !own.contains(name));
        let read = self.read_by_play(node, &vars);
        vars.retain(|(_, _, name, _)| read.contains(name));
        // They win over the defaults of every role.
        for (_, _, name, _) in &vars {
            self.clash.remove(name);
        }
        for name in own {
            let reason = format!(
                "{name} is a variable of the play, and the default of a parameter reads only other parameters"
            );
            self.st.hidden.insert(name.clone(), reason);
        }
        let taken = self.st.takes.len();
        self.defaults = true;
        let values = self.convert_vars(vars);
        self.defaults = false;
        let set = self.st.takes[taken..].iter().map(|t| t.ident.clone());
        self.st.local = set.collect();
        for name in own {
            self.st.hidden.remove(name);
        }
        let notes = self.st.lines[before..].iter_mut();
        for line in notes.filter(|line| line.kind == Kind::Note) {
            line.kind = Kind::OfRun;
        }
        values
    }

    /// Reports the variables of the hosts of a play that works on this machine
    /// under other names: without an inventory nothing says which of them the
    /// run is for.
    fn other_hosts(&mut self, node: &Node) {
        let hosts = crate::hosts(&self.input.path, node);
        let names = hosts.entries.unwrap_or_default();
        let mut rest = Vec::new();
        for dir in ["group_vars", "host_vars"] {
            for path in self.project.or_fail(sorted(&self.dir.join(dir))) {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                let shown = path.strip_prefix(&self.dir).unwrap_or(&path);
                let shown = shown.display().to_string();
                if dir == "group_vars" && name == "all" {
                    continue;
                }
                if !names.iter().any(|n| **n == *name) {
                    rest.push(shown);
                    continue;
                }
                let text = format!(
                    "the variables of {shown} are not read: the run on this machine has no inventory. Write hosts: localhost, and the variables into group_vars/all or host_vars/localhost"
                );
                self.report(hosts.line, text);
            }
        }
        if !rest.is_empty() {
            let text = format!(
                "the run on this machine has no inventory, so these are not read: {}",
                rest.join(", ")
            );
            self.note(hosts.line, text);
        }
    }

    /// The words that can be names of variables in the play `node`, in its
    /// roles, and in the values of `vars` that these read.
    fn read_by_play(&self, node: &Node, vars: &[Var]) -> HashSet<String> {
        let mut read: HashSet<String> = self.words.values().flatten().cloned().collect();
        let listed = node.get("roles").and_then(Node::items).unwrap_or_default();
        let mut names: Vec<_> = role_names(listed).into_iter().map(RoleCall::main).collect();
        names.extend(run_roles(node));
        // The files of tasks that the play includes.
        for path in self.words.keys().map(Path::new) {
            let list = self.project.ahead(|| self.project.load(path));
            names.extend(list.iter().flat_map(|(_, list)| run_roles(list)));
        }
        let names = names.into_iter();
        let names = names.map(|name| (name, self.role_dirs.clone()));
        self.words_below(names.collect(), &mut read);
        loop {
            let used = vars.iter().filter(|v| read.contains(&v.2));
            let words: Vec<String> = used.flat_map(|v| names_read(&v.3)).collect();
            let before = read.len();
            read.extend(words);
            if read.len() == before {
                return read;
            }
        }
    }
}
