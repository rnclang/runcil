//! The variables of a play that works on the machine of the tool. A run of its
//! playbook reads `host_vars/localhost` and `group_vars/all` next to it, as
//! Ansible does for a host that no inventory names (tool.md, section "Files of
//! Ansible as the entry"). They become the defaults of parameters.

use std::collections::HashSet;
use std::path::Path;

use crate::args::Arg;
use crate::inventory::variable_files;
use crate::is_here;
use crate::play::{Input, Play, names_read};
use crate::roles::{
    Role, dirs_of, find_role, key, roles_of, roles_of_play, run_roles, words_of_role,
};
use crate::source::Value;
use crate::yaml::Node;

/// A variable with the file and the line of its name.
pub(crate) type Var = (Input, usize, String, Arg);

impl Play<'_> {
    /// Declares the variables next to the playbook that the play `node` can
    /// read. `own` are the variables that the play sets itself. The result has
    /// the values that no parameter can take as its default.
    pub(crate) fn local_vars(&mut self, node: &Node, own: &[String]) -> Vec<(String, Value)> {
        let mut vars: Vec<Var> = Vec::new();
        for (dir, name) in [("host_vars", "localhost"), ("group_vars", "all")] {
            let files = variable_files(&self.dir.join(dir), name);
            let mut found: Vec<Var> = Vec::new();
            // The last file that sets a variable wins.
            for (input, node) in files.iter().rev().filter_map(|f| self.project.load(f)) {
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
            let Some(rest) = name.strip_prefix("ansible_") else {
                continue;
            };
            let reason = match rest {
                "connection" if value.literal_text() != Some("local") => {
                    "the play works on this machine"
                }
                "host" | "ssh_host" if !value.literal_text().is_some_and(is_here) => {
                    "the play works on this machine, and a host of another name needs a play and an inventory of its own"
                }
                "become" | "become_user" | "become_method" => {
                    "write the become of the play or of its tasks"
                }
                "become_pass" | "become_password" => {
                    "a run on this machine gives no password to sudo"
                }
                _ => continue,
            };
            let text = format!("{name} is not converted: {reason}");
            self.reading(input, |p| p.report(*line, text));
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
        values
    }

    /// The words that can be names of variables in the play `node`, in its
    /// roles, and in the values of `vars` that these read.
    fn read_by_play(&self, node: &Node, vars: &[Var]) -> HashSet<String> {
        let mut read: HashSet<String> = self.words.values().flatten().cloned().collect();
        let mut names = roles_of_play(node);
        names.extend(run_roles(node));
        // The files of tasks that the play includes.
        for path in self.words.keys().map(Path::new) {
            let list = self.project.ahead(|| self.project.load(path));
            names.extend(list.iter().flat_map(|(_, list)| run_roles(list)));
        }
        let mut todo: Vec<_> = names
            .into_iter()
            .map(|name| (name, self.role_dirs.clone()))
            .collect();
        let mut seen = HashSet::new();
        while let Some((name, dirs)) = todo.pop() {
            let Ok(dir) = find_role(&name, &dirs, "") else {
                continue;
            };
            if !seen.insert(key(&dir)) {
                continue;
            }
            words_of_role(&dir, &mut read);
            let role = self.project.ahead(|| {
                Role::load(self.project, &name, &dir).map(|r| roles_of(self.project, &r))
            });
            let next = role.into_iter().flatten();
            todo.extend(next.map(|name| (name, dirs_of(&dir))));
        }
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
