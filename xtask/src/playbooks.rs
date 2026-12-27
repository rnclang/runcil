//! Writes random cases for `tests/compare-effects.sh`: small playbooks, which
//! it runs with Ansible and with Runcil.
//!
//! A playbook uses only what `convert` supports, and none of the forms whose
//! difference `docs/convert.md` describes. So every difference that a run
//! shows is one that nobody knows. Take the case with its seed, remove the
//! tasks that it does not need, and put it into `tests/effects/`.
//!
//! The same seed gives the same case, on every system.

use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// The generator of the numbers: SplitMix64. It has to stay as it is, so that
/// a seed keeps its playbooks.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `limit`.
    fn below(&mut self, limit: usize) -> usize {
        usize::try_from(self.next() % limit as u64).expect("below a usize")
    }

    /// True once in `times` cases.
    fn once_in(&mut self, times: usize) -> bool {
        self.below(times) == 0
    }

    fn pick<'a, T: ?Sized>(&mut self, list: &[&'a T]) -> &'a T {
        list[self.below(list.len())]
    }
}

/// The type of a variable of the playbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ty {
    Text,
    Number,
    Flag,
    Texts,
}

/// A playbook that is being written.
struct Playbook {
    random: Random,
    /// The variables that a task can read here.
    vars: Vec<(String, Ty)>,
    /// The results of `stat`, of commands that ran for certain, and of
    /// commands that failed and were ignored.
    stats: Vec<String>,
    outputs: Vec<String>,
    failures: Vec<String>,
    /// How many names were given.
    names: usize,
    /// The variable with the directory of the files.
    root: &'static str,
    /// Where the files of the role or the playbook stand: ``, or
    /// `roles/part/`.
    dir: &'static str,
    out: String,
    /// The other files of the case.
    files: Vec<(String, String)>,
}

/// What a task can read, to go back to it at the end of a block.
type Scope = (Vec<(String, Ty)>, Vec<String>, Vec<String>, Vec<String>);

/// The last one is not ASCII, and `upper` does not change it. `convert` reports
/// a letter that Ansible changes and `upper` does not.
const WORDS: [&str; 8] = [
    "alpha", "Beta", "gamma-1", "d e", "x.y", "10", "no", "\u{4e2d}",
];

impl Playbook {
    fn name(&mut self, kind: &str) -> String {
        self.names += 1;
        format!("{kind}{}", self.names)
    }

    fn line(&mut self, indent: usize, text: &str) {
        let _ = writeln!(self.out, "{:indent$}{text}", "");
    }

    fn scope(&self) -> Scope {
        (
            self.vars.clone(),
            self.stats.clone(),
            self.outputs.clone(),
            self.failures.clone(),
        )
    }

    fn back_to(&mut self, scope: &Scope) {
        (self.vars, self.stats, self.outputs, self.failures) = scope.clone();
    }

    /// The names of the variables of a type.
    fn of(&self, ty: Ty) -> Vec<String> {
        let vars = self.vars.iter().filter(|(_, t)| *t == ty);
        vars.map(|(name, _)| name.clone()).collect()
    }

    fn var(&mut self, ty: Ty) -> Option<String> {
        let names = self.of(ty);
        match names.len() {
            0 => None,
            n => Some(names[self.random.below(n)].clone()),
        }
    }

    /// An expression of Jinja2 that gives a text.
    fn text(&mut self) -> String {
        let name = self.var(Ty::Text).unwrap_or_else(|| "'none'".into());
        match self.random.below(10) {
            0 => format!("{name} | upper"),
            1 => format!("{name} | replace('a', 'o')"),
            2 => format!("{name} | default('unset')"),
            3 => {
                let list = self.var(Ty::Texts).unwrap_or_else(|| "['a', 'b']".into());
                let by = self.random.pick(&[",", " ", "-"]);
                format!("{list} | join('{by}')")
            }
            4 => {
                let list = self.var(Ty::Texts).unwrap_or_else(|| "['a', 'b']".into());
                format!("{list} | {}", self.random.pick(&["first", "last"]))
            }
            5 => {
                let test = self.test();
                format!("{name} if {test} else 'other'")
            }
            6 if !self.outputs.is_empty() => {
                let at = self.random.below(self.outputs.len());
                format!("{}.stdout", self.outputs[at])
            }
            7 => format!("{name} ~ '-' ~ {name}"),
            _ => name,
        }
    }

    /// An expression that gives a number.
    fn number(&mut self) -> String {
        let name = self.var(Ty::Number).unwrap_or_else(|| "3".into());
        match self.random.below(5) {
            0 => format!("{name} + 1"),
            1 => format!("{name} * 2"),
            2 => {
                let list = self.var(Ty::Texts).unwrap_or_else(|| "['a', 'b']".into());
                format!("{list} | length")
            }
            _ => name,
        }
    }

    /// A condition.
    fn test(&mut self) -> String {
        let flag = self.var(Ty::Flag).unwrap_or_else(|| "true".into());
        match self.random.below(10) {
            0 => format!("not {flag}"),
            1 => {
                let number = self.var(Ty::Number).unwrap_or_else(|| "3".into());
                let op = self.random.pick(&["==", "!=", "<", ">="]);
                format!("{number} {op} {}", self.random.below(6))
            }
            2 => {
                let text = self.var(Ty::Text).unwrap_or_else(|| "'none'".into());
                let word = WORDS[self.random.below(WORDS.len())];
                format!("{text} == '{word}'")
            }
            3 => {
                let list = self.var(Ty::Texts).unwrap_or_else(|| "['a', 'b']".into());
                let word = WORDS[self.random.below(WORDS.len())];
                format!("'{word}' in {list}")
            }
            4 => {
                let (a, b) = (self.simple_test(), self.simple_test());
                let op = self.random.pick(&["and", "or"]);
                format!("{a} {op} {b}")
            }
            5 if !self.stats.is_empty() => {
                let at = self.random.below(self.stats.len());
                format!("{}.stat.exists", self.stats[at])
            }
            6 if !self.failures.is_empty() => {
                let at = self.random.below(self.failures.len());
                let is = self
                    .random
                    .pick(&["is failed", "is not failed", ".rc == 3"]);
                format!("{} {is}", self.failures[at]).replace(" .", ".")
            }
            _ => flag,
        }
    }

    fn simple_test(&mut self) -> String {
        let flag = self.var(Ty::Flag).unwrap_or_else(|| "true".into());
        match self.random.once_in(2) {
            true => format!("not {flag}"),
            false => flag,
        }
    }

    /// A text that depends on a condition, sometimes without `else`.
    fn choice(&mut self) -> String {
        let (test, text) = (self.test(), self.text());
        let other = match self.random.below(3) {
            0 => String::new(),
            1 => "{% else %}other".to_owned(),
            _ => format!("{{% else %}}{{{{ {} }}}}", self.text()),
        };
        format!("{{% if {test} %}}{{{{ {text} }}}}{other}{{% endif %}}")
    }

    /// The text of a file or an argument, with insertions. Ansible replaces
    /// `$HOME` in an argument, and `convert` refuses it.
    fn content(&mut self) -> String {
        let mut out = String::new();
        for part in 0..=self.random.below(3) {
            if part > 0 {
                out.push(' ');
            }
            match self.random.below(4) {
                0 => out.push_str(self.random.pick(&["word", "a: b", "# x", "100%", "$ x"])),
                // A text in front of it, because Ansible has no text for a
                // string that is only an `if` which writes nothing.
                3 => {
                    let choice = self.choice();
                    let _ = write!(out, "is {choice}");
                }
                1 => {
                    let number = self.number();
                    let _ = write!(out, "{{{{ {number} }}}}");
                }
                _ => {
                    let text = self.text();
                    let _ = write!(out, "{{{{ {text} }}}}");
                }
            }
        }
        out
    }

    /// A value of a random type, as YAML.
    fn value(&mut self) -> (Ty, String) {
        let ty = [Ty::Text, Ty::Number, Ty::Flag, Ty::Texts][self.random.below(4)];
        let value = match ty {
            Ty::Text if self.random.once_in(4) && !self.of(Ty::Text).is_empty() => {
                let other = self.var(Ty::Text).expect("a text");
                format!("\"{{{{ {other} }}}} more\"")
            }
            Ty::Text if self.random.once_in(4) => {
                let (test, text) = (self.test(), self.text());
                let word = WORDS[self.random.below(WORDS.len())];
                format!("\"{{% if {test} %}}{{{{ {text} }}}}{{% else %}}{word}{{% endif %}}\"")
            }
            Ty::Text => format!("\"{}\"", WORDS[self.random.below(WORDS.len())]),
            Ty::Number => self.random.below(9).to_string(),
            Ty::Flag => self.random.once_in(2).to_string(),
            Ty::Texts => {
                let count = 1 + self.random.below(3);
                let words: Vec<String> = (0..count)
                    .map(|_| format!("\"{}\"", WORDS[self.random.below(WORDS.len())]))
                    .collect();
                format!("[{}]", words.join(", "))
            }
        };
        (ty, value)
    }

    /// Writes the variables under `vars`, and makes them known.
    fn declare(&mut self, indent: usize) {
        self.line(indent, "vars:");
        for _ in 0..3 + self.random.below(4) {
            let (ty, value) = self.value();
            let name = self.name("v");
            self.line(indent + 2, &format!("{name}: {value}"));
            self.vars.push((name, ty));
        }
    }

    /// The keywords behind the module of a task.
    fn keywords(&mut self, indent: usize) {
        if self.random.once_in(3) {
            let test = self.test();
            self.line(indent, &format!("when: \"{test}\""));
        }
        if self.random.once_in(4) {
            self.notify(indent);
        }
    }

    /// Notifies a handler of the playbook or, in a role, of the role.
    fn notify(&mut self, indent: usize) {
        let names = self.handlers();
        let first = 1 + self.random.below(3);
        let second = 1 + self.random.below(3);
        let text = match first == second {
            true => format!("notify: {names} {first}"),
            false => format!("notify: [{names} {first}, {names} {second}]"),
        };
        self.line(indent, &text);
    }

    /// The names of the handlers here, without their numbers.
    fn handlers(&self) -> &'static str {
        match self.dir {
            "" => "handler",
            _ => "part handler",
        }
    }

    /// The three handlers of the playbook or of the role. The first one can
    /// notify the last.
    fn three_handlers(&mut self, indent: usize) {
        let more = self.random.once_in(3);
        for number in 1..=3 {
            let name = format!("{} {number}", self.handlers());
            self.line(indent, &format!("- name: {name}"));
            let call = name.replace(' ', "-");
            self.line(indent + 2, &format!("command: note {call}"));
            if more && number == 1 {
                let last = format!("notify: {} 3", self.handlers());
                self.line(indent + 2, &last);
            }
        }
    }

    /// One task at `indent`. `deep` says how many blocks can stand inside.
    fn task(&mut self, indent: usize, deep: usize) {
        let inner = indent + 2;
        let title = self.name("task ");
        let kind = self.random.below(if deep > 0 { 16 } else { 13 });
        let root = self.root;
        self.line(indent, &format!("- name: {title}"));
        match kind {
            0 | 1 => {
                let content = self.content();
                let mode = self.random.pick(&["0644", "0600", "0755"]);
                let file = self.random.below(5);
                self.line(inner, "copy:");
                self.line(inner + 2, &format!("dest: \"{{{{ {root} }}}}/file{file}\""));
                if self.random.once_in(3) {
                    // Whole lines between the tags.
                    let (test, last) = (self.test(), self.content());
                    self.line(inner + 2, "content: |");
                    self.line(inner + 4, "first");
                    self.line(inner + 4, &format!("{{% if {test} %}}"));
                    self.line(inner + 4, &content);
                    self.line(inner + 4, "{% endif %}");
                    self.line(inner + 4, &last);
                    self.line(inner + 2, &format!("mode: \"{mode}\""));
                    self.keywords(inner);
                    return;
                }
                // YAML keeps the backslash, so the file ends with two signs.
                self.line(
                    inner + 2,
                    &format!("content: '{}\\n'", content.replace('\'', "''")),
                );
                self.line(inner + 2, &format!("mode: \"{mode}\""));
                self.keywords(inner);
            }
            2 => {
                let word = self.content();
                self.line(inner, "command:");
                self.line(inner + 2, "argv:");
                self.line(inner + 4, "- note");
                self.line(inner + 4, &format!("- '{}'", word.replace('\'', "''")));
                self.keywords(inner);
            }
            3 => {
                let name = self.name("r");
                let word = WORDS[self.random.below(WORDS.len())];
                self.line(inner, "command:");
                self.line(inner + 2, &format!("argv: [say, \"{word}\"]"));
                self.line(inner, &format!("register: {name}"));
                self.outputs.push(name);
            }
            4 => {
                let name = self.name("s");
                let file = self.random.below(5);
                self.line(inner, "stat:");
                self.line(inner + 2, &format!("path: \"{{{{ {root} }}}}/file{file}\""));
                self.line(inner, &format!("register: {name}"));
                self.stats.push(name);
            }
            5 => {
                let list = self.var(Ty::Texts).unwrap_or_else(|| "['a', 'b']".into());
                self.line(inner, "command:");
                self.line(inner + 2, "argv:");
                self.line(inner + 4, "- note");
                self.line(inner + 4, "- '{{ item }}'");
                self.line(inner, &format!("loop: \"{{{{ {list} }}}}\""));
                if self.random.once_in(2) {
                    self.line(inner, "when: item != 'x.y'");
                }
            }
            6 => {
                let file = self.random.below(5);
                self.line(inner, "file:");
                self.line(inner + 2, &format!("path: \"{{{{ {root} }}}}/file{file}\""));
                self.line(inner + 2, "state: absent");
                self.keywords(inner);
            }
            7 => {
                let file = self.random.below(5);
                let line = self.random.pick(&["port 1", "user app", "debug"]);
                self.line(inner, "lineinfile:");
                self.line(
                    inner + 2,
                    &format!("path: \"{{{{ {root} }}}}/lines{file}\""),
                );
                self.line(inner + 2, &format!("line: \"{line}\""));
                self.line(inner + 2, "create: true");
                self.line(inner + 2, "mode: \"0644\"");
                self.keywords(inner);
            }
            8 => {
                let (ty, value) = self.value();
                let name = self.name("t");
                let scope = self.scope();
                self.vars.push((name.clone(), ty));
                let word = self.content();
                self.line(inner, "command:");
                self.line(inner + 2, "argv:");
                self.line(inner + 4, "- note");
                self.line(inner + 4, &format!("- '{}'", word.replace('\'', "''")));
                self.line(inner, "vars:");
                self.line(inner + 2, &format!("{name}: {value}"));
                self.back_to(&scope);
            }
            9 => {
                let name = self.name("f");
                self.line(inner, "command: fail-it");
                self.line(inner, &format!("register: {name}"));
                self.line(inner, "ignore_errors: true");
                self.failures.push(name);
            }
            10 => {
                let name = self.name("r");
                let word = WORDS[self.random.below(WORDS.len())];
                self.line(inner, "command:");
                self.line(inner + 2, &format!("argv: [say, \"{word}\"]"));
                self.line(inner, &format!("register: {name}"));
                let changed = match self.random.below(3) {
                    0 => "false".to_owned(),
                    1 => format!("\"'a' in {name}.stdout\""),
                    _ => format!("\"{name}.stdout != 'no'\""),
                };
                self.line(inner, &format!("changed_when: {changed}"));
                if self.random.once_in(2) {
                    self.notify(inner);
                }
                self.outputs.push(name);
            }
            11 => {
                let name = self.name("g");
                let (ty, value) = match self.random.once_in(2) {
                    true => (Ty::Text, self.text()),
                    false => (Ty::Number, self.number()),
                };
                self.line(inner, "set_fact:");
                self.line(inner + 2, &format!("{name}: \"{{{{ {value} }}}}\""));
                self.vars.push((name, ty));
            }
            12 => {
                let name = self.name("page");
                let file = self.random.below(5);
                let text = self.template();
                self.files
                    .push((format!("{}templates/{name}.j2", self.dir), text));
                self.line(inner, "template:");
                self.line(inner + 2, &format!("src: {name}.j2"));
                self.line(inner + 2, &format!("dest: \"{{{{ {root} }}}}/file{file}\""));
                self.keywords(inner);
            }
            _ => self.block(inner, deep - 1),
        }
    }

    /// A template with a loop and a condition.
    fn template(&mut self) -> String {
        let list = self.var(Ty::Texts).unwrap_or_else(|| "['a', 'b']".into());
        let (first, test) = (self.content(), self.test());
        let (yes, no) = (self.content(), self.content());
        let item = self.random.pick(&[
            "{{ x }}",
            "{% if x != 'no' %}{{ x }}, {% endif %}.",
            "  - {{ x | upper }}",
        ]);
        format!(
            "{first}\n{{% for x in {list} %}}\n{item}\n{{% endfor %}}\n{{# a comment #}}\n\
             {{% if {test} %}}\n{yes}\n{{% else %}}\n{no}\n{{% endif %}}\nend\n"
        )
    }

    /// A role with defaults, some of which the playbook replaces.
    fn role(&mut self) {
        let scope = self.scope();
        let out = std::mem::take(&mut self.out);
        (self.root, self.dir) = ("part_root", "roles/part/");
        // A role reads its own variables only.
        self.back_to(&Scope::default());
        let mut given = Vec::new();
        self.line(0, "part_root: /srv/random");
        for _ in 0..2 + self.random.below(3) {
            let (ty, value) = self.value();
            let name = self.name("part_v");
            self.line(0, &format!("{name}: {value}"));
            if self.random.once_in(2) {
                given.push((name.clone(), ty));
            }
            self.vars.push((name, ty));
        }
        let defaults = std::mem::take(&mut self.out);
        for _ in 0..2 + self.random.below(3) {
            self.task(0, 1);
        }
        let tasks = std::mem::take(&mut self.out);
        self.three_handlers(0);
        let handlers = std::mem::replace(&mut self.out, out);
        for (part, text) in [
            ("defaults", defaults),
            ("tasks", tasks),
            ("handlers", handlers),
        ] {
            let file = format!("roles/part/{part}/main.yml");
            self.files.push((file, text));
        }
        (self.root, self.dir) = ("root", "");
        self.back_to(&scope);
        self.line(2, "roles:");
        self.line(4, "- role: part");
        self.line(6, "part_root: \"{{ root }}\"");
        for (name, ty) in given {
            if let Some(var) = self.var(ty) {
                self.line(6, &format!("{name}: \"{{{{ {var} }}}}\""));
            }
        }
    }

    /// The parts of a block. What a task inside registers is not read later,
    /// because the task can be skipped.
    fn block(&mut self, indent: usize, deep: usize) {
        let before = self.scope();
        let fails = self.random.once_in(2);
        if self.random.once_in(3) {
            let test = self.test();
            self.line(indent, &format!("when: \"{test}\""));
        }
        self.line(indent, "block:");
        for _ in 0..=self.random.below(2) {
            self.task(indent + 2, deep);
        }
        if fails {
            let title = self.name("task ");
            self.line(indent + 2, &format!("- name: {title}"));
            self.line(indent + 4, "command: fail-it");
            self.task(indent + 2, 0);
        }
        self.back_to(&before);
        if fails {
            self.line(indent, "rescue:");
            self.task(indent + 2, 0);
            self.back_to(&before);
        }
        if self.random.once_in(2) {
            self.line(indent, "always:");
            self.task(indent + 2, 0);
            self.back_to(&before);
        }
    }
}

/// The playbook with this seed, and the files that it reads.
fn playbook(seed: u64) -> (String, Vec<(String, String)>) {
    let mut p = Playbook {
        random: Random(seed),
        vars: Vec::new(),
        stats: Vec::new(),
        outputs: Vec::new(),
        failures: Vec::new(),
        names: 0,
        root: "root",
        dir: "",
        files: Vec::new(),
        out: format!("# The random playbook {seed}\n"),
    };
    p.line(0, "- name: Random tasks");
    p.line(2, "hosts: all");
    p.line(2, "gather_facts: false");
    p.declare(2);
    p.line(4, &format!("root: /srv/random/{seed}"));
    p.line(2, "handlers:");
    p.three_handlers(4);
    // The tasks before the roles.
    p.line(2, "pre_tasks:");
    p.line(4, "- name: the directory");
    p.line(6, "file:");
    p.line(8, "path: \"{{ root }}\"");
    p.line(8, "state: directory");
    if p.random.once_in(3) {
        p.role();
    }
    p.line(2, "tasks:");
    for _ in 0..4 + p.random.below(6) {
        p.task(4, 2);
    }
    if p.random.once_in(6) {
        p.line(4, "- name: the end fails");
        p.line(6, "command: fail-it");
    }
    // The handlers of the role and of the tasks run before these.
    if p.random.once_in(3) {
        p.line(2, "post_tasks:");
        p.line(4, "- name: after the handlers");
        p.line(6, "command: note after-the-handlers");
    }
    (p.out, p.files)
}

/// Writes `count` cases to `dir/SEED/`, for the seeds from `seed` on.
pub fn playbooks(seed: u64, count: u64, dir: &Path) -> Result<(), String> {
    for seed in seed..seed + count {
        let case = dir.join(seed.to_string());
        let (playbook, others) = playbook(seed);
        let expect = format!("1 has /srv/random/{seed}\n");
        let files = [
            ("playbook.yml", playbook.as_str(), 0o644),
            // Ansible got at least as far as the first task.
            ("expect", &expect, 0o644),
            ("commands", "note\nsay\nfail-it\n", 0o644),
            ("bin/say", "#!/bin/sh\nprintf '%s\\n' \"$1\"\n", 0o755),
            ("bin/fail-it", "#!/bin/sh\nexit 3\n", 0o755),
            ("no-direct", "the conversion is the same\n", 0o644),
            // Some of them work on their machine from another one.
            (
                "systems",
                if seed % 4 == 0 { "ssh\n" } else { "debian\n" },
                0o644,
            ),
        ];
        let others = others.iter().map(|(name, text)| (&**name, &**text, 0o644));
        for (name, text, mode) in files.into_iter().chain(others) {
            let file = case.join(name);
            fs::create_dir_all(file.parent().expect("a directory of the case"))
                .and_then(|()| fs::write(&file, text))
                .and_then(|()| fs::set_permissions(&file, fs::Permissions::from_mode(mode)))
                .map_err(|e| format!("{}: {e}", file.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seed_keeps_its_playbook() {
        assert_eq!(playbook(7), playbook(7));
        assert_ne!(playbook(7), playbook(8));
        // The first numbers of SplitMix64 for the seed 0.
        let mut random = Random(0);
        assert_eq!(random.next(), 0xe220_a839_7b1d_cdaf);
        assert_eq!(random.next(), 0x6e78_9e6a_a1b9_65f4);
    }
}
