//! Golden tests of `runcil convert`. Each directory below `tests/convert/`
//! holds playbooks (`*.yml`), the files they copy, and `expected/`: the
//! files that the command writes, `report.txt` with its standard error and
//! `status` with its exit status. In a case without playbooks, each other
//! directory is a role. The test converts the input into a temporary
//! directory, compares the result with `expected/`, and checks every
//! scenario with `runcil fmt --check` and `runcil check --os linux`.
//!
//! `RUNCIL_UPDATE_GOLDEN=1` writes the result into `expected/` instead.
//!
//! `tests/convert/waiting.txt` lists the cases whose scenarios the checker
//! cannot accept yet, with the issue that they wait for. `expected/check.txt`
//! of such a case holds what `runcil check` says about them: another
//! diagnostic is a failure, and so is a check that passes, so that the line
//! is removed when the checker accepts the scenarios.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn cases() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/convert")
}

/// The files below `dir`, by their path relative to it.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else {
            continue;
        };
        for entry in entries {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(dir)
                    .expect("below")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).expect("read"));
            }
        }
    }
    out
}

fn runcil(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_runcil"))
        .args(args)
        .current_dir(dir)
        .env_remove("RUNCIL_TOOLCHAIN")
        .env("RUNCIL_HISTORY", "off")
        .output()
        .expect("start runcil");
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code().unwrap_or(-1), text)
}

/// The cases of `waiting.txt`: the name and the reason.
fn waiting() -> BTreeMap<String, String> {
    let text = fs::read_to_string(cases().join("waiting.txt")).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (name, why) = l.split_once(' ').unwrap_or((l, ""));
            (name.to_owned(), why.trim().to_owned())
        })
        .collect()
}

#[test]
fn golden_cases() {
    let update = std::env::var_os("RUNCIL_UPDATE_GOLDEN").is_some();
    let waiting = waiting();
    let mut names: Vec<String> = fs::read_dir(cases())
        .expect("tests/convert")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(names.len() >= 12, "the golden cases: {names:?}");
    for name in waiting.keys() {
        assert!(names.contains(name), "waiting.txt names no case {name}");
    }
    let mut failures = Vec::new();
    for name in &names {
        let case = cases().join(name);
        let out = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("convert-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out);
        let mut inputs: Vec<String> = fs::read_dir(&case)
            .expect("a case")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| [".yml", ".yaml", ".ini"].iter().any(|e| n.ends_with(e)) || n == "hosts")
            .collect();
        if inputs.is_empty() {
            inputs = fs::read_dir(&case)
                .expect("a case")
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n != "expected")
                .collect();
        }
        inputs.sort();
        let mut args = vec!["convert".to_owned()];
        args.extend(inputs);
        args.push("-o".to_owned());
        args.push(out.to_string_lossy().into_owned());
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let (status, report) = runcil(&case, &refs);
        let mut got = tree(&out);
        let scenarios: Vec<String> = got
            .keys()
            .filter(|p| p.ends_with(".rcl"))
            .cloned()
            .collect();
        got.insert("report.txt".into(), report.into_bytes());
        got.insert("status".into(), format!("{status}\n").into_bytes());
        let mut check = vec!["check", "--os", "linux"];
        check.extend(scenarios.iter().map(String::as_str));
        let (checked, diagnostics) = if scenarios.is_empty() {
            (0, String::new())
        } else {
            runcil(&out, &check)
        };
        match (waiting.get(name), checked) {
            (None, 0) => {}
            (None, _) => failures.push(format!("{name}: check: {checked}\n{diagnostics}")),
            (Some(why), 0) => failures.push(format!(
                "{name}: the check passes now: remove the line of waiting.txt ({why})"
            )),
            (Some(_), _) => {
                got.insert("check.txt".into(), diagnostics.into_bytes());
            }
        }
        let expected_dir = case.join("expected");
        if update {
            let _ = fs::remove_dir_all(&expected_dir);
            for (path, bytes) in &got {
                let path = expected_dir.join(path);
                fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
                fs::write(path, bytes).expect("write");
            }
        } else {
            let want = tree(&expected_dir);
            if want != got {
                for (path, bytes) in &got {
                    if want.get(path) != Some(bytes) {
                        failures.push(format!(
                            "{name}: {path} differs:\n{}",
                            String::from_utf8_lossy(bytes)
                        ));
                    }
                }
                for path in want.keys().filter(|p| !got.contains_key(*p)) {
                    failures.push(format!("{name}: {path} is missing"));
                }
            }
        }
        for path in &scenarios {
            let (status, text) = runcil(&out, &["fmt", "--check", path]);
            if status != 0 {
                failures.push(format!("{name}: fmt --check {path}: {status}\n{text}"));
            }
        }
        let _ = fs::remove_dir_all(&out);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn errors_of_the_command_line_write_nothing() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("convert-errors-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("out")).expect("mkdir");
    fs::write(
        dir.join("good.yml"),
        "- hosts: all\n  tasks:\n    - command: /bin/true\n",
    )
    .expect("write");
    fs::write(dir.join("bad.yml"), "- hosts: [\n").expect("write");
    fs::write(dir.join("map.yml"), "hosts: all\n").expect("write");
    fs::write(dir.join("out/good.rcl"), "message \"mine\"\n").expect("write");
    fs::write(
        dir.join("both.yml"),
        "- hosts: all\n  tasks: []\n- command: a\n",
    )
    .expect("write");
    fs::write(
        dir.join("imports.yml"),
        "- import_playbook: good.yml\n- command: a\n",
    )
    .expect("write");
    fs::write(dir.join("empty.yml"), "---\n- {}\n").expect("write");
    let rows: [(&[&str], &str); 9] = [
        (
            &["convert", "imports.yml", "-o", "new"],
            "imports.yml:2: the file has a task here and a play in line 1",
        ),
        (
            &["convert", "empty.yml", "-o", "new"],
            "empty.yml:2: the list has neither plays nor tasks",
        ),
        (
            &["convert", "both.yml", "-o", "new"],
            "both.yml:3: the file has a task here and a play in line 1",
        ),
        (&["convert", "good.yml"], "convert needs -o dir"),
        (&["convert", "-o", "new"], "convert needs a path"),
        (
            &["convert", "missing.yml", "-o", "new"],
            "missing.yml: no such file",
        ),
        (&["convert", "bad.yml", "-o", "new"], "bad.yml:"),
        (
            &["convert", "map.yml", "-o", "new"],
            "map.yml:1: a playbook is a list of plays",
        ),
        (
            &["convert", "good.yml", "-o", "out"],
            "the file exists already",
        ),
    ];
    for (args, want) in rows {
        let (status, text) = runcil(&dir, args);
        assert_eq!(status, 2, "{args:?}: {text}");
        assert!(text.contains(want), "{args:?}: {text}");
        assert!(!dir.join("new").exists(), "{args:?} wrote files");
    }
    assert_eq!(
        fs::read_to_string(dir.join("out/good.rcl")).expect("read"),
        "message \"mine\"\n"
    );
    let (status, text) = runcil(&dir, &["convert", "good.yml", "-o", "new"]);
    assert_eq!((status, text.as_str()), (0, ""));
    assert!(dir.join("new/good.rcl").is_file());
    let _ = fs::remove_dir_all(&dir);
}

/// A small playbook, the status of convert, text that the scenario or the
/// report must have, and text that neither may have.
struct Row {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    paths: &'static [&'static str],
    status: i32,
    has: &'static [&'static str],
    lacks: &'static [&'static str],
}

const ROWS: &[Row] = &[
    Row {
        name: "type_debug uses the YAML value in the current scope",
        files: &[(
            "p.yml",
            r#"- hosts: all
  vars:
    enabled: true
    names: []
    labels: {}
  tasks:
    - debug: {msg: "{{ enabled | type_debug }} {{ names | type_debug }} {{ labels | type_debug }}"}
    - debug: {msg: "override {{ enabled | type_debug }}"}
      vars: {enabled: 'false'}
    - debug: {msg: unreachable}
      when: 'enabled | type_debug == "str"'
    - debug: {msg: "after {{ enabled | type_debug }}"}
      when: '"int" != (enabled | type_debug)'
"#,
        )],
        paths: &["p.yml"],
        status: 0,
        has: &[
            "message \"bool list dict\"",
            "message \"override str\"",
            "message \"unreachable\":\n    when: false",
            "message \"after bool\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a type assertion on a role default",
        files: &[
            ("roles/server/defaults/main.yml", "enabled: true\n"),
            (
                "roles/server/tasks/main.yml",
                r#"- assert:
    that: enabled | type_debug == 'bool'
- debug: {msg: "{{ enabled | type_debug }}"}
"#,
            ),
        ],
        paths: &["roles/server"],
        status: 0,
        has: &[
            "param enabled: bool = true",
            "message \"bool\"",
            "the type check of enabled assumes bool",
        ],
        lacks: &["fail ", "not converted"],
    },
    Row {
        name: "a type assertion on a role default still rejects a different input type",
        files: &[
            ("roles/server/defaults/main.yml", "enabled: true\n"),
            (
                "roles/server/tasks/main.yml",
                "- assert: {that: \"enabled | type_debug == 'bool'\"}\n",
            ),
            (
                "p.yml",
                "- hosts: all\n  roles:\n    - {role: server, enabled: 'false'}\n",
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "param enabled: bool = true",
            "the module server takes enabled with another type",
            "fail \"Not converted:",
        ],
        lacks: &["the filter type_debug is not converted"],
    },
    Row {
        name: "type_debug checks every caller before a number can become a string",
        files: &[
            ("roles/server/defaults/main.yml", "label: '007'\n"),
            (
                "roles/server/tasks/main.yml",
                "- debug: {msg: \"{{ label | type_debug }}\"}\n",
            ),
            ("roles/outer/defaults/main.yml", "label: 'outer'\n"),
            (
                "roles/outer/tasks/main.yml",
                "- debug: {msg: \"{{ label }}\"}\n- include_role: {name: server}\n",
            ),
            (
                "p.yml",
                r#"- hosts: all
  roles:
    - {role: server, label: '123'}
    - {role: server, label: 123}
    - {role: outer, label: 123}
    - {role: outer, label: "{{ missing }}"}
"#,
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "message \"str\"",
            "label: \"123\"",
            "p.yml:4: not converted: the module server takes label with another type",
            "p.yml:5: not converted: the module outer takes label with another type",
            "p.yml:6: not converted: the module outer checks the type of label",
        ],
        lacks: &["p.yml:3: not converted"],
    },
    Row {
        name: "repeated calls keep the original type of an embedded role default",
        files: &[
            ("roles/server/defaults/main.yml", "label: '007'\n"),
            (
                "roles/server/tasks/main.yml",
                "- assert: {that: label is string}\n- debug: {msg: '{{ label }}'}\n",
            ),
            (
                "p.yml",
                "- hosts: all\n  tasks:\n    - include_role: {name: server}\n    - include_role: {name: server}\n",
            ),
        ],
        paths: &["p.yml"],
        status: 0,
        has: &["embed server.Params", "message label"],
        lacks: &["not converted"],
    },
    Row {
        name: "assertion-only roles and task files keep inherited type requirements",
        files: &[
            ("roles/inner/defaults/main.yml", "label: '007'\n"),
            (
                "roles/inner/tasks/main.yml",
                "- assert: {that: \"label | type_debug == 'str'\"}\n",
            ),
            (
                "roles/outer/tasks/main.yml",
                "- include_role: {name: inner}\n",
            ),
            ("wrapped.yml", "- include_role: {name: inner}\n"),
            (
                "p.yml",
                r#"- hosts: all
  tasks:
    - include_role: {name: outer}
    - include_role: {name: outer}
      vars: {label: '123'}
    - include_role: {name: outer}
      vars: {label: 123}
    - include_tasks: wrapped.yml
    - include_tasks: wrapped.yml
      vars: {label: '456'}
    - include_tasks: wrapped.yml
      vars: {label: 456}
"#,
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "p.yml:6: not converted: the module outer takes label with another type",
            "p.yml:11: not converted: the module wrapped takes label with another type",
        ],
        lacks: &[
            "p.yml:3: not converted",
            "p.yml:4: not converted",
            "p.yml:8: not converted",
            "p.yml:9: not converted",
        ],
    },
    Row {
        name: "a type test on a plain default checks the argument before adapting it",
        files: &[
            ("roles/flag/defaults/main.yml", "enabled: true\n"),
            (
                "roles/flag/tasks/main.yml",
                "- assert: {that: enabled is boolean}\n",
            ),
            ("roles/text/defaults/main.yml", "label: '007'\n"),
            (
                "roles/text/tasks/main.yml",
                "- assert: {that: label is string}\n- debug: {msg: public}\n",
            ),
            (
                "p.yml",
                r#"- hosts: all
  roles:
    - {role: flag, enabled: 'false'}
    - {role: text, label: 123}
    - {role: text, label: '456'}
"#,
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "p.yml:3: not converted: the module flag takes enabled with another type",
            "p.yml:4: not converted: the module text takes label with another type",
            "label: \"456\"",
        ],
        lacks: &["p.yml:5: not converted", "label: \"123\""],
    },
    Row {
        name: "type_debug never trusts an inferred or replaced binding",
        files: &[(
            "p.yml",
            r#"- hosts: all
  vars:
    major: "{{ ansible_distribution_major_version }}"
    enabled: true
  tasks:
    - debug: {msg: "{{ other }}"}
      when: other == 3
    - debug: {msg: "{{ other | type_debug }}"}
    - debug: {msg: "{{ major | type_debug }}"}
    - debug: {msg: "{{ enabled | type_debug }}"}
      loop: ["a"]
      loop_control: {loop_var: enabled}
    - set_fact: {enabled: 5}
    - debug: {msg: "{{ enabled | type_debug }}"}
    - debug: {msg: "{{ nested | type_debug }}"}
      vars: {nested: ["{{ missing }}"]}
"#,
        )],
        paths: &["p.yml"],
        status: 1,
        has: &["param other: int", "the filter type_debug needs"],
        lacks: &[
            "message \"str\"",
            "message \"int\"",
            "message \"bool\"",
            "message \"list\"",
        ],
    },
    Row {
        name: "type_debug leaves secrets and their uses for manual review",
        files: &[(
            "p.yml",
            r#"- hosts: all
  vars:
    pw: !vault |
      $ANSIBLE_VAULT;1.1;AES256
      00
  tasks:
    - debug: {msg: "{{ pw | type_debug }}"}
    - debug: {msg: "protected"}
      when: pw | type_debug == 'str'
"#,
        )],
        paths: &["p.yml"],
        status: 1,
        has: &["the filter type_debug needs", "under !vault"],
        lacks: &["message \"str\"", "message \"protected\""],
    },
    Row {
        name: "text after a non-ASCII letter",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: echo café {{ x }}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["café"],
        lacks: &[],
    },
    Row {
        name: "a tag on a free form",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: !unsafe 'echo {{ name }}'\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: the arguments of command under a tag"],
        lacks: &[],
    },
    Row {
        name: "an empty list of conditions",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      when: []\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["exec \"/bin/true\"\n"],
        lacks: &[],
    },
    Row {
        name: "vars without an entry",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    # nothing yet\n  tasks:\n    - block:\n        - command: /bin/true\n          vars:\n      vars: ~\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["exec \"/bin/true\"\n"],
        lacks: &["not converted", "fail"],
    },
    Row {
        name: "item in when and environment",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      loop: [true, false]\n      when: item\n    - command: /usr/bin/env\n      loop: [\"a\"]\n      environment:\n        V: \"{{ item }}\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["when: item"],
        lacks: &["not converted"],
    },
    Row {
        name: "a variable of the play that reads a later one",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    a: \"{{ b }}\"\n    b: value\n  tasks:\n    - debug:\n        msg: \"{{ a }}\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["b: \"value\""],
        lacks: &["parameter", "b_2"],
    },
    Row {
        name: "variables of a task in a cycle",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - debug:\n        msg: \"{{ a }}\"\n      vars:\n        a: \"{{ b }}\"\n        b: \"{{ a }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: the variables of the task refer to each other in a cycle"],
        lacks: &[],
    },
    Row {
        name: "a variable with the name of an import",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    apt: x\n  tasks:\n    - apt_repository:\n        repo: deb http://example.com/debian stable main\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["as apt_2", "apt_2.repository"],
        lacks: &[],
    },
    Row {
        name: "a name with a line break",
        files: &[(
            "a.yml",
            "- name: \"Example\\nfail \\\"injected\\\"\"\n  hosts: all\n  tasks: []\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["## fail \"injected\""],
        lacks: &["\nfail "],
    },
    Row {
        name: "content with a NUL",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - copy:\n        dest: /tmp/x\n        content: \"a\\0\\nb\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["content: \"a"],
        lacks: &["\0"],
    },
    Row {
        name: "a Boolean option from a variable of the task",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - copy:\n        dest: /tmp/x\n        src: /tmp/y\n        remote_src: \"{{ remote }}\"\n      vars:\n        remote: true\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: "],
        lacks: &["file \"/tmp/x\""],
    },
    Row {
        name: "a name of the steps of a group in on failure",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - block:\n        - set_fact:\n            note: x\n        - command: /bin/false\n      rescue:\n        - debug:\n            msg: \"{{ note }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:8: not converted: note is set inside the block at line 3"],
        lacks: &[],
    },
    Row {
        name: "a task that sets a variable that the condition of its block reads",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - block:\n        - command: /bin/true\n          vars:\n            enabled: false\n      vars:\n        enabled: true\n      when: enabled\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:4: not converted: the vars set enabled"],
        lacks: &["# when: enabled"],
    },
    Row {
        name: "a string under the tag !!str",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - set_fact:\n        mode_text: !!str 0644\n    - debug:\n        msg: \"{{ mode_text }}\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["\"0644\""],
        lacks: &["420"],
    },
    Row {
        name: "a known value with a space in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /usr/bin/printf '%s\\n' {{ words }}\n      vars:\n        words: one two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["\"one\", \"two\""],
        lacks: &[],
    },
    Row {
        name: "items of a loop that command splits",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: systemctl {{ item }}\n      loop: [\"enable web\", \"start web\"]\n    - command: ls {{ item.name }} {{ item.args }}\n      loop: [{name: a, args: \"x y\"}, {name: b, args: z}]\n    - command: ls \"{{ item }}\" {{ item }}\n      loop: [\"a*\", \"b;c\"]\n    - command: ls \"{{ item }}\"\n      loop: [\"a b\", \"\"]\n    - command: ls {{ item }} end\n      loop: [\"a\", \"\"]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"systemctl $(split(item, \" \"))\":",
            "exec \"ls $(item.name) $(split(item.args, \" \"))\":",
            "exec \"ls $item $item\":",
            "exec \"ls $item\":",
            "exec \"ls $([w for w in regex.split(item, '\\s+') when w != \"\"]) end\":",
        ],
        lacks: &["one word"],
    },
    Row {
        name: "items of a loop that Ansible reads or expands in command",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: ls {{ item }}\n      loop: [\"a 'b c'\"]\n    - command: ls --x={{ item }}\n      loop: [\"a b\"]\n    - command: ls {{ item }}\n      loop: [a, \"~/b\"]\n    - command:\n        argv: [ls, \"{{ item }}\"]\n      loop: [\"$HOME/b\"]\n    - command: ls {{ item | join(' ') }}\n      loop: [[\"a b\"], [\"c\"]]\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: item can be \"a 'b c'\", and Ansible splits it and reads its quotes: make the value a list[string]",
            "a.yml:5: not converted: item can be \"a b\", and Ansible splits it",
            "a.yml:7: not converted: item can be \"~/b\", and Ansible puts a home directory in the place of ~",
            "a.yml:9: not converted: item can be \"$HOME/b\", and Ansible puts the variable HOME of the environment",
            "a.yml:12: not converted: an element of item can be \"a b\"",
        ],
        lacks: &["exec"],
    },
    Row {
        name: "items of a loop in a script",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - shell: rm -rf {{ item }}\n      loop: [\"/srv/cache/*\", \"/srv/a /srv/b\"]\n    - shell: ls \"{{ item }}\"\n      loop: [\"a b\", \"*;\"]\n    - shell: ls \"{{ item }}\"\n      loop: [\"$HOME\"]\n    - shell: ls {{ item }}\n      loop: [\"/srv/a\", \"b.txt\"]\n    - shell: ls {{ item | join(' ') }}\n      loop: [[\"a b\"], [\"c\"]]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec [\"/bin/sh\", \"-c\", \"rm -rf $item\"]:\n    when: not run.dryRun\n    each: item in [\"/srv/cache/*\", \"/srv/a /srv/b\"]",
            "script: f|-\n        ls \"$item\"",
            "exec [\"/bin/sh\", \"-c\", \"ls \\\"$item\\\"\"]:",
            "sh \"ls $item\":\n    when: not run.dryRun\n    each: item in [\"/srv/a\", \"b.txt\"]",
            "exec [\"/bin/sh\", \"-c\", \"ls $(join(item, \" \"))\"]:",
        ],
        lacks: &["one word"],
    },
    Row {
        name: "empty variables and variables with several words in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    none1: \"\"\n    opts: \"-a -b\"\n    dir: /srv\n  tasks:\n    - command: ls {{ none1 }} {{ opts }} \"{{ none1 }}\" end\n    - shell: ls {{ none1 }} {{ opts }} end\n    - command: ls {{ dir }} \"{{ opts }}\"\n    - shell: ls {{ dir }}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"ls -a -b $none1 end\"",
            "sh \"ls  -a -b end\"",
            "exec \"ls $dir $opts\"",
            "sh \"ls $dir\"",
        ],
        lacks: &["note"],
    },
    Row {
        name: "defaults of parameters in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: ls {{ a | default('') }} end\n    - command: ls {{ b | default('-x -y') }}\n    - command: ls {{ c | default('x') }}\n    - command: ls {{ d }} {{ n | int }}\n    - command: ls {{ c | default('x') }}\n    - shell: ls {{ a | default('') }}\n    - shell: ls {{ e }}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"ls $([w for w in regex.split(a, '\\s+') when w != \"\"]) end\"",
            "exec \"ls $([w for w in regex.split(b, '\\s+') when w != \"\"])\"",
            "exec \"ls $c\"",
            "exec \"ls $d $n\"",
            "exec [\"/bin/sh\", \"-c\", \"ls $a\"]",
            "sh \"ls $e\"",
            "a.yml:3: note: the value of a is split at white space, and Ansible also reads quotes in it",
            "a.yml:5: note: the value of c is one word in a command: Ansible reads the spaces, quotes and other signs in it as a part of the command",
            "a.yml:6: note: the value of d is one word",
            "a.yml:9: note: the value of e is one word",
        ],
        lacks: &[
            "a.yml:7: note",
            "a.yml:8: note: the value of a is one word",
            "value of n",
        ],
    },
    Row {
        name: "facts and names of hosts in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: ls {{ ansible_architecture }} {{ inventory_hostname }}\n    - command: ls {{ ansible_distribution_release }}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"ls $(system.machine) $(host.name)\"",
            "note: the value of system.os.codename ?? \"\" is one word",
        ],
        lacks: &["value of system.machine", "value of host.name"],
    },
    Row {
        name: "a command that is only a variable",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: \"{{ line }}\"\n    - shell: \"{{ script }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: the whole command comes from line, whose text the input does not give",
            "exec [\"/bin/sh\", \"-c\", script]",
        ],
        lacks: &["exec \"$line\""],
    },
    Row {
        name: "the values of or and and",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    dir: \"\"\n    n: 0\n    on1: true\n  tasks:\n    - debug: {msg: \"{{ dir or '/srv' }}\"}\n    - debug: {msg: \"x{{ n or 5 }}\"}\n    - debug: {msg: \"{{ on1 and 'a' or 'b' }}\"}\n    - debug: {msg: \"{{ given or dir or 'c' }}\"}\n    - debug: {msg: \"{{ dir and 'x' }}|{{ n and 7 }}|{{ 'no' or 'x' }}\"}\n    - debug: {msg: \"{{ (dir or 'a') ~ 'b' }}\"}\n    - debug: {msg: \"{{ on1 and n == 0 }}\"}\n    - copy: {dest: /srv/a, content: \"{{ dir or 'c' }}\"}\n    - copy: {dest: /srv/b, content: \"{{ (names or ['d']) | join(',') }}\"}\n      when: dir or n and on1\n    - set_fact: {chosen: \"{{ dir or 'e' }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "message dir if dir != \"\" else \"/srv\"\n",
            "message \"x$(n if n != 0 else 5)\"",
            "message \"a\" if on1 else \"b\"\n",
            "message given if given != \"\" else dir if dir != \"\" else \"c\"\n",
            "message \"$(\"x\" if dir != \"\" else \"\")|$(7 if n != 0 else 0)|no\"",
            "message \"$(dir if dir != \"\" else \"a\")b\"",
            "message \"True\" if on1 and n == 0 else \"False\"",
            "content: dir if dir != \"\" else \"c\"",
            "when: dir != \"\" or n != 0 and on1",
            "join(names if len(names) > 0 else [\"d\"], \",\")",
            "chosen: dir if dir != \"\" else \"e\"",
        ],
        lacks: &[],
    },
    Row {
        name: "the values of or and and in a template",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {dir: \"\", n: 0, on1: true}\n  tasks:\n    - template: {src: a.j2, dest: /srv/a}\n",
            ),
            (
                "templates/a.j2",
                "{{ dir or '/srv' }}/data {{ on1 and 'a' or 'b' }}\n{% if dir or n %}\nx={{ n or 5 }}\n{% endif %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "when: dir != \"\" or n != 0",
            "text: \"x=$(n if n != 0 else 5)\"",
        ],
        lacks: &["\"True\""],
    },
    Row {
        name: "a default of a role that is empty or has several words",
        files: &[
            ("site.yml", "- hosts: all\n  roles: [app]\n"),
            (
                "roles/app/defaults/main.yml",
                "extra_args: \"\"\nopts: \"-a -b\"\n",
            ),
            (
                "roles/app/tasks/main.yml",
                "- command: \"printf '<%s>' run {{ extra_args }} {{ opts }} end\"\n- shell: \"printf '<%s>' run {{ extra_args }} {{ opts }} end\"\n",
            ),
        ],
        paths: &["site.yml"],
        status: 0,
        has: &[
            "printf '<%s>' run $([w for w in regex.split(extra_args, '\\s+') when w != \"\"])\n        $([w for w in regex.split(opts, '\\s+') when w != \"\"]) end\n",
            "exec [\"/bin/sh\", \"-c\", \"printf '<%s>' run $extra_args $opts end\"]",
            "note: the value of extra_args is split at white space",
            "note: the value of opts is split at white space",
        ],
        lacks: &[],
    },
    Row {
        name: "operands of or and and with different types",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    dir: \"\"\n    n: 0\n    on1: false\n  tasks:\n    - debug: {msg: \"{{ dir or n }}\"}\n    - debug: {msg: \"x{{ on1 and 'a' }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:7: not converted: or gives one of its operands in Jinja2, and these have different types: write the value with if and else",
            "a.yml:8: not converted: and gives one of its operands in Jinja2",
        ],
        lacks: &[],
    },
    Row {
        name: "a word null in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    x: value\n  tasks:\n    - command: /usr/bin/printf null {{ x }}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["exec \"/usr/bin/printf null $x\""],
        lacks: &["not converted"],
    },
    Row {
        name: "a carriage return in a script",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - shell:\n        cmd: \"printf x\\r\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["printf x"],
        lacks: &["\r"],
    },
    Row {
        name: "retries at the end of the integers",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      register: r\n      until: r is succeeded\n      retries: 9223372036854775807\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: retries is too large to be converted"],
        lacks: &[],
    },
    Row {
        name: "a handler notified in pre_tasks",
        files: &[(
            "a.yml",
            "- hosts: all\n  pre_tasks:\n    - command: first\n    - command: change\n      notify: one\n  tasks:\n    - command: after\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"first\"\n\ngroup \"Run the handlers of pre_tasks\":\n    handler one:\n",
            "            notify: one\n\nexec \"after\"",
            "handler two:",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "flush_handlers in the middle",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: first\n    - command: change\n      notify: one\n    - command: more\n    - meta: flush_handlers\n    - command: after\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"first\"\n\ngroup \"Run the handlers after these steps\":\n    handler one:\n        exec \"run one\"",
            "        exec \"more\"\n\nexec \"after\"",
        ],
        lacks: &["not converted", "handler one_2"],
    },
    Row {
        name: "flush_handlers at the end",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: change\n      notify: one\n    - meta: flush_handlers\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["handler one:\n", "    notify: one\n"],
        lacks: &["group", "not converted", "note:"],
    },
    Row {
        name: "flush_handlers without a notification",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: first\n    - meta: flush_handlers\n    - command: change\n      notify: one\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:4: note: no converted task before flush_handlers notifies a handler, so it is left out",
            "\nhandler one:",
        ],
        lacks: &["group", "not converted"],
    },
    Row {
        name: "a handler that is not converted before and after flush_handlers",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: one\n    - meta: flush_handlers\n    - command: b\n      notify: one\n  handlers:\n    - name: one\n      unknown_module:\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "handler one:\n",
            "handler one_2:\n",
            "\na.yml:9: not converted: the module unknown_module",
        ],
        lacks: &[
            "is not in the basic subset\na.yml:9: not converted: the module unknown_module is not in the basic subset",
        ],
    },
    Row {
        name: "flush_handlers twice",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: one\n    - meta: flush_handlers\n    - command: b\n      notify: one\n    - meta: flush_handlers\n    - command: c\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "            notify: one\n\ngroup \"Run the handlers after these steps\":\n    handler one:",
        ],
        lacks: &["one_2", "\nhandler one:", "not converted"],
    },
    Row {
        name: "a handler that is notified before and after flush_handlers",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: one\n    - meta: flush_handlers\n    - command: b\n      notify: one\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "\nhandler one:\n",
            "    handler one_2:\n",
            "            notify: one_2\n",
            "    notify: one\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a handler that notifies another one before flush_handlers",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: one\n    - meta: flush_handlers\n    - command: b\n  handlers:\n    - name: one\n      command: run one\n      notify: two\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "    handler one:\n",
            "    handler two:\n",
            "            notify: two\n",
        ],
        lacks: &["not converted", "\nhandler two"],
    },
    Row {
        name: "a result that is read after flush_handlers",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: change\n      register: r\n      notify: one\n    - meta: flush_handlers\n    - command: after\n      when: r is changed\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "r is set before flush_handlers at line 6, whose steps are a group, and a group keeps its names",
        ],
        lacks: &[],
    },
    Row {
        name: "a result from before the first notification is read after flush_handlers",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: ask\n      register: r\n    - command: change\n      notify: one\n    - meta: flush_handlers\n    - command: after\n      when: r.stdout == 'x'\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["exec \"ask\" as r"],
        lacks: &["not converted"],
    },
    Row {
        name: "flush_handlers after a task that is not converted",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - unknown_module:\n      notify: one\n    - meta: flush_handlers\n    - command: after\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "group \"Run the handlers after these steps\":\n    handler one:",
            "        fail \"Not converted: the module unknown_module",
        ],
        lacks: &["left out"],
    },
    Row {
        name: "flush_handlers in a block with a task before it that notified",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: one\n    - block:\n        - command: b\n        - meta: flush_handlers\n        - command: c\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:7: not converted: flush_handlers is not converted there: a task before the block or the file notified a handler",
        ],
        lacks: &[],
    },
    Row {
        name: "flush_handlers behind a block",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - name: Change it\n      when: x == '1'\n      block:\n        - command: b\n          notify: one\n    - meta: flush_handlers\n    - command: after\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["group \"Change it\":\n    when: x == \"1\"\n    handler one:"],
        lacks: &["Run the handlers", "not converted"],
    },
    Row {
        name: "flush_handlers in a block, behind it, and a later notification",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - name: Change it\n      block:\n        - command: a\n          notify: one\n        - meta: flush_handlers\n        - command: b\n          notify: one\n    - command: c\n    - meta: flush_handlers\n    - command: d\n      notify: one\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"a\":\n                            policy:\n                                changedWhen: true\n                            notify: one_3\n",
            "exec \"b\":\n                    policy:\n                        changedWhen: true\n                    notify: one_2\n",
            "exec \"d\":\n    policy:\n        changedWhen: true\n    notify: one\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "flush_handlers in a block with a condition",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - when: x == '1'\n      block:\n        - command: a\n          notify: one\n        - meta: flush_handlers\n        - command: b\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["            when: x == \"1\"\n", "    handler one:\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "a handler that waits already and one that is defined later",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: one\n    - command: b\n      notify: two\n    - command: c\n      notify: one\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["handler one:\n    exec \"run one\":\n        title: \"one\"\n\nhandler two:\n"],
        lacks: &["not converted", "note:"],
    },
    Row {
        name: "flush_handlers shares the queue across static imports",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - import_tasks: first.yml\n    - name: Load\n      ansible.builtin.import_tasks: next.yml\n  handlers:\n    - name: reload\n      command: reload\n",
            ),
            ("first.yml", "- command: write\n  notify: reload\n"),
            (
                "next.yml",
                "- command: update\n  notify: reload\n- ansible.builtin.meta: flush_handlers\n- command: read\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "group \"Run the handlers after these steps\"",
            "exec \"write\"",
            "exec \"update\"",
            "exec \"reload\"",
            "exec \"read\"",
        ],
        lacks: &["left out", "not converted:"],
    },
    Row {
        name: "flush_handlers at the start of a static import before more notifications",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: write\n      notify: reload\n    - import_tasks: next.yml\n    - meta: flush_handlers\n    - command: read\n  handlers:\n    - name: reload\n      command: reload\n",
            ),
            (
                "next.yml",
                "- meta: flush_handlers\n- command: update\n  notify: reload\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["exec \"write\"", "exec \"update\"", "exec \"read\""],
        lacks: &["left out", "not converted:"],
    },
    Row {
        name: "a guarded import cannot unconditionally flush the preceding tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: write\n      notify: reload\n    - import_tasks: next.yml\n      when: ready\n  handlers:\n    - name: reload\n      command: reload\n",
            ),
            ("next.yml", "- meta: flush_handlers\n- command: read\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["next.yml:1: not converted: flush_handlers is not converted there"],
        lacks: &[],
    },
    Row {
        name: "flush_handlers in a file of tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_tasks: more.yml\n    - command: after\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
            ),
            (
                "more.yml",
                "- command: b\n  notify: one\n- meta: flush_handlers\n- command: c\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["group \"Run the handlers after these steps\":\n    handler one:"],
        lacks: &["not converted", "import"],
    },
    Row {
        name: "flush_handlers of a role after a task of the play that notified",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: a\n      notify: one\n    - include_role:\n        name: web\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: b\n- meta: flush_handlers\n- command: c\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "group \"Run the handlers before the role web\":\n    handler one:",
            "the role web has flush_handlers, which in Ansible also runs the handlers that wait before it: here they run before it starts",
        ],
        lacks: &["not converted", "deferHandlers"],
    },
    Row {
        name: "flush_handlers of a role that reads a result of the task that notified",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: cat /tmp/state\n      register: r\n      notify: one\n    - include_role:\n        name: web\n      when: r.stdout == 'x'\n  handlers:\n    - name: one\n      command: run one\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: b\n- meta: flush_handlers\n- command: c\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "\nweb:\n    when: (r.text ?? \"\") == \"x\"\n",
            "the role web has flush_handlers, which runs the handlers of the tasks before it too in Ansible: here they run at the end of their own scope",
        ],
        lacks: &["not converted", "group"],
    },
    Row {
        name: "a role whose handlers all run at flush_handlers",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [web]\n  tasks:\n    - command: after\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: b\n  notify: one\n- meta: flush_handlers\n- command: c\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: one\n  command: run one\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["handler one:\n"],
        lacks: &["not converted", "note:"],
    },
    Row {
        name: "a role that ends with flush_handlers",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [web]\n  tasks:\n    - command: after\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: b\n  notify: one\n- meta: flush_handlers\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: one\n  command: run one\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["handler one:\n"],
        lacks: &["not converted", "note:"],
    },
    Row {
        name: "a role that ends with flush_handlers under a condition",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [web]\n  tasks:\n    - command: after\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: b\n  notify: one\n- when: x == '1'\n  block:\n    - command: c\n    - meta: flush_handlers\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: one\n  command: run one\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "web:\n    deferHandlers: true\n",
            "note: flush_handlers has a condition: the handlers run with those of the play",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "the handlers of roles before post_tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [web, quiet]\n  tasks:\n    - command: a\n      notify: one\n  post_tasks:\n    - command: last\n  handlers:\n    - name: one\n      command: run one\n",
            ),
            ("roles/web/tasks/main.yml", "- command: b\n  notify: two\n"),
            (
                "roles/web/handlers/main.yml",
                "- name: two\n  command: run two\n",
            ),
            ("roles/quiet/tasks/main.yml", "- command: c\n"),
            (
                "roles/quiet/handlers/main.yml",
                "- name: three\n  command: run three\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "group \"Run the handlers of roles and tasks\":\n    handler one:",
            "        web:\n            deferHandlers: true\n",
            "        quiet\n",
        ],
        lacks: &["not converted", "note:"],
    },
    Row {
        name: "the handlers of a role that depends on another one",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [web]\n  tasks:\n    - command: a\n",
            ),
            ("roles/web/tasks/main.yml", "- command: b\n"),
            ("roles/web/meta/main.yml", "dependencies: [base]\n"),
            ("roles/base/tasks/main.yml", "- command: c\n  notify: two\n"),
            (
                "roles/base/handlers/main.yml",
                "- name: two\n  command: run two\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "\nweb:\n    deferHandlers: true\n",
            "\nbase:\n    deferHandlers: true\n",
        ],
        lacks: &["not converted", "note:"],
    },
    Row {
        name: "a play notification before an included role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: configure\n      notify: one\n    - include_role: {name: web}\n  handlers:\n    - name: one\n      command: run one\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: write\n  notify: reload\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: reload\n  command: run reload\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "group \"Defer the handlers of the play\":",
            "    deferHandlers: true\n    handler one:",
            "web:\n    deferHandlers: true",
        ],
        lacks: &["not converted", "note:"],
    },
    Row {
        name: "a play notification before a role in a rescued block and post tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: configure\n      notify: one\n    - name: Try\n      block:\n        - include_role: {name: web}\n        - command: \"false\"\n      rescue:\n        - command: rescued\n  post_tasks:\n    - command: last\n  handlers:\n    - name: one\n      command: run one\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: write\n  notify: reload\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: reload\n  command: run reload\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "group \"Defer the handlers of the play\":",
            "group \"Run the handlers of tasks\":",
            "        group \"Try\":",
            "            deferHandlers: true",
        ],
        lacks: &["not converted", "note:"],
    },
    Row {
        name: "a handler notified both before and after the role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: configure\n      notify: one\n    - include_role: {name: web}\n    - command: configure\n      notify: one\n  handlers:\n    - name: one\n      command: run one\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: write\n  notify: reload\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: reload\n  command: run reload\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["Ansible runs the handler one before those of the role web"],
        lacks: &["not converted", "group \"Defer the handlers of the play\":"],
    },
    Row {
        name: "a registered result of a notifying task stays visible",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: configure\n      notify: one\n      register: result\n    - include_role: {name: web}\n    - debug: {msg: \"{{ result.stdout }}\"}\n  handlers:\n    - name: one\n      command: run one\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: write\n  notify: reload\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: reload\n  command: run reload\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["Ansible runs the handler one before those of the role web"],
        lacks: &["not converted", "group \"Defer the handlers of the play\":"],
    },
    Row {
        name: "a play handler can still read a later result",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: configure\n      notify: one\n    - include_role: {name: web}\n    - command: after\n      register: result\n  handlers:\n    - name: one\n      debug: {msg: \"{{ result.stdout }}\"}\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: write\n  notify: reload\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: reload\n  command: run reload\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["Ansible runs the handler one before those of the role web"],
        lacks: &["not converted", "group \"Defer the handlers of the play\":"],
    },
    Row {
        name: "the handlers of a role in a block with rescue",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - name: Try\n      block:\n        - include_role: {name: web}\n        - command: a\n      rescue:\n        - include_role: {name: web}\n    - command: b\n      notify: one\n  handlers:\n    - name: one\n      command: run one\n",
            ),
            ("roles/web/tasks/main.yml", "- command: b\n  notify: two\n"),
            (
                "roles/web/handlers/main.yml",
                "- name: two\n  command: run two\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "        allowFail: true\n    deferHandlers: true\n",
            "a.yml:8: note: the handlers of the role web run at the end of rescue or always of the block",
            "a.yml:9: note: Ansible runs the handler one before those of the role web, which a task includes: the scenario runs those of the role web first",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "flush_handlers in a file with tags",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      tags: web\n      notify: one\n    - meta: flush_handlers\n    - command: after\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["also in one with --tags that leaves flush_handlers out in Ansible"],
        lacks: &["not converted"],
    },
    Row {
        name: "handlers in another order than their definition",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: two\n    - command: b\n      notify: [two, one]\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["notify: [one, two]"],
        lacks: &["not converted", "note:"],
    },
    Row {
        name: "a handler that notifies one before it",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: [restart, rebuild]\n  handlers:\n    - name: restart\n      command: run restart\n    - name: verify\n      command: run verify\n    - name: rebuild\n      command: run rebuild\n      notify: restart\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "notify: [rebuild, restart]",
            "handler rebuild:\n    exec \"run rebuild\":\n        title: \"rebuild\"\n        policy:\n            changedWhen: true\n        notify: restart\n\nhandler restart:\n",
            "        title: \"restart\"\n\nhandler verify:\n",
            "a.yml:10: note: the handler restart stands behind rebuild, which notifies it, and runs once: Ansible runs it before rebuild too if a task notifies it. The handlers between them run after both\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a handler that nothing notifies, and that notifies one of a group",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: two\n    - meta: flush_handlers\n    - command: b\n  handlers:\n    - name: one\n      command: run one\n      notify: two\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "        notify: two\n\nhandler two:\n",
            "    handler two_2:\n        exec \"run two\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a handler whose file of tasks notifies one before it",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - command: a\n      notify: [one, two]\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      include_tasks: more.yml\n",
            ),
            (
                "more.yml",
                "- include_tasks: last.yml\n- include_tasks: more.yml\n  when: false\n",
            ),
            ("last.yml", "- command: run two\n  notify: one\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "notify: [two, one]",
            "note: the handler one stands behind two, which notifies it",
        ],
        lacks: &[],
    },
    Row {
        name: "combined mappings that a loop reads",
        files: &[
            (
                "r/defaults/main.yml",
                "base: {A: 1, B: two}\nmore: {}\nall: \"{{ base | combine(more | default({}), {'C': 'three'}, recursive=True) }}\"\n",
            ),
            (
                "r/tasks/main.yml",
                "- command: a {{ item.key }} {{ item.value }}\n  loop: '{{ all | dict2items }}'\n- command: b {{ item.key }}\n  loop: \"{{ labels | d({}) | combine({zone: 1, 'x-' ~ zone: 2}) | dict2items }}\"\n",
            ),
        ],
        paths: &["r"],
        status: 0,
        has: &[
            "param base: map[string] = {A: \"1\", B: \"two\"}\n",
            "param more: map[string] = {}\n",
            "param all: map[string] = merge(base, more, {C: \"three\"})\n",
            "param labels: map[string] = {}\n",
            "merge(labels, merge({\"$zone\": \"1\"}, {\"x-$zone\": \"2\"}))",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "computed keys keep their defaults and the last value wins",
        files: &[
            (
                "r/defaults/main.yml",
                r#"data: "{{ {} | combine({(zone | default('prod')): 'first', 'prod': 'last'}) }}"
fixed: "{{ {} | combine({'x' ~ '': 'first', 'x': 'last'}) }}"
"#,
            ),
            (
                "r/tasks/main.yml",
                "- copy: {dest: /a, content: '{{ data | to_json }}'}\n- copy: {dest: /b, content: '{{ fixed | to_json }}'}\n",
            ),
        ],
        paths: &["r"],
        status: 0,
        has: &[
            "param zone: string = \"prod\"\n",
            "merge[any]({\"$zone\": \"first\"}, {prod: \"last\"})",
            "merge[any]({\"x\": \"first\"}, {x: \"last\"})",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "numeric and Boolean keys cannot become string keys",
        files: &[
            (
                "r/defaults/main.yml",
                r#"data: "{{ {} | combine({1: 'a', '1': 'b'}) }}"
other: "{{ {} | combine({true: 'a'}) }}"
"#,
            ),
            (
                "r/tasks/main.yml",
                "- copy: {dest: /a, content: '{{ data | to_json }}'}\n- copy: {dest: /b, content: '{{ other | to_json }}'}\n",
            ),
        ],
        paths: &["r"],
        status: 1,
        has: &[
            "the value of data is not converted (a mapping with a non-string key",
            "the value of other is not converted (a mapping with a non-string key",
        ],
        lacks: &["merge[any]("],
    },
    Row {
        name: "the type of a combined mapping reaches every alias",
        files: &[
            (
                "r/defaults/main.yml",
                "base: {A: 1}\nfirst: '{{ base }}'\nsecond: '{{ first }}'\nmore: {}\nall: '{{ second | combine(more) }}'\n",
            ),
            (
                "r/tasks/main.yml",
                "- command: a {{ item.key }} {{ item.value }}\n  loop: '{{ first | dict2items }}'\n- command: b {{ item.key }} {{ item.value }}\n  loop: '{{ all | dict2items }}'\n",
            ),
        ],
        paths: &["r"],
        status: 0,
        has: &[
            "param base: map[string] = {A: \"1\"}",
            "param all: map[string] = merge(second, more)",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "whole mappings can be combined in a task",
        files: &[
            ("r/defaults/main.yml", "base: {Port: '22'}\nmore: {}\n"),
            (
                "r/tasks/main.yml",
                "- copy: {dest: /a, content: '{{ base | combine(more) | to_json }}'}\n- set_fact: {settings: {}}\n- copy: {dest: /b, content: '{{ settings | combine(base) | to_json }}'}\n",
            ),
        ],
        paths: &["r"],
        status: 0,
        has: &[
            "param base: map[any] = {Port: \"22\"}",
            "json(merge[any](base, more))",
            "settings: merge[any]({})",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "combine reports list_merge even when the defaults hold only strings",
        files: &[
            (
                "r/defaults/main.yml",
                "base: {x: 'one'}\nmore: {x: 'two'}\n",
            ),
            (
                "r/tasks/main.yml",
                "- command: a {{ item.key }} {{ item.value }}\n  loop: \"{{ base | combine(more, list_merge='append_rp') | dict2items }}\"\n- command: b {{ item.key }} {{ item.value }}\n  loop: \"{{ base | combine(more, list_merge='typo') | dict2items }}\"\n",
            ),
        ],
        paths: &["r"],
        status: 1,
        has: &[
            "main.yml:1: not converted: the filter combine with list_merge is not converted",
            "main.yml:3: not converted: the filter combine with list_merge is not converted",
        ],
        lacks: &["keys(merge(base, more))"],
    },
    Row {
        name: "a play gives a role a mapping of numbers",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles:\n    - {role: r, more: {Port: 2222}}\n",
            ),
            (
                "roles/r/defaults/main.yml",
                "base: {Port: '22', Banner: none}\nmore: {}\nall: '{{ base | combine(more) }}'\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- command: a {{ item.key }} {{ item.value }}\n  loop: '{{ all | dict2items }}'\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["    more: {Port: \"2222\"}\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "mappings that are read only as a whole",
        files: &[
            (
                "r/defaults/main.yml",
                "data: {}\nmore: {}\ndocument: \"{{ {'a': 1, 'b': 'x'} | combine(more) }}\"\n",
            ),
            (
                "r/tasks/main.yml",
                "- copy: {dest: /a, content: '{{ data | to_nice_json }}'}\n  when: data != {}\n- copy: {dest: /b, content: '{{ document | to_json }}'}\n  when: more == {} or data | length > 1\n",
            ),
        ],
        paths: &["r"],
        status: 0,
        has: &[
            "param data: map[any] = {}\n",
            "param document: map[any] = merge[any]({a: 1, b: \"x\"}, more)\n",
            "    when: len(data) > 0\n",
            "    when: len(more) == 0 or len(data) > 1\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "combined mappings that are read by field or hold others",
        files: &[
            (
                "r/defaults/main.yml",
                "base: {port: 1}\nmore: {}\nall: '{{ base | combine(more) }}'\nsites: {a: {port: 1}}\nothers: {}\n",
            ),
            (
                "r/tasks/main.yml",
                "- command: a {{ all.port }}\n- command: b {{ item.key }} {{ item.value.port }}\n  loop: '{{ sites | combine(others) | dict2items }}'\n- command: c {{ item.key }}\n  loop: \"{{ words | combine(names, list_merge='append') | dict2items }}\"\n",
            ),
        ],
        paths: &["r"],
        status: 1,
        has: &[
            "main.yml:3: not converted: the value of all is not converted (the filter combine is converted only for mappings that are read as a whole",
            "main.yml:2: not converted: the filter combine is converted only for mappings",
        ],
        lacks: &[],
    },
    Row {
        name: "a computed default that is a mapping",
        files: &[
            (
                "r/defaults/main.yml",
                "aliases: {localhost: '{{ ansible_hostname }}'}\nwords: \"{{ {'a': 'b'} if short else aliases }}\"\n",
            ),
            (
                "r/tasks/main.yml",
                "- command: a {{ item.key }}\n  loop: '{{ aliases | dict2items }}'\n- command: b {{ item.key }}\n  loop: '{{ words | dict2items }}'\n",
            ),
        ],
        paths: &["r"],
        status: 0,
        has: &[
            "aliases ?? merge({localhost: ",
            "words ?? (merge({a: \"b\"}) if short else aliases_2)\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a list that needs the condition of the block around it",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - block:\n        - command: a {{ item.b }}\n          loop: [{a: 'x', b: 'l={{ locale }}'}]\n          when: item.a == 'x'\n      when: locale is defined\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["    each: item in [{a: \"x\", b: \"l=$locale\"}] if locale has value else []\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "a loop reads a defaulted list from an optional record",
        files: &[(
            "r/tasks/main.yml",
            "- block:\n    - command: a {{ item.name }}\n      loop: \"{{ config.global | default([]) }}\"\n  when: config is defined\n",
        )],
        paths: &["r"],
        status: 0,
        has: &[
            "param config: Config? = null\n",
            "    each: item in (config.global ?? []) if config has value else []\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a list that the condition reads too",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a {{ item.name }}\n      loop: '{{ disks }}'\n      when: [disks is defined, disks | length > 1, item.size is undefined]\n    - command: b {{ item }}\n      loop: '{{ words }}'\n      when: words is defined\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "    when: disks has value and len(disks) > 1 and item.size is missing and not run.dryRun\n",
            "    each: item in words ?? []\n",
        ],
        lacks: &["not converted", "words has value"],
    },
    Row {
        name: "handlers that notify each other",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: one\n  handlers:\n    - name: one\n      command: run one\n      notify: two\n    - name: two\n      command: run two\n      notify: one\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:6: not converted: the handler one notifies two, which has run by then, because they notify each other",
            "changedWhen: true\n        notify: one\n\nhandler one:\n    exec \"run one\":\n        title: \"one\"\n\n",
        ],
        lacks: &["notify: two"],
    },
    Row {
        name: "a task on the line of a handler that notifies itself through another",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_tasks: b.yml\n  handlers:\n    - name: one\n      block:\n        - command: run one\n          notify: two\n    - name: two\n      command: run two\n      notify: one\n",
            ),
            (
                "b.yml",
                "- name: a file\n  copy:\n    dest: /srv/a\n    content: a\n- name: a step\n  command: b\n  notify: two\n- name: another\n  command: c\n  notify: two\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the handler one notifies two, which has run by then",
            "handler one:\n    group \"one\":\n        steps:\n            exec \"run one\"\n",
            "exec \"b\":\n    title: \"a step\"\n    policy:\n        changedWhen: true\n    notify: two\n",
            "exec \"c\":\n    title: \"another\"\n    policy:\n        changedWhen: true\n    notify: two\n",
        ],
        lacks: &[],
    },
    Row {
        name: "handlers in the order of their definition",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      notify: one\n    - command: b\n      notify: [two, one]\n  handlers:\n    - name: one\n      command: run one\n    - name: two\n      command: run two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["notify: [one, two]"],
        lacks: &["not converted"],
    },
    Row {
        name: "other values of meta",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - meta: noop\n    - meta: end_host\n      when: x == '1'\n    - meta: end_play\n    - meta: reset_connection\n    - meta: clear_facts\n    - meta: flush_handlers\n      when: x == '1'\n    - meta: flush_handlers\n      tags: never\n    - command: a\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: meta: end_host is not converted: no step ends a scenario with success",
            "a.yml:6: not converted: meta: end_play",
            "a.yml:7: not converted: meta: reset_connection",
            "a.yml:8: not converted: meta: clear_facts",
            "a.yml:9: not converted: flush_handlers with when",
            "a.yml:11: not converted: flush_handlers with the tag never",
        ],
        lacks: &["noop"],
    },
    Row {
        name: "a NUL in the name of a play",
        files: &[("a.yml", "- name: \"A\\0B\"\n  hosts: all\n  tasks: []\n")],
        paths: &["a.yml"],
        status: 0,
        has: &["## A\\u{0}B"],
        lacks: &["\0"],
    },
    Row {
        name: "a template under the tag !!str",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    x: a\n  tasks:\n    - debug:\n        msg: !!str \"v{{ x }}\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["message \"v$x\""],
        lacks: &["{{"],
    },
    Row {
        name: "a play with tags",
        files: &[(
            "a.yml",
            "- hosts: all\n  tags: web, patch\n  tasks:\n    - command: /bin/true\n      tags: [patch, make]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["\n@unit.tags(web, patch)\n", "@tags(make)\nexec"],
        lacks: &["param", "when"],
    },
    Row {
        name: "never in a block with a tag",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - name: Deploy\n      tags: deploy\n      block:\n        - command: /bin/install\n        - command: /bin/rollback\n          tags: [never, rollback]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "@tags(deploy)\ngroup \"Deploy\":",
            "        @tags(never, rollback, deploy)\n        exec \"/bin/rollback\"",
            "        exec \"/bin/install\"",
        ],
        lacks: &["when"],
    },
    Row {
        name: "a block with never",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - name: Debug\n      tags: [never, debug]\n      block:\n        - command: /bin/one\n        - command: /bin/two\n          tags: two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "\ngroup \"Debug\":",
            "@tags(never, debug)\n        exec \"/bin/one\"",
            "exec \"/bin/one\"\n\n        @tags(two, never, debug)\n        exec \"/bin/two\"",
        ],
        lacks: &[],
    },
    Row {
        name: "the facts of a play with tags",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      when: ansible_os_family == 'Debian'\n      tags: patch\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["@tags(always)\nfacts as system\n", "@tags(patch)\nexec"],
        lacks: &[],
    },
    Row {
        name: "a play with never",
        files: &[(
            "a.yml",
            "- hosts: all\n  tags: [never, wipe]\n  tasks:\n    - command: /bin/wipe\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["@unit.tags(never, wipe)", "\nexec \"/bin/wipe\""],
        lacks: &["@tags(never"],
    },
    Row {
        name: "a play with never and a task with a tag",
        files: &[(
            "a.yml",
            "- hosts: all\n  tags: [never, wipe]\n  tasks:\n    - command: /bin/wipe\n      tags: disk\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:2: not converted: a tag of a task below does not open the play",
            "\n@unit.tags(never, wipe)\n",
            "\n@tags(disk)\nexec",
        ],
        lacks: &["fail"],
    },
    Row {
        name: "always and never together",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      tags: [always, never, x]\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: always and never together",
            "@tags(always, x)\nexec",
        ],
        lacks: &["when"],
    },
    Row {
        name: "tags in rescue and always",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - block:\n        - command: /bin/true\n          tags: main\n      rescue:\n        - command: /bin/undo\n          tags: undo\n        - command: /bin/never\n          tags: never\n      tags: all-of-it\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:8: not converted: a tag inside rescue or always",
            "a.yml:9: not converted: a task with the tag never inside rescue",
            "        @tags(main)\n",
            "@tags(all-of-it)\ngroup",
            "            when: false",
        ],
        lacks: &["@tags(undo"],
    },
    Row {
        name: "a tag of an expression",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      tags: [\"{{ x }}\", real]\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: a tag that an expression gives",
            "@tags(real)\nexec",
        ],
        lacks: &["param"],
    },
    Row {
        name: "tags that are no symbols",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      tags: [\"stage:prod\", 2fa, db-migrate]\n    - command: /bin/false\n      tags: stage_prod\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "@tags(stage_prod, _2fa, db-migrate)",
            "a.yml:4: note: the tag stage:prod is named stage_prod",
            "a.yml:4: note: the tag 2fa is named _2fa",
            "a.yml:6: not converted: the tags stage:prod and stage_prod both get the name stage_prod",
        ],
        lacks: &[],
    },
    Row {
        name: "the reserved tags",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      tags: [all, mine]\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: the tag all is not converted",
            "@tags(mine)",
        ],
        lacks: &[],
    },
    Row {
        name: "the tags of an include",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - include_tasks: more.yml\n      tags: more\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: Ansible gives these tags to the include and not to its tasks",
            "@tags(more)\nfail",
        ],
        lacks: &[],
    },
    Row {
        name: "a result of a task with never",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/one\n      register: r\n      tags: never\n    - set_fact:\n        copy_of: \"{{ r }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:6: not converted: r is set by a task with the tag never"],
        lacks: &[],
    },
    Row {
        name: "set_fact with a tag",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    old: a\n  tasks:\n    - set_fact:\n        next: b\n      tags: x\n    - set_fact:\n        old: c\n      tags: x\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "next: \"b\"",
            "a.yml:5: note: values has no tags: every run has next",
            "a.yml:8: not converted: set_fact with a tag sets old again",
        ],
        lacks: &[],
    },
    Row {
        name: "a named block whose names are read after it",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - name: Read\n      block:\n        - command: /bin/one\n          register: r\n      tags: x\n    - command: /bin/two\n      when: r\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["# Read\n", "@tags(x)\nexec \"/bin/one\" as r"],
        lacks: &["group"],
    },
    Row {
        name: "two inputs that copy different files under one name",
        files: &[
            (
                "a/site.yml",
                "- hosts: all\n  tasks:\n    - copy:\n        src: conf\n        dest: /etc/a\n",
            ),
            ("a/files/conf", "one\n"),
            (
                "b/db.yml",
                "- hosts: all\n  tasks:\n    - copy:\n        src: conf\n        dest: /etc/b\n",
            ),
            ("b/files/conf", "two\n"),
        ],
        paths: &["a/site.yml", "b/db.yml"],
        status: 1,
        has: &[
            "content: @embed(\"./files/conf\")\n",
            "b/db.yml:3: not converted: two different files have the name files/conf",
        ],
        lacks: &[],
    },
    Row {
        name: "a variable that the condition of a block reads through another one",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - block:\n        - command: /bin/true\n          vars:\n            flag: false\n      vars:\n        enabled: \"{{ flag }}\"\n        flag: true\n      when: enabled\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: the vars set flag, which the condition of an enclosing block reads",
        ],
        lacks: &["exec"],
    },
    Row {
        name: "a variable of the play that the condition of a block reads through another one",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    enabled: \"{{ flag }}\"\n    flag: true\n  tasks:\n    - block:\n        - command: /bin/true\n          vars:\n            flag: false\n      when: enabled\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:7: not converted: the vars set flag, which the condition of an enclosing block reads",
        ],
        lacks: &["exec"],
    },
    Row {
        name: "a result with the name of a variable in the condition of a group",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    flag: true\n  tasks:\n    - block:\n        - command: /bin/true\n          register: flag\n        - command: /bin/false\n      rescue:\n        - set_fact:\n            flag: false\n      when: flag\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:6: not converted: register sets flag, which the condition of an enclosing block reads",
            "a.yml:10: not converted: set_fact sets flag, which",
        ],
        lacks: &[],
    },
    Row {
        name: "a value of the play whose variable a task sets",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    url: \"http://{{ host }}/\"\n    host: a\n  tasks:\n    - debug:\n        msg: \"{{ url }}\"\n    - debug:\n        msg: \"{{ url }}\"\n      vars:\n        host: b\n    - set_fact:\n        host: c\n    - debug:\n        msg: \"{{ url }}\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "message url\n",
            "message \"http://b/\"",
            "message \"http://$host_2/\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a value of the play that reads a later fact needs no parameter",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {msg: "v={{ x }}", count: "{{ found.stdout }}", unread: "{{ x }}"}
  tasks:
    - set_fact: {x: late}
    - command: echo 3
      register: found
    - debug: {msg: "{{ msg }} {{ count }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["message \"v=$x "],
        lacks: &["param ", "became the parameter"],
    },
    Row {
        name: "a value of the play that a task reads too early keeps the parameter",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {msg: "v={{ x }}"}
  tasks:
    - debug: {msg: "{{ msg }}"}
    - set_fact: {x: late}
    - debug: {msg: "{{ msg }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["param x: string", "message \"v=$x\"", "message \"v=$x_2\""],
        lacks: &[],
    },
    Row {
        name: "arguments with the names of properties stand together",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - set_fact: {sensitive: v1, host: v2, forward: v3, sharedLimit: v4}\n    - include_role: {name: b}\n",
            ),
            (
                "roles/b/tasks/main.yml",
                "- debug: {msg: \"{{ sensitive }} {{ host }} {{ forward }} {{ sharedLimit }}\"}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "b:\n    host: host\n    args.sensitive: sensitive\n    args.forward: forward\n    args.sharedLimit: sharedLimit\n",
        ],
        lacks: &[],
    },
    Row {
        name: "throttle of a task, a loop, a block and a handler",
        files: &[(
            "a.yml",
            r#"- hosts: all
  handlers:
    - name: restart
      command: restart
      throttle: 1
  tasks:
    - command: one
      throttle: 2
      notify: restart
    - command: "two {{ item }}"
      loop: [a, b]
      throttle: "3"
      tags: [t]
    - throttle: 4
      block:
        - command: three
        - command: four
          throttle: 0
    - command: "five {{ item }}"
      loop: [a, b]
      notify: restart
      throttle: 5
    - set_fact: {x: 1}
      throttle: 6
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"restart\":\n        title: \"restart\"\n        sharedLimit: 1\n",
            "        changedWhen: true\n    notify: restart\n    sharedLimit: 2\n",
            "@tags(t)\ngroup \"Task at a.yml:10\":\n    sharedLimit: 3\n    steps:\n        exec \"two $item\":\n            when: not run.dryRun\n            each: item in [\"a\", \"b\"]\n",
            "exec \"three\":\n    sharedLimit: 4\n",
            "exec \"four\"\n",
            "runItems:\n    notify: restart\n    sharedLimit: 5\n",
        ],
        lacks: &["not converted", "sharedLimit: 6"],
    },
    Row {
        name: "a result of a throttled loop does not leave the role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_role: {name: y}\n    - debug: {msg: changed}\n      when: r is changed\n",
            ),
            (
                "roles/y/tasks/main.yml",
                "- copy: {dest: \"/srv/{{ item }}\", content: a}\n  loop: [a, b]\n  throttle: 1\n  register: r\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: r is set inside the module y",
            "    sharedLimit: 1\n",
        ],
        lacks: &[],
    },
    Row {
        name: "throttle that is reported",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  throttle: 1
  vars: {n: 2}
  roles: [{role: r, throttle: 1}]
  tasks:
    - command: one
      throttle: "{{ n }}"
    - command: "two {{ item }}"
      loop: [a, b]
      register: results
      throttle: 1
    - debug: {msg: "{{ results.results | length }}"}
    - import_tasks: b.yml
      throttle: 1
    - throttle: 1
      block:
        - include_tasks: b.yml
    - include_tasks: b.yml
      throttle: 1
"#,
            ),
            ("b.yml", "- command: b\n"),
            ("roles/r/tasks/main.yml", "- command: r\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:2: not converted: throttle is converted on a task or a block",
            "a.yml:4: not converted: throttle is converted on a task or a block",
            "a.yml:6: not converted: throttle that is not a literal number",
            "a.yml:8: not converted: throttle on a task with several steps, or with a loop",
            "a.yml:13: not converted: throttle around the tasks of import_tasks",
            "a.yml:17: not converted: throttle around the tasks of include_tasks",
            "a.yml:18: not converted: Ansible does not accept throttle on include_tasks",
        ],
        lacks: &["sharedLimit"],
    },
    Row {
        name: "the fourth of alternating playbooks with a default of a later role",
        files: &[
            (
                "site.yml",
                "- import_playbook: a/p1.yml\n- import_playbook: b/p2.yml\n- import_playbook: a/p3.yml\n- import_playbook: b/p4.yml\n",
            ),
            (
                "a/p1.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [../r/u]\n",
            ),
            (
                "b/p2.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [../r/u]\n",
            ),
            (
                "a/p3.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [../r/u]\n",
            ),
            (
                "b/p4.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [../r/u, ../r/y]\n",
            ),
            (
                "r/u/tasks/main.yml",
                "- include_role: {name: web}\n- debug: {msg: \"{{ k | default('no') }}\"}\n",
            ),
            ("a/roles/web/tasks/main.yml", "- command: a\n"),
            ("b/roles/web/tasks/main.yml", "- command: b\n"),
            ("r/y/defaults/main.yml", "k: t\n"),
            ("r/y/tasks/main.yml", "- command: y\n"),
        ],
        paths: &["--project-root", ".", "site.yml"],
        status: 1,
        has: &["k is a default of the role ../r/y, which Ansible gives to the whole play"],
        lacks: &[],
    },
    Row {
        name: "the fourth of alternating playbooks with another type",
        files: &[
            (
                "site.yml",
                "- import_playbook: a/p1.yml\n- import_playbook: b/p2.yml\n- import_playbook: a/p3.yml\n- import_playbook: b/p4.yml\n",
            ),
            (
                "a/p1.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: 1}\n  roles: [../r/u]\n",
            ),
            (
                "b/p2.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: 1}\n  roles: [../r/u]\n",
            ),
            (
                "a/p3.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: 1}\n  roles: [../r/u]\n",
            ),
            (
                "b/p4.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: s}\n  roles: [../r/u]\n",
            ),
            (
                "r/u/tasks/main.yml",
                "- include_role: {name: web}\n- debug: {msg: \"{{ k | default('no') }}\"}\n",
            ),
            ("a/roles/web/tasks/main.yml", "- command: a\n"),
            ("b/roles/web/tasks/main.yml", "- command: b\n"),
            ("r/y/defaults/main.yml", "k: t\n"),
            ("r/y/tasks/main.yml", "- command: y\n"),
        ],
        paths: &["--project-root", ".", "site.yml"],
        status: 0,
        has: &["param k: string"],
        lacks: &[],
    },
    Row {
        name: "the fourth of alternating playbooks without the value",
        files: &[
            (
                "site.yml",
                "- import_playbook: a/p1.yml\n- import_playbook: b/p2.yml\n- import_playbook: a/p3.yml\n- import_playbook: b/p4.yml\n",
            ),
            (
                "a/p1.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: 1}\n  roles: [../r/u]\n",
            ),
            (
                "b/p2.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: 1}\n  roles: [../r/u]\n",
            ),
            (
                "a/p3.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: 1}\n  roles: [../r/u]\n",
            ),
            (
                "b/p4.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [../r/u]\n",
            ),
            (
                "r/u/tasks/main.yml",
                "- include_role: {name: web}\n- debug: {msg: \"{{ k | default('no') }}\"}\n",
            ),
            ("a/roles/web/tasks/main.yml", "- command: a\n"),
            ("b/roles/web/tasks/main.yml", "- command: b\n"),
            ("r/y/defaults/main.yml", "k: t\n"),
            ("r/y/tasks/main.yml", "- command: y\n"),
        ],
        paths: &["--project-root", ".", "site.yml"],
        status: 0,
        has: &["param k: string = \"no\""],
        lacks: &[],
    },
    Row {
        name: "an entry of a role does not stand for its main tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [x, y]\n",
            ),
            ("roles/x/meta/main.yml", "dependencies: [u]\n"),
            ("roles/x/tasks/main.yml", "- command: x\n"),
            ("roles/y/meta/main.yml", "dependencies: [x2, u]\n"),
            (
                "roles/y/tasks/main.yml",
                "- include_role: {name: u, tasks_from: other}\n- debug: {msg: \"{{ v }}\"}\n",
            ),
            ("roles/x2/tasks/main.yml", "- set_fact: {v: changed}\n"),
            ("roles/u/tasks/main.yml", "- set_fact: {v: from-u}\n"),
            ("roles/u/tasks/other.yml", "- command: other\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: y runs u again, which sets v again"],
        lacks: &[],
    },
    Row {
        name: "a module for this machine does not serve another host",
        files: &[
            (
                "site.yml",
                "- import_playbook: a/one.yml\n- import_playbook: b/two.yml\n- import_playbook: a/three.yml\n",
            ),
            (
                "a/one.yml",
                "- hosts: localhost\n  gather_facts: false\n  roles: [../r/u]\n",
            ),
            (
                "b/two.yml",
                "- hosts: localhost\n  gather_facts: false\n  roles: [../r/u]\n",
            ),
            (
                "a/three.yml",
                "- hosts: web\n  gather_facts: false\n  roles: [../r/u]\n",
            ),
            (
                "r/u/tasks/main.yml",
                "- include_role: {name: web}\n- command: u\n  vars: {ansible_user: bob}\n",
            ),
            ("a/roles/web/tasks/main.yml", "- command: a\n"),
            ("b/roles/web/tasks/main.yml", "- command: b\n"),
        ],
        paths: &["--project-root", ".", "site.yml"],
        status: 1,
        has: &["ansible_user is not converted"],
        lacks: &[],
    },
    Row {
        name: "the modules inside an earlier one are taken with it",
        files: &[
            (
                "site.yml",
                "- import_playbook: a/p1.yml\n- import_playbook: b/p2.yml\n- import_playbook: a/p3.yml\n- import_playbook: b/p4.yml\n",
            ),
            (
                "a/p1.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: 1}\n  roles: [../r/x]\n",
            ),
            (
                "b/p2.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: 1}\n  roles: [../r/x]\n",
            ),
            (
                "a/p3.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: 1}\n  roles: [../r/x]\n",
            ),
            (
                "b/p4.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {k: s}\n  roles: [../r/u]\n",
            ),
            ("r/x/meta/main.yml", "dependencies: [u]\n"),
            ("r/x/tasks/main.yml", "- command: x\n"),
            (
                "r/u/tasks/main.yml",
                "- include_role: {name: web}\n- debug: {msg: \"{{ k | default('no') }}\"}\n",
            ),
            ("a/roles/web/tasks/main.yml", "- command: a\n"),
            ("b/roles/web/tasks/main.yml", "- command: b\n"),
        ],
        paths: &["--project-root", ".", "site.yml"],
        status: 0,
        has: &["param k: string\n", "param k: int\n"],
        lacks: &[],
    },
    Row {
        name: "a file of tasks takes the files of the role that includes it",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [A, C]\n",
            ),
            (
                "roles/A/tasks/main.yml",
                "- include_tasks: ../../../shared/t.yml\n",
            ),
            (
                "roles/C/tasks/main.yml",
                "- include_tasks: ../../../shared/t.yml\n",
            ),
            ("roles/A/files/f.txt", "file of A"),
            ("roles/C/files/f.txt", "file of C"),
            ("shared/t.yml", "- copy: {src: f.txt, dest: /srv/f}\n"),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["file of A", "file of C"],
        lacks: &[],
    },
    Row {
        name: "a caller without a value that the first one has gets a module of its own",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  vars: {h: play}
  roles: [t]
- hosts: all
  roles: [t]
- hosts: all
  vars: {h: other}
  roles: [t]
"#,
            ),
            (
                "roles/t/tasks/main.yml",
                "- debug: {msg: \"{{ h | default('none') }}\"}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "import \"./roles/t/t.rcl\" as t",
            "import \"./roles/t/t_2.rcl\" as t",
            "param h: string\n",
            "param h: string = \"none\"\n",
        ],
        lacks: &["t_3"],
    },
    Row {
        name: "a caller with another type, or with a default from a later role, gets its own module",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  tasks:
    - include_role: {name: t}
      vars: {h: 1}
    - include_role: {name: t}
      vars: {h: text}
    - include_role: {name: t}
      vars: {h: 2}
    - include_tasks: list.yml
      vars: {l: [a, b]}
    - include_tasks: list.yml
      vars: {l: [1, 2]}
"#,
            ),
            ("roles/t/tasks/main.yml", "- debug: {msg: \"{{ h }}\"}\n"),
            (
                "list.yml",
                "- debug: {msg: \"{{ item }}\"}\n  loop: \"{{ l }}\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "param h: int\n",
            "param h: string\n",
            "param l: list[string]\n",
            "param l: list[int]\n",
        ],
        lacks: &["t_3"],
    },
    Row {
        name: "a caller without a value that the role needs asks for it as before",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {h: play}\n  roles: [t]\n- hosts: all\n  roles: [t]\n",
            ),
            ("roles/t/tasks/main.yml", "- debug: {msg: \"{{ h }}\"}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["embed t.Params"],
        lacks: &["t_2"],
    },
    Row {
        name: "include_vars and a fact of a rescued block win over the vars of a task in a role",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  tasks:
    - include_vars: f.yml
    - include_role: {name: r}
    - block:
        - set_fact: {w: fact}
      rescue:
        - command: undo
    - include_role: {name: s}
"#,
            ),
            ("vars/f.yml", "v: file\n"),
            (
                "roles/r/tasks/main.yml",
                "- debug: {msg: \"{{ v }}\"}\n  vars: {v: task}\n",
            ),
            (
                "roles/s/tasks/main.yml",
                "- debug: {msg: \"{{ w }}\"}\n  vars: {w: task}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: a task before r sets v",
            "a.yml:9: not converted: a task before s sets w",
        ],
        lacks: &[],
    },
    Row {
        name: "a role that only flushes, and a second call of a role with an import",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  handlers:
    - name: h
      command: h
  roles: [o, o]
  tasks:
    - command: t
      notify: h
    - include_role: {name: fl}
"#,
            ),
            ("roles/fl/tasks/main.yml", "- meta: flush_handlers\n"),
            ("roles/o/tasks/main.yml", "- import_role: {name: i}\n"),
            ("roles/i/tasks/main.yml", "- command: i\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the role o stands here again with the same variables: Ansible leaves out its tasks, and runs the roles again that it imports",
            "a.yml:9: not converted: the role fl has only flush_handlers",
        ],
        lacks: &[],
    },
    Row {
        name: "defaults and vars that a play gets from a role inside another one",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  vars: {never: false}
  roles: [o]
  tasks:
    - debug: {msg: "{{ word | default('none') }}"}
    - include_role: {name: outer}
    - debug: {msg: "{{ late | default('none') }}"}
    - include_role: {name: first, public: true}
    - debug: {msg: "{{ one | default('none') }}"}
    - include_role: {name: second, public: true}
    - debug: {msg: "{{ one | default('none') }}"}
    - include_role: {name: skipped, public: true}
      when: never
    - debug: {msg: "{{ two | default('none') }}"}
"#,
            ),
            ("roles/o/tasks/main.yml", "- import_role: {name: i}\n"),
            ("roles/i/vars/main.yml", "word: from-i\n"),
            ("roles/i/tasks/main.yml", "- command: \"i {{ word }}\"\n"),
            (
                "roles/outer/tasks/main.yml",
                "- import_role: {name: inner}\n",
            ),
            ("roles/inner/defaults/main.yml", "late: from-inner\n"),
            (
                "roles/inner/tasks/main.yml",
                "- command: \"i {{ late }}\"\n",
            ),
            ("roles/first/defaults/main.yml", "one: a\n"),
            ("roles/first/tasks/main.yml", "- command: \"i {{ one }}\"\n"),
            ("roles/second/defaults/main.yml", "one: b\n"),
            (
                "roles/second/tasks/main.yml",
                "- command: \"i {{ one }}\"\n",
            ),
            ("roles/skipped/defaults/main.yml", "two: c\n"),
            (
                "roles/skipped/tasks/main.yml",
                "- command: \"i {{ two }}\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: word is set in the vars of the role i, which Ansible gives to the whole play",
            "a.yml:7: not converted: late is a default of the role inner, which the play gets when the role runs",
            "message one",
            "a.yml:11: not converted: one is a default of the role second",
            "a.yml:14: not converted: two is a default of the role skipped",
        ],
        lacks: &["a.yml:9: not converted"],
    },
    Row {
        name: "include_vars with a condition keeps the value of the caller",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {x: play, flag: false}\n  roles: [r]\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- include_vars: f.yml\n  when: flag\n- debug: {msg: \"{{ x }}\"}\n",
            ),
            ("roles/r/vars/f.yml", "x: file\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["param x: string\n", "x_2: \"file\" if flag else x\n"],
        lacks: &["has no value"],
    },
    Row {
        name: "a looped role with an include_vars for some items",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_role: {name: r}\n      loop: [a, b]\n",
            ),
            ("roles/r/defaults/main.yml", "x: default\n"),
            (
                "roles/r/tasks/main.yml",
                "- include_vars: f.yml\n  when: item == 'a'\n- debug: {msg: \"{{ x }}\"}\n",
            ),
            ("roles/r/vars/f.yml", "x: file\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["r reads x before it sets it, and stands in a loop"],
        lacks: &[],
    },
    Row {
        name: "an argument of a role that a task with no_log reads",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {p: word, q: other}\n  roles: [r]\n  tasks:\n    - set_fact: {f: hidden}\n      no_log: true\n    - include_role: {name: s}\n      vars: {z: \"{{ f }}\"}\n    - include_role: {name: s}\n      vars: {z: plain}\n    - include_role: {name: r}\n      no_log: true\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- copy: {dest: /srv/a, content: \"{{ p }}\"}\n  no_log: true\n- copy: {dest: /srv/b, content: \"{{ q }}\"}\n",
            ),
            (
                "roles/s/tasks/main.yml",
                "- copy: {dest: /srv/c, content: \"{{ z }}\"}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:3: note: a task with no_log reads or sets these arguments of r: p.",
            "a.yml:7: note: a task with no_log reads or sets these arguments of s: z.",
            "Adding sensitive: true hides all arguments and the result of this call",
        ],
        lacks: &[
            "a.yml:9: note: a task with no_log",
            "a.yml:11: note: a task with no_log",
            "arguments of r: q",
            "not converted",
        ],
    },
    Row {
        name: "a protected call keeps a protected use and reports a public use of the same result",
        files: &[
            (
                "site.yml",
                "- hosts: all\n  roles: [writer]\n  tasks:\n    - copy: {dest: /srv/b, content: '{{ greeting }}'}\n    - debug: {msg: '{{ greeting }}'}\n    - command: 'echo {{ greeting }}'\n",
            ),
            (
                "roles/writer/tasks/main.yml",
                "- copy: {dest: /srv/a, content: '{{ first }}'}\n  no_log: true\n- set_fact: {greeting: hello}\n",
            ),
        ],
        paths: &["site.yml"],
        status: 1,
        has: &[
            "site.yml:2: note: a task with no_log reads or sets these arguments of writer: first.",
            "writer as writer_result:",
            "content: writer_result.output.greeting",
            "site.yml:5: not converted: a secret in a message",
            "site.yml:6: not converted: a secret in a command",
        ],
        lacks: &["site.yml:4: not converted", "expose("],
    },
    Row {
        name: "a default of a role and a later test of the variable",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [{role: r, w: e1}]\n  tasks:\n    - command: play\n      when: v is defined\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- command: \"r {{ v | default('nv') }} {{ w | default('nw') }} {{ x }}\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["    forward args\n    w: \"e1\"\n    v: v ?? \"nv\"\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "the same with a number and a list",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [{role: r, w: e1}]\n  tasks:\n    - command: play\n      when: n is defined and l is defined\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- command: \"r {{ n | default(-5) }} {{ w }} {{ x }}\"\n- command: \"r {{ item }}\"\n  loop: \"{{ l | default(['a', 'b']) }}\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "param n: int? = null\n",
            "param l: list[string]? = null\n",
            "    n: n ?? -5\n",
            "    l: l ?? [\"a\", \"b\"]\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "the default of one role reaches a role inside another one",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  roles: [r, p]
"#,
            ),
            (
                "roles/r/defaults/main.yml",
                r#"d: from-r
e: from-r
"#,
            ),
            (
                "roles/r/tasks/main.yml",
                r#"- debug: {msg: "{{ d }} {{ e }}"}
"#,
            ),
            (
                "roles/p/tasks/main.yml",
                r#"- include_role: {name: q}
"#,
            ),
            (
                "roles/q/defaults/main.yml",
                r#"e: from-q
"#,
            ),
            (
                "roles/q/tasks/main.yml",
                r#"- debug: {msg: "{{ d | default('none') }} {{ e }}"}
"#,
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["param d: string\n", "param e: string = \"from-q\"\n"],
        lacks: &["\"none\""],
    },
    Row {
        name: "a file beside the tasks loses against one of the calling role",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  roles: [o]
"#,
            ),
            (
                "roles/o/tasks/main.yml",
                r#"- include_role: {name: i}
"#,
            ),
            (
                "roles/o/vars/f.yml",
                r#"x: outer
"#,
            ),
            (
                "roles/o/templates/part.j2",
                r#"outer
"#,
            ),
            (
                "roles/i/tasks/main.yml",
                r#"- include_vars: f.yml
- template: {src: t.j2, dest: /srv/t}
"#,
            ),
            (
                "roles/i/tasks/f.yml",
                r#"x: beside
"#,
            ),
            (
                "roles/i/templates/t.j2",
                r#"{% include 'part.j2' %}
"#,
            ),
            (
                "roles/i/tasks/part.j2",
                r#"beside
"#,
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "roles/i/tasks/main.yml:1: not converted: the source f.yml stands beside the tasks and in a role that calls this one",
            "roles/i/tasks/main.yml:2: not converted: the source part.j2 stands beside the tasks and in a role that calls this one",
        ],
        lacks: &[],
    },
    Row {
        name: "a source that names its directory",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  tasks:
    - copy: {src: files/x, dest: /srv/x}
    - template: {src: templates/t.j2, dest: /srv/t}
"#,
            ),
            (
                "files/files/x",
                r#"deep
"#,
            ),
            (
                "files/x", r#"flat
"#,
            ),
            (
                "templates/templates/t.j2",
                r#"deep {{ inventory_hostname }}
"#,
            ),
            (
                "templates/t.j2",
                r#"flat {{ inventory_hostname }}
"#,
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["flat\n", "flat $"],
        lacks: &["deep"],
    },
    Row {
        name: "a field of an element that a short list does not have",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {rs: [{n: a}, {n: b}]}
  tasks:
    - debug: {msg: "{{ rs[5].n | default('none') }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["rs[5].n if len(rs) > 5 else \"none\""],
        lacks: &[],
    },
    Row {
        name: "a result before the task that registers it",
        files: &[(
            "a.yml",
            r#"- hosts: all
  tasks:
    - debug: {msg: "{{ r.stdout | default('q') }}"}
    - command: date
      register: r
      when: r is not defined
    - debug: {msg: "{{ r.stdout }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["message \"q\""],
        lacks: &["param "],
    },
    Row {
        name: "a value of the play that reads a default of the role",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  vars: {msg: "{{ x | default('none') }}"}
  tasks:
    - include_role: {name: r}
"#,
            ),
            (
                "roles/r/defaults/main.yml",
                r#"x: own
"#,
            ),
            (
                "roles/r/tasks/main.yml",
                r#"- debug: {msg: "{{ msg }}"}
"#,
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of msg reads x, which is a default of a role in r"],
        lacks: &[],
    },
    Row {
        name: "a default that a later role gives in a second play",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [u]\n- hosts: all\n  gather_facts: false\n  roles: [u, y]\n",
            ),
            (
                "roles/u/tasks/main.yml",
                "- shell: \"echo u {{ k | default('no') }} >> {{ out }}/log\"\n",
            ),
            ("roles/y/defaults/main.yml", "k: t\n"),
            (
                "roles/y/tasks/main.yml",
                "- shell: \"echo y  >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["k is a default of the role y, which Ansible gives to the whole play"],
        lacks: &[],
    },
    Row {
        name: "a default that reads a variable of the other role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r, q]\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: of-r\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
            ("roles/q/defaults/main.yml", "z: of-q\n"),
            (
                "roles/q/tasks/main.yml",
                "- shell: \"echo q {{ d }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the default of d reads z, for which the role q has another default"],
        lacks: &[],
    },
    Row {
        name: "the name of the calling role as a value",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [a]\n",
            ),
            (
                "roles/a/tasks/main.yml",
                "- include_role: {name: b}\n  vars: {caller: \"{{ role_name }}\"}\n",
            ),
            (
                "roles/b/tasks/main.yml",
                "- shell: \"echo b {{ caller }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of caller reads the name of the role, which Ansible takes from b there"],
        lacks: &[],
    },
    Row {
        name: "a default with the name of its role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [a, b]\n",
            ),
            ("roles/a/defaults/main.yml", "who: \"{{ role_name }}\"\n"),
            (
                "roles/a/tasks/main.yml",
                "- shell: \"echo a {{ who }} >> {{ out }}/log\"\n",
            ),
            (
                "roles/b/tasks/main.yml",
                "- shell: \"echo b {{ who }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of who in its role reads role_name, which has another value in b"],
        lacks: &[],
    },
    Row {
        name: "a text and a number for a variable that a condition compares",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - include_role: {name: t}\n      vars: {h: \"5\"}\n    - include_role: {name: t}\n      vars: {h: 5}\n",
            ),
            (
                "roles/t/tasks/main.yml",
                "- shell: \"echo t {{ h }} >> {{ out }}/log\"\n  when: h == \"5\"\n- shell: \"echo u {{ h }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "roles/t/tasks/main.yml:1: not converted: a comparison of two values with different types",
        ],
        lacks: &[],
    },
    Row {
        name: "a text and a number for a variable in a text",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - include_role: {name: t}\n      vars: {h: \"5\"}\n    - include_role: {name: t}\n      vars: {h: 5}\n",
            ),
            (
                "roles/t/tasks/main.yml",
                "- shell: \"echo u {{ h }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["sh \"echo u $h >> $out/log\""],
        lacks: &["t_2"],
    },
    Row {
        name: "the handlers of a role that runs twice",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [{role: s, x: 1}, {role: s, x: 2}]\n",
            ),
            (
                "roles/s/tasks/main.yml",
                "- shell: \"echo s{{ x }} >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/s/handlers/main.yml",
                "- name: h\n  shell: \"echo h >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:3: note: the role s runs more than once: its handlers run here for each call that notifies them, and in Ansible once at the end",
        ],
        lacks: &[],
    },
    Row {
        name: "the handlers of a role in a loop",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - include_role: {name: s}\n      loop: [1, 2]\n",
            ),
            (
                "roles/s/tasks/main.yml",
                "- shell: \"echo s >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/s/handlers/main.yml",
                "- name: h\n  shell: \"echo h >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:4: note: the role s runs more than once: its handlers run here for each call that notifies them, and in Ansible once at the end",
        ],
        lacks: &[],
    },
    Row {
        name: "a list of conditions that asks for a result before its task",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - shell: \"echo a  >> {{ out }}/log\"\n      when:\n        - chk is defined\n        - chk.rc == 0\n    - {command: \"true\", register: chk}\n    - shell: \"echo b  >> {{ out }}/log\"\n      when: [chk is defined, chk.rc == 0]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "a value that asks for a result before its task",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - shell: \"echo a {{ r is defined and r.rc == 0 }} {{ r is not defined or r.rc == 0 }} >> {{ out }}/log\"\n    - {command: \"true\", register: r}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "a default of another type for a field of a list in the defaults",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r]\n",
            ),
            (
                "roles/r/defaults/main.yml",
                "rs: [{n: 1}]\ncfg: {ports: [{p: 80}]}\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ rs[0].n | default('') }} {{ cfg.ports[0].p | default('') }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["needs an element 0 here: the scenario stops without one"],
        lacks: &["not converted"],
    },
    Row {
        name: "a text and a number that a condition compares with a word",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - include_role: {name: t}\n      vars: {ver: \"1.20\"}\n    - include_role: {name: t}\n      vars: {ver: 8}\n",
            ),
            (
                "roles/t/tasks/main.yml",
                "- shell: \"echo t {{ ver }} >> {{ out }}/log\"\n  when: ver != 'none'\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted", "t_2"],
    },
    Row {
        name: "a text and a number that a condition compares with a number",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - include_role: {name: t}\n      vars: {ver: \"8\"}\n    - include_role: {name: t}\n      vars: {ver: 8}\n",
            ),
            (
                "roles/t/tasks/main.yml",
                "- shell: \"echo t {{ ver }} >> {{ out }}/log\"\n  when: ver == '8'\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a comparison of two values with different types"],
        lacks: &[],
    },
    Row {
        name: "a default that reads the same value in both roles",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r, q]\n",
            ),
            (
                "roles/r/defaults/main.yml",
                "u: app\nhome: \"/home/{{ u }}\"\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ home }} >> {{ out }}/log\"\n",
            ),
            ("roles/q/defaults/main.yml", "u: app\n"),
            (
                "roles/q/tasks/main.yml",
                "- shell: \"echo q {{ home }} {{ u }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "a default that reads what the next call gives",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r, {role: q, z: given}]\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
            (
                "roles/q/tasks/main.yml",
                "- shell: \"echo q {{ d }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of d in its role reads z, which has another value in q"],
        lacks: &[],
    },
    Row {
        name: "a default that reads what a task of the next role has",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r, q]\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
            (
                "roles/q/tasks/main.yml",
                "- shell: \"echo q {{ d }} >> {{ out }}/log\"\n  vars: {z: inner}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of d in its role reads z, which has another value in q"],
        lacks: &[],
    },
    Row {
        name: "a default that reads what the next role sets",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r, q]\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
            (
                "roles/q/tasks/main.yml",
                "- set_fact: {z: fact}\n- shell: \"echo q {{ d }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of d in its role reads z, which has another value in q"],
        lacks: &[],
    },
    Row {
        name: "a default that reads what a role inside has",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r, q]\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
            ("roles/q/tasks/main.yml", "- include_role: {name: i}\n"),
            ("roles/i/defaults/main.yml", "z: iz\n"),
            (
                "roles/i/tasks/main.yml",
                "- shell: \"echo i {{ d }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of d in its role reads z, which has another value in q"],
        lacks: &[],
    },
    Row {
        name: "a default with the name of its role for a role inside",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [a]\n",
            ),
            ("roles/a/defaults/main.yml", "who: \"{{ role_name }}-p\"\n"),
            (
                "roles/a/tasks/main.yml",
                "- include_role: {name: b}\n- shell: \"echo a {{ who }} >> {{ out }}/log\"\n",
            ),
            (
                "roles/b/tasks/main.yml",
                "- shell: \"echo b {{ who }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of who in its role reads role_name, which has another value in b"],
        lacks: &[],
    },
    Row {
        name: "a default that reads a default of a later role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r, q]\n  tasks:\n    - shell: \"echo p {{ d }} >> {{ out }}/log\"\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
            ("roles/q/defaults/main.yml", "z: qz\n"),
            (
                "roles/q/tasks/main.yml",
                "- shell: \"echo q {{ z }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the default of d reads z, for which the role q has another default"],
        lacks: &[],
    },
    Row {
        name: "the handlers of a role that two others include",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o1, o2]\n",
            ),
            ("roles/o1/tasks/main.yml", "- include_role: {name: s}\n"),
            ("roles/o2/tasks/main.yml", "- include_role: {name: s}\n"),
            (
                "roles/s/tasks/main.yml",
                "- shell: \"echo s  >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/s/handlers/main.yml",
                "- name: h\n  shell: \"echo h >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:3: note: the role s runs more than once: its handlers run here for each call that notifies them, and in Ansible once at the end",
        ],
        lacks: &[],
    },
    Row {
        name: "an import with a condition in tasks, and one in post_tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {go: false}\n  tasks:\n    - import_role: {name: s}\n      when: go\n  post_tasks:\n    - import_role: {name: s}\n",
            ),
            (
                "roles/s/tasks/main.yml",
                "- shell: \"echo s  >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/s/handlers/main.yml",
                "- name: h\n  shell: \"echo h >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the condition on the role s can replace a handler notified by another call, because Ansible reads this call last",
        ],
        lacks: &[],
    },
    Row {
        name: "an import with a condition in pre_tasks of a role of the play",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {go: false}\n  pre_tasks:\n    - import_role: {name: s}\n      when: go\n  roles: [s]\n",
            ),
            (
                "roles/s/tasks/main.yml",
                "- shell: \"echo s  >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/s/handlers/main.yml",
                "- name: h\n  shell: \"echo h >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the condition on the role s can replace a handler notified by another call, because Ansible reads this call last",
        ],
        lacks: &[],
    },
    Row {
        name: "an import with a condition in a role before the role itself",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  vars: {go: false}\n  roles: [o, s]\n",
            ),
            (
                "roles/s/tasks/main.yml",
                "- shell: \"echo s  >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/s/handlers/main.yml",
                "- name: h\n  shell: \"echo h >> {{ out }}/log\"\n",
            ),
            (
                "roles/o/tasks/main.yml",
                "- import_role: {name: s}\n  when: go\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: the condition on the role s can replace a handler notified by another call, because Ansible reads this call last",
        ],
        lacks: &[],
    },
    Row {
        name: "a file for another system that only the calling role has",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: true\n  roles: [outer]\n",
            ),
            ("roles/outer/tasks/main.yml", "- include_role: {name: in}\n"),
            ("roles/outer/vars/RedHat.yml", "v: caller\n"),
            (
                "roles/in/tasks/main.yml",
                "- include_vars: \"{{ ansible_os_family }}.yml\"\n  when: ansible_os_family in [\"Debian\", \"RedHat\"]\n- shell: \"echo i {{ v }} >> {{ out }}/log\"\n",
            ),
            ("roles/in/vars/Debian.yml", "v: own\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["include_vars has no file for this system"],
        lacks: &["not converted"],
    },
    Row {
        name: "a default of a role and another type for the variable behind it",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [{role: r, w: e1}]\n  tasks:\n    - command: \"play {{ v | default('none') }}\"\n    - command: \"play {{ n | default('none') }}\"\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- command: \"r {{ v | default(5) }} {{ n | default('x') }} {{ w }} {{ x }}\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:4: not converted: v has another type in a role before this place"],
        lacks: &["a.yml:5: not converted"],
    },
    Row {
        name: "the handlers of a role that the play and a file of tasks call",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - include_role: {name: s}\n    - include_tasks: f.yml\n",
            ),
            (
                "roles/s/tasks/main.yml",
                "- shell: \"echo s  >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/s/handlers/main.yml",
                "- name: h\n  shell: \"echo h >> {{ out }}/log\"\n",
            ),
            ("f.yml", "- include_role: {name: s}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:5: note: the role s runs more than once: its handlers run here for each call that notifies them, and in Ansible once at the end",
        ],
        lacks: &[],
    },
    Row {
        name: "the handlers of a role in a looped file of tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - include_tasks: f.yml\n      loop: [1, 2]\n",
            ),
            (
                "roles/s/tasks/main.yml",
                "- shell: \"echo s  >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/s/handlers/main.yml",
                "- name: h\n  shell: \"echo h >> {{ out }}/log\"\n",
            ),
            ("f.yml", "- include_role: {name: s}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:4: note: the role s runs more than once: its handlers run here for each call that notifies them, and in Ansible once at the end",
        ],
        lacks: &[],
    },
    Row {
        name: "a default of a role that reads what a task of the play has",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r]\n  tasks:\n    - shell: \"echo p {{ d }} >> {{ out }}/log\"\n      vars: {z: tv}\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:5: not converted: the default of d reads z, which has another value here"],
        lacks: &[],
    },
    Row {
        name: "a default of a role that a task of the play reads",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r]\n  tasks:\n    - shell: \"echo p {{ d }} >> {{ out }}/log\"\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "the name of a role in a default that goes to another one",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r]\n",
            ),
            (
                "roles/r/defaults/main.yml",
                "home: \"/h/{{ role_name }}\"\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- include_role: {name: q}\n  vars: {t: \"{{ home }}\"}\n",
            ),
            (
                "roles/q/tasks/main.yml",
                "- shell: \"echo q {{ t }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of t reads the name of the role, which Ansible takes from q there"],
        lacks: &[],
    },
    Row {
        name: "a default of a role that reads a fact of the role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r]\n  tasks:\n    - shell: \"echo p {{ d }} >> {{ out }}/log\"\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            ("roles/r/tasks/main.yml", "- set_fact: {z: fact}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:5: not converted: d is a default of the role r"],
        lacks: &[],
    },
    Row {
        name: "a default of a role that reads the name of a loop variable",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r]\n  tasks:\n    - shell: \"echo p {{ d }} >> {{ out }}/log\"\n      loop: [1, 2]\n      loop_control: {loop_var: z}\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:5: not converted: the default of d reads z, which has another value here"],
        lacks: &[],
    },
    Row {
        name: "a default of a role in the loop of a template",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r]\n  tasks:\n    - template: {src: t.j2, dest: \"{{ out }}/t\", mode: \"0644\"}\n",
            ),
            ("roles/r/defaults/main.yml", "d: \"{{ z }}-x\"\nz: rz\n"),
            (
                "roles/r/tasks/main.yml",
                "- shell: \"echo r {{ d }} >> {{ out }}/log\"\n",
            ),
            (
                "templates/t.j2",
                "{% for z in [\"a\", \"b\"] %}\n{{ d }}\n{% endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "ansible.legacy.set_fact and ansible.legacy.meta",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {a: \"{{ f | default('no') }}\"}\n  roles: [r]\n  tasks:\n    - command: 'echo {{ a }}'\n      notify: h\n    - ansible.legacy.meta: flush_handlers\n    - command: last\n  handlers:\n    - name: h\n      command: handler\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- ansible.legacy.set_fact: {f: fact}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "r as r_result\n",
            "echo $(r_result.output.f)",
            "group \"Run the handlers after these steps\":\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a second call of a role that asks whether a result exists",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [{role: t, vars: {n: a}}, {role: t, vars: {n: b}}]\n",
            ),
            (
                "roles/t/tasks/main.yml",
                "- shell: \"echo run {{ n }} >> {{ out }}/log\"\n  register: once\n  when: once is not defined\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["once is set inside the module t, which keeps its names, in once is not defined"],
        lacks: &[],
    },
    Row {
        name: "a loop that asks for the result of the item before",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - shell: \"echo {{ item }} >> {{ out }}/log\"\n      loop: [1, 2, 3]\n      register: r\n      when: not (r.changed | default(false))\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:4: not converted: the loop reads r, and it registers that result itself"],
        lacks: &[],
    },
    Row {
        name: "a loop that runs until there is a result",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - shell: \"echo {{ item }} >> {{ out }}/log\"\n      loop: [1, 2, 3]\n      register: r\n      when: r is not defined\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:4: not converted: the loop reads r, and it registers that result itself"],
        lacks: &[],
    },
    Row {
        name: "a loop variable with the name role_name",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [all]\n",
            ),
            (
                "roles/all/tasks/main.yml",
                "- shell: \"echo {{ role_name }} >> {{ out }}/log\"\n  loop: [x, y]\n  loop_control: {loop_var: role_name}\n- shell: \"echo {{ role_name }} >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["echo $role_name >> ", "echo all >> "],
        lacks: &["not converted"],
    },
    Row {
        name: "a loop of a template with the name role_name",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [sudo]\n",
            ),
            (
                "roles/sudo/tasks/main.yml",
                "- template: {src: a.j2, dest: \"{{ out }}/a\"}\n",
            ),
            (
                "roles/sudo/templates/a.j2",
                "{% for role_name in ['admin', 'ops'] %}\n{{ role_name }}\n{% endfor %}\n{{ role_name }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["\nsudo\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "an include of templates/part.j2 in templates/templates",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - template: {src: a.j2, dest: \"{{ out }}/a\"}\n",
            ),
            ("templates/a.j2", "{% include 'templates/part.j2' %}\n"),
            ("templates/part.j2", "outer\n"),
            ("templates/templates/part.j2", "inner\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["inner"],
        lacks: &["outer", "not converted"],
    },
    Row {
        name: "a condition that asks for a result before its task",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - copy: {dest: \"{{ out }}/a\", content: x}\n      when: r is defined and r.rc == 0\n    - copy: {dest: \"{{ out }}/b\", content: x}\n      when: r is not defined or r.rc != 0\n    - command: \"true\"\n      register: r\n    - copy: {dest: \"{{ out }}/c\", content: x}\n      when: r is defined and r.rc == 0\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "a default of another type for a field that is there",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  vars:\n    rs: [{n: 1, t: a, b: true}]\n  tasks:\n    - copy: {dest: \"{{ out }}/a\", content: \"{{ rs[0].n | default('') }}\"}\n    - copy: {dest: \"{{ out }}/b\", content: \"{{ rs[0].b | default('') }}\"}\n    - copy: {dest: \"{{ out }}/c\", content: \"{{ rs[0].t | default(0) }}\"}\n    - copy: {dest: \"{{ out }}/d\", content: \"{{ rs[0].zzz | default('x') }}\"}\n    - copy: {dest: \"{{ out }}/e\", content: \"{{ rs[3].t | default('x') }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "a default of another type for an element that is missing",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  vars:\n    rs: [{n: 1, t: a, b: true}]\n  tasks:\n    - copy: {dest: \"{{ out }}/a\", content: \"{{ rs[3].n | default('') }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a default with another type than the value is not converted"],
        lacks: &[],
    },
    Row {
        name: "a file of variables in a directory that a fact names",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: true\n  roles: [outer]\n",
            ),
            ("roles/outer/tasks/main.yml", "- include_role: {name: in}\n"),
            ("roles/outer/vars/Debian.yml", "v: caller\n"),
            (
                "roles/in/tasks/main.yml",
                "- include_vars: \"os/{{ ansible_os_family }}.yml\"\n- copy: {dest: \"{{ out }}/a\", content: \"{{ v }}\"}\n",
            ),
            ("roles/in/vars/os/Debian.yml", "v: own\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["\"debian\": \"own\""],
        lacks: &["not converted"],
    },
    Row {
        name: "the same where the calling role has the file",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: true\n  roles: [outer]\n",
            ),
            ("roles/outer/tasks/main.yml", "- include_role: {name: in}\n"),
            ("roles/outer/vars/os/Debian.yml", "v: caller\n"),
            (
                "roles/in/tasks/main.yml",
                "- include_vars: \"os/{{ ansible_os_family }}.yml\"\n- copy: {dest: \"{{ out }}/a\", content: \"{{ v }}\"}\n",
            ),
            ("roles/in/tasks/os/Debian.yml", "v: own\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "the source os/Debian.yml stands beside the tasks and in a role that calls this one",
        ],
        lacks: &[],
    },
    Row {
        name: "a list of files of which the calling role has one",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: true\n  roles: [outer]\n",
            ),
            ("roles/outer/tasks/main.yml", "- include_role: {name: in}\n"),
            ("roles/outer/vars/debian.yml", "v: caller\n"),
            (
                "roles/in/tasks/main.yml",
                "- include_vars: \"{{ item }}\"\n  with_first_found: [\"debian.yml\", \"{{ ansible_os_family }}.yml\"]\n- copy: {dest: \"{{ out }}/a\", content: \"{{ v }}\"}\n",
            ),
            ("roles/in/vars/Debian.yml", "v: own\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a role that calls this one has the file debian.yml, and Ansible can take it"],
        lacks: &[],
    },
    Row {
        name: "a default that a role two calls deeper reads",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r, p]\n",
            ),
            ("roles/r/defaults/main.yml", "d: of-r\n"),
            ("roles/r/tasks/main.yml", "- debug: {msg: r}\n"),
            ("roles/p/tasks/main.yml", "- include_role: {name: p2}\n"),
            ("roles/p2/tasks/main.yml", "- include_role: {name: q}\n"),
            (
                "roles/q/tasks/main.yml",
                "- copy: {dest: \"{{ out }}/a\", content: \"{{ d | default('none') }}\"}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["d is a default of the role r, which Ansible gives to the whole play"],
        lacks: &[],
    },
    Row {
        name: "the same through dependencies",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [r, p]\n",
            ),
            ("roles/r/defaults/main.yml", "d: of-r\n"),
            ("roles/r/tasks/main.yml", "- debug: {msg: r}\n"),
            ("roles/p/tasks/main.yml", "- debug: {msg: p}\n"),
            ("roles/p/meta/main.yml", "dependencies: [p2]\n"),
            ("roles/p2/meta/main.yml", "dependencies: [q]\n"),
            ("roles/p2/tasks/main.yml", "- debug: {msg: p2}\n"),
            (
                "roles/q/tasks/main.yml",
                "- copy: {dest: \"{{ out }}/a\", content: \"{{ d | default('none') }}\"}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["d is a default of the role r, which Ansible gives to the whole play"],
        lacks: &[],
    },
    Row {
        name: "a shared file of tasks reads a variable that the role does not",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [A, C]\n- hosts: all\n  gather_facts: false\n  roles: [C, late]\n",
            ),
            (
                "roles/A/tasks/main.yml",
                "- debug: {msg: \"{{ k | default('no') }}\"}\n- include_tasks: ../../../shared/t.yml\n",
            ),
            (
                "roles/C/tasks/main.yml",
                "- include_tasks: ../../../shared/t.yml\n",
            ),
            ("roles/late/defaults/main.yml", "k: late\n"),
            ("roles/late/tasks/main.yml", "- debug: {msg: \"{{ k }}\"}\n"),
            (
                "shared/t.yml",
                "- command: \"echo {{ k | default('no') }}\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &[
            "param k: string = \"no\"\n",
            "shared/t.yml:1: not converted: k is a default of the role late, which Ansible gives to the whole play",
        ],
        lacks: &["param k: string\n"],
    },
    Row {
        name: "a loop over the results of a loop",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars:
    us: [{n: a, act: true}, {n: b, act: false}]
  tasks:
    - command: "echo {{ item.n }}"
      loop: "{{ us }}"
      when: item.act
      register: r
    - command: "echo {{ item.item.n }} {{ item.stdout }}"
      loop: "{{ r.results }}"
      when: item is not skipped and item.rc == 0
    - stat: {path: "/x/{{ dir.p }}"}
      loop: [{p: a}, {p: b}]
      loop_control: {loop_var: dir}
      register: st
    - file: {path: "/x/{{ found.dir.p }}", state: directory}
      with_items: "{{ st['results'] | default([]) | list }}"
      loop_control: {loop_var: found}
      when: not found.stat.exists
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"echo $(us[position].n) $((\"\" if run.dryRun and us[position].act else item.text) ?? \"\")\":\n",
            "    each: position, item in r.iterations\n    maxFailures: len(r.iterations) + 1\n",
            "    st_items: [\n        {p: \"a\"},\n        {p: \"b\"},\n    ]\n",
            "    each: dir in st_items\n",
            "directory \"/x/$(st_items[position].p)\":\n    when: not found.output has value\n    each: position, found in st.iterations\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "two insertions next to each other in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: 'set {{ item }} /usr/bin/{{ item }}{{ v }}'\n      loop: [php, phar]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["exec \"set $item /usr/bin/$item$v\":\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "results of a loop that stay reported",
        files: &[
            (
                "a.yml",
                r#"- hosts: all
  tasks:
    - command: "echo {{ x }}"
      loop: [a, b]
      loop_control: {loop_var: x}
      register: r
    - debug: {msg: "{{ item.item }}"}
      loop: "{{ r.results }}"
    - debug: {msg: "{{ r.results | selectattr('rc', 'equalto', 0) | map(attribute='x') | list }}"}
    - include_tasks: f.yml
      loop: "{{ r.results }}"
"#,
            ),
            ("f.yml", "- debug: {msg: \"{{ item.stdout }}\"}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:7: not converted: the field item of the result is not converted",
            "a.yml:9: not converted: the results of a loop are not converted",
            "a.yml:10: not converted: a loop over f.yml is not converted: item is the result of a step",
        ],
        lacks: &[],
    },
    Row {
        name: "an import in a shared file with files in several places",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [C]\n",
            ),
            (
                "roles/C/tasks/main.yml",
                "- include_tasks: ../../../shared/t.yml\n",
            ),
            ("shared/t.yml", "- import_tasks: sub.yml\n"),
            (
                "tasks/sub.yml",
                "- shell: \"echo tasks >> {{ out }}/log\"\n",
            ),
            ("sub.yml", "- shell: \"echo book >> {{ out }}/log\"\n"),
            (
                "shared/sub.yml",
                "- shell: \"echo shared >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &["Ansible can take tasks/sub.yml for sub.yml here"],
        lacks: &[],
    },
    Row {
        name: "an import in a shared file with a file beside it",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [C]\n",
            ),
            (
                "roles/C/tasks/main.yml",
                "- include_tasks: ../../../shared/t.yml\n",
            ),
            ("shared/t.yml", "- import_tasks: sub.yml\n"),
            ("sub.yml", "- shell: \"echo book >> {{ out }}/log\"\n"),
            (
                "shared/sub.yml",
                "- shell: \"echo shared >> {{ out }}/log\"\n",
            ),
            (
                "roles/C/tasks/sub.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo shared "],
        lacks: &["not converted"],
    },
    Row {
        name: "an include in a shared file with a file in the role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [C]\n",
            ),
            (
                "roles/C/tasks/main.yml",
                "- include_tasks: ../../../shared/t.yml\n",
            ),
            ("shared/t.yml", "- include_tasks: sub.yml\n"),
            ("sub.yml", "- shell: \"echo book >> {{ out }}/log\"\n"),
            (
                "shared/sub.yml",
                "- shell: \"echo shared >> {{ out }}/log\"\n",
            ),
            (
                "roles/C/tasks/sub.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &["Ansible can take roles/C/tasks/sub.yml for sub.yml here"],
        lacks: &[],
    },
    Row {
        name: "an import in a directory of the tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [C]\n",
            ),
            ("roles/C/tasks/main.yml", "- include_tasks: in/t.yml\n"),
            ("roles/C/tasks/in/t.yml", "- import_tasks: sub.yml\n"),
            (
                "roles/C/tasks/in/sub.yml",
                "- shell: \"echo in >> {{ out }}/log\"\n",
            ),
            (
                "roles/C/tasks/sub.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo in "],
        lacks: &["not converted"],
    },
    Row {
        name: "an include in a directory of the tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [C]\n",
            ),
            ("roles/C/tasks/main.yml", "- include_tasks: in/t.yml\n"),
            ("roles/C/tasks/in/t.yml", "- include_tasks: sub.yml\n"),
            (
                "roles/C/tasks/in/sub.yml",
                "- shell: \"echo in >> {{ out }}/log\"\n",
            ),
            (
                "roles/C/tasks/sub.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &["Ansible can take roles/C/tasks/sub.yml for sub.yml here"],
        lacks: &[],
    },
    Row {
        name: "an include in the tasks of a role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [C]\n",
            ),
            ("roles/C/tasks/main.yml", "- include_tasks: sub.yml\n"),
            (
                "roles/C/tasks/sub.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
            ("sub.yml", "- shell: \"echo book >> {{ out }}/log\"\n"),
            (
                "tasks/sub.yml",
                "- shell: \"echo tasks >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo role "],
        lacks: &["not converted"],
    },
    Row {
        name: "the default of stat.exists after a task that was skipped",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - stat: {path: /}\n      register: a\n      when: out == \"\"\n    - shell: \"echo one >> {{ out }}/log\"\n      when: not (a.stat.exists | default(true))\n    - shell: \"echo two >> {{ out }}/log\"\n      when: a.stat.exists | default(true)\n    - shell: \"echo three >> {{ out }}/log\"\n      when: a.stat.exists | default(false)\n    - stat: {path: \"{{ item }}\"}\n      loop: [/, /nope]\n      when: item != \"/\"\n      register: b\n    - shell: \"echo {{ item.item }} {{ item.stat.exists | default(true) }} >> {{ out }}/log\"\n      loop: \"{{ b.results }}\"\n",
        )],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &[
            "when: a.succeeded and not a.output has value",
            "when: not a.succeeded or a.output has value",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "accounts under a condition",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {go: true, hash: "$6$a$b"}
  tasks:
    - user: {name: a, state: absent, remove: yes}
      when: go
    - user: {name: a, password: "{{ hash }}", update_password: on_create}
      when: go
    - user: {name: "{{ item }}", state: absent, remove: yes}
      loop: [a, b]
      when: item != "b"
    - user: {name: a, password: "{{ hash }}"}
      ignore_errors: yes
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "    when: go and (account.exitCode ?? 2) == 0\n",
            "a.yml:6: note: the password is set in a step behind the one that makes the account",
            "a.yml:11: not converted: a task with required steps cannot override failures",
        ],
        lacks: &[
            "a.yml:4: not converted",
            "a.yml:6: not converted",
            "a.yml:8: not converted",
        ],
    },
    Row {
        name: "an include in the handlers of a role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            (
                "roles/o/tasks/main.yml",
                "- shell: \"echo t >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/o/handlers/main.yml",
                "- name: h\n  include_tasks: restart.yml\n",
            ),
            (
                "roles/o/handlers/restart.yml",
                "- shell: \"echo handlers >> {{ out }}/log\"\n",
            ),
            (
                "roles/o/tasks/restart.yml",
                "- shell: \"echo tasks >> {{ out }}/log\"\n",
            ),
            ("restart.yml", "- shell: \"echo book >> {{ out }}/log\"\n"),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo handlers "],
        lacks: &["not converted"],
    },
    Row {
        name: "an include in a file of tasks of the play",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - include_tasks: shared/t.yml\n",
            ),
            ("shared/t.yml", "- include_tasks: sub.yml\n"),
            (
                "shared/sub.yml",
                "- shell: \"echo shared >> {{ out }}/log\"\n",
            ),
            ("sub.yml", "- shell: \"echo book >> {{ out }}/log\"\n"),
            (
                "tasks/sub.yml",
                "- shell: \"echo tasks >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo shared "],
        lacks: &["not converted"],
    },
    Row {
        name: "an include that the directory of the role has too",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            ("roles/o/tasks/main.yml", "- include_tasks: in/t.yml\n"),
            ("roles/o/tasks/in/t.yml", "- include_tasks: sub.yml\n"),
            (
                "roles/o/tasks/in/sub.yml",
                "- shell: \"echo in >> {{ out }}/log\"\n",
            ),
            (
                "roles/o/sub.yml",
                "- shell: \"echo root >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &[
            "Ansible can take roles/o/sub.yml for sub.yml here, depending on the directory in which it is started",
        ],
        lacks: &[],
    },
    Row {
        name: "an import in an included file of a role with a file of the project",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            ("roles/o/tasks/main.yml", "- include_tasks: setup.yml\n"),
            ("roles/o/tasks/setup.yml", "- import_tasks: install.yml\n"),
            (
                "roles/o/tasks/install.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
            (
                "tasks/install.yml",
                "- shell: \"echo project >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &[
            "Ansible can take tasks/install.yml for install.yml here, depending on the directory in which it is started",
        ],
        lacks: &[],
    },
    Row {
        name: "an include in an included file of a role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            ("roles/o/tasks/main.yml", "- include_tasks: setup.yml\n"),
            ("roles/o/tasks/setup.yml", "- include_tasks: install.yml\n"),
            (
                "roles/o/tasks/install.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
            (
                "tasks/install.yml",
                "- shell: \"echo project >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo role "],
        lacks: &["not converted"],
    },
    Row {
        name: "the default of stat.isdir for a missing path",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - stat: {path: /nope}\n      register: a\n    - shell: \"echo {{ a.stat.isdir | default(true) }} {{ a.stat.isreg | default(false) }} >> {{ out }}/log\"\n    - stat: {path: /etc/passwd}\n      register: b\n    - shell: \"echo {{ b.stat.isdir | default(true) }} {{ b.stat.isreg | default(true) }} >> {{ out }}/log\"\n    - stat: {path: /}\n      register: c\n      when: out == \"\"\n    - shell: \"echo {{ c.stat.isdir | default(true) }} >> {{ out }}/log\"\n      when: c.stat.islnk | default(true)\n",
        )],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &[
            "not a.output has value or a.output.kind == \"directory\"",
            "not c.succeeded or not c.output has value or c.output.kind == \"link\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "the default of stat.isdir for a value that is false",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - stat: {path: /etc/passwd}\n      register: a\n    - shell: \"echo {{ a.stat.isdir | default(true, true) }} {{ a.stat.islnk | default(true) }} {{ a.stat.isreg | default(true, true) }} >> {{ out }}/log\"\n    - stat: {path: /nope}\n      register: b\n      when: out != \"\"\n    - shell: \"echo {{ b.stat.exists | default(true, true) }} {{ b.stat.exists | default(true) }} >> {{ out }}/log\"\n",
        )],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "a loop over results without one that is a directory",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - stat: {path: \"{{ item }}\"}\n      loop: [/, /nope, /etc/passwd]\n      register: r\n    - shell: \"echo {{ item.item }} >> {{ out }}/log\"\n      loop: \"{{ r.results }}\"\n      when: not (item.stat.isdir | default(false))\n    - shell: \"echo reg {{ item.item }} >> {{ out }}/log\"\n      loop: \"{{ r.results }}\"\n      when: item.stat.isreg | default(false)\n    - shell: \"echo none {{ item.item }} >> {{ out }}/log\"\n      loop: \"{{ r.results }}\"\n      when: not item.stat.exists\n",
        )],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "an import in the file that tasks_from names",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  tasks:\n    - include_role: {name: o, tasks_from: t}\n",
            ),
            ("roles/o/tasks/t.yml", "- import_tasks: sub.yml\n"),
            (
                "roles/o/tasks/sub.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
            (
                "tasks/sub.yml",
                "- shell: \"echo project >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo role "],
        lacks: &["not converted"],
    },
    Row {
        name: "an import in a file of handlers, and a file of tasks of the project",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            (
                "roles/o/tasks/main.yml",
                "- shell: \"echo t >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/o/handlers/main.yml",
                "- name: h\n  include_tasks: t.yml\n",
            ),
            ("roles/o/handlers/t.yml", "- import_tasks: sub.yml\n"),
            (
                "roles/o/handlers/sub.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
            (
                "tasks/sub.yml",
                "- shell: \"echo project >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo role "],
        lacks: &["not converted"],
    },
    Row {
        name: "an import in a file of handlers, and a file of handlers of the project",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            (
                "roles/o/tasks/main.yml",
                "- shell: \"echo t >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/o/handlers/main.yml",
                "- name: h\n  include_tasks: t.yml\n",
            ),
            ("roles/o/handlers/t.yml", "- import_tasks: sub.yml\n"),
            (
                "roles/o/handlers/sub.yml",
                "- shell: \"echo role >> {{ out }}/log\"\n",
            ),
            (
                "handlers/sub.yml",
                "- shell: \"echo project >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &["Ansible can take handlers/sub.yml for sub.yml here"],
        lacks: &[],
    },
    Row {
        name: "failed_when of a task with recurse",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - shell: \"cd {{ out }} && mkdir -p d/x && touch d/f d/x/g && chmod 750 d d/x d/f d/x/g\"\n    - file: {path: \"{{ out }}/d\", state: directory, recurse: yes, mode: \"0750\"}\n      register: r\n      failed_when: r.changed\n    - shell: \"echo after >> {{ out }}/log\"\n    - shell: \"cd {{ out }} && find d -exec stat -c '%a %n' {} + | sort -k2 >> log; chmod -R u+rwx d; rm -rf d\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:5: not converted: failed_when of a task that becomes several steps"],
        lacks: &[],
    },
    Row {
        name: "a loop over results in a block that tests the source of the list",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - when: config is defined\n      block:\n        - command: \"echo {{ item }}\"\n          loop: \"{{ config.global | default([]) }}\"\n          register: r\n        - shell: \"echo {{ item.stdout }} >> {{ out }}/log\"\n          loop: \"{{ r.results }}\"\n    - shell: \"echo end >> {{ out }}/log\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["config.global ?? []) if config has value else []"],
        lacks: &["not converted"],
    },
    Row {
        name: "a mode whose X comes behind a clause without x",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - shell: \"cd {{ out }} && mkdir -p d/x && touch d/a d/b d/c d/e && chmod 670 d/a && chmod 660 d/b && chmod 711 d/c && chmod 644 d/e && chmod 755 d d/x\"\n    - file: {path: \"{{ out }}/d\", state: directory, recurse: yes, mode: \"g=rw,g+X\"}\n    - shell: \"cd {{ out }} && find d -exec stat -c '%a %n' {} + | sort -k2 >> log; chmod -R u+rwx d; rm -rf d\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:5: not converted: the mode \"g=rw,g+X\" is not converted"],
        lacks: &[],
    },
    Row {
        name: "a mode with X in several clauses",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - shell: \"cd {{ out }} && mkdir -p d/x && touch d/a d/b d/c d/e && chmod 670 d/a && chmod 660 d/b && chmod 711 d/c && chmod 646 d/e && chmod 755 d d/x\"\n    - file: {path: \"{{ out }}/d\", state: directory, recurse: yes, mode: \"u=rwX,g=rX,o=\"}\n    - shell: \"cd {{ out }} && find d -exec stat -c '%a %n' {} + | sort -k2 >> log; chmod -R u+rwx d; rm -rf d\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["not converted"],
    },
    Row {
        name: "a result with the name of an earlier loop variable over results",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - command: \"echo {{ stdout }}\"\n      loop: [a]\n      loop_control: {loop_var: stdout}\n      register: r\n    - shell: \"echo seen {{ record.stdout }} >> {{ out }}/log\"\n      loop: \"{{ r.results }}\"\n      loop_control: {loop_var: record}\n    - command: echo NEW\n      register: record\n    - shell: \"echo {{ record.stdout }} >> {{ out }}/log\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["record.text ?? "],
        lacks: &["not converted"],
    },
    Row {
        name: "an import in a subdirectory of handlers, and a file of tasks of the project",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            (
                "roles/o/tasks/main.yml",
                "- shell: \"echo t >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/o/handlers/main.yml",
                "- name: h\n  include_tasks: in/t.yml\n",
            ),
            ("roles/o/handlers/in/t.yml", "- import_tasks: sub.yml\n"),
            (
                "roles/o/handlers/in/sub.yml",
                "- shell: \"echo in >> {{ out }}/log\"\n",
            ),
            (
                "tasks/sub.yml",
                "- shell: \"echo booktasks >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo in "],
        lacks: &["not converted"],
    },
    Row {
        name: "an import in a subdirectory of handlers, and a file of handlers of the project",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            (
                "roles/o/tasks/main.yml",
                "- shell: \"echo t >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/o/handlers/main.yml",
                "- name: h\n  include_tasks: in/t.yml\n",
            ),
            ("roles/o/handlers/in/t.yml", "- import_tasks: sub.yml\n"),
            (
                "roles/o/handlers/in/sub.yml",
                "- shell: \"echo in >> {{ out }}/log\"\n",
            ),
            (
                "handlers/sub.yml",
                "- shell: \"echo bookhandlers >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &["Ansible can take handlers/sub.yml for sub.yml here"],
        lacks: &[],
    },
    Row {
        name: "a role of two playbooks, of which one has another file of tasks",
        files: &[
            (
                "b/two.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [../shared/u]\n",
            ),
            (
                "a/one.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [../shared/u]\n",
            ),
            ("shared/u/tasks/main.yml", "- include_tasks: setup.yml\n"),
            ("shared/u/tasks/setup.yml", "- import_tasks: install.yml\n"),
            ("shared/u/tasks/install.yml", "- debug: {msg: role}\n"),
            ("a/tasks/install.yml", "- debug: {msg: project}\n"),
        ],
        paths: &["--project-root", ".", "b/two.yml", "a/one.yml"],
        status: 1,
        has: &[
            "Ansible can take a/tasks/install.yml for install.yml here",
            "message \"role\"",
        ],
        lacks: &[],
    },
    Row {
        name: "an include in a subdirectory of handlers, and a file of tasks of the role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            (
                "roles/o/tasks/main.yml",
                "- shell: \"echo t >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/o/handlers/main.yml",
                "- name: h\n  include_tasks: in/t.yml\n",
            ),
            ("roles/o/handlers/in/t.yml", "- include_tasks: sub.yml\n"),
            (
                "roles/o/handlers/in/sub.yml",
                "- shell: \"echo roles_o_handlers_in_sub.yml >> {{ out }}/log\"\n",
            ),
            (
                "roles/o/tasks/sub.yml",
                "- shell: \"echo roles_o_tasks_sub.yml >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &["Ansible can take roles/o/tasks/sub.yml for sub.yml here"],
        lacks: &[],
    },
    Row {
        name: "an include in a subdirectory of handlers that only tasks and the project have",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            (
                "roles/o/tasks/main.yml",
                "- shell: \"echo t >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/o/handlers/main.yml",
                "- name: h\n  include_tasks: in/t.yml\n",
            ),
            ("roles/o/handlers/in/t.yml", "- include_tasks: sub.yml\n"),
            (
                "roles/o/tasks/sub.yml",
                "- shell: \"echo roles_o_tasks_sub.yml >> {{ out }}/log\"\n",
            ),
            ("sub.yml", "- shell: \"echo sub.yml >> {{ out }}/log\"\n"),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 0,
        has: &["echo roles_o_tasks_sub.yml"],
        lacks: &["not converted"],
    },
    Row {
        name: "an import in a subdirectory of handlers that handlers and tasks have",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
            ),
            (
                "roles/o/tasks/main.yml",
                "- shell: \"echo t >> {{ out }}/log\"\n  notify: h\n",
            ),
            (
                "roles/o/handlers/main.yml",
                "- name: h\n  include_tasks: in/t.yml\n",
            ),
            ("roles/o/handlers/in/t.yml", "- import_tasks: sub.yml\n"),
            (
                "roles/o/handlers/sub.yml",
                "- shell: \"echo roles_o_handlers_sub.yml >> {{ out }}/log\"\n",
            ),
            (
                "roles/o/tasks/sub.yml",
                "- shell: \"echo roles_o_tasks_sub.yml >> {{ out }}/log\"\n",
            ),
        ],
        paths: &["--project-root", ".", "a.yml"],
        status: 1,
        has: &["Ansible can take roles/o/handlers/sub.yml for sub.yml here"],
        lacks: &[],
    },
    Row {
        name: "an account that goes with its home directory",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars:
    users: [{n: a, s: present}, {n: b, s: absent}]
  tasks:
    - user: {name: a, state: absent, remove: yes}
      register: gone
    - debug: {msg: gone}
      when: gone is changed
    - user: {name: a, state: absent, force: yes}
    - user: {name: a, remove: yes, force: yes}
    - user: {name: "{{ item.n }}", state: "{{ item.s }}", remove: yes}
      loop: "{{ users }}"
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec.read [\"getent\", \"passwd\", \"a\"] as account:\n    okCodes: [0, 2]\n",
            "exec [\"userdel\", \"--remove\", \"--\", \"a\"] as gone:\n    when: (account.exitCode ?? 2) == 0\n",
            "    when: gone.changed == true\n",
            "exec [\"userdel\", \"--force\", \"--\", \"a\"]:\n",
            "\nuser \"a\"\n",
            "            when: item.s == \"absent\" and (account_3.exitCode ?? 2) == 0\n",
            "        user item.n:\n            state: item.s\n",
        ],
        lacks: &["not converted", "state: \"absent\""],
    },
    Row {
        name: "the password of an account",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars:
    hash: "$6$salt$abc"
  tasks:
    - user: {name: a, password: "$6$x$y"}
      register: r
    - debug: {msg: changed}
      when: r is changed
    - user: {name: b, password: "{{ hash }}", update_password: on_create}
    - user: {name: c, password: "{{ given | default(omit) }}"}
    - user: {name: d, password: gone, state: absent}
    - user: {name: e, password: plain}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "user \"a\" as r_2\n",
            "    stdin: '$6$x$y'\n",
            "exec [\"chpasswd\", \"-e\"] as r:\n    when: (different.text ?? \"\") != \"\"\n    stdin: 'a:$6$x$y'\n",
            "    when: r_2.changed == true or r.changed == true\n",
            "    when: (account.exitCode ?? 0) != 0\n    stdin: hash\n",
            "    stdin: \"b:$hash\"\n",
            "    when: args.given has value\n",
            "user \"d\":\n    state: \"absent\"\n",
            "a.yml:12: note: the password is no hash, so nobody can log in with it",
        ],
        lacks: &["not converted", "d:gone"],
    },
    Row {
        name: "a password that stays reported",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars:
    word: secret
  tasks:
    - user: {name: a, password: ""}
    - user: {name: a, password: "{{ word | password_hash('sha512') }}"}
    - user: {name: a, password: x, update_password: "{{ word }}"}
    - user: {name: a, generate_ssh_key: yes, ssh_key_bits: 4096}
    - user: {name: a, password_lock: yes}
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: an empty password",
            "a.yml:6: not converted: the filter password_hash is not converted",
            "a.yml:7: not converted: the update_password of user",
            "a.yml:8: not converted: generate_ssh_key is not converted: run ssh-keygen with creates",
            "a.yml:9: not converted: the option password_lock of user",
        ],
        lacks: &[],
    },
    Row {
        name: "recurse with a mode, an owner and a loop",
        files: &[(
            "a.yml",
            r#"- hosts: all
  handlers:
    - name: h
      command: h
  tasks:
    - file: {path: /srv/a, state: directory, recurse: yes, owner: web, mode: "0750"}
      register: r
      notify: h
    - debug: {msg: changed}
      when: r is changed
    - file: {path: "/srv/{{ item.p }}", state: directory, recurse: yes, mode: "{{ item.m }}"}
      loop: [{p: b, m: "0711"}, {p: c, m: "0701"}]
    - file: {path: /srv/d, state: directory, recurse: yes, mode: "u=rwX,go-w"}
    - file: {path: /srv/e, recurse: yes}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "directory \"/srv/a\" as r_2:\n    owner: \"web\"\n    fullMode: 0o750\n",
            "\"(\", \"!\", \"-user\", \"web\", \"-o\", \"!\", \"-perm\", \"0750\", \")\"] as different\n",
            "\"-exec\", \"chown\", \"web\", \"{}\", \"+\"]",
            "\"-exec\", \"chmod\", \"00750\", \"{}\", \"+\"]",
            "\"-exec\", \"chmod\", \"00$(item.m)\", \"{}\", \"+\"]",
            "\"-exec\", \"chmod\", \"u=rwX,go-w,u-s\", \"{}\", \"+\"]",
            "directory \"/srv/e\"\n",
            "a.yml:6: note: recurse follows symbolic links",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a mode that changes a part of the permissions",
        files: &[(
            "a.yml",
            r#"- hosts: all
  tasks:
    - file: {path: /srv/f, mode: g-w}
    - file: {path: /srv/f, owner: web, mode: o-rwx}
    - file: {path: /srv/f, mode: u+s}
    - file: {path: /srv/f, mode: "+x"}
    - file: {path: /srv/f, mode: "u=rw,g=r,o=r"}
    - file: {path: /srv/f, state: file, recurse: yes}
    - file: {path: /srv/d, state: directory, recurse: yes, mode: "u+x,g=rX"}
    - file: {path: /srv/d, state: directory, recurse: yes, mode: "{{ m | default(omit) }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "\"-prune\", \"(\", \"(\", \"-perm\", \"-0020\", \")\", \")\"] as different\n",
            "file \"/srv/f\":\n    owner: \"web\"\n",
            "a.yml:5: not converted: the mode",
            "a.yml:6: not converted: the mode",
            "    mode: 0o644\n",
            "a.yml:8: not converted: Ansible takes recurse only with state: directory",
            "a.yml:9: not converted: the mode",
            "a.yml:10: not converted: mode with default(omit)",
        ],
        lacks: &["a.yml:3: not", "a.yml:4: not", "a.yml:7: not"],
    },
    Row {
        name: "a fact and a variable of a task with one name",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - set_fact:\n        port: 2\n    - debug:\n        msg: \"port {{ port }}\"\n      vars:\n        port: 1\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["message \"port $port\""],
        lacks: &["port 1"],
    },
    Row {
        name: "a variable of the play that a group sets again",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    note: old\n  tasks:\n    - block:\n        - set_fact:\n            note: new\n      always:\n        - command: /bin/true\n    - debug:\n        msg: \"{{ note }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:10: not converted: note is set inside the block at line 5"],
        lacks: &[],
    },
    Row {
        name: "directory modes compare all twelve bits, including zero special bits",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - file: {path: /srv/drop, state: directory, mode: '1770'}\n    - file: {path: /srv/team, state: directory, mode: 02750}\n    - file: {path: /srv/clear, state: directory, mode: '0750'}\n    - file: {path: /srv/limit, state: directory, mode: '7777'}\n    - file: {path: /srv/ordinary, state: directory}\n    - file: {path: '/srv/{{ item.name }}', state: directory, mode: '{{ item.bits }}'}\n      loop: [{name: one, bits: '2770'}, {name: two, bits: '0770'}]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "directory \"/srv/drop\":\n    fullMode: 0o1770\n",
            "directory \"/srv/team\":\n    fullMode: 0o2750\n",
            "directory \"/srv/clear\":\n    fullMode: 0o750\n",
            "directory \"/srv/limit\":\n    fullMode: 0o7777\n",
            "directory \"/srv/ordinary\"\n",
            "fullMode: (map[int] {\"0770\": 0o770, \"2770\": 0o2770})[item.bits]",
        ],
        lacks: &["not converted", "    mode:"],
    },
    Row {
        name: "directory modes over twelve bits stay manual in tasks, links and loops",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - file: {path: /srv/drop, state: directory, mode: '10000'}\n    - file: {src: /srv/team, path: /srv/current, state: link, mode: '10000'}\n    - file: {path: '/srv/{{ item.name }}', state: directory, mode: '{{ item.bits }}'}\n      loop: [{name: one, bits: '2770'}, {name: two, bits: '10000'}]\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted:",
            "a.yml:4: not converted:",
            "a.yml:5: not converted:",
        ],
        lacks: &["fullMode:", "mode: 0o10000"],
    },
    Row {
        name: "a symbolic mode assigns all three permission classes",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - file: {path: /srv/test1, state: file, mode: 'u=rw,g=r,o=r'}\n    - file: {path: /srv/test2, state: directory, mode: 'go=rx,u=rwx'}\n    - file: {path: /srv/test3, state: file, mode: 'ug=rw,o='}\n    - file: {path: /srv/test4, state: file, mode: 'a=r'}\n    - file: {path: /srv/test5, state: file, mode: 'o=,g=,u='}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "mode: 0o644",
            "fullMode: 0o755",
            "mode: 0o660",
            "mode: 0o444",
            "mode: 0o0\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "string modes of literal items keep the loop and the text of the field",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - file: {path: '/srv/{{ item.mode }}', state: file, mode: '{{ item.mode }}'}\n      loop:\n        - {mode: '0640'}\n        - {mode: '0600'}\n        - {mode: '0640'}\n    - ansible.builtin.copy: {dest: '{{ entry.path }}', content: x, mode: '{{ entry.rights }}'}\n      loop_control: {loop_var: entry}\n      with_items:\n        - {path: /srv/test, rights: 'u=rw,g=r,o=r'}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "each: item in",
            "each: entry in",
            "mode: \"0640\"",
            "\"0640\": 0o640",
            "\"0600\": 0o600",
            "[item.mode]",
            "\"u=rw,g=r,o=r\": 0o644",
            "[entry.rights]",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a template keeps the string used for the mode in args",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - template: {src: rights.j2, dest: /srv/test}\n      args: {mode: '{{ item.mode }}'}\n      with_list: [{mode: '0640'}, {mode: '0600'}]\n",
            ),
            ("templates/rights.j2", "{{ item.mode }}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "each: item in",
            "content: render(rights, item_mode: item.mode)",
            "\"0640\": 0o640",
            "\"0600\": 0o600",
            "[item.mode]",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "loop permissions that depend on the target or have special bits",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - file: {path: /srv/bad, state: file, mode: '{{ item.mode }}'}\n      loop: [{mode: '0600'}, {mode: 'u+x'}]\n    - file: {path: /srv/bad, state: file, mode: '{{ item.mode }}'}\n      loop: [{mode: '0755'}, {mode: '2775'}]\n    - file: {path: /srv/bad, state: file, mode: '{{ item.mode }}'}\n      loop: [{mode: '0644'}, {mode: '0680'}]\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted:",
            "a.yml:5: not converted:",
            "a.yml:7: not converted:",
        ],
        lacks: &["mode: (map[int]"],
    },
    Row {
        name: "a repeat may need to read a file that a loop just wrote",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - copy: {content: sample, dest: /srv/test, mode: '{{ item.mode }}'}\n      loop: [{mode: '0640'}, {mode: '0000'}]\n    - template: {src: fixed.j2, dest: /srv/test, mode: '{{ item.mode }}'}\n      with_list: [{mode: '007'}]\n",
            ),
            ("templates/fixed.j2", "sample\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: a mode in the loop gives the owner no read permission",
            "a.yml:5: not converted: a mode in the loop gives the owner no read permission",
        ],
        lacks: &["mode: (map[int]"],
    },
    Row {
        name: "a missing or computed string mode cannot select a default permission",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - file: {path: /srv/test, mode: '{{ item.mode }}'}\n      loop: [{mode: '0640'}, {role: 'app'}]\n    - file: {path: /srv/test, mode: '{{ item.mode }}'}\n      loop: [{mode: '0644'}, {mode: '{{ dynamic }}'}]\n    - file: {path: /srv/test, mode: '{{ item.mode }}'}\n      loop: '{{ variants }}'\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: the key mode can be undefined",
            "a.yml:5: not converted: a mode that a text gives",
            "a.yml:7: not converted: a mode that a text gives",
        ],
        lacks: &["mode: (map[int]"],
    },
    Row {
        name: "a mode other than one complete set of simple assignments",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - copy: {dest: /srv/test1, content: x, mode: 'u=rw,g=r'}\n    - copy: {dest: /srv/test2, content: x, mode: 'u+x'}\n    - copy: {dest: /srv/test3, content: x, mode: 'a=rwX'}\n    - file: {path: /srv/test4, state: file, mode: 'a=rw,g=u'}\n    - file: {path: /srv/test5, state: file, mode: 'u=rws,g=r,o=r'}\n    - file: {path: /srv/test6, state: file, mode: 'a=rw,'}\n    - file: {path: /srv/test7, state: file, mode: '=rw'}\n    - file: {path: /srv/test8, state: file, mode: 'u=rw,g=r,o=r,u='}\n    - file: {path: /srv/test9, state: file, mode: 'a=r,go=r'}\n    - file: {path: /srv/test10, state: file, mode: 'a=rx?'}\n    - file: {path: /srv/test11, state: file, mode: 'a=rw,g='}\n    - file: {path: /srv/test12, state: file, mode: 'a=rw,='}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: the mode \"u=rw,g=r\" is not converted",
            "a.yml:4: not converted: the mode \"u+x\" is not converted",
            "a.yml:5: not converted: the mode \"a=rwX\" is not converted",
            "a.yml:6: not converted: the mode \"a=rw,g=u\" is not converted",
            "a.yml:7: not converted: the mode \"u=rws,g=r,o=r\" is not converted",
            "a.yml:8: not converted: the mode \"a=rw,\" is not converted",
            "a.yml:9: not converted: the mode \"=rw\" is not converted",
            "a.yml:10: not converted: the mode \"u=rw,g=r,o=r,u=\" is not converted",
            "a.yml:11: not converted: the mode \"a=r,go=r\" is not converted",
            "a.yml:12: not converted: the mode \"a=rx?\" is not converted",
            "a.yml:13: not converted: the mode \"a=rw,g=\" is not converted",
            "a.yml:14: not converted: the mode \"a=rw,=\" is not converted",
        ],
        lacks: &["mode: 0o"],
    },
    Row {
        name: "key=value arguments are text",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - debug: msg=\"null\"\n    - debug: msg=yes\n    - debug: msg='a\\tb'\n    - file: path=/srv/x mode=640\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "message \"null\"",
            "message \"yes\"",
            "message \"a\\tb\"",
            "mode: 0o640",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a backslash before a quote in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/echo don\\'t\n    - command: /bin/echo \"\\q\" a \\\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec [\"/bin/echo\", \"don't\"]",
            "exec [\"/bin/echo\", '\\q', \"a\"]",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a value under !unsafe in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    note: !unsafe \"say {{other}}\"\n    x: value\n    list: !unsafe [\"{{ a }}\"]\n  tasks:\n    - command: /bin/echo {{ note }} {{ x }}\n    - command: /bin/echo {{ word }}\n      vars:\n        word: !unsafe \"{{x}}\"\n    - debug:\n        msg: \"{{ list }}\"\n      loop: \"{{ list }}\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"/bin/echo say {{other}} $x\"",
            "exec \"/bin/echo {{x}}\"",
            "list: [\"{{ a }}\"]",
        ],
        lacks: &["other:"],
    },
    Row {
        name: "tags of YAML decide the type",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    ratio: !!float 2\n  tasks:\n    - user:\n        name: app\n        uid: !!int \"42\"\n    - debug:\n        msg: \"{{ ratio }}\"\n    - debug:\n        msg: !!binary aGVsbG8=\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "uid: 42",
            "ratio: 2.0",
            "a.yml:10: not converted: a value under the tag !!binary is not converted",
        ],
        lacks: &[],
    },
    Row {
        name: "numbers of YAML 1.1",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    time: 1:20\n    size: 1.0e3\n  tasks:\n    - debug:\n        msg: \"{{ time }} {{ size }}\"\n    - copy:\n        dest: /etc/a\n        content: 1:20\n    - copy:\n        dest: /etc/b\n        content: 1.0e3\n    - copy:\n        dest: /etc/c\n        content: 1.10\n    - copy:\n        dest: /etc/d\n        content: 0644\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "time: 80",
            "size: \"1.0e3\"",
            "content: \"80\"",
            "content: \"1.0e3\"",
            "content: \"1.1\"",
            "content: \"420\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a time without quotes",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    at: 2024-01-15 10:20:30\n  tasks:\n    - debug:\n        msg: \"{{ at }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: the value of at is not converted (the time 2024-01-15 10:20:30 without quotes",
        ],
        lacks: &[],
    },
    Row {
        name: "a Boolean in a text",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    debug: no\n  tasks:\n    - debug:\n        msg: \"debug={{ debug }}\"\n    - debug:\n        msg: \"tls={{ tls }}\"\n      vars:\n        tls: yes\n    - command: /usr/bin/env\n      environment:\n        DEBUG: \"{{ debug }}\"\n        CI: true\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "\"debug=$(\"True\" if debug else \"False\")\"",
            "\"tls=True\"",
            "\"DEBUG\": \"True\" if debug else \"False\"",
            "\"CI\": \"True\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a text yes in set_fact",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - set_fact: ready=yes\n    - set_fact:\n        done: \"no\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: set_fact gives ready the text \"yes\"",
            "a.yml:4: not converted: set_fact gives done",
        ],
        lacks: &[],
    },
    Row {
        name: "a condition on a text",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      vars:\n        enabled: \"no\"\n      when: enabled\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: a condition on the text \"no\" is not converted"],
        lacks: &[],
    },
    Row {
        name: "line breaks after an insertion",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    name: x\n    motd: |\n      Welcome\n  tasks:\n    - copy:\n        dest: /etc/a\n        content: \"{{ name }}\\n\"\n    - copy:\n        dest: /etc/b\n        content: \"{{ motd }}\\n\"\n    - copy:\n        dest: /etc/c\n        content: \" {{ name }}\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "content: \"$name\\n\"",
            "content: motd\n",
            "content: \" $name\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a path in a home directory",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    home: \"~\"\n  tasks:\n    - file:\n        path: \"{{ home }}/.bashrc\"\n        mode: \"0644\"\n    - copy:\n        dest: $HOME/x\n        content: x\n    - file:\n        path: etc/app\n        state: directory\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the path ~/.bashrc is not converted: Ansible puts a home directory in the place of ~",
            "a.yml:8: not converted: the path $HOME/x is not converted: Ansible puts the variable HOME",
            "a.yml:11: not converted: the relative path etc/app",
        ],
        lacks: &[],
    },
    Row {
        name: "a variable of the environment in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: ls $HOME/bin\n    - command:\n        argv: [ls, ~/bin]\n    - command: grep -c 'root$' /etc/passwd\n    - shell: ls $HOME ~\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: the word $HOME/bin of the command",
            "a.yml:4: not converted: the word ~/bin of the command",
            "'root$'",
            "sh 'ls $HOME ~'",
        ],
        lacks: &[],
    },
    Row {
        name: "a pattern in creates",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/make\n      args:\n        creates: /opt/app-*\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: the pattern /opt/app-* is not converted"],
        lacks: &["exec"],
    },
    Row {
        name: "a value with several words in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    opts: \"--host {{ db }} --port 5432\"\n  tasks:\n    - command: run {{ opts }} --\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["exec \"run --host $db --port 5432 --\""],
        lacks: &["not converted"],
    },
    Row {
        name: "a script goes on after a command that fails",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - shell: grep -q x /etc/x; echo done\n    - shell: |\n        set -euo pipefail\n        make\n        make install\n    - shell: echo 'a;b' && make\n    - shell: |\n        make\n        make install\n      args:\n        creates: /opt/app\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "set +e\n        grep -q x /etc/x; echo done\n",
            "|-\n        set -euo pipefail\n",
            "sh \"echo 'a;b' && make\"",
            "\"/bin/sh\", \"-c\", \"make\\nmake install\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a request accepts the status 200",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - uri:\n        url: http://localhost/\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["expect: 200"],
        lacks: &[],
    },
    Row {
        name: "names of packages that are more than a name",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - apt:\n        name: [nginx, redis=7.0]\n    - dnf:\n        name: \"@development\"\n    - apt:\n        name: \"php*\"\n    - apt:\n        name: git=1:2.43\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: the package redis=7.0",
            "a.yml:5: not converted: the package @development",
            "a.yml:7: not converted: the package php*",
            "version: \"1:2.43\"",
        ],
        lacks: &[],
    },
    Row {
        name: "a home directory of a system account",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - user:\n        name: a\n        system: yes\n    - user:\n        name: b\n        system: yes\n        create_home: no\n    - user:\n        name: c\n        create_home: no\n    - user:\n        name: d\n        groups: \"\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: note: Ansible makes the home directory of a system account",
            "a.yml:6: note: these account operations use shadow on Alpine",
            "a.yml:10: not converted: create_home: no",
            "groups: []",
        ],
        lacks: &["a.yml:6: note: Ansible makes the home directory"],
    },
    Row {
        name: "the environment of a block",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - block:\n        - apt:\n            name: nginx\n        - command: /usr/bin/env\n        - debug:\n            msg: x\n      environment:\n        http_proxy: http://proxy:3128\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: package takes no environment",
            "\"http_proxy\": \"http://proxy:3128\"",
            "message \"x\"",
        ],
        lacks: &[],
    },
    Row {
        name: "an empty block and several keys",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - blockinfile:\n        path: /etc/hosts\n        block: \"\"\n    - authorized_key:\n        user: a\n        key: https://github.com/a.keys\n    - authorized_key:\n        user: a\n        key: \"ssh-ed25519 AAAA a\\nssh-ed25519 BBBB b\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: blockinfile with an empty block",
            "a.yml:6: not converted: a URL as key",
            "a.yml:9: not converted: several keys",
        ],
        lacks: &[],
    },
    Row {
        name: "a package after its repository",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - apt_repository:\n        repo: deb http://example.com/debian stable main\n    - apt:\n        name: one\n    - apt:\n        name: two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "package \"one\":\n    manager: apt.manager\n    refresh: true",
            "package \"two\":\n    manager: apt.manager\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "the comment of the last task before the handlers",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - shell: grep ok {{ item }}\n      with_fileglob: /etc/*.conf\n\n  handlers:\n    - name: reload\n      command: /bin/true\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["#   with_fileglob: /etc/*.conf\nfail "],
        lacks: &["# handlers"],
    },
    Row {
        name: "the comment of the last handler before the tasks",
        files: &[(
            "a.yml",
            "- hosts: all\n  handlers:\n    - name: reload\n      shell: grep ok {{ item }}\n      with_fileglob: /etc/*.conf\n\n  tasks:\n    - command: /bin/true\n      notify: reload\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["with_fileglob: /etc/*.conf\n"],
        lacks: &["# tasks", "#tasks"],
    },
    Row {
        name: "an empty list of the play",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    extra_packages: []\n    ports: []\n  tasks:\n    - package:\n        name: \"{{ extra_packages }}\"\n        state: present\n    - debug:\n        msg: open\n      when: 80 in ports\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "param extra_packages: list[string] = []",
            "param ports: list[int] = []",
            "package extra_packages",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a handler for the newest version",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - apt:\n        name: openssl\n        state: latest\n      notify: restart\n  handlers:\n    - name: restart\n      command: /bin/true\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "package \"openssl\":\n    state: \"latest\"\n    manager: apt.manager\n    notify: restart\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a relative path with an unknown part",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - file:\n        path: \"etc/{{ name }}\"\n        state: directory\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: the relative path etc/\u{2026} is not converted"],
        lacks: &["\0"],
    },
    Row {
        name: "two handlers with one name",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /bin/true\n      notify: restart\n  handlers:\n    - name: restart\n      command: /bin/one\n    - name: restart\n      command: /bin/two\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["notify: restart_2"],
        lacks: &["not converted"],
    },
    Row {
        name: "empty lists in mappings",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    app: {ports: [], hosts: [a]}\n    sites: [{name: a, more: []}, {name: b, more: [c]}]\n  tasks:\n    - command: a {{ app.hosts[0] }} {{ sites[0].name }}\n    - command: b {{ item.name }}\n      loop: [{name: a, more: []}]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "app: App {ports: [], hosts: [\"a\"]}",
            "ports: list[string]",
            "{name: \"a\", more: []},",
            "each: item in [Item {name: \"a\", more: []}]",
        ],
        lacks: &[],
    },
    Row {
        name: "a template tests a field that an entry lacks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - template:\n        src: site.j2\n        dest: /etc/{{ item.name }}\n        mode: \"0644\"\n      loop:\n        - {name: a, cache: 10m}\n        - {name: b}\n",
            ),
            (
                "templates/site.j2",
                "{% if item.cache is defined %}\ncached\n{% endif %}\n{% if item.cache is not defined %}\nfresh\n{% endif %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["when: item_cache has value", "when: item_cache is null"],
        lacks: &["is present", "is missing"],
    },
    Row {
        name: "a comment before the next task",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - mount:\n        path: ok\n        # why\n\n    # The next one.\n    - command: b\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["#     path: ok\n#     # why\nfail"],
        lacks: &["The next one"],
    },
    Row {
        name: "an assertion in a block, on a variable that can be missing",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a {{ x }}\n      when: x is defined\n    - block:\n        - assert:\n            that:\n              - x is defined and x is string\n              - \"{{ x != 'b' }}\"\n              - x is not none\n            fail_msg: give x\n        - assert: {that: false}\n      when: y | bool\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "param x: string? = null\n",
            "fail \"give x\":\n    when: y and (x is null or x == \"b\")\n",
            "fail \"Assertion failed: false\":\n    when: y\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "only an assertion message shows the strings in a list",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {choices: [stable, canary], numbers: [1, 2]}
  tasks:
    - assert: {that: channel in choices, fail_msg: "Try {{ choices }}."}
    - assert: {that: channel in choices, msg: "Empty {{ [] }}."}
    - assert: {that: channel in choices, fail_msg: "No {{ numbers }}."}
    - command: "print {{ choices }}"
    - copy: {dest: /srv/message, content: "Try {{ choices }}."}
    - assert: {that: channel in choices, fail_msg: "{{ choices }}"}
    - assert: {that: channel in choices, fail_msg: [one, two]}
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "fail \"Try ",
            "for choice in choices",
            "fail \"Empty [].\"",
            "a.yml:6: not converted:",
            "a.yml:7: not converted:",
            "a.yml:8: not converted:",
            "a.yml:9: not converted:",
            "a.yml:10: not converted:",
        ],
        lacks: &["a.yml:4: not converted:", "a.yml:5: not converted:"],
    },
    Row {
        name: "an assertion cannot print a list made from hidden output",
        files: &[(
            "a.yml",
            r#"- hosts: all
  tasks:
    - command: read-values
      no_log: true
      register: result
    - assert: {that: enabled, fail_msg: "Items {{ result.stdout_lines }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:6: not converted: a secret in a message",
            "sensitive: true",
        ],
        lacks: &["fail \"Items ", "json(choice)", "result_var.lines"],
    },
    Row {
        name: "assertions that are reported",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars: {port: 80, name: app}\n  tasks:\n    - assert: {that: port is string}\n    - assert: {that: port > 1}\n      register: r\n    - assert: {that: port is defined}\n      ignore_errors: true\n    - assert: {that: \"name is version('1', '>')\"}\n    - assert: {that: port > 1, fail_msg: [a, b]}\n    - assert: {fail_msg: a}\n    - assert: {that: port is number}\n      changed_when: true\n    - command: b\n      when: name is string\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: the test string of port, which has another type here, is not converted",
            "a.yml:5: not converted: register of an assertion",
            "a.yml:7: not converted: an assertion with ignore_errors",
            "a.yml:9: not converted: the version app is not converted",
            "a.yml:10: not converted: a list in fail_msg",
            "a.yml:11: not converted: assert needs that",
            "a.yml:12: not converted: changed_when of an assertion",
        ],
        lacks: &["Assertion failed"],
    },
    Row {
        name: "an assertion that the types decide",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - assert:\n        that:\n          - flags is iterable\n          - on is boolean\n          - port is integer\n          - share is float\n          - port not in [22, 80]\n    - assert: {that: users is defined}\n    - assert:\n        that: [item.uid is number, item.shell is string]\n      loop: \"{{ users }}\"\n      changed_when: false\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "param on: bool\n",
            "param port: int\n",
            "param share: float\n",
            "param users: list[User]\n",
            "    shell: string\n    uid: int\n",
            "fail \"Assertion failed: port not in [22, 80]\":\n    when: port in [22, 80]\n",
            "a.yml:10: note: left out of the assertion, because the types and the values of the scenario decide it: users is defined\n",
        ],
        lacks: &["?", "each"],
    },
    Row {
        name: "a loop over a list that the condition tests",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: add {{ item.name }}\n      loop: \"{{ users }}\"\n      when: [users is defined, item.old is not defined]\n    - command: make {{ item }}\n      with_items: \"{{ parts }}\"\n      when: parts is defined and go | bool\n    - command: drop {{ item }}\n      loop: \"{{ names }}\"\n      when: names is defined or go | bool\n    - assert: {that: []}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "param users: list[User]? = null\n",
            "exec \"add $(item.name)\":\n    when: item.old is missing and not run.dryRun\n    each: item in users ?? []\n",
            "    when: go and not run.dryRun\n    each: item in parts ?? []\n",
            "a.yml:9: not converted: names can be undefined there",
            "a.yml:12: not converted: assert without a condition",
        ],
        lacks: &[],
    },
    Row {
        name: "assertions that one host makes for all",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - import_tasks: checks.yml\n      run_once: true\n      delegate_to: localhost\n    - assert: {that: port != 22}\n      run_once: true\n    - import_tasks: more.yml\n      run_once: true\n",
            ),
            (
                "checks.yml",
                "- name: The port\n  assert: {that: port < 1024}\n",
            ),
            ("more.yml", "- assert: {that: port > 1}\n- command: a\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: run_once is not converted",
            "a.yml:6: not converted: run_once is not converted",
            "a.yml:8: not converted: run_once is not converted",
        ],
        lacks: &["when: port >= 1024", "when: port == 22"],
    },
    Row {
        name: "merge keys",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    defaults: &file {owner: root}\n    more: &more {b: 2}\n  tasks:\n    - copy:\n        <<: *file\n        dest: /etc/a\n        content: x\n    - debug:\n        msg: \"{{ b }}\"\n      vars:\n        <<: *more\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["owner: \"root\"", "message \"2\""],
        lacks: &["parameter", "not converted"],
    },
    // Roles: what a play gives to them.
    Row {
        name: "a role whose parameters nothing sets",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            (
                "roles/web/defaults/main.yml",
                "# The port of the server.\nport: 80\n",
            ),
            ("roles/web/tasks/main.yml", "- command: serve {{ port }}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "import \"./roles/web/web.rcl\" as web",
            "embed web.Params",
            "forward args",
            "## The port of the server.\nparam port: int = 80",
        ],
        lacks: &["became the parameter"],
    },
    Row {
        name: "variables of the play and of the entry go to the role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    port: 8080\n  roles:\n    - {role: web, root: /srv}\n",
            ),
            (
                "roles/web/defaults/main.yml",
                "port: 80\nroot: /var\nuser: www\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: serve {{ port }} {{ root }} {{ user }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "port: port",
            "root: \"/srv\"",
            "note: these defaults of the role web are not parameters here: user",
        ],
        lacks: &["user: user", "embed"],
    },
    Row {
        name: "a number for a text of the role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles:\n    - {role: web, bind: 8080}\n",
            ),
            ("roles/web/defaults/main.yml", "bind: \"80\"\n"),
            ("roles/web/tasks/main.yml", "- command: serve {{ bind }}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["bind: \"8080\""],
        lacks: &[],
    },
    Row {
        name: "a list for a number of the role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles:\n    - {role: web, bind: [80]}\n",
            ),
            ("roles/web/defaults/main.yml", "bind: 80\n"),
            ("roles/web/tasks/main.yml", "- command: serve {{ bind }}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: the module web takes bind with another type"],
        lacks: &[],
    },
    Row {
        name: "a role that is not there, and one with a computed name",
        files: &[(
            "a.yml",
            "- hosts: all\n  roles:\n    - web\n    - \"{{ kind }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: the role web is not in roles/ next to the playbook",
            "a.yml:4: not converted: the role {{ kind }}",
        ],
        lacks: &[],
    },
    Row {
        name: "a role twice",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles:\n    - web\n    - web\n    - {role: web, bind: 81}\n",
            ),
            ("roles/web/defaults/main.yml", "bind: 80\n"),
            ("roles/web/tasks/main.yml", "- command: serve {{ bind }}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:4: note: the role web stands here again with the same variables",
            "bind: 81",
        ],
        lacks: &[],
    },
    Row {
        name: "a role that several roles depend on",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [base, web]\n"),
            ("roles/base/tasks/main.yml", "- command: base\n"),
            ("roles/web/meta/main.yml", "dependencies: [base]\n"),
            ("roles/web/tasks/main.yml", "- command: serve\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "note: the role web runs base again: Ansible runs a role once",
            "import \"../base/base.rcl\" as base",
        ],
        lacks: &[],
    },
    Row {
        name: "a role that depends on itself",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            ("roles/web/meta/main.yml", "dependencies: [web]\n"),
            ("roles/web/tasks/main.yml", "- command: serve\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["roles/web/meta/main.yml:1: not converted: the role web depends on itself"],
        lacks: &[],
    },
    // Keywords and names that a module cannot take over.
    Row {
        name: "keywords of a role that its module does not see",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles:\n    - {role: web, ignore_errors: true}\n    - {role: web, environment: {A: b}}\n    - {role: web, serial: 1}\n",
            ),
            ("roles/web/tasks/main.yml", "- command: serve\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: ignore_errors on a role",
            "a.yml:4: not converted: the environment does not reach the steps",
            "a.yml:5: not converted: serial is not converted",
        ],
        lacks: &[],
    },
    Row {
        name: "become_user and become in a role come from the task and the play",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  become: true\n  roles: [db]\n- hosts: all\n  become_user: deploy\n  tasks:\n    - block:\n        - import_role: {name: web}\n",
            ),
            (
                "roles/db/tasks/main.yml",
                "- command: createdb app\n  become_user: postgres\n- command: vacuum\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: build\n  become: true\n- command: serve\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "sudo.db\n",
            "    become_postgres: sudo:\n        user: \"postgres\"\n",
            "become_postgres.exec \"createdb app\"",
            "\nexec \"vacuum\"",
            "    become_deploy: sudo:\n        user: \"deploy\"\n",
            "become_deploy.exec \"build\"",
            "\nexec \"serve\"",
        ],
        lacks: &["sudo.exec", "sudo.web"],
    },
    Row {
        name: "become_user and become in files of tasks come from the task and the play",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  become: true\n  tasks:\n    - import_tasks: one.yml\n    - include_tasks: two.yml\n- hosts: all\n  become_user: deploy\n  tasks:\n    - import_tasks: three.yml\n    - include_tasks: four.yml\n    - import_tasks: five.yml\n      become_user: alice\n",
            ),
            (
                "one.yml",
                "- command: one\n  become_user: postgres\n- command: root one\n",
            ),
            ("two.yml", "- command: two\n  become_user: postgres\n"),
            ("three.yml", "- command: three\n  become: true\n"),
            ("four.yml", "- command: four\n  become: true\n"),
            ("five.yml", "- command: five\n  become: true\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "sudo.one\n",
            "sudo.two\n",
            "become_postgres.exec \"one\"",
            "\nexec \"root one\"",
            "become_postgres.exec \"two\"",
            "become_deploy.exec \"three\"",
            "become_deploy.exec \"four\"",
            "    become_alice: sudo:\n        user: \"alice\"\n",
            "become_alice.exec \"five\"",
        ],
        lacks: &["sudo.exec"],
    },
    Row {
        name: "become: false on this machine in a file of a play with become",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  become: true\n  tasks:\n    - include_tasks: one.yml\n",
            ),
            (
                "one.yml",
                "- command: one\n  delegate_to: localhost\n  become: false\n- command: two\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["sudo.one\n", "local.exec \"one\"", "\nexec \"two\""],
        lacks: &[],
    },
    Row {
        name: "a role for places with another become",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  become: true\n  roles: [db]\n- hosts: all\n  roles: [db]\n- hosts: all\n  become: true\n  become_user: deploy\n  roles: [db]\n",
            ),
            (
                "roles/db/tasks/main.yml",
                "- command: createdb app\n  become_user: postgres\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "sudo.db\n",
            "a.yml:5: not converted: a task of db takes become or become_user from the place that runs db",
            "a.yml:9: not converted: a task of db takes become or become_user from the place that runs db",
        ],
        lacks: &[],
    },
    Row {
        name: "another user inside a role that runs as a user",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  become: true\n  become_user: deploy\n  roles: [db]\n",
            ),
            (
                "roles/db/tasks/main.yml",
                "- command: createdb app\n  become_user: postgres\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "roles/db/tasks/main.yml:1: not converted: a task for postgres in a file whose tasks run as deploy",
        ],
        lacks: &["exec \"createdb"],
    },
    Row {
        name: "become_user in a role without a play",
        files: &[(
            "db/tasks/main.yml",
            "- command: createdb app\n  become_user: postgres\n- command: cat key\n  delegate_to: localhost\n",
        )],
        paths: &["db"],
        status: 0,
        has: &[
            "become_postgres.exec \"createdb app\"",
            "main.yml:1: note: become_user without become: the step always runs as postgres",
            "main.yml:3: note: delegate_to localhost runs without sudo",
        ],
        lacks: &[],
    },
    Row {
        name: "delegate_to localhost below the become of a play, a role and an import",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  become: true\n  roles: [one]\n- hosts: all\n  roles:\n    - {role: two, become: true}\n  tasks:\n    - import_tasks: three.yml\n      become: true\n",
            ),
            (
                "roles/one/tasks/main.yml",
                "- command: one\n  delegate_to: localhost\n",
            ),
            (
                "roles/two/tasks/main.yml",
                "- command: two\n  delegate_to: localhost\n",
            ),
            ("three.yml", "- command: three\n  delegate_to: localhost\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "roles/one/tasks/main.yml:1: not converted: delegate_to localhost with become",
            "roles/two/tasks/main.yml:1: not converted: delegate_to localhost with become",
            "three.yml:1: not converted: delegate_to localhost with become",
        ],
        lacks: &["local."],
    },
    Row {
        name: "delegate_to localhost in a role that runs with and without become",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [one]\n- hosts: all\n  become: true\n  roles: [one]\n",
            ),
            (
                "roles/one/tasks/main.yml",
                "- command: one\n  delegate_to: localhost\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "local.exec \"one\"",
            "a.yml:5: not converted: a task of one has delegate_to localhost, and the module was converted for a place with another become",
        ],
        lacks: &[],
    },
    Row {
        name: "become: false in a role of a play with become",
        files: &[
            ("a.yml", "- hosts: all\n  become: true\n  roles: [web]\n"),
            (
                "roles/web/tasks/main.yml",
                "- command: serve\n  become: false\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: a task of web has become: false"],
        lacks: &[],
    },
    Row {
        name: "a role gets the session of its play",
        files: &[
            ("a.yml", "- hosts: all\n  become: true\n  roles: [web]\n"),
            ("roles/web/tasks/main.yml", "- command: serve\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["sudo.web\n"],
        lacks: &["sudo.exec"],
    },
    Row {
        name: "a variable that the role sets in its vars",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {bind: 1}\n  roles:\n    - web\n    - {role: web, bind: 81}\n  tasks:\n    - command: ask {{ bind }}\n",
            ),
            ("roles/web/vars/main.yml", "bind: 80\n"),
            ("roles/web/tasks/main.yml", "- command: serve {{ bind }}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: bind is given to web and also set by a task or by the vars of a role",
            "a.yml:7: not converted: bind is set",
        ],
        lacks: &[],
    },
    Row {
        name: "the default of a role in a task of the play",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  pre_tasks:\n    - command: ask {{ port | default(1) }}\n  roles: [web]\n",
            ),
            ("roles/web/defaults/main.yml", "port: 80\n"),
            ("roles/web/tasks/main.yml", "- command: serve {{ port }}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: port is a default of the role web, which Ansible gives to the whole play",
        ],
        lacks: &[],
    },
    Row {
        name: "two roles with different defaults of one name",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [web, db]\n  tasks:\n    - command: ask {{ port }}\n",
            ),
            ("roles/web/defaults/main.yml", "port: 80\n"),
            ("roles/web/tasks/main.yml", "- command: serve {{ port }}\n"),
            ("roles/db/defaults/main.yml", "port: 5432\n"),
            ("roles/db/tasks/main.yml", "- command: base {{ port }}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:4: not converted: the roles web and db have different defaults for port"],
        lacks: &["port: port"],
    },
    Row {
        name: "a role reads a result of the play and sets a name for it",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  pre_tasks:\n    - command: id\n      register: who\n  roles: [web]\n  tasks:\n    - command: ask {{ found }}\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: serve {{ who.stdout }}\n- set_fact:\n    found: abc\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "roles/web/tasks/main.yml:1: not converted: who is the result of a step",
            "exec \"ask $(web_result.output.found)\"",
        ],
        lacks: &["found is set inside the module"],
    },
    Row {
        name: "a role with the name of an operation",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [user]\n  tasks:\n    - user: {name: a}\n",
            ),
            ("roles/user/tasks/main.yml", "- command: serve\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["import \"./roles/user/user.rcl\" as user_role"],
        lacks: &[],
    },
    // include_vars.
    Row {
        name: "variables of the system from a file for each family",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n    - command: serve {{ name }}\n",
            ),
            ("vars/Debian.yml", "name: a\n"),
            ("vars/RedHat.yml", "name: b\n"),
            ("vars/Suse.yml", "name: a\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "values:\n    name: match system.os.family\n        \"debian\", \"suse\": \"a\"\n        \"redhat\": \"b\"\n",
            "exec \"serve $name\"",
        ],
        lacks: &["not converted", "note:"],
    },
    Row {
        name: "one value for every family keeps the choice of systems",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n    - command: serve {{ name }}\n",
            ),
            ("vars/Debian.yml", "name: a\n"),
            ("vars/RedHat.yml", "name: a\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["    name: match system.os.family\n        \"debian\", \"redhat\": \"a\"\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "a system without the variable keeps the value from before",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    name: other\n  tasks:\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n    - command: serve {{ name }}\n",
            ),
            ("vars/Debian.yml", "name: a\nport: 1\n"),
            ("vars/RedHat.yml", "port: 2\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "    name: \"other\"\n",
            "    name_2: match system.os.family\n        \"debian\": \"a\"\n        \"redhat\": name\n",
            "serve $name_2",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a variable that only one system has",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n    - command: serve {{ name }}\n",
            ),
            ("vars/Debian.yml", "name: a\n"),
            ("vars/RedHat.yml", "port: 2\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "    name: match system.os.family\n        \"debian\": \"a\"\n        \"redhat\": null\n",
            "fail \"The variable name has no value\":\n    when: name is null\n",
            "exec \"serve $(name ?? \"\")\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a variable with another type for each system",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n    - command: serve {{ name }}\n",
            ),
            ("vars/Debian.yml", "name: a\n"),
            ("vars/RedHat.yml", "name: 2\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["its values have different types in the files of the systems"],
        lacks: &[],
    },
    Row {
        name: "a mapping that differs by the system",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n    - command: serve {{ name.x }}\n",
            ),
            ("vars/Debian.yml", "name: {x: a}\n"),
            ("vars/RedHat.yml", "name: {x: b}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["only texts, numbers, Booleans and lists of them can differ by the system"],
        lacks: &[],
    },
    Row {
        name: "a value of include_vars wins over the vars of the play and of the task",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    name: one\n  tasks:\n    - include_vars: site.yml\n    - command: serve {{ name }}\n      vars:\n        name: three\n",
            ),
            ("vars/site.yml", "name: two\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["    name_2: \"two\"", "exec \"serve $name_2\""],
        lacks: &["not converted", "three"],
    },
    Row {
        name: "a value of set_fact wins over include_vars",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - set_fact:\n        name: one\n    - include_vars: site.yml\n    - command: serve {{ name }}\n",
            ),
            ("vars/site.yml", "name: two\nport: 1\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "name: \"one\"",
            "port: 1",
            "a task set name before, and that value wins",
        ],
        lacks: &["\"two\""],
    },
    Row {
        name: "a value of include_vars that reads a variable set later",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: site.yml\n    - set_fact:\n        root: /b\n    - command: serve {{ logs }}\n",
            ),
            ("vars/site.yml", "logs: \"{{ root }}/logs\"\nroot: /a\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["the value of logs from include_vars reads a variable that a task sets again"],
        lacks: &[],
    },
    Row {
        name: "a value of include_vars that reads a variable of its task",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: site.yml\n      vars:\n        root: /a\n    - command: serve {{ logs }}\n",
            ),
            ("vars/site.yml", "logs: \"{{ root }}/logs\"\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["it reads root, which has another value in other tasks"],
        lacks: &[],
    },
    Row {
        name: "a new value of a variable that another one of the file reads",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    root: /old\n  tasks:\n    - include_vars: site.yml\n    - command: serve {{ logs }}\n",
            ),
            ("vars/site.yml", "logs: \"{{ root }}/logs\"\nroot: /new\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["    root_2: \"/new\"\n    logs: \"$root_2/logs\""],
        lacks: &["not converted"],
    },
    Row {
        name: "a default that reads a variable of include_vars",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            ("roles/web/defaults/main.yml", "name: \"{{ __name }}\"\n"),
            (
                "roles/web/tasks/main.yml",
                "- include_vars: Debian.yml\n- command: serve {{ name }}\n",
            ),
            ("roles/web/vars/Debian.yml", "__name: a\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "__name is a value of roles/web/vars/Debian.yml, and the default of a parameter reads only other parameters",
        ],
        lacks: &[],
    },
    Row {
        name: "a variable of include_vars that the play gives the role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles:\n    - role: web\n      site: b\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- include_vars: site.yml\n- command: serve {{ site }}\n",
            ),
            ("roles/web/vars/site.yml", "site: a\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["site is given to web and also set by a task or by the vars of a role"],
        lacks: &[],
    },
    Row {
        name: "a variable that include_vars gives later roles",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web, app]\n"),
            (
                "roles/web/tasks/main.yml",
                "- include_vars: site.yml\n- command: serve {{ name }}\n",
            ),
            ("roles/web/vars/site.yml", "name: a\n"),
            ("roles/app/tasks/main.yml", "- command: run {{ name }}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["not converted: name is set"],
        lacks: &[],
    },
    Row {
        name: "a private variable leaves the plain name to the parameter",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: site.yml\n    - command: serve {{ __name }} {{ name }}\n",
            ),
            ("vars/site.yml", "__name: a\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["param name: string\n", "exec \"serve $name_2 $name\""],
        lacks: &["not converted"],
    },
    Row {
        name: "include_vars with its file under args in a file of tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    name: old\n  tasks:\n    - import_tasks: more.yml\n    - command: serve {{ name }}\n",
            ),
            (
                "more.yml",
                "- include_vars: {}\n  args:\n    file: site.yml\n- debug:\n    msg: hello\n",
            ),
            ("vars/site.yml", "name: new\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["    name_2: \"new\"\n", "exec \"serve $name_2\""],
        lacks: &["not converted", "import"],
    },
    Row {
        name: "a variable with the name of the fact in include_vars",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    ansible_os_family: Debian\n  tasks:\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n",
            ),
            ("vars/Debian.yml", "name: a\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: a variable of the playbook has the name of a fact of the system",
        ],
        lacks: &["match"],
    },
    Row {
        name: "every variable of include_vars was set before",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - set_fact:\n        name: one\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n",
            ),
            ("vars/Debian.yml", "name: a\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:5: not converted: a task set every variable of include_vars before"],
        lacks: &["match"],
    },
    Row {
        name: "include_vars with a tag",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: site.yml\n      tags: web\n    - command: serve {{ name }}\n",
            ),
            ("vars/site.yml", "name: a\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["values has no tags: every run has name, also one that leaves its tags out"],
        lacks: &["not converted"],
    },
    Row {
        name: "a secret in a file of include_vars",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: site.yml\n    - command: serve {{ name }}\n",
            ),
            (
                "vars/site.yml",
                "name: !vault |\n  $ANSIBLE_VAULT;1.1;AES256\n  00\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "the value of name is under !vault and is not converted: give it as the secret name",
        ],
        lacks: &[],
    },
    Row {
        name: "include_vars with a condition",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    name: b\n  tasks:\n    - include_vars: site.yml\n      when: ansible_os_family == 'Debian'\n    - command: \"serve {{ name }}\"\n    - command: \"open {{ port }}\"\n",
            ),
            ("vars/site.yml", "name: a\nport: 80\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "    name_2: \"a\" if system.os.family == \"debian\" else name\n",
            "    port: 80 if system.os.family == \"debian\" else null\n",
            "exec \"serve $name_2\"",
            "fail \"The variable port has no value\":\n    when: port is null\n\nexec \"open $(port ?? 0)\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a task fails where a variable has no value",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - set_fact: {tool: a, tools: [a, b]}\n      when: flag | bool\n    - command: one\n      when: [word == 'a', tool == 'b', word != 'c']\n    - command: \"two {{ item }}\"\n      loop: \"{{ tools }}\"\n      when: word == 'a'\n    - block:\n        - command: \"three {{ tool }}\"\n      when: word == 'b'\n    - command: four\n      notify: h\n  handlers:\n    - name: h\n      command: \"five {{ tool }}\"\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "fail \"The variable tool has no value\":\n    when: word == \"a\" and tool is null\n\nexec \"one\"",
            "fail \"The variable tools has no value\":\n    when: word == \"a\" and tools is null\n",
            "    each: item in tools ?? []\n",
            "fail \"The variable tool has no value\":\n    when: word == \"b\" and tool is null\n\nexec \"three $(tool ?? \"\")\"",
            "    fail \"The variable tool has no value\":\n        when: tool is null\n\n    exec \"five $(tool ?? \"\")\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a missing value that a step in front of the task cannot stand for",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - set_fact: {tool: a, tools: [a, b]}\n      when: flag | bool\n    - command: \"one {{ tool }}\"\n      ignore_errors: true\n    - command: two\n      when: word == 'a' or tool == 'b'\n    - command: \"three {{ item }} {{ tool }}\"\n      loop: \"{{ words }}\"\n    - command: \"four {{ word if word == 'a' else tool }}\"\n    - command: five\n      register: r\n      changed_when: tool in r.stdout\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: tool can be undefined there",
            "a.yml:7: not converted: tool can be undefined there",
            "a.yml:9: not converted: tool can be undefined there",
            "a.yml:11: not converted: tool can be undefined there",
            "a.yml:12: not converted: tool can be undefined there",
        ],
        lacks: &["has no value"],
    },
    Row {
        name: "a value of include_vars that reads a missing one",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: b.yml\n      when: ansible_os_family == 'Debian'\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n    - command: \"serve {{ dir }}\"\n",
            ),
            ("vars/b.yml", "version: \"8.2\"\n"),
            ("vars/Debian.yml", "dir: \"/etc/{{ version }}\"\n"),
            ("vars/RedHat.yml", "dir: /etc/php\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "        \"debian\": \"/etc/$version_var\" if version_var != null else null\n",
            "        \"redhat\": \"/etc/php\"\n",
            "fail \"The variable dir has no value\":\n    when: dir is null\n\nexec \"serve $(dir ?? \"\")\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "include_vars with the first file that exists",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ item }}\"\n      with_first_found:\n        - \"{{ ansible_distribution }}-{{ ansible_distribution_major_version }}.yml\"\n        - \"{{ ansible_distribution }}.yml\"\n        - \"{{ ansible_os_family }}.yml\"\n        - default.yml\n    - command: \"serve {{ name }}\"\n",
            ),
            ("vars/Debian-12.yml", "name: twelve\n"),
            ("vars/Debian-9.yml", "name: old\n"),
            ("vars/Ubuntu-18.yml", "name: old\n"),
            ("vars/Ubuntu.yml", "name: b\n"),
            ("vars/Debian.yml", "name: a\n"),
            ("vars/FreeBSD.yml", "name: f\n"),
            ("vars/default.yml", "name: z\n"),
            ("vars/other.yml", "name: o\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "    name: \"twelve\" if system.os.id == \"debian\" and (system.os.major ?? 0) == 12 else \"old\" if system.os.id == \"debian\" and (system.os.major ?? 0) == 9 or system.os.id == \"ubuntu\" and (system.os.major ?? 0) == 18 else \"a\" if system.os.id == \"debian\" else \"b\" if system.os.id == \"ubuntu\" else \"a\" if system.os.family == \"debian\" else \"z\"\n",
            "a.yml:3: note: these files are for no system that the converter knows, and are left out: FreeBSD.yml\n",
        ],
        lacks: &["not converted", "fail"],
    },
    Row {
        name: "include_vars that finds nothing, and one that keeps a tested value",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ item }}\"\n      with_first_found:\n        - files: [none.yml]\n          skip: true\n    - include_vars: x.yml\n      when: ansible_os_family == 'Debian'\n    - include_vars: y.yml\n      when: name is defined\n    - command: \"serve {{ name }}\"\n    - include_vars: x.yml\n      with_first_found:\n        - files: [none.yml]\n          skip: true\n",
            ),
            ("vars/x.yml", "name: a\n"),
            ("vars/y.yml", "name: b\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "    name: \"a\" if system.os.family == \"debian\" else null\n",
            "    name_2: \"b\" if name has value else name\n",
            "fail \"The variable name has no value\":\n    when: name_2 is null\n",
            "a.yml:12: not converted: the loop with_first_found is not converted",
        ],
        lacks: &["a.yml:3: not converted"],
    },
    Row {
        name: "first_found as a lookup, without a file for every system",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    name: b\n  tasks:\n    - include_vars: \"{{ lookup('first_found', params) }}\"\n      vars:\n        params:\n          files: [\"el-{{ ansible_distribution_version.split('.')[0] }}.yml\"]\n          paths: [vars]\n      when: ansible_os_family == 'RedHat'\n    - include_vars: \"{{ item }}\"\n      with_first_found:\n        - files: [\"{{ ansible_distribution }}-{{ ansible_distribution_release }}.yml\"]\n          skip: true\n    - command: \"serve {{ name }}\"\n",
            ),
            ("vars/el-10.yml", "name: ten\n"),
            ("vars/el-9.yml", "name: nine\n"),
            ("vars/Ubuntu-noble.yml", "name: noble\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "fail \"include_vars has no file for this system\":\n    when: system.os.family == \"redhat\" and (system.os.major ?? 0) not in [9, 10]\n",
            "    name_2: (\"ten\" if (system.os.major ?? 0) == 10 else \"nine\") if system.os.family == \"redhat\" else name\n",
            "    name_3: \"noble\" if system.os.id == \"ubuntu\" and (system.os.codename ?? \"\") == \"noble\" else name_2\n",
            "exec \"serve $name_3\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "include_vars with a version that the tools write differently",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ ansible_distribution }}-{{ ansible_distribution_version }}.yml\"\n      when: ansible_distribution == 'Ubuntu'\n    - include_vars: \"{{ ansible_distribution }}-{{ ansible_distribution_version }}.yml\"\n",
            ),
            ("vars/Ubuntu-24.04.yml", "name: a\n"),
            ("vars/Debian-12.5.yml", "name: b\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: Ansible and Runcil can have different versions for Debian-12.5.yml",
            "a.yml:5: not converted: Ansible and Runcil can have different versions for Debian-12.5.yml",
        ],
        lacks: &[],
    },
    Row {
        name: "forms of include_vars that are reported",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ item }}\"\n      with_first_found: [\"{{ name }}.yml\"]\n    - include_vars: \"{{ item }}\"\n      loop: [site.yml]\n    - include_vars:\n        dir: vars\n    - include_vars:\n        file: site.yml\n        name: settings\n    - include_vars: \"{{ ansible_distribution }}-{{ ansible_distribution_major_version }}.yml\"\n    - include_vars: none.yml\n    - include_vars: site.yml\n      ignore_errors: true\n    - include_vars: \"{{ lookup('first_found', files) }}\"\n",
            ),
            ("vars/site.yml", "name: a\n"),
            ("vars/Debian.yml", "name: a\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: the list of first_found is converted only with names of files that have facts",
            "a.yml:5: not converted: include_vars with a loop",
            "a.yml:7: not converted: include_vars",
            "a.yml:9: not converted: the option name of include_vars",
            "a.yml:12: not converted: include_vars finds no file in vars/ for a system",
            "a.yml:13: not converted: include_vars names none.yml, which is not in vars/",
            "a.yml:14: not converted: include_vars with ignore_errors",
            "a.yml:16: not converted: first_found is converted only with a list in the vars of the task",
        ],
        lacks: &["values:"],
    },
    // Modules.
    Row {
        name: "until keeps the failure of a command unless the condition rules it out",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      register: r\n      until: r.rc == 0 or 'already' in r.stdout\n    - command: b\n      register: r\n      until: r.rc == 0 and 'done' in r.stdout\n    - command: c\n      register: r\n      until: \"'done' in r.stdout\"\n    - command: d\n      register: r\n      until: r is succeeded or r.rc == 0\n    - command: e\n      register: r\n      until: [not r.failed, \"'done' in r.stdout\"]\n    - command: f\n      register: r\n      until: r.rc == 0\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"a\" as r:\n    when: not run.dryRun\n    policy:\n        attempts: 4\n        delay: 5s\n        failedWhen: result.failed or not (result.exitCode == 0 or contains(result.text, \"already\"))\n",
            "        failedWhen: not (result.exitCode == 0 and contains(result.text, \"done\"))\n",
            "        failedWhen: result.failed or not contains(result.text, \"done\")\n",
            "        failedWhen: result.failed and result.exitCode != 0\n",
            "        failedWhen: not (not result.failed and contains(result.text, \"done\"))\n",
            "exec \"f\"",
        ],
        lacks: &[],
    },
    Row {
        name: "until keeps the failure of a request unless the condition rules it out",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - uri: {url: \"http://a\", return_content: true}\n      register: r\n      until: r.status == 200 or 'up' in r.content\n    - uri: {url: \"http://b\", return_content: true}\n      register: r\n      until: r.status == 200 and 'up' in r.content\n    - uri: {url: \"http://c\", status_code: 204}\n      register: r\n      until: r.status == 200\n    - uri: {url: \"http://d\"}\n      register: r\n      until: r.status == 200\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "failedWhen: result.failed or not (result.statusCode == 200 or contains(result.body, \"up\"))",
            "failedWhen: not (result.statusCode == 200 and contains(result.body, \"up\"))",
            "failedWhen: result.failed or result.statusCode != 200",
        ],
        lacks: &[],
    },
    Row {
        name: "cache_valid_time refreshes the index",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - apt: {name: one, cache_valid_time: 3600}\n    - apt: {name: two, cache_valid_time: 3600, update_cache: false}\n    - apt: {name: three, cache_valid_time: 0}\n    - apt: {name: four, cache_valid_time: \"{{ valid | int }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "apt.refresh:\n    maxAge: 1h\n    policy:\n        changedWhen: false\n\npackage \"one\":\n    manager: apt.manager\n",
            "apt.refresh:\n    maxAge: 1h\n    policy:\n        changedWhen: false\n\npackage \"two\":\n    manager: apt.manager\n",
            "package \"three\":\n    manager: apt.manager\n\nexec [\"apt-mark\", \"manual\", \"--\", \"three\"]:\n    when: not run.dryRun\n    policy:\n        changedWhen: false\n\napt.refresh:\n    when: (valid) != 0\n    maxAge: (valid) * 1s\n",
            "package \"four\":\n    manager: apt.manager\n",
        ],
        lacks: &["refresh: true", "apt-get update"],
    },
    Row {
        name: "masked and no_block of systemd",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - systemd: {name: a, masked: false, enabled: true, state: started}\n    - systemd: {name: b, masked: true}\n    - systemd: {name: c, state: restarted, no_block: true}\n    - systemd: {name: d, state: restarted, no_block: false}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "systemd.mask \"a\":\n    masked: false",
            "service \"a\":",
            "systemd.mask \"b\":\n    masked: true",
            "a.yml:5: note: no_block is left out",
            "service.restart \"d\"",
        ],
        lacks: &["not converted", "a.yml:6"],
    },
    Row {
        name: "no partial systemd task with an ambiguous mask",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - systemd: {name: x, masked: true, state: started}\n    - systemd: {name: y, masked: true, enabled: true}\n    - systemd: {masked: false, daemon_reload: true}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: masked: true needs a stopped",
            "a.yml:4: not converted: masked: true needs a stopped",
            "a.yml:5: not converted: systemd without name",
        ],
        lacks: &[
            "systemd.mask ",
            "systemd.reload\n",
            "service \"x\"",
            "service \"y\"",
        ],
    },
    Row {
        name: "copy and get_url over a symbolic link",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - copy: {dest: /a, content: a, follow: true}\n    - copy: {dest: /b, content: b}\n    - copy: {dest: /c, content: c, follow: false}\n    - get_url: {url: \"http://d\", dest: /d, force: true}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:4: note: if dest is a symbolic link, the step writes the file behind it, and Ansible replaces the link",
            "file \"/a\"",
            "file \"/c\"",
        ],
        lacks: &["a.yml:3", "a.yml:5", "a.yml:6"],
    },
    Row {
        name: "backups use the converted destination",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {name: example}\n  tasks:\n    - copy: {dest: '/etc/{{ name }}', content: copy, backup: yes}\n    - template: {src: app.j2, dest: '/srv/{{ item }}', backup: yes}\n      loop: [one, two]\n    - copy: {dest: /var/fixed, content: fixed, backup: yes}\n    - copy: {dest: '/tmp/{{ name }}', content: plain, backup: no}\n",
            ),
            ("templates/app.j2", "template\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "backup: \"$(\"/etc/$name\").bak\"",
            "backup: \"$(\"/srv/$item\").bak\"",
            "backup: \"/var/fixed.bak\"",
        ],
        lacks: &["not converted", "/tmp/$name\").bak"],
    },
    Row {
        name: "get_url alone over a symbolic link",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - get_url: {url: \"http://d\", dest: /d}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:3: note: if dest is a symbolic link, the step writes the file behind it, and Ansible replaces the link",
        ],
        lacks: &[],
    },
    Row {
        name: "uri converts literal request header names",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {media: text/plain}
  tasks:
    - uri:
        url: https://example.invalid/status
        headers: {Accept: '{{ media }}', X-Trace: request}
    - uri: {url: https://example.invalid/status, headers: {}}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["Accept: media", "\"X-Trace\": \"request\""],
        lacks: &["not converted"],
    },
    Row {
        name: "uri sends JSON data with a media type",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {service: web}
  tasks:
    - uri:
        url: https://example.invalid/deploy
        method: POST
        body_format: json
        body: {name: '{{ service }}', replicas: 2, enabled: true}
    - uri:
        url: https://example.invalid/items
        method: PUT
        headers: {Accept: text/plain}
        body_format: json
        body: [web, db]
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "\"Content-Type\": \"application/json\"",
            "Accept: \"text/plain\"",
            "body: json({name: service, replicas: 2, enabled: true})",
            "body: json([\"web\", \"db\"])",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "uri keeps encoded JSON, an explicit media type and raw data",
        files: &[(
            "a.yml",
            r#"- hosts: all
  tasks:
    - uri:
        url: https://example.invalid/update
        method: PATCH
        headers: {content-TYPE: application/merge-patch+json}
        body_format: json
        body: '{"key": 3}'
    - uri: {url: https://example.invalid/raw, method: POST, body_format: raw, body: text}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "\"content-TYPE\": \"application/merge-patch+json\"",
            "body: \"{\\\"key\\\": 3}\"",
            "body: \"text\"",
        ],
        lacks: &["not converted", "application/json", "body: json("],
    },
    Row {
        name: "uri keeps empty JSON containers and distinguishes a string from a number",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {payload: {id: 42}}
  tasks:
    - uri: {url: https://example.invalid, method: POST, body_format: json, body: {}}
    - uri: {url: https://example.invalid, method: POST, body_format: json, body: []}
    - uri: {url: https://example.invalid, method: POST, body_format: json, body: '42'}
    - uri: {url: https://example.invalid, method: POST, body_format: json, body: 42}
    - uri: {url: https://example.invalid, method: POST, body_format: json, body: '{{ payload }}'}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "body: \"{}\"",
            "body: \"[]\"",
            "body: \"42\"",
            "body: json(42)",
            "body: json(payload)",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "uri checks scalar types at each role call before encoding JSON",
        files: &[
            ("roles/send/defaults/main.yml", "payload: text\n"),
            (
                "roles/send/tasks/main.yml",
                "- uri: {url: https://example.invalid, method: POST, body_format: json, body: '{{ payload }}'}\n",
            ),
            ("roles/wrap/defaults/main.yml", "item_id: text\n"),
            (
                "roles/wrap/tasks/main.yml",
                "- uri: {url: https://example.invalid, method: POST, body_format: json, body: {id: '{{ item_id }}'}}\n",
            ),
            (
                "p.yml",
                r#"- hosts: all
  roles:
    - {role: send, payload: 'true'}
    - {role: send, payload: true}
    - {role: wrap, item_id: '0042'}
    - {role: wrap, item_id: 42}
"#,
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "body: payload",
            "payload: \"true\"",
            "p.yml:4: not converted: the module send takes payload with another type",
            "body: json({id: item_id})",
            "item_id: \"0042\"",
            "p.yml:6: not converted: the module wrap takes item_id with another type",
        ],
        lacks: &[
            "payload: \"True\"",
            "item_id: \"42\"",
            "p.yml:3: not converted",
            "p.yml:5: not converted",
        ],
    },
    Row {
        name: "uri still reports unsupported formats, keys and a GET body",
        files: &[(
            "a.yml",
            r#"- hosts: all
  tasks:
    - uri: {url: https://example.invalid, method: POST, body_format: form-urlencoded, body: hi}
    - uri: {url: https://example.invalid, method: POST, body_format: json, body: {k: {1: hi}}}
    - uri: {url: https://example.invalid, method: POST, body_format: json, body: {'{{ k }}': x}}
    - uri: {url: https://example.invalid, body_format: json, body: text}
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: body_format",
            "a.yml:4: not converted: uri needs literal string keys",
            "a.yml:5: not converted: uri needs literal string keys",
            "a.yml:6: not converted: a body of GET",
        ],
        lacks: &["body: json("],
    },
    Row {
        name: "uri reports request header names it cannot resolve",
        files: &[(
            "a.yml",
            r#"- hosts: all
  tasks:
    - uri:
        url: https://example.invalid/status
        headers: {'{{ header_name }}': value}
    - uri:
        url: https://example.invalid/status
        headers: '{{ headers }}'
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: uri headers need literal header names",
            "a.yml:6: not converted: uri headers need a mapping with literal names",
        ],
        lacks: &[],
    },
    Row {
        name: "a block with delegate_to localhost",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - delegate_to: localhost\n      block:\n        - command: one\n        - debug: msg=two\n        - name: inner\n          block:\n            - command: three\n          rescue:\n            - command: four\n    - command: five\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "local.exec \"one\"",
            "\nmessage \"two\"",
            "local.exec \"three\"",
            "local.exec \"four\"",
            "\nexec \"five\"",
        ],
        lacks: &[],
    },
    Row {
        name: "what a block with delegate_to does not reach",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - delegate_to: localhost\n      block:\n        - import_tasks: one.yml\n        - command: two\n          become: true\n    - delegate_to: other\n      block:\n        - command: three\n",
            ),
            ("one.yml", "- command: one\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: delegate_to of the block around import_tasks is not converted: write it on the tasks",
            "a.yml:6: not converted: delegate_to localhost with become is not converted",
            "a.yml:8: not converted: delegate_to is converted only with localhost",
        ],
        lacks: &["exec \"three\""],
    },
    Row {
        name: "a role that depends on another role makes the output a project",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            ("roles/web/meta/main.yml", "dependencies: [common]\n"),
            ("roles/web/tasks/main.yml", "- command: web\n"),
            ("roles/common/tasks/main.yml", "- command: common\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "import \"../common/common.rcl\" as common",
            "\nlanguage: 1\n",
        ],
        lacks: &[],
    },
    Row {
        name: "roles that import nothing make no project",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            ("roles/web/tasks/main.yml", "- command: web\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[],
        lacks: &["language: 1"],
    },
    // Defaults.
    Row {
        name: "defaults that read other variables",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            (
                "roles/web/defaults/main.yml",
                "root: /srv\nlogs: \"{{ root }}/logs\"\nname: \"{{ __name }}\"\nunused: 1\n",
            ),
            ("roles/web/vars/main.yml", "__name: web\n"),
            (
                "roles/web/tasks/main.yml",
                "- command: serve {{ logs }} {{ name }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "param logs: string = \"$root/logs\"",
            "roles/web/defaults/main.yml:3: not converted: the value of name is not converted (__name is a value of roles/web/vars/main.yml",
            "roles/web/defaults/main.yml:4: note: no file of the role reads the default unused",
        ],
        lacks: &["param unused"],
    },
    Row {
        name: "the vars of a role win over its defaults",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            ("roles/web/defaults/main.yml", "root: /srv\n"),
            (
                "roles/web/vars/main.yml",
                "logs: \"{{ root }}/logs\"\nroot: /var/www\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: serve {{ logs }} {{ root }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "values:\n    root: \"/var/www\"\n    logs: \"$root/logs\"",
            "roles/web/defaults/main.yml:1: note: the vars of the role set root too, and win",
        ],
        lacks: &["param root", "root_2"],
    },
    Row {
        name: "a task sets a variable that a default reads",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            (
                "roles/web/defaults/main.yml",
                "root: /srv\nlogs: \"{{ root }}/logs\"\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- set_fact:\n    root: /data\n- command: serve {{ logs }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "roles/web/tasks/main.yml:3: not converted: the default of logs reads a variable that a task sets again",
        ],
        lacks: &[],
    },
    Row {
        name: "a secret of a role",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            (
                "roles/web/defaults/main.yml",
                "key: !vault |\n  $ANSIBLE_VAULT;1.1;AES256\n  3132\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- copy: {dest: /etc/key, content: \"{{ key }}\"}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "roles/web/defaults/main.yml:1: not converted: the value of key is under !vault",
            "using:\n        key: key",
        ],
        lacks: &["$ANSIBLE_VAULT"],
    },
    // Handlers.
    Row {
        name: "a role and a play with different handlers of one name",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [web]\n  handlers:\n    - name: again\n      command: a\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: again\n  command: b\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: serve\n  notify: again\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:2: not converted: the handler \"again\" of the role web has another meaning"],
        lacks: &[],
    },
    Row {
        name: "a topic that handlers of two roles listen to",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [app, web]\n"),
            (
                "roles/app/handlers/main.yml",
                "- name: restart app\n  command: app\n  listen: config changed\n",
            ),
            ("roles/app/tasks/main.yml", "- command: serve\n"),
            (
                "roles/web/handlers/main.yml",
                "- name: restart web\n  command: web\n  listen: [config changed, web changed]\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: configure\n  notify: config changed\n- command: serve\n  notify: web changed\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "roles/web/tasks/main.yml:1: not converted: \"config changed\" notifies the handler \"restart app\" of the role app",
            "    notify: restart_web",
        ],
        lacks: &["main.yml:3"],
    },
    Row {
        name: "topics and names that a play and a role share",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [app]\n  tasks:\n    - command: one\n      notify: config changed\n    - command: two\n      notify: restart app\n    - command: three\n      notify: again\n  handlers:\n    - name: again\n      command: again\n      listen: [config changed, app changed]\n",
            ),
            (
                "roles/app/handlers/main.yml",
                "- name: restart app\n  command: app\n  listen: config changed\n",
            ),
            (
                "roles/app/tasks/main.yml",
                "- command: serve\n  notify: app changed\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: \"config changed\" notifies the handler \"restart app\" of the role app",
            "a.yml:6: not converted: \"restart app\" notifies the handler \"restart app\" of the role app",
            "roles/app/tasks/main.yml:1: not converted: \"app changed\" notifies the handler \"again\" of the play",
            "    notify: again",
        ],
        lacks: &[],
    },
    Row {
        name: "a topic of a role that a role depends on or includes, or of an imported file",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            ("roles/web/meta/main.yml", "dependencies: [base]\n"),
            (
                "roles/web/tasks/main.yml",
                "- include_role: {name: log}\n- command: one\n  notify: base changed\n- command: two\n  notify: log changed\n- command: three\n  notify: web changed\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- import_tasks: more.yml\n- name: restart web\n  command: web\n  listen: [base changed, log changed, web changed]\n",
            ),
            (
                "roles/web/handlers/more.yml",
                "- name: reload web\n  command: reload\n  listen: web changed\n",
            ),
            (
                "roles/base/handlers/main.yml",
                "- name: restart base\n  command: base\n  listen: base changed\n",
            ),
            ("roles/base/tasks/main.yml", "- command: base\n"),
            (
                "roles/log/handlers/main.yml",
                "- name: restart log\n  command: log\n  listen: log changed\n",
            ),
            ("roles/log/tasks/main.yml", "- command: log\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "roles/web/tasks/main.yml:2: not converted: \"base changed\" notifies the handler \"restart base\" of the role base",
            "roles/web/tasks/main.yml:4: not converted: \"log changed\" notifies the handler \"restart log\" of the role log",
            "roles/web/tasks/main.yml:6: not converted: \"web changed\" notifies the handler \"reload web\" of the file roles/web/handlers/more.yml",
        ],
        lacks: &[],
    },
    Row {
        name: "a role that notifies a topic, in plays with other roles",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [web]\n- hosts: all\n  roles: [web, app]\n",
            ),
            (
                "roles/app/handlers/main.yml",
                "- name: restart app\n  command: app\n  listen: config changed\n",
            ),
            ("roles/app/tasks/main.yml", "- command: serve\n"),
            (
                "roles/web/handlers/main.yml",
                "- name: restart web\n  command: web\n  listen: config changed\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: configure\n  notify: config changed\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "    notify: restart_web",
            "a.yml:4: not converted: a task of web: \"config changed\" notifies the handler \"restart app\" of the role app",
        ],
        lacks: &["main.yml:1: not converted"],
    },
    Row {
        name: "a loop with ignore_errors notifies a handler",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: \"{{ item }}\"\n      loop: [a, b]\n      ignore_errors: true\n      notify: again\n    - command: c\n      ignore_errors: true\n      notify: again\n  handlers:\n    - name: again\n      command: again\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "operation runItems:",
            "maxFailures: 3",
            "policy.allowFail: true",
            "notify: again",
        ],
        lacks: &["a changed item notifies", "a.yml:7"],
    },
    Row {
        name: "a notified task passes exactly the inputs of the loop to its operation",
        files: &[
            (
                "a.yml",
                r#"
- hosts: localhost
  connection: local
  gather_facts: false
  vars:
    letters: [a, b, a]
    go: true
    runItems: project
    unused: diagnostic
  tasks:
    - command: /bin/echo fact
      register: observed
      changed_when: false
    - name: Compute {{ letters[pos] }}
      copy:
        dest: "{{ out }}/{{ runItems }}-{{ pos }}"
        content: |
          {{ letters[pos] }}
          {{ row }}
          unused and observed are literal text
        mode: "0600"
      vars:
        row: "{{ runItems }}!"
      loop: "{{ range(letters | length) | list }}"
      loop_control:
        loop_var: pos
      when: go
      tags: [one]
      notify: [reload, inspect]
    - name: Export {{ item }}
      template:
        src: line.j2
        dest: "{{ out }}/record-{{ item }}"
        mode: "0644"
      loop: "{{ letters }}"
      become: true
      notify: inspect
  handlers:
    - name: reload
      copy: {dest: "{{ out }}/reloaded", content: yes1, mode: "0600"}
    - name: inspect
      copy: {dest: "{{ out }}/inspected", content: yes2, mode: "0600"}
"#,
            ),
            ("line.j2", "{{ item }} for {{ runItems }}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "operation runItems_2:\n    param go: bool\n    param letters: list[string]\n    param out: string\n    param runItems: string",
            "each: pos, element in letters\n        maxFailures: len(letters) + 1",
            "unused and observed are literal text",
            "@tags(one)\nrunItems_2:",
            "notify: [reload, inspect]",
            "operation runItems_3:",
            "content: render(line, item: item, runItems: runItems)",
            "sudo.runItems_3:",
        ],
        lacks: &[
            "param unused:",
            "param observed:",
            "param pos:",
            "param element:",
            "sudo.file ",
        ],
    },
    // Results of loops and of failures that a task ignores.
    Row {
        name: "the result of a loop with ignore_errors",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars: {i: 1}\n  tasks:\n    - command: \"{{ item }}\"\n      loop: [a, b]\n      register: r\n      ignore_errors: true\n    - {command: failed, when: r is failed}\n    - {command: field, when: r.failed}\n    - {command: succeeded, when: r is succeeded}\n    - {command: not failed, when: r is not failed}\n    - {command: changed, when: r is changed}\n    - {command: skipped, when: r is skipped}\n    - {command: not skipped, when: r is not skipped}\n    - {command: \"{{ i }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"failed\":\n    when: len([i_2 for i_2 in r.iterations when i_2.failed]) > 0\n",
            "exec \"field\":\n    when: len([i_2 for i_2 in r.iterations when i_2.failed]) > 0\n",
            "exec \"succeeded\":\n    when: len([i_2 for i_2 in r.iterations when i_2.failed]) == 0\n",
            "exec \"not failed\":\n    when: len([i_2 for i_2 in r.iterations when i_2.failed]) == 0\n",
            "exec \"changed\":\n    when: len([i_2 for i_2 in r.iterations when i_2.exitCode has value]) > 0\n",
            "exec \"skipped\":\n    when: r.skipped or len(r.iterations) == 0\n",
            "exec \"not skipped\":\n    when: not r.skipped and len(r.iterations) > 0\n",
        ],
        lacks: &["when: r.failed"],
    },
    Row {
        name: "the result of a loop without ignore_errors",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: \"{{ item }}\"\n      loop: [a, b]\n      register: r\n    - {command: failed, when: r is failed}\n    - {command: changed, when: r is changed}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "maxFailures: 3",
            "exec \"failed\":\n    when: r.failed\n",
            "when: r.changed == true\n",
        ],
        lacks: &[
            "a loop ends at the first item",
            "policy.allowFail:",
            "r.iterations",
        ],
    },
    Row {
        name: "changed of a command that may fail",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - {command: a, register: r, ignore_errors: true}\n    - {command: one, when: r is changed}\n    - {command: two, when: not r.changed}\n    - {command: b, register: s, ignore_errors: true, changed_when: false}\n    - {command: three, when: s is changed}\n    - {command: c, register: t, ignore_errors: true, changed_when: t.rc == 1}\n    - {command: four, when: t is changed}\n    - {file: {path: /d, state: directory}, register: u, ignore_errors: true}\n    - {command: five, when: u is changed}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "exec \"one\":\n    when: r.exitCode has value\n",
            "exec \"two\":\n    when: not r.exitCode has value\n",
            "exec \"three\":\n    when: s.changed == true\n",
            "a.yml:9: not converted: changed of a task with ignore_errors and changed_when",
            "exec \"five\":\n    when: u.changed == true\n",
        ],
        lacks: &[],
    },
    // Files of tasks.
    Row {
        name: "files of tasks become modules",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {port: 80}\n  tasks:\n    - name: Set up\n      include_tasks: tasks/setup.yml\n      when: with_setup\n    - import_tasks: tasks/empty.yml\n",
            ),
            (
                "tasks/setup.yml",
                "- command: serve {{ port }} {{ name }}\n",
            ),
            ("tasks/empty.yml", "# nothing\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "import \"./setup.rcl\" as setup",
            "title: \"Set up\"",
            "forward params",
            "port: port",
        ],
        lacks: &["empty"],
    },
    Row {
        name: "a file whose results other tasks read stands in the scenario",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - import_tasks: look.yml\n    - command: serve\n      when: found.stat.exists\n",
            ),
            ("look.yml", "- include_tasks: deeper.yml\n"),
            ("deeper.yml", "- stat: {path: /srv}\n  register: found\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["fs.stat \"/srv\" as found", "when: found.output has value"],
        lacks: &["import \""],
    },
    Row {
        name: "a loop over a file with a name of its own",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_tasks: site.yml\n      loop: [a, b]\n      loop_control: {loop_var: site, label: \"{{ site }}\"}\n",
            ),
            ("site.yml", "- command: serve {{ site }}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["each: site in [\"a\", \"b\"]", "param site: string"],
        lacks: &[],
    },
    Row {
        name: "a loop over a file that needs the scenario",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_tasks: site.yml\n      loop: [a, b]\n  handlers:\n    - name: again\n      command: again\n",
            ),
            ("site.yml", "- command: serve {{ item }}\n  notify: again\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: a loop over site.yml is not converted: a task notifies a handler",
        ],
        lacks: &[],
    },
    Row {
        name: "an include whose file the system chooses",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - name: Install\n      include_tasks: \"setup-{{ ansible_os_family }}.yml\"\n    - include_tasks: \"{{ item }}\"\n      with_first_found:\n        - \"tune-{{ ansible_distribution | lower }}.yml\"\n        - \"tune-{{ ansible_os_family | lower }}.yml\"\n        - tune.yml\n      when: tuned\n",
            ),
            ("setup-Debian.yml", "- command: apt\n"),
            ("setup-RedHat.yml", "- command: dnf\n"),
            ("setup-Gentoo.yml", "- command: emerge\n"),
            ("tune-ubuntu.yml", "- command: ubuntu\n"),
            ("tune-debian.yml", "- command: debian\n"),
            ("tune.yml", "- command: other\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "setup_Debian:\n    title: \"Install\"\n    when: system.os.family == \"debian\"\n",
            "setup_RedHat:\n    title: \"Install\"\n    when: system.os.family == \"redhat\"\n",
            "fail \"include_tasks has no file for this system\":\n    when: system.os.family not in [\"debian\", \"redhat\"]\n",
            "a.yml:3: note: these files are for no system that the converter knows, and are left out: setup-Gentoo.yml\n",
            "tune_ubuntu:\n    when: tuned and system.os.id == \"ubuntu\"\n",
            "tune_debian:\n    when: tuned and system.os.family == \"debian\" and system.os.id not in [\"debian\", \"ubuntu\"]\n",
            "tune:\n    when: tuned and system.os.family != \"debian\"\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "an include that the system chooses in its other places",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    data:\n      - include_tasks: \"{{ ansible_os_family }}.yml\"\n  tasks:\n    - include_tasks: tasks/more.yml\n    - include_tasks: \"{{ item }}\"\n      with_first_found:\n        - files: [none.yml]\n          skip: true\n    - include_tasks: \"{{ ansible_os_family }}.yml\"\n      when: enabled\n      vars: {enabled: false}\n    - include_tasks: \"loop-{{ ansible_os_family }}.yml\"\n      loop: [a, b]\n      loop_control: {loop_var: site}\n    - include_tasks: \"{{ picked }}\"\n      with_first_found: [picked.yml]\n      loop_control: {loop_var: picked}\n    - command: change\n      notify: setup\n  handlers:\n    - name: setup\n      include_tasks: \"{{ ansible_os_family }}.yml\"\n",
            ),
            (
                "tasks/more.yml",
                "- include_tasks: \"{{ item }}\"\n  with_first_found: [\"near-{{ ansible_os_family }}.yml\", fallback.yml]\n",
            ),
            ("near-Debian.yml", "- command: near\n"),
            ("tasks/fallback.yml", "- command: fallback\n"),
            ("Debian.yml", "- command: debian\n"),
            ("loop-Debian.yml", "- command: \"open {{ site }}\"\n"),
            ("picked.yml", "- command: \"cat {{ picked }}\"\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "near_Debian:\n    when: system.os.family == \"debian\"\n",
            "fallback:\n    when: system.os.family != \"debian\"\n",
            "    each: site in [\"a\", \"b\"]\n",
            "a.yml:17: not converted: the loop with_first_found is not converted",
            "a.yml:23: not converted: include_tasks with a computed name",
        ],
        lacks: &[
            "a.yml:7: not converted",
            "param enabled",
            "param site: string\n\nfacts",
        ],
    },
    Row {
        name: "keys that facts of the system choose",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    _tools:\n      default: [vim]\n      Debian: [nano]\n      Debian-12: [ed]\n      Debian-n/a: [joe]\n    tools: \"{{ _tools[ansible_os_family ~ '-' ~ ansible_distribution_major_version] | default(_tools[ansible_facts['os_family']] | default(_tools['default'])) }}\"\n    ports: {RedHat: 80, Debian: 81}\n    port: \"{{ ports[ansible_os_family] }}\"\n    name: Debian\n  tasks:\n    - package: {name: \"{{ tools }}\"}\n    - command: \"echo {{ ports[name] }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "tools: tools_2[\"Debian-12\"] if system.os.family == \"debian\" and (system.os.major ?? 0) == 12 else tools_2.Debian if system.os.family == \"debian\" else tools_2.default\n",
            "a.yml:8: note: these keys are for no system that the converter knows, and are left out: Debian-n/a",
            "a.yml:10: not converted: the value of port is not converted (the key for this system can be undefined",
            "a.yml:14: not converted: a computed index is not converted",
        ],
        lacks: &["a.yml:8: not converted", "left out: Debian, "],
    },
    Row {
        name: "the filter comment",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {name: a, text: \"{{ 'a\\n\\nb' | comment('cblock') }}\"}\n  tasks:\n    - template: {src: t.j2, dest: /etc/t}\n    - command: \"a {{ who | comment }}\"\n    - command: \"a {{ 'x' | comment('html') }}\"\n    - command: \"a {{ 'x' | comment(newline='-') }}\"\n    - command: b\n      when: name is regex('a$')\n",
            ),
            (
                "templates/t.j2",
                "{{ ansible_managed | comment }}\n{{ ansible_managed | comment(decoration='; ', postfix='') }}\nx\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "    text: |-\n        /*\n         *\n         * a\n         *\n         * b\n         *\n         */\n",
            "a.yml:5: not converted: the filter comment is converted only for a text that the input gives",
            "a.yml:6: not converted: the filter comment has no style html",
            "a.yml:7: not converted: newline of the filter comment is not converted",
            "a.yml:8: note: $ in a pattern is the end of the text",
        ],
        lacks: &["a.yml:4: not converted"],
    },
    Row {
        name: "an include that sets the variable of its own condition",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {macs: '', kex: ''}\n  tasks:\n    - include_tasks: macs.yml\n      when: not macs\n    - import_tasks: kex.yml\n      when: not kex\n    - command: \"a {{ macs }}\"\n",
            ),
            (
                "macs.yml",
                "- set_fact: {macs: one}\n- set_fact: {macs: two}\n  when: ansible_os_family == 'Debian'\n",
            ),
            ("kex.yml", "- set_fact: {kex: one}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "    macs_2: \"one\" if macs == \"\" else macs\n",
            "    macs_3: \"two\" if macs == \"\" and system.os.family == \"debian\" else macs_2\n",
            "kex.yml:1: not converted: set_fact sets kex, which the condition of an enclosing block reads",
        ],
        lacks: &["macs.yml:1: not converted", "macs.yml:2: not converted"],
    },
    Row {
        name: "defaults of a role that read facts",
        files: &[
            (
                "site.yml",
                "- hosts: all\n  vars: {fast: true}\n  roles:\n    - {role: r, dist: other, hosts2: [{name: a, alias: b}]}\n",
            ),
            (
                "roles/r/defaults/main.yml",
                "base: http://a\n# The name of the system.\ndist: \"{{ ansible_architecture }}\"\nurl: \"{{ base }}/{{ dist }}\"\nhosts2: \"{{ [{'name': ansible_hostname}] }}\"\nfast: \"{{ ansible_distribution == 'Alpine' }}\"\nplain: \"{{ base }}/x\"\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- debug: {msg: \"{{ item.alias | default('') }}\"}\n  loop: \"{{ hosts2 }}\"\n- debug: {msg: \"{{ url }} {{ plain }}\"}\n  when: fast\n",
            ),
        ],
        paths: &["site.yml"],
        status: 0,
        has: &[
            "## The name of the system.\nparam dist: string? = null\nparam url: string? = null\nparam hosts2: list[Hosts2]? = null\nparam fast: bool? = null\nparam plain: string = \"$base/x\"\n",
            "    dist_2: dist ?? system.machine\n    url_2: url ?? \"$base/$dist_2\"\n    hosts2_2: hosts2 ?? [{name: split(system.hostname, \".\")[0]}]\n    fast_2: fast ?? system.os.id == \"alpine\"\n",
            "    name: string\n    alias?: string\n",
            "    dist: \"other\"\n    hosts2: [{name: \"a\", alias: \"b\"}]\n    fast: fast\n",
        ],
        lacks: &[],
    },
    Row {
        name: "keys that the data of a role does not have",
        files: &[
            (
                "site.yml",
                "- hosts: all\n  vars:\n    app: {name: shop}\n  roles:\n    - r\n  tasks:\n    - debug: {msg: \"{{ app.port | default(80) }}\"}\n    - command: a\n      when: app.port is defined\n",
            ),
            (
                "roles/r/defaults/main.yml",
                "vhosts:\n  - name: local.dev\n    root: /srv\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- debug: {msg: \"{{ item.name }} {{ item.alias | default('none') }}\"}\n  loop: \"{{ vhosts }}\"\n- debug: {msg: \"{{ item.admin }}\"}\n  loop: \"{{ vhosts }}\"\n  when: item.admin is defined\n",
            ),
        ],
        paths: &["site.yml"],
        status: 0,
        has: &[
            "    root: string\n    alias?: string\n    admin?: string\n",
            "message \"$(item.name) $(item.alias ?? \"none\")\":\n",
            "message \"80\"\n",
            "exec \"a\":\n    when: false\n",
        ],
        lacks: &[],
    },
    Row {
        name: "keys that are not strings",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    a: {7: x, '8': y}\n    b: \"{{ a[ansible_distribution_major_version] | default('none') }}\"\n    c: \"{{ a['7'] }}\"\n    d: \"{{ a['8'] }}\"\n  tasks:\n    - command: \"echo {{ b }} {{ c }} {{ d }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "    b: a[\"8\"] if (system.os.major ?? 0) == 8 else \"none\"\n",
            "    d: a[\"8\"]\n",
            "a.yml:4: note: these keys are left out, because they are not strings and a fact is one, so Ansible does not find them: 7",
            "a.yml:5: not converted: the value of c is not converted (the key 7 of the mapping is not a string",
        ],
        lacks: &[],
    },
    Row {
        name: "versions that Ansible compares in another way",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      when: tool is version('1.2', '>=')\n    - command: b\n      when: tool is version('1.2', '>')\n    - command: c\n      when: tool is version('1.0', '>=')\n    - command: d\n      when: tool is version('1.05', '<')\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:5: note: 1.2 and 1.2.0 are one version",
            "a.yml:7: note: 1.2 and 1.2.0 are one version",
            "a.yml:3: note: a version that has other characters",
        ],
        lacks: &["a.yml:3: note: 1.2", "a.yml:9: note: 1.2"],
    },
    Row {
        name: "sources with a computed name",
        files: &[
            (
                "roles/web/tasks/main.yml",
                "- template: {src: \"{{ web_template }}\", dest: /etc/web.conf, mode: \"0644\"}\n  register: written\n- template: {src: \"{{ item }}.j2\", dest: \"/etc/{{ item }}\", mode: \"0644\"}\n  with_items: [one, two]\n  when: item != skipped\n- copy: {src: \"sub/{{ part.src }}\", dest: \"/etc/{{ part.dest | upper }}\", mode: \"{{ part.mode }}\"}\n  loop:\n    - {src: a.txt, dest: a, mode: \"0600\"}\n    - {src: b.txt, dest: b, mode: \"0644\"}\n  loop_control: {loop_var: part}\n- template: {src: \"for-{{ ansible_os_family }}.j2\", dest: /etc/family, mode: \"0644\"}\n- template: {src: \"{{ item }}.j2\", dest: \"/etc/{{ item }}\", mode: \"0644\"}\n  with_items: [one, two]\n  register: both\n- template: {src: \"{{ web_other }}\", dest: /etc/other, mode: \"0644\"}\n",
            ),
            (
                "roles/web/defaults/main.yml",
                "web_template: web.conf.j2\nweb_name: site\nweb_port: 80\n",
            ),
            ("roles/web/templates/web.conf.j2", "name {{ web_name }}\n"),
            (
                "roles/web/templates/one.j2",
                "{% if web_port > 80 %}\nhigh\n{% endif %}\n",
            ),
            ("roles/web/templates/two.j2", "two\n"),
            ("roles/web/templates/for-Debian.j2", "deb\n"),
            ("roles/web/files/sub/a.txt", "a\n"),
            ("roles/web/files/sub/b.txt", "b\n"),
        ],
        paths: &["roles/web"],
        status: 1,
        has: &[
            "fail \"web_template names a file that the converted playbook does not have\":\n    when: web_template != \"web.conf.j2\"\n",
            "file \"/etc/web.conf\" as written:\n    content: render(web_conf, web_name: web_name)\n",
            "file \"/etc/one\":\n    when: \"one\" != skipped\n    content: render(one, web_port: web_port)\n",
            "file \"/etc/two\":\n    when: \"two\" != skipped\n",
            "file \"/etc/$(upper(\"a\"))\":\n    content: @embed(\"./files/sub/a.txt\")\n    mode: 0o600\n",
            "content: @embed(\"./files/sub/b.txt\")\n    mode: 0o644\n",
            "file \"/etc/family\":\n    when: system.os.family == \"debian\"\n",
            "fail \"template has no file for this system\":\n    when: system.os.family != \"debian\"\n",
            "main.yml:3: note: a loop ends at the first item that fails",
            "file \"/etc/one\" as both:\n    content: render(one, web_port: web_port)\n",
            "file \"/etc/two\" as both_2:\n    content: @embed(\"./files/two\")\n",
            "main.yml:15: not converted: a src that is not literal is not converted",
        ],
        lacks: &[
            "main.yml:12: not converted:",
            "param item",
            "param part",
            ".dest",
        ],
    },
    Row {
        name: "tasks that check mode performs too",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: cat /etc/hostname\n      register: name\n      changed_when: false\n      check_mode: false\n    - shell: \"cat /etc/hosts | wc -l\"\n      register: lines\n      check_mode: no\n    - debug: {msg: \"{{ name.stdout }} {{ lines.stdout }}\"}\n      when: lines.changed\n      check_mode: false\n    - stat: {path: /etc/passwd}\n      check_mode: false\n    - file: {path: /srv/www, state: directory, mode: \"0755\"}\n      check_mode: false\n      ignore_errors: \"{{ ansible_check_mode }}\"\n    - command: real\n      when: not ansible_check_mode\n    - command: dry\n      when: ansible_check_mode\n    - command: never\n      check_mode: true\n    - command: asked\n      check_mode: \"{{ ask }}\"\n    - block:\n        - command: inside\n      check_mode: false\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "exec \"cat /etc/hostname\" as name:\n    readOnly: true\n\nsh",
            "as lines:\n    policy:\n        changedWhen: true\n",
            "a.yml:7: note: a dry run leaves sh out",
            "a.yml:15: note: a dry run leaves directory out",
            "allowFail: run.dryRun",
            "exec \"real\":\n    when: not run.dryRun\n",
            "exec \"dry\":\n    when: run.dryRun\n",
            "a.yml:22: not converted: check_mode is converted only with false",
            "a.yml:24: not converted: check_mode is converted only with false",
            "a.yml:26: not converted: the keyword check_mode is not converted",
        ],
        lacks: &[
            "ansible_check_mode is false",
            "allowFail: true",
            "a.yml:13: note",
            "leaves message out",
        ],
    },
    Row {
        name: "includes that are reported",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_tasks: \"{{ os }}.yml\"\n    - include_tasks: missing.yml\n    - include_tasks: self.yml\n      register: r\n    - include_tasks: self.yml\n      become: true\n    - include_tasks: {file: self.yml, apply: {become: true}}\n    - import_tasks: self.yml\n      loop: [1]\n    - include_role: {name: web, tasks_from: other}\n    - include_tasks: self.yml\n",
            ),
            ("self.yml", "- include_tasks: self.yml\n"),
            ("roles/web/tasks/main.yml", "- command: serve\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: include_tasks with a computed name",
            "a.yml:4: not converted: the file missing.yml is not next to a.yml",
            "a.yml:5: not converted: register on include_tasks",
            "a.yml:7: not converted: become on include_tasks",
            "a.yml:9: not converted: apply is converted only with the tags that the include_tasks has itself",
            "a.yml:10: not converted: Ansible does not accept a loop on import_tasks",
            "a.yml:12: not converted: tasks_from is not converted",
            "self.yml:1: not converted: the file self.yml includes itself",
        ],
        lacks: &[],
    },
    Row {
        name: "a file and its include set the same variable",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_tasks: b.yml\n      vars: {port: 1}\n",
            ),
            (
                "b.yml",
                "- set_fact: {port: 2}\n- command: serve {{ port }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: port is given to b and also set by a task"],
        lacks: &[],
    },
    Row {
        name: "the loops over an empty list say what it holds",
        files: &[
            ("a.yml", "- hosts: all\n  roles: [web]\n"),
            (
                "roles/web/defaults/main.yml",
                "# The sites.\nweb_sites: []\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- include_tasks: site.yml\n  loop: \"{{ web_sites }}\"\n  loop_control: {loop_var: site}\n",
            ),
            (
                "roles/web/tasks/site.yml",
                "- file:\n    path: \"/srv/{{ site.name }}\"\n    state: directory\n    owner: \"{{ site.owner | default(omit) }}\"\n  when: site.state | default('on') == 'on'\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "param web_sites: list[WebSite] = []",
            "name: string",
            "state?: string",
            "when: (site.state ?? \"on\") == \"on\"",
        ],
        lacks: &[],
    },
    // Tags of roles, of imports and of includes.
    Row {
        name: "the tags of a role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles:\n    - role: web\n      tags: [web, site]\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: install\n- command: configure\n  when: ansible_os_family == \"Debian\"\n  tags: config\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "@tags(web, site)\nweb\n",
            "\nexec \"install\"",
            "@tags(config)\nexec \"configure\"",
            "@tags(always)\nfacts as system",
        ],
        lacks: &[],
    },
    Row {
        name: "a role with never under other tags",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles:\n    - role: web\n      tags: web\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: serve\n- command: wipe\n  tags: [never, wipe]\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: a task of web has the tag never, and web selects it too in Ansible",
            "@tags(web)\nweb\n",
            "@tags(never, wipe)\nexec \"wipe\"",
        ],
        lacks: &[],
    },
    Row {
        name: "a role under never with a tag of its own",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles:\n    - role: web\n      tags: [never, wipe]\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: serve\n- command: wipe\n  tags: disk\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: a tag of a task in web does not open the module",
            "@tags(never, wipe)\nweb\n",
        ],
        lacks: &[],
    },
    Row {
        name: "the facts of a role with tags under one without",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [web]\n  tasks:\n    - command: /bin/true\n      when: ansible_os_family == \"Debian\"\n",
            ),
            ("roles/web/tasks/main.yml", "- command: serve\n  tags: x\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["@tags(always)\nfacts as system", "@tags(x)\nexec \"serve\""],
        lacks: &[],
    },
    Row {
        name: "a role that is not converted keeps its tags",
        files: &[(
            "a.yml",
            "- hosts: all\n  roles:\n    - role: gone\n      tags: [never, wipe]\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["@tags(never, wipe)\nfail \"Not converted: the role gone"],
        lacks: &[],
    },
    Row {
        name: "the tags of an import of tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - import_tasks: more.yml\n      tags: more\n",
            ),
            ("more.yml", "- command: one\n- command: two\n  tags: two\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "@tags(more)\nmore\n",
            "\nexec \"one\"",
            "@tags(two)\nexec \"two\"",
        ],
        lacks: &[],
    },
    Row {
        name: "an import of tasks with never stands in the scenario",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - import_tasks: more.yml\n      tags: [never, more]\n",
            ),
            ("more.yml", "- command: one\n- command: two\n  tags: two\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "@tags(never, more)\nexec \"one\"",
            "@tags(two, never, more)\nexec \"two\"",
        ],
        lacks: &["import \"./more.rcl\""],
    },
    Row {
        name: "an import with tags of a task with never",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - import_tasks: more.yml\n      tags: more\n",
            ),
            (
                "more.yml",
                "- command: one\n- command: two\n  tags: [never, two]\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "@tags(more)\nexec \"one\"",
            "@tags(never, two, more)\nexec \"two\"",
        ],
        lacks: &[],
    },
    Row {
        name: "the tags of an include of tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_tasks: more.yml\n      tags: more\n",
            ),
            ("more.yml", "- command: one\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: Ansible gives these tags to the include and not to its tasks",
            "@tags(more)\nmore\n",
        ],
        lacks: &["fail"],
    },
    Row {
        name: "an include that applies its tags",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_tasks:\n        file: more.yml\n        apply:\n          tags: [b, a]\n      tags: [a, b]\n",
            ),
            ("more.yml", "- command: one\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["@tags(a, b)\nmore\n"],
        lacks: &[],
    },
    Row {
        name: "an include that applies other tags",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_tasks:\n        file: more.yml\n        apply:\n          tags: b\n      tags: a\n",
            ),
            ("more.yml", "- command: one\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:7: not converted: Ansible gives these tags",
            "@tags(a)\nfail \"Not converted: apply is converted only with the tags",
        ],
        lacks: &[],
    },
    Row {
        name: "a task with never in a file that rescue imports",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - block:\n        - command: /bin/true\n      rescue:\n        - import_tasks: more.yml\n",
            ),
            (
                "more.yml",
                "- command: one\n- command: two\n  tags: [never, two]\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "more.yml:2: not converted: a task with the tag never inside rescue or always",
            "        exec \"one\"",
        ],
        lacks: &["exec \"two\"\n"],
    },
    Row {
        name: "a role with never in rescue",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - block:\n        - command: /bin/true\n      rescue:\n        - import_role: {name: web}\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: serve\n- command: wipe\n  tags: [never, wipe]\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:6: not converted: a task of web has the tag never, and every step of a module runs",
        ],
        lacks: &["        web\n"],
    },
    // Inventories.
    Row {
        name: "the order of the groups of Ansible",
        files: &[
            (
                "hosts",
                "[zoo]\nweb1\n[app:children]\nzoo\n[zoo:vars]\nlevel=1\nsize='a'\n[app:vars]\nlevel=2\n[bee]\nweb1\n[bee:vars]\nlevel=3\nrank=1\nansible_group_priority=5\n[tail]\nweb1\n[tail:vars]\nlevel=4\nrank=2\n",
            ),
            ("group_vars/app", "size: b\n"),
            ("group_vars/tail", "ansible_group_priority: 9\n"),
        ],
        paths: &["hosts"],
        status: 0,
        has: &["web1: {groups: [app, bee, tail, zoo], vars: {rank: 1, size: b}}"],
        lacks: &["not converted"],
    },
    Row {
        name: "hosts without a group",
        files: &[
            ("hosts.ini", "one:2200 user=x\ntwo\n[web]\nthree\n"),
            ("group_vars/ungrouped.yml", "alone: true\n"),
            ("group_vars/db.yml", "x: 1\n"),
        ],
        paths: &["hosts.ini"],
        status: 0,
        has: &[
            "one: {port: 2200, vars: {alone: true, user: x}}",
            "two: {vars: {alone: true}}",
            "three: {groups: [web]}",
            "group_vars/db.yml:1: note: the file is left out: no group of hosts.ini has the name db",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "values of an inventory that are no data",
        files: &[(
            "hosts.ini",
            "[web]\na ansible_host={{ip}} ports=80,443\nb ansible_port=ssh ansible_password=x my-var=1 mode='0644' ok=1\n",
        )],
        paths: &["hosts.ini"],
        status: 1,
        has: &[
            "hosts.ini:2: not converted: the value of ansible_host is not converted",
            "hosts.ini:2: not converted: the value of ports is not converted: Python reads 80,443 as a tuple; write it in YAML",
            "hosts.ini:3: not converted: the value of ansible_port is not converted: it is no number of a port",
            "hosts.ini:3: not converted: ansible_password is not converted",
            "hosts.ini:3: not converted: the value of my-var is not converted",
            "b: {groups: [web], vars: {mode: \"0644\", ok: 1}}",
        ],
        lacks: &[],
    },
    Row {
        name: "an inventory of YAML without an ending",
        files: &[(
            "hosts",
            "web:\n  hosts:\n    a:\n      ansible_user: 1000\n      ansible_port: \"2222\"\n    \"10.0.0.7\":\n",
        )],
        paths: &["hosts"],
        status: 0,
        has: &[
            "a: {port: 2222, user: \"1000\", groups: [web]}",
            "\"10.0.0.7\": {groups: [web]}",
        ],
        lacks: &[],
    },
    Row {
        name: "a program that writes an inventory",
        files: &[("hosts", "#!/bin/sh\necho {}\n")],
        paths: &["hosts"],
        status: 2,
        has: &["hosts: a program that writes an inventory is not run"],
        lacks: &[],
    },
    Row {
        name: "an inventory gives the types and the defaults of a role",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {more: 2}\n  roles: [web]\n  tasks:\n    - command: a {{ item.name }}\n      loop: \"{{ users }}\"\n",
            ),
            (
                "roles/web/defaults/main.yml",
                "port: 80\nurl: http://{{ port }}\nmore: 1\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: b {{ port }} {{ url }} {{ more }} {{ level }}\n",
            ),
            (
                "hosts.yml",
                "all:\n  vars:\n    port: 8080\n    url: http://a\n    level: 3\n    users: [{name: a, uid: 1}, {name: b, tags: [x]}]\n  hosts:\n    a:\n",
            ),
        ],
        paths: &["a.yml", "hosts.yml"],
        status: 1,
        has: &[
            "param port: int = 80",
            "param level: int",
            "tags?: list[string]",
            "uid?: int",
            "not converted: the inventory sets url, and its default in the role web reads other variables",
        ],
        lacks: &["port: 80, level"],
    },
    Row {
        name: "the files of variables that Ansible reads",
        files: &[
            ("hosts", "[web]\nweb01\n"),
            ("group_vars/all.yml", "e: all\nf: all\ng: all\n"),
            ("group_vars/web/main.yml", "e: web\n"),
            ("group_vars/web/main.yml.bak", "e: BACKUP\n"),
            ("group_vars/web/main.yml.orig", "e: BACKUP\n"),
            ("group_vars/web/main.yml~", "e: BACKUP\n"),
            ("group_vars/web/.main.yml", "e: BACKUP\n"),
            ("group_vars/web/net/ports.yml", "f: below\n"),
            ("group_vars/web/net.d/ports.yml", "f: BACKUP\n"),
            ("group_vars/web/plain", "g: plain\n"),
            ("group_vars/web/values.json", "{\"h\": \"json\"}\n"),
            ("group_vars/web.yml", "e: BACKUP\n"),
            ("host_vars/web01.yml", "i: host\n"),
            ("host_vars/web01.yaml", "i: BACKUP\n"),
        ],
        paths: &["hosts"],
        status: 0,
        has: &[
            "  all: {vars: {e: all, f: all, g: all}}\n",
            "  web: {vars: {e: web, f: below, g: plain, h: json}}\n",
            "i: host",
            "group_vars/web.yml:1: note: the file is left out: Ansible reads group_vars/web for web",
            "host_vars/web01.yaml:1: note: the file is left out: Ansible reads host_vars/web01.yml for web01",
        ],
        lacks: &["BACKUP"],
    },
    Row {
        name: "the order of the files of variables",
        files: &[
            ("hosts", "[web]\nweb01\n"),
            ("group_vars/web/a.yml", "x: first\ny: first\n"),
            ("group_vars/web/b/c.yml", "x: second\n"),
            ("group_vars/web/d.yml", "y: third\n"),
        ],
        paths: &["hosts"],
        status: 0,
        has: &["{x: second, y: third}"],
        lacks: &["first"],
    },
    Row {
        name: "a value of group_vars under a vault is a secret of the scenario and of the role",
        files: &[
            (
                "a.yml",
                "- hosts: web\n  roles: [app]\n  tasks:\n    - copy: {dest: /a, content: \"p={{ db_password }}\"}\n",
            ),
            ("hosts", "[web]\nweb01\n"),
            (
                "group_vars/web.yml",
                "db_password: !vault |\n    $ANSIBLE_VAULT;1.1;AES256\n    3132\nport: 80\n",
            ),
            (
                "roles/app/tasks/main.yml",
                "- copy: {dest: /b, content: \"q={{ db_password }}:{{ port }}\"}\n",
            ),
        ],
        paths: &["a.yml", "hosts"],
        status: 1,
        has: &[
            "secret db_password: string",
            "group_vars/web.yml:1: not converted: the value of db_password is not converted: it is under !vault; give it as a secret",
            "the variable db_password became the secret db_password: the inventory has it under a vault",
            "using:\n        db_password: db_password\n",
            "port: 80",
        ],
        lacks: &["param db_password", "$ANSIBLE_VAULT", "3132"],
    },
    Row {
        name: "values under a vault in an inventory and in host_vars",
        files: &[
            (
                "a.yml",
                "- hosts: web\n  tasks:\n    - copy: {dest: /a, content: \"{{ one }}\"}\n    - copy: {dest: /b, content: \"{{ two }}\"}\n    - copy: {dest: /c, content: \"{{ three }}\"}\n",
            ),
            (
                "hosts.yml",
                "web:\n  hosts:\n    web01:\n    web02: {two: plain}\n  vars:\n    one: !vault |\n      $ANSIBLE_VAULT;1.1;AES256\n      3132\n",
            ),
            (
                "host_vars/web01.yml",
                "two: !vault |\n    $ANSIBLE_VAULT;1.1;AES256\n    3132\nthree: \"x-{{ one }}\"\n",
            ),
        ],
        paths: &["a.yml", "hosts.yml"],
        status: 1,
        has: &[
            "secret one: string",
            "secret two: string",
            "secret three: string",
            "hosts.yml:4: not converted: the value of two is not converted: another value of it is under a vault, so it is a secret",
            "host_vars/web01.yml:4: not converted: the value of three is not converted: it reads a value under a vault; give it as a secret",
        ],
        lacks: &["param ", "plain}"],
    },
    Row {
        name: "the default of a role that the inventory has under a vault",
        files: &[
            ("a.yml", "- hosts: web\n  roles: [app]\n"),
            ("hosts", "[web]\nweb01\n"),
            (
                "group_vars/web.yml",
                "db_password: !vault |\n    $ANSIBLE_VAULT;1.1;AES256\n    3132\n",
            ),
            ("roles/app/defaults/main.yml", "db_password: changeme\n"),
            (
                "roles/app/tasks/main.yml",
                "- copy: {dest: /b, content: \"{{ db_password }}\"}\n",
            ),
        ],
        paths: &["a.yml", "hosts"],
        status: 1,
        has: &[
            "secret db_password: string",
            "using:\n        db_password: db_password\n",
        ],
        lacks: &["changeme", "param db_password"],
    },
    Row {
        name: "a file of group_vars under a vault",
        files: &[
            (
                "a.yml",
                "- hosts: web\n  vars: {shop: a}\n  roles: [r]\n  tasks:\n    - copy: {dest: /a, content: \"{{ db_password }}\"}\n    - copy: {dest: /b, content: \"{{ vault_key }}\"}\n    - copy: {dest: /c, content: \"{{ api_key }}\"}\n    - copy: {dest: /d, content: \"{{ port }}\"}\n    - command: \"ls {{ dir }}\"\n",
            ),
            ("hosts", "[web]\nweb01\n"),
            (
                "roles/r/tasks/main.yml",
                "- copy: {dest: /r, content: \"{{ shop }}\"}\n",
            ),
            (
                "group_vars/web/vars.yml",
                "db_password: \"{{ vault_db_password }}\"\nport: 80\ndir: \"{{ base | default('/srv') }}/app\"\n",
            ),
            (
                "group_vars/web/vault.yml",
                "$ANSIBLE_VAULT;1.1;AES256\n3132\n",
            ),
        ],
        paths: &["a.yml", "hosts"],
        status: 1,
        has: &[
            "secret db_password: string",
            "secret vault_key: string",
            "param api_key: string",
            "param dir: string",
            "the variable vault_key became the secret vault_key: it can be a value of group_vars/web/vault.yml, which is under a vault",
            "vars.yml:1: not converted: the value of db_password is not converted: it reads a value under a vault; give it as a secret",
            "write the value, or give it as a secret if it reads a value under a vault",
            "a.yml:7: note: the variable api_key became the parameter api_key, and can be a value of group_vars/web/vault.yml, which is under a vault: declare it as a secret then",
            "a.yml:8: note: the variable port became the parameter port\n",
            "roles/r/tasks/main.yml:1: note: the variable shop became the parameter shop\n",
            "group_vars/web/vault.yml:1: not converted: the file is under a vault",
        ],
        lacks: &["3132"],
    },
    Row {
        name: "a part of a value under a vault",
        files: &[
            (
                "a.yml",
                "- hosts: web\n  tasks:\n    - copy: {dest: /a, content: \"{{ db.password }}\"}\n",
            ),
            ("hosts", "[web]\nweb01\n"),
            (
                "group_vars/web.yml",
                "db:\n  user: shop\n  password: !vault |\n    $ANSIBLE_VAULT;1.1;AES256\n    3132\n",
            ),
        ],
        paths: &["a.yml", "hosts"],
        status: 1,
        has: &[
            "a.yml:3: not converted: a part of db in the inventory is under a vault: write that part into a variable of its own",
        ],
        lacks: &["param db"],
    },
    Row {
        name: "a playbook under a vault",
        files: &[("a.yml", "$ANSIBLE_VAULT;1.1;AES256\n3132\n")],
        paths: &["a.yml"],
        status: 2,
        has: &["a.yml: the file is under a vault, and nothing decrypts it here"],
        lacks: &[],
    },
    Row {
        name: "an inventory under a vault",
        files: &[("hosts", "$ANSIBLE_VAULT;1.1;AES256\n3132\n")],
        paths: &["hosts"],
        status: 2,
        has: &["hosts: the file is under a vault, and nothing decrypts it here"],
        lacks: &[],
    },
    Row {
        name: "a file of tasks and the vars of a role under a vault",
        files: &[
            (
                "a.yml",
                "- hosts: web\n  roles: [app]\n  tasks:\n    - import_tasks: t.yml\n",
            ),
            ("t.yml", "$ANSIBLE_VAULT;1.1;AES256\n3132\n"),
            (
                "roles/app/vars/main.yml",
                "$ANSIBLE_VAULT;1.1;AES256\n3132\n",
            ),
            ("roles/app/tasks/main.yml", "- command: \"run {{ key }}\"\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "t.yml:1: not converted: the file is under a vault",
            "a.yml:4: not converted: the file t.yml is not a list of tasks",
            "roles/app/vars/main.yml:1: not converted: the file is under a vault",
            "the variable key became the parameter key, and can be a value of",
        ],
        lacks: &["3132"],
    },
    // Playbooks of playbooks, and a role as the input.
    Row {
        name: "a playbook imports others",
        files: &[
            (
                "site.yml",
                "- import_playbook: db/site.yml\n- import_playbook: missing.yml\n- import_playbook: web.yml\n  when: with_web\n- hosts: all\n  tasks:\n    - command: main\n",
            ),
            (
                "db/site.yml",
                "- hosts: db\n  tasks:\n    - command: base\n",
            ),
            ("web.yml", "- hosts: web\n  tasks:\n    - command: serve\n"),
        ],
        paths: &["site.yml"],
        status: 1,
        has: &[
            "exec \"base\"",
            "exec \"main\"",
            "site.yml:1: note: the playbook db/site.yml became scenarios of its own",
            "site.yml:2: not converted: the playbook missing.yml is not next to this one",
            "site.yml:3: not converted: when on import_playbook is not converted",
        ],
        lacks: &["exec \"serve\""],
    },
    Row {
        name: "a role as the input",
        files: &[
            (
                "web/meta/main.yml",
                "galaxy_info: {description: Serves files.}\n",
            ),
            ("web/defaults/main.yml", "port: 80\n"),
            ("web/tasks/main.yml", "- command: serve {{ port }}\n"),
        ],
        paths: &["web"],
        status: 0,
        has: &[
            "## Serves files.",
            "Converted from the role web.",
            "param port: int = 80",
        ],
        lacks: &[],
    },
    Row {
        name: "the comments of a template without other marks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n",
            ),
            (
                "templates/a.j2",
                "{# The password is in the wiki. #}\n[main]\nport = 80 {# usual #}# http\n{# several\nlines #}\nend\n{# last #}\n",
            ),
            ("templates/b.j2", "no line break {# at the end #}"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "[main]\nport = 80 # http\nend\n",
            "content: @embed(\"./files/b\")",
            "no line break ",
        ],
        lacks: &[
            "wiki",
            "usual",
            "several",
            "last",
            "at the end",
            "\nend\n\n",
        ],
    },
    Row {
        name: "blocks of a template that end inside of a line",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {fast: true, nodes: [{name: a, tls: true}, {name: b, tls: false}]}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n",
            ),
            (
                "templates/a.j2",
                "{% for n in nodes %}\nserver {{ n.name }}{% if n.tls %} ssl{% endif %}\n{% if n.tls %}\n  cert x\n{% endif %}\n{% endfor %}\nend\n",
            ),
            (
                "templates/b.j2",
                "{% for n in nodes %}\nserver {{ n.name }} \n  {% if n.tls %}\n  tls on;\n{% endif %}\n{% endfor %}\nend\n",
            ),
            (
                "templates/c.j2",
                "{% if fast %}\na\nb {% if not fast %}x{% endif %}\n{% if not fast %}\ny\n{% endif %}\n{% endif %}\nc\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "$(join([\"server $(n.name)$(\" ssl\" if n.tls else \"\")$(\"  cert x\\n\" if n.tls else \"\")\" for n in nodes], \"\"))end\n",
            "$(join([\"server $(n.name) \\n  $(\"  tls on;\\n\" if n.tls else \"\")\" for n in nodes], \"\"))end\n",
            "$(\"a\\nb $(\"x\" if not fast else \"\")$(\"y\\n\" if not fast else \"\")\" if fast else \"\")c\n",
        ],
        lacks: &["section", "\0", "u0000"],
    },
    Row {
        name: "the spaces before the lines of a block",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {fast: true, names: [x, y]}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n    - template: {src: d.j2, dest: /etc/d}\n",
            ),
            (
                "templates/a.j2",
                "{% for n in names %}\n    listen {{ n }};\n      port 80;\n{% endfor %}\nend\n",
            ),
            (
                "templates/b.j2",
                "{% if fast %}\n    {{ key }}\n{% endif %}\nend\n",
            ),
            (
                "templates/c.j2",
                "{% if fast %}\n    listen {{ key }};\n      port 80;\n{% endif %}\nend\n",
            ),
            (
                "templates/d.j2",
                "{% if fast %}\n  a\n  \n  b\n{% endif %}\nend\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "            listen $n;\n              port 80;\n",
            "    $[names_lines]\nend\n",
            "text: f|\n                $key\n",
            "$[fast_lines]\nend\n",
            "                listen $key;\n                  port 80;\n",
            "text: \"  a\\n  \\n  b\"",
        ],
        lacks: &["    $[fast_lines]"],
    },
    Row {
        name: "the line breaks at the end of a template",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {fast: true, port: 80, none_of_them: []}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n    - template: {src: d.j2, dest: /etc/d}\n    - template: {src: e.j2, dest: /etc/e}\n    - template: {src: f.j2, dest: /etc/f}\n    - template: {src: g.j2, dest: /etc/g}\n",
            ),
            ("templates/a.j2", "x\n{{ extra_config | default('') }}\n"),
            (
                "templates/b.j2",
                "listen {% if fast %}80{% else %}81{% endif %}\n\n",
            ),
            ("templates/c.j2", "{{ port }}\n"),
            ("templates/d.j2", "port = {{ port }}\n"),
            ("templates/e.j2", "\n"),
            (
                "templates/g.j2",
                "{{ ansible_distribution_major_version }}\n",
            ),
            (
                "templates/f.j2",
                "{% for n in none_of_them %}\nserver {{ n }}\n{% endfor %}\n\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "when: extra_config != \"\"\n        text: extra_config",
            "x\n$[last_line]\n",
            "listen $(\"80\" if fast else \"81\")\n\n",
            "port = $port\n",
            "$distribution_major_version\n",
            "a.yml:10: note: the file can have one line break more or less at its end than with Ansible, because the number depends on the values: end the template f.j2 with a line of text",
        ],
        lacks: &[
            "a.yml:5: note: the file can",
            "a.yml:6: note: the file",
            "a.yml:7: note: the file",
            "a.yml:8: note: the file",
            "a.yml:9: note: the file",
        ],
    },
    Row {
        name: "a fact twice in an index",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    a: {'1212': two, '1211': no}\n  tasks:\n    - debug: {msg: \"{{ a[ansible_distribution_major_version ~ ansible_distribution_major_version] | default('other') }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["message a[\"1212\"] if (system.os.major ?? 0) == 12 else \"other\"\n"],
        lacks: &["1211\"]"],
    },
    Row {
        name: "a carriage return in a template",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - debug: {msg: \"{{ 'x' | comment(decoration='#\\x1c') }}\"}\n",
            ),
            (
                "templates/a.j2",
                "x{{ '\\15' }}y{{ '\\U0000000d' }}{{ '\\r' }}\nend\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "x$(\"\\r\")y$(\"\\r\")$(\"\\r\")\nend",
            "\"#\\n#\\u001Cx\\n#\"",
        ],
        lacks: &["\r"],
    },
    Row {
        name: "a task for systemd",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      when: ansible_service_mgr == 'systemd'\n    - command: b\n      when: ansible_facts.service_mgr != 'systemd' and ansible_os_family == 'Debian'\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "facts as system\n",
            "fs.stat \"/run/systemd/system\" as systemd\n",
            "exec \"a\":\n    when: systemd.output != null\n",
            "exec \"b\":\n    when: systemd.output == null and system.os.family == \"debian\"\n",
            "a.yml:3: note: systemd manages the services if /run/systemd/system exists",
        ],
        lacks: &[],
    },
    Row {
        name: "other managers of services",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      when: ansible_service_mgr == 'openrc'\n    - debug: {msg: \"{{ ansible_service_mgr }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: not converted: ansible_service_mgr is converted only in a comparison with systemd",
            "a.yml:5: not converted: ansible_service_mgr is converted only in a comparison with systemd",
        ],
        lacks: &["fs.stat"],
    },
    Row {
        name: "the forms of validate",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - copy: {dest: /etc/a, content: a, validate: 'visudo -cf %s'}\n    - copy: {dest: /etc/b, content: b, validate: 'haproxy -f %s -c \"a b\"'}\n    - copy: {dest: /etc/c, content: c, validate: 'check --file=%s'}\n    - copy: {dest: /etc/d, content: d, validate: 'check %s %s'}\n    - copy: {dest: /etc/e, content: e, validate: 'check'}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "    validate: [\"visudo\", \"-cf\"]\n",
            "    validate: [\"sh\", \"-c\", 'exec haproxy -f \"$1\" -c ''a b''', \"sh\"]\n",
            "    validate: [\"sh\", \"-c\", 'exec check --file=\"$1\"', \"sh\"]\n",
            "a.yml:6: not converted: validate is converted only with one %s and no other %",
            "a.yml:7: not converted: validate is converted only with one %s and no other %",
        ],
        lacks: &[],
    },
    Row {
        name: "tasks for systems on which Runcil does not run",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - pkgng: {name: a}\n      when: ansible_os_family == 'FreeBSD'\n    - command: b\n      when: ansible_distribution in ['Red Hat Enterprise Linux', 'RedHat', 'FreeBSD']\n    - command: c\n      when: ansible_distribution != 'Solaris'\n    - when: ansible_os_family == 'OpenBSD' and a is defined\n      block:\n        - pkgng: {name: d}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:3: note: the task is left out: Runcil does not run on the systems that its condition names",
            "a.yml:9: note: the task is left out",
            "exec \"b\":\n    when: system.os.id in [\"rhel\"]\n",
            "exec \"c\"\n",
            "a.yml:5: note: Runcil runs on no system that Ansible calls FreeBSD",
        ],
        lacks: &["param a"],
    },
    Row {
        name: "an explicit list of the keys of a fixed mapping or a list",
        files: &[(
            "play.yml",
            r#"- hosts: all
  vars:
    labels: {z: web, a: app}
    words: [cat, dog]
    empty: {}
  tasks:
    - debug: {msg: "{{ labels.keys() | list | join(',') }}"}
    - debug: {msg: "{{ labels | list | join(':') }}"}
    - debug: {msg: "{{ words | list | join(',') }}"}
    - debug: {msg: "{{ ({'z': 1, 'a': 2, 'z': 3}) | list | join('-') }}"}
    - debug: {msg: "empty={{ empty | list | join(',') }}."}
"#,
        )],
        paths: &["play.yml"],
        status: 0,
        has: &[
            r#"join(["z", "a"], ",")"#,
            r#"join(["z", "a"], ":")"#,
            r#"join(words, ",")"#,
            r#"join(["z", "a"], "-")"#,
            r#"join(keys(empty), ",")"#,
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "the keys of a mapping from a caller",
        files: &[
            ("r/defaults/main.yml", "labels: {}\n"),
            (
                "r/tasks/main.yml",
                r#"- debug: {msg: "{{ labels.keys() | list | join(',') }}"}
"#,
            ),
        ],
        paths: &["r"],
        status: 0,
        has: &["keys(labels)", "the order of their keys"],
        lacks: &["not converted"],
    },
    Row {
        name: "keys of a required mapping with no default",
        files: &[(
            "main.yml",
            r#"- debug: {msg: "{{ options.keys() | list | join(',') }}"}
"#,
        )],
        paths: &["main.yml"],
        status: 0,
        has: &[
            "param options: map[any]",
            "keys(options)",
            "the order of their keys",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a list of keys needs one order and string keys",
        files: &[(
            "play.yml",
            r#"- hosts: all
  vars:
    labels: [{z: 1, a: 2}, {a: 3, z: 4}]
    numbers: {1: abc, 2: def}
  tasks:
    - debug: {msg: "{{ item.keys() | list | join(',') }}"}
      loop: "{{ labels }}"
    - debug: {msg: "{{ numbers | list | join(',') }}"}
"#,
        )],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "the order of the mapping keys can vary",
            "a mapping with a non-string key",
        ],
        lacks: &["message join("],
    },
    Row {
        name: "only a mapping has keys and only a list requests them",
        files: &[(
            "play.yml",
            r#"- hosts: all
  vars:
    labels: {z: web, a: app}
    words: [cat, dog]
  tasks:
    - debug: {msg: "{{ labels.keys('a') | list }}"}
    - debug: {msg: "{{ words.keys() | list }}"}
    - debug: {msg: "{{ labels.keys() }}"}
    - debug: {msg: "{{ 'ab' | list }}"}
"#,
        )],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "play.yml:6: not converted",
            "play.yml:7: not converted",
            "play.yml:8: not converted",
            "play.yml:9: not converted",
        ],
        lacks: &["keys(labels)", "keys(words)"],
    },
    Row {
        name: "path_join uses POSIX components from left to right",
        files: &[(
            "play.yml",
            r#"- hosts: all
  vars: {pieces: other}
  tasks:
    - debug: {msg: "{{ ('/srv//', 'web', '') | path_join }}"}
    - debug: {msg: "{{ ['/etc', '/var', 'log'] | path_join }}"}
    - debug: {msg: "{{ ['', 'sub', '..', 'a'] | path_join }}"}
    - debug: {msg: "{{ ['one'] | path_join }}"}
    - debug: {msg: "{{ (base, leaf, 'config') | path_join }}"}
    - debug: {msg: "{{ (base, '/etc') | path_join }}"}
"#,
        )],
        paths: &["play.yml"],
        status: 0,
        has: &[
            "message \"/srv//web/\"",
            "message \"/var/log\"",
            "message \"sub/../a\"",
            "message \"one\"",
            "startsWith(pieces_2.next, \"/\")",
            "endsWith(pieces_2.base, \"/\")",
            "base: base",
            "next: leaf",
            "next: \"config\"",
            "next: \"/etc\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "path_join refuses a scalar override of a string used in a role",
        files: &[
            ("roles/show/defaults/main.yml", "root: /srv\n"),
            (
                "roles/show/tasks/main.yml",
                "- debug: {msg: \"{{ (root, 'config') | path_join }}\"}\n",
            ),
            (
                "play.yml",
                "- hosts: all\n  roles:\n    - {role: show, root: /opt}\n    - {role: show, root: true}\n",
            ),
        ],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "root: \"/opt\"",
            "play.yml:4: not converted: the module show takes root with another type",
        ],
        lacks: &["root: \"True\"", "play.yml:3: not converted"],
    },
    Row {
        name: "path components retain the type of either branch of a choice",
        files: &[
            ("roles/show/defaults/main.yml", "root: /srv\nflag: true\n"),
            (
                "roles/show/tasks/main.yml",
                "- debug: {msg: \"{{ [(root if flag else '/tmp'), 'config'] | path_join }}\"}\n",
            ),
            (
                "play.yml",
                "- hosts: all\n  roles:\n    - {role: show, root: /opt}\n    - {role: show, root: true}\n",
            ),
        ],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "root: \"/opt\"",
            "play.yml:4: not converted: the module show takes root with another type",
        ],
        lacks: &["root: \"True\"", "play.yml:3: not converted"],
    },
    Row {
        name: "a path component with an explicit string conversion accepts a scalar",
        files: &[
            ("roles/show/defaults/main.yml", "root: /srv\n"),
            (
                "roles/show/tasks/main.yml",
                "- debug: {msg: \"{{ [root | string, 'config'] | path_join }}\"}\n",
            ),
            (
                "play.yml",
                "- hosts: all\n  roles:\n    - {role: show, root: /opt}\n    - {role: show, root: true}\n",
            ),
        ],
        paths: &["play.yml"],
        status: 0,
        has: &["root: \"/opt\"", "root: \"True\""],
        lacks: &["not converted"],
    },
    Row {
        name: "the combination of two supplied path components can require attention",
        files: &[
            (
                "roles/show/defaults/main.yml",
                "root: ''\nleaf: relative\nhome: '~'\nfull: /srv/app\n",
            ),
            (
                "roles/show/tasks/main.yml",
                r#"- file: {path: "{{ [root, leaf] | path_join }}", state: touch}
- file: {path: "{{ [root, home] | path_join }}", state: touch}
- file: {path: "{{ [root, full] | path_join }}", state: touch}
"#,
            ),
            ("play.yml", "- hosts: all\n  roles: [show]\n"),
        ],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "the relative path relative is not converted",
            "the path ~ is not converted: Ansible puts a home directory",
        ],
        lacks: &["tasks/main.yml:3: not converted"],
    },
    Row {
        name: "path_join reports unrepresentable inputs and preserves path checks",
        files: &[(
            "play.yml",
            r#"- hosts: all
  tasks:
    - debug: {msg: "{{ [] | path_join }}"}
    - debug: {msg: "{{ ['srv', 3] | path_join }}"}
    - debug: {msg: "{{ paths | path_join }}"}
    - debug: {msg: "{{ ['a'] | path_join('b') }}"}
    - file: {path: "{{ ('relative', 'item') | path_join }}", state: touch}
"#,
        )],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "play.yml:3: not converted: path_join needs a nonempty list or tuple",
            "play.yml:4: not converted: path_join needs string components",
            "play.yml:5: not converted: path_join needs a nonempty list or tuple",
            "play.yml:6: not converted: the filter path_join",
            "the relative path relative/item is not converted",
        ],
        lacks: &[],
    },
    Row {
        name: "filters for the elements of a list",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    users: [{name: ann, admin: true}, {name: bob, admin: false, uid: 7}]\n    paths: {a: /x, b: /y}\n  tasks:\n    - debug: {msg: \"{{ users | selectattr('admin') | map(attribute='name') | join(',') }}\"}\n    - debug: {msg: \"{{ users | map(attribute='uid', default=0) | list | length }}\"}\n    - debug: {msg: \"{{ item }}\"}\n      loop: \"{{ words | map('trim') | reject('equalto', '') | list }}\"\n    - debug: {msg: \"{{ item.key }}\"}\n      loop: \"{{ paths | dict2items }}\"\n    - debug: {msg: \"{{ users | map(attribute='uid') | join(',') }}\"}\n    - debug: {msg: \"{{ item }}\"}\n      loop: \"{{ hosts2 | selectattr('up') | map(attribute='name') }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "join([x.name for x in [x for x in users when x.admin]], \",\")",
            "len([x.uid ?? 0 for x in users])",
            "    each: item in [x for x in [trim(x) for x in words] when x != \"\"]\n",
            "    each: item in [{key: \"a\", value: paths.a}, {key: \"b\", value: paths.b}]\n",
            "param words: list[string]\n",
            "    up: bool\n    name: string\n",
            "a.yml:12: not converted: the key uid can be undefined there",
        ],
        lacks: &[],
    },
    Row {
        name: "the lines of a file that a step can skip",
        files: &[(
            "play.yml",
            r#"- hosts: all
  vars: {read_packages: false}
  tasks:
    - slurp: {src: /tmp/packages}
      register: packages
      when: read_packages
    - debug: {msg: "{{ (packages.content | default('') | b64decode).splitlines() | map('trim') | select | list | join(',') }}"}
    - debug: {msg: "{{ packages.content | default('') | b64decode }}"}
"#,
        )],
        paths: &["play.yml"],
        status: 0,
        has: &[
            r#"lines(regex.replace(packages.output ?? "", '\r\n?|[\x0b\x0c\x1c-\x1e\x85\x{2028}\x{2029}]', "\n"))"#,
            "message packages.output ?? \"\"",
            "trim(",
            "join(",
        ],
        lacks: &["base64.decode", "not converted"],
    },
    Row {
        name: "a nonempty fallback and a hidden list of lines stay reported",
        files: &[(
            "play.yml",
            r#"- hosts: all
  vars: {read_packages: false}
  tasks:
    - slurp: {src: /tmp/packages}
      register: packages
      when: read_packages
    - debug: {msg: "{{ packages.content | default('d2Vi') | b64decode }}"}
    - slurp: {src: /tmp/hidden}
      register: hidden
      when: read_packages
      no_log: true
    - debug: {msg: "{{ (hidden.content | default('') | b64decode).splitlines() | join(',') }}"}
"#,
        )],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "play.yml:7: not converted: a default with another type than the value",
            "play.yml:12: not converted: a secret in a message",
        ],
        lacks: &["packages.output ?? \"d2Vi\"", "message join("],
    },
    Row {
        name: "a role splits only text into lines",
        files: &[
            (
                "roles/show/defaults/main.yml",
                "body: default\nactive: true\n",
            ),
            (
                "roles/show/tasks/main.yml",
                "- debug: {msg: \"{{ (body if active else '').splitlines() | join(',') }}\"}\n",
            ),
            (
                "play.yml",
                "- hosts: all\n  roles:\n    - {role: show, body: text}\n    - {role: show, body: 42}\n",
            ),
        ],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "body: \"text\"",
            "play.yml:4: not converted: the module show takes body with another type",
        ],
        lacks: &["body: \"42\"", "play.yml:3: not converted"],
    },
    Row {
        name: "an element that is a mapping or its name",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - user: {name: \"{{ item.name | default(item) }}\", uid: \"{{ item.uid | default(omit) }}\"}\n      loop: \"{{ people }}\"\n    - group: {name: \"{{ item.name | default(item) }}\"}\n      loop: [a, b]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "type People:\n    name: string\n    uid?: int\n",
            "user item.name:\n    each: item in people\n",
            "user.group item:\n",
            "a.yml:3: note: write each element as a mapping, such as {name: ...}",
        ],
        lacks: &[],
    },
    Row {
        name: "a fact as a directory of a file in first_found",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  tasks:\n    - include_vars: \"{{ item }}\"\n      with_first_found: [\"{{ ansible_os_family }}/main.yml\", default.yml]\n    - copy: {dest: \"{{ out }}/1\", content: \"{{ n }}\"}\n",
            ),
            ("vars/Debian/main.yml", "n: deb\n"),
            ("vars/default.yml", "n: def\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["n: \"deb\" if system.os.family == \"debian\" else \"def\"\n"],
        lacks: &[],
    },
    Row {
        name: "a fact as a directory of tasks and of a template",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  tasks:\n    - include_tasks: \"os/{{ ansible_distribution }}/{{ ansible_distribution_major_version }}.yml\"\n      when: ansible_distribution == 'Debian'\n    - template: {src: \"{{ lookup('first_found', p) }}\", dest: \"{{ out }}/2\"}\n      vars: {p: {files: [\"{{ ansible_os_family }}/a.j2\", b.j2]}}\n",
            ),
            (
                "os/Debian/12.yml",
                "- copy: {dest: \"{{ out }}/1\", content: x}\n",
            ),
            ("templates/Debian/a.j2", "deb\n"),
            ("templates/b.j2", "other\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "import \"./v_12.rcl\" as v_12",
            "v_12:\n    when: system.os.id == \"debian\" and (system.os.major ?? 0) == 12\n",
            "when: system.os.family == \"debian\"\n    content: @embed(\"./files/Debian/a\")\n",
            "when: system.os.family != \"debian\"\n    content: @embed(\"./files/b\")\n",
        ],
        lacks: &[],
    },
    Row {
        name: "two names in one text of first_found",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  tasks:\n    - include_vars: \"{{ item }}\"\n      with_first_found:\n        - files: \"{{ ansible_os_family }}.yml,default.yml\"\n          skip: true\n    - copy: {dest: \"{{ out }}/1\", content: \"{{ n }}\"}\n",
            ),
            ("vars/Debian.yml", "n: deb\n"),
            ("vars/default.yml", "n: def\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["n: \"deb\" if system.os.family == \"debian\" else \"def\"\n"],
        lacks: &[],
    },
    Row {
        name: "a file that some systems do not have, and ignore_errors",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  tasks:\n    - template: {src: \"{{ ansible_os_family }}.j2\", dest: \"{{ out }}/1\"}\n      ignore_errors: true\n    - block:\n        - template: {src: \"{{ ansible_os_family }}.j2\", dest: \"{{ out }}/2\"}\n      ignore_errors: true\n    - copy: {dest: \"{{ out }}/3\", content: end}\n",
            ),
            ("templates/Debian.j2", "d\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: a task with ignore_errors or failed_when is not converted if no file exists on some systems",
            "a.yml:8: not converted: a task with ignore_errors or failed_when",
        ],
        lacks: &["the policies of fail"],
    },
    Row {
        name: "first_found for a system that the converter does not know",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  tasks:\n    - include_tasks: \"{{ item }}\"\n      with_first_found: [{files: [\"{{ ansible_os_family }}.yml\"], skip: true}]\n      when: ansible_distribution == 'Linux Mint'\n",
            ),
            (
                "Debian.yml",
                "- copy: {dest: \"{{ out }}/1\", content: x}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:5: not converted: "],
        lacks: &[],
    },
    Row {
        name: "an include in a loop that can be empty",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars: {things: [a]}\n  tasks:\n    - include_tasks: \"{{ ansible_os_family }}.yml\"\n      loop: \"{{ things }}\"\n",
            ),
            (
                "Debian.yml",
                "- copy: {dest: \"{{ out }}/1\", content: x}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:6: not converted: "],
        lacks: &["has no file for this system"],
    },
    Row {
        name: "first_found under a when",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  tasks:\n    - include_tasks: \"{{ item }}\"\n      with_first_found: [\"t-{{ ansible_os_family }}.yml\"]\n      when: ansible_os_family == 'Debian'\n",
            ),
            (
                "t-Debian.yml",
                "- copy: {dest: \"{{ out }}/1\", content: x}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["a.yml:5: note: Ansible looks for the file before it evaluates the when"],
        lacks: &[],
    },
    Row {
        name: "the lookup first_found with skip",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  tasks:\n    - include_vars: \"{{ lookup('first_found', p) }}\"\n      vars: {p: {files: [\"{{ ansible_os_family }}.yml\"], paths: [vars], skip: true}}\n",
            ),
            ("vars/Debian.yml", "n: deb\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "fail \"include_vars has no file for this system\":\n    when: system.os.family != \"debian\"\n",
        ],
        lacks: &[],
    },
    Row {
        name: "a name in lower case and other files",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  tasks:\n    - include_tasks: \"{{ ansible_os_family | lower }}.yml\"\n",
            ),
            (
                "debian.yml",
                "- copy: {dest: \"{{ out }}/1\", content: x}\n",
            ),
            (
                "freebsd.yml",
                "- copy: {dest: \"{{ out }}/1\", content: x}\n",
            ),
            ("other.yml", "[]\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["are left out: freebsd.yml\n"],
        lacks: &["other.yml", "site"],
    },
    Row {
        name: "include_vars from ../vars",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  roles: [r]\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- include_vars: \"../vars/{{ ansible_os_family }}.yml\"\n- copy: {dest: \"{{ out }}/1\", content: \"{{ n }}\"}\n",
            ),
            ("roles/r/vars/Debian.yml", "n: deb\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["n: match system.os.family\n        \"debian\": \"deb\"\n"],
        lacks: &[],
    },
    Row {
        name: "include_vars after a set_fact with a condition",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars: {flag: false}\n  tasks:\n    - set_fact: {port: 1}\n      when: flag\n    - include_vars: a.yml\n    - copy: {dest: \"{{ out }}/v\", content: \"{{ port }}x\"}\n",
            ),
            ("vars/a.yml", "port: 2\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:8: not converted: include_vars sets port, which a task before it sets under a condition",
        ],
        lacks: &["that value wins"],
    },
    Row {
        name: "an empty loop with a condition on a variable without a value",
        files: &[(
            "a.yml",
            "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars: {flag: false, things: []}\n  tasks:\n    - set_fact: {port: 1}\n      when: flag\n    - copy: {dest: \"{{ out }}/1{{ item }}\", content: p}\n      loop: \"{{ things }}\"\n      when: port == 80\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:8: not converted: port can be undefined there"],
        lacks: &["has no value"],
    },
    Row {
        name: "the full name of debug with a variable without a value",
        files: &[(
            "a.yml",
            "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars: {flag: false}\n  tasks:\n    - set_fact: {port: 1}\n      when: flag\n    - ansible.builtin.debug: {var: port}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:8: not converted: port can be undefined there"],
        lacks: &["has no value"],
    },
    Row {
        name: "the tests for none and a type of a variable without a value",
        files: &[(
            "a.yml",
            "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars: {c: a}\n  tasks:\n    - set_fact: {port: 1}\n      when: c == 'b'\n    - copy: {dest: \"{{ out }}/1\", content: x}\n      when: port is none\n    - copy: {dest: \"{{ out }}/2\", content: x}\n      when: port is not number\n    - copy: {dest: \"{{ out }}/3\", content: x}\n      when: port is defined and port is number\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:8: not converted: the test none of port",
            "a.yml:10: not converted: the test number of port",
            "file \"$out/3\":\n    when: port has value\n",
        ],
        lacks: &[],
    },
    Row {
        name: "the texts of literal items in a loop over src",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  tasks:\n    - copy: {src: \"{{ item.s }}\", dest: \"{{ out }}/{{ item.v }}\"}\n      loop: [{s: x.txt, v: yes}, {s: x.txt, v: 0644}, {s: x.txt, v: 8.10}, {s: x.txt, v: 1_000}, {s: x.txt, v: 1:20}, {s: x.txt, v: 0x10}, {s: x.txt, v: '0644'}]\n    - copy: {src: \"{{ item.s }}\", dest: \"{{ out }}/n{{ item.v }}\"}\n      loop: [{s: x.txt, v: ~}]\n",
            ),
            ("files/x.txt", "x\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "file \"$out/True\":",
            "file \"$out/420\":",
            "file \"$out/8.1\":",
            "file \"$out/1000\":",
            "file \"$out/80\":",
            "file \"$out/16\":",
            "file \"$out/0644\":",
            "file \"$out/n\":",
        ],
        lacks: &["$out/yes", "1_000"],
    },
    Row {
        name: "a number in front of a line break",
        files: &[(
            "a.yml",
            "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars: {p: 80}\n  tasks:\n    - copy: {dest: \"{{ out }}/1\", content: \"{{ p }}\\n\"}\n    - copy: {dest: \"{{ out }}/2\", content: \"a {{ p }}\\n\"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:6: note: Ansible 2.19 and later write a number or a Boolean without the line break",
        ],
        lacks: &["a.yml:7: note: Ansible 2.19"],
    },
    Row {
        name: "the letters of other languages in a pattern",
        files: &[(
            "a.yml",
            "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars: {u: e1}\n  tasks:\n    - copy: {dest: \"{{ out }}/1\", content: x}\n      when: u is match('\\w1')\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["a.yml:6: note: \\w and \\b in a pattern know the letters of ASCII"],
        lacks: &[],
    },
    Row {
        name: "a default whose keys are no names",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  roles: [r]\n",
            ),
            (
                "roles/r/defaults/main.yml",
                "pkgs: {Debian-12: a, Debian: b}\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- copy: {dest: \"{{ out }}/1\", content: \"{{ pkgs[ansible_distribution ~ '-' ~ ansible_distribution_major_version] | default('x') }}\"}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["a mapping with the key \"Debian-12\" is not converted here"],
        lacks: &["type Pkg"],
    },
    Row {
        name: "mappings with different fields that a fact chooses",
        files: &[(
            "a.yml",
            "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars:\n    cfgs: {Debian: {a: 1, b: 2}, RedHat: {a: 3}, default: {a: 5}}\n    cfg: \"{{ cfgs[ansible_os_family] | default(cfgs.default) }}\"\n  tasks:\n    - copy: {dest: \"{{ out }}/1\", content: \"{{ cfg.a }} x\\n\"}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:6: not converted: the value of cfg is not converted (a default with another type",
        ],
        lacks: &[],
    },
    Row {
        name: "a pattern with flags of its own",
        files: &[(
            "a.yml",
            "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars: {b: web}\n  tasks:\n    - copy: {dest: \"{{ out }}/1\", content: x}\n      when: b is match('(?i)WEB')\n    - copy: {dest: \"{{ out }}/2\", content: x}\n      when: b is search('(?i)WEB', ignorecase=true)\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "regex.matches(b, \"(?i)^WEB\")",
            "regex.matches(b, \"(?i)WEB\")",
        ],
        lacks: &["(?i)(?i)"],
    },
    Row {
        name: "a run with tags, a set_fact and an include without a tag",
        files: &[
            (
                "a.yml",
                "- hosts: localhost\n  connection: local\n  gather_facts: false\n  vars: {p: 80}\n  tasks:\n    - set_fact: {p: 81}\n    - copy: {dest: \"{{ out }}/1\", content: \"p={{ p }}\"}\n      tags: t1\n    - include_tasks: d.yml\n    - import_tasks: e.yml\n",
            ),
            (
                "d.yml",
                "- copy: {dest: \"{{ out }}/3\", content: x}\n  tags: [t1]\n",
            ),
            (
                "e.yml",
                "- copy: {dest: \"{{ out }}/4\", content: x}\n  tags: [t1]\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:6: note: values has no tags: a run with --tags has these values too",
            "a.yml:9: note: a run with --tags selects the tasks of d by their own tags",
        ],
        lacks: &["a.yml:10: note: a run with --tags"],
    },
    Row {
        name: "the old include with a literal file",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include: b.yml\n      tags: t1\n      when: go | bool\n    - block:\n        - ansible.builtin.include: b.yml\n    - include: b.yml\n      loop: [1, 2]\n    - include: b.yml port=1\n",
            ),
            ("b.yml", "- command: a\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:3: note: include is read as import_tasks",
            "a.yml:7: note: include is read as import_tasks",
            "a.yml:8: not converted: include is not converted",
            "a.yml:10: not converted: include is not converted",
            "@tags(t1)\nb:\n    when: go\n",
        ],
        lacks: &["a.yml:3: not converted", "a.yml:7: not converted"],
    },
    Row {
        name: "the modules sysctl, timezone and hostname",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {load: true, items: [{name: a.b, value: c}]}\n  tasks:\n    - ansible.posix.sysctl: {name: vm.swappiness, value: 60}\n    - sysctl: {name: net.c, value: yes, sysctl_file: /etc/sysctl.d/a.conf, sysctl_set: yes, reload: no}\n    - sysctl: {name: \"{{ item.name }}\", value: \"{{ item.value }}\", reload: \"{{ load }}\"}\n      loop: \"{{ items }}\"\n    - sysctl: {name: a, state: absent}\n    - community.general.timezone: {name: Etc/UTC}\n    - timezone: {hwclock: local}\n    - hostname: {name: \"{{ inventory_hostname }}\", use: systemd}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "sysctl.value \"vm.swappiness\":\n    value: \"60\"\n    path: \"/etc/sysctl.conf\"\n",
            "sysctl.value \"net.c\":\n    value: \"1\"\n    path: \"/etc/sysctl.d/a.conf\"\n",
            "sysctl.value item.name:\n    each: item in items\n    maxFailures: len(items) + 1\n    value: item.value\n    apply: load\n",
            "a.yml:7: note: sysctl of Ansible writes 1 for a value such as yes",
            "sysctl.value \"a\":\n    state: \"absent\"\n",
            "import \"std/system\" as system\n",
            "system.timeZone \"Etc/UTC\"\n",
            "system.hostName host.name\n",
            "a.yml:12: note: the facts of the machine keep the old host name",
            "a.yml:11: not converted: hwclock of timezone is not converted",
        ],
        lacks: &["a.yml:5: note: sysctl", "a.yml:9: not converted"],
    },
    Row {
        name: "apt with an empty name",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - apt:\n        pkg:\n        update_cache: yes\n        cache_valid_time: 60\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["apt.refresh:\n    maxAge: 1m\n"],
        lacks: &["apt-get update"],
    },
    Row {
        name: "wait_for",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {db: db01}\n  tasks:\n    - wait_for: {host: \"{{ db }}\", port: 5432, timeout: 60, sleep: 2}\n    - wait_for: port=8080 delay=10 msg='not up'\n      register: up\n    - debug: {msg: \"{{ up is changed }}\"}\n    - wait_for: {path: /run/app.pid, connect_timeout: 1}\n    - wait_for: {path: /run/lock, state: absent, timeout: 5}\n      ignore_errors: yes\n    - wait_for: {timeout: 30, delay: 5}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "net.check db:\n    port: 5432\n    connectTimeout: 5s\n    policy:\n        attempts: 30\n        delay: 2s\n        timeout: 60s\n",
            "sleep 10s\n",
            "net.check \"127.0.0.1\" as up:\n    port: 8080\n    connectTimeout: 5s\n    policy:\n        attempts: 290\n        delay: 1s\n        timeout: 290s\n",
            "fs.stat \"/run/app.pid\":\n    policy:\n        attempts: 300\n        delay: 1s\n        timeout: 300s\n        failedWhen: result.output is null\n",
            "fs.stat \"/run/lock\":\n    policy:\n        allowFail: true\n        attempts: 5\n        delay: 1s\n        timeout: 5s\n        failedWhen: result.output has value\n",
            "sleep 35s\n",
            "a.yml:6: note: msg of wait_for is left out",
        ],
        lacks: &[],
    },
    Row {
        name: "wait_for with a delay in a loop",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - wait_for: {port: \"{{ item }}\", delay: 10, timeout: 30, sleep: 0}\n      loop: [80, 443]\n      ignore_errors: yes\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:4: note: sleep: 0 of wait_for becomes a pause of one second",
            "    each: item in [80, 443]\n",
            "        sleep 10s\n",
            "    policy.allowFail: true\n    steps:\n",
            "        net.check \"127.0.0.1\":\n            port: item\n            connectTimeout: 5s\n            policy:\n                attempts: 20\n                delay: 1s\n                timeout: 20s\n",
        ],
        lacks: &[],
    },
    Row {
        name: "wait_for that has no form",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {t: 5}\n  tasks:\n    - wait_for: {port: 80, state: stopped}\n    - wait_for: {port: 80, state: drained}\n    - wait_for: {port: 80, search_regex: OpenSSH}\n    - wait_for: {port: 80, timeout: \"{{ t }}\"}\n    - wait_for: {port: 80, path: /run/a}\n    - wait_for: {port: 80}\n      retries: 3\n    - wait_for: {path: /run/a, timeout: 0}\n    - wait_for: {port: 80, delay: 30, timeout: 30}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: a wait until a port is closed",
            "a.yml:6: not converted: the state drained of wait_for",
            "a.yml:7: not converted: the option search_regex of wait_for",
            "a.yml:8: not converted: timeout of wait_for that is not a literal number",
            "a.yml:9: not converted: wait_for takes a port or a path",
            "a.yml:10: not converted: until, retries and failed_when of a module that waits itself",
            "a.yml:12: not converted: a wait_for whose timeout is over before it looks",
            "a.yml:13: not converted: a wait_for whose timeout is over before it looks",
        ],
        lacks: &[],
    },
    Row {
        name: "postgresql_user and postgresql_db",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {app: shop, users: [{name: a, password: x}, {name: b}], where: localhost}\n  tasks:\n    - community.postgresql.postgresql_user: {name: \"{{ app }}\", password: \"s3cret\", role_attr_flags: \"CREATEDB,NOSUPERUSER,LOGIN\", conn_limit: 5, encrypted: yes}\n      become: yes\n      become_user: postgres\n      register: made\n    - debug: {msg: \"{{ made is changed }}\"}\n    - postgresql_user: {name: \"{{ item.name }}\", password: \"{{ item.password | default(omit) }}\", login_host: \"{{ where }}\", login_unix_socket: /run/pg, login_password: \"{{ item.none | default(omit) }}\", expires: \"{{ item.none | default(omit) }}\"}\n      loop: \"{{ users }}\"\n    - postgresql_user: {user: old, state: absent, password: x, port: 5433, login_user: admin, role_attr_flags: NOLOGIN}\n    - postgresql_db: {name: shop, owner: \"{{ app }}\", encoding: UTF-8, lc_collate: C, lc_ctype: \"\", template: template0, login_host: db.example.com}\n    - postgresql_db: name=old state=absent\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "postgres.role app as made_2:\n    user: \"postgres\"\n    createDatabase: true\n    superuser: false\n    connectionLimit: 5\n",
            "postgres.password app as made:\n    user: \"postgres\"\n    using:\n        password: \"s3cret\"\n",
            "each: item in users\n    maxFailures: len(users) + 1\n    steps:\n        postgres.role item.name:\n            host: \"/run/pg\"\n            user: \"postgres\"\n",
            "        postgres.password item.name:\n            when: item.password has value\n            host: \"/run/pg\"\n            user: \"postgres\"\n            using:\n                password: item.password\n",
            "postgres.role \"old\":\n    port: 5433\n    user: \"admin\"\n    state: \"absent\"\n    login: false\n",
            "postgres.database \"shop\":\n    host: \"db.example.com\"\n    user: \"postgres\"\n    owner: app\n    encoding: \"UTF-8\"\n    collate: \"C\"\n    template: \"template0\"\n",
            "postgres.database \"old\":\n    user: \"postgres\"\n    state: \"absent\"\n",
        ],
        lacks: &["postgres.password \"old\""],
    },
    Row {
        name: "postgresql_user and postgresql_db that have no form",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {flags: SUPERUSER, where: db01, socket: /run/pg}\n  tasks:\n    - postgresql_user: {name: a, login_password: x}\n    - postgresql_user: {name: a, role_attr_flags: \"{{ lookup('env', 'FLAGS') }}\"}\n    - postgresql_user: {name: a, role_attr_flags: NOPE}\n    - postgresql_user: {name: a, password: \"\"}\n    - postgresql_user: {name: a, expires: \"2027-01-01\"}\n    - postgresql_user: {name: a, priv: ALL}\n    - postgresql_db: {name: a, state: dump, target: /tmp/a}\n    - postgresql_db: {name: a, tablespace: t}\n    - postgresql_db: {name: a, maintenance_db: other}\n    - other.collection.postgresql_db: {name: a}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: login_password of postgresql_user is not converted: give the password in the file .pgpass",
            "a.yml:7: not converted: the flag NOPE of role_attr_flags",
            "a.yml:8: not converted: an empty password of postgresql_user",
            "a.yml:9: not converted: expires of postgresql_user",
            "a.yml:10: not converted: priv of postgresql_user",
            "a.yml:11: not converted: the state dump of postgresql_db",
            "a.yml:12: not converted: tablespace of postgresql_db",
            "postgres.database \"a\":\n    adminDatabase: \"other\"",
            "a.yml:14: not converted: the module other.collection.postgresql_db",
        ],
        lacks: &[],
    },
    Row {
        name: "mysql_user and mysql_db",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {db: shop, users: [{name: a, password: x, host: \"%\"}, {name: b, host: h}], bases: [{name: a, encoding: utf8}, {name: b}]}\n  tasks:\n    - community.mysql.mysql_user: {name: app, password: \"s3cret\", priv: \"{{ db }}.*:ALL,GRANT/my\\\\_log.*:select,INSERT/x.y:DELETE\", login_unix_socket: /run/mysqld/mysqld.sock, login_user: root}\n      no_log: yes\n    - mysql_user: {name: \"{{ item.name }}\", host: \"{{ item.host }}\", password: \"{{ item.password | default(omit) }}\", plugin: \"{{ item.plugin | default(omit) }}\", tls_requires: {}, append_privs: no, update_password: always}\n      loop: \"{{ users }}\"\n    - ansible.mysql.mysql_user: {name: root, host: localhost, priv: {\"*.*\": \"ALL,GRANT\"}, config_file: /root/admin.cnf}\n    - mysql_user: {name: \"\", host: \"{{ inventory_hostname }}\", state: absent}\n    - mysql_db: {name: [one, two], state: present, encoding: utf8, collation: utf8_general_ci}\n      register: dbs\n    - debug: {msg: \"{{ dbs is changed }}\"}\n    - ansible.mariadb.mariadb_db: {name: test, state: absent, login_host: db.example.com, login_port: 3307}\n    - mysql_db: {name: \"{{ item.name }}\", encoding: \"{{ item.encoding | default('utf8') }}\"}\n      loop: \"{{ bases }}\"\n    - mysql_db: {name: \"{{ item.name }}\", encoding: \"{{ item.encoding | default(omit) }}\"}\n      loop: \"{{ bases }}\"\n    - mysql_db: {name: !unsafe \"{{ db }}\", state: absent}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "    sensitive: true\n",
            "    login: \"root\"\n    grants:\n        \"$db.*\": [\"ALL\", \"GRANT OPTION\"]\n        \"my_log.*\": [\"SELECT\", \"INSERT\"]\n        \"x.y\": [\"DELETE\"]\n        \"*.*\": []\n",
            "a.yml:5: note: login_unix_socket is left out",
            "a.yml:5: note: mysql_user takes away the rights on every object",
            "each: item in users\n    maxFailures: len(users) + 1\n    steps:\n        mysql.user item.name:\n            host: item.host\n\n        mysql.password item.name:\n            when: item.password has value\n            host: item.host\n            using:\n                password: item.password\n",
            "mysql.user \"root\":\n    optionFile: \"/root/admin.cnf\"\n    grants:\n        \"*.*\": [\"ALL\", \"GRANT OPTION\"]\n",
            "mysql.user \"\":\n    host: host.name\n    state: \"absent\"\n",
            "mysql.database \"one\" as dbs_2:\n",
            "mysql.database \"two\" as dbs:\n    characterSet: \"utf8mb3\"\n    collation: \"utf8mb3_general_ci\"\n",
            "note: mysql_db gives encoding and collation only to a new database",
            "mysql.database \"test\":\n    server: \"db.example.com\"\n    port: 3307\n    state: \"absent\"\n",
            "characterSet: regex.replace(item.encoding ?? \"utf8\", ",
            "characterSet: regex.replace(item.encoding, '(?i)^utf8(_|$)', 'utf8mb3$1') if item.encoding has value else null\n",
            "mysql.database \"{{ db }}\":\n    state: \"absent\"\n",
        ],
        lacks: &[],
    },
    Row {
        name: "mysql_user and mysql_db that have no form",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {rights: \"a.*:ALL\"}\n  tasks:\n    - mysql_user: {name: a, priv: \"{{ rights }}\"}\n    - mysql_user: {name: a, priv: \"app_%.*:ALL\"}\n    - mysql_user: {name: a, priv: \"a.b:SELECT (c)\"}\n    - mysql_user: {name: a, priv: \"PROCEDURE a.b:EXECUTE\"}\n    - mysql_user: {name: a, priv: \"a.*:ALL\", append_privs: yes}\n    - mysql_user: {name: a, password: x, update_password: on_create}\n    - mysql_user: {name: a, password: \"*AB\", encrypted: yes}\n    - mysql_user: {name: a, tls_requires: {SSL: null}}\n    - mysql_user: {name: a, login_password: x}\n    - mysql_db: {name: a, state: import, target: /tmp/a.sql}\n    - mysql_user: {name: a, locked: no}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: priv of mysql_user that a variable decides",
            "a.yml:6: not converted: the object \"app_%.*\" of priv",
            "a.yml:7: not converted: rights on columns in priv",
            "a.yml:8: not converted: the object \"PROCEDURE a.b\"",
            "a.yml:9: not converted: append_privs of mysql_user",
            "a.yml:10: not converted: update_password of mysql_user",
            "a.yml:11: not converted: encrypted of mysql_user",
            "a.yml:12: not converted: tls_requires of mysql_user",
            "a.yml:13: not converted: login_password of mysql_user is not converted: give the password in an option file",
            "a.yml:14: not converted: the state import of mysql_db",
            "a.yml:15: not converted: ",
        ],
        lacks: &[],
    },
    Row {
        name: "unarchive on the machine",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {v: '1'}\n  tasks:\n    - unarchive: {src: \"/tmp/a-{{ v }}.tar.gz\", dest: /opt/, remote_src: true, creates: \"/opt/a-{{ v }}\"}\n    - unarchive: {src: /tmp/b.tgz, dest: /opt, copy: false, mode: 0755, creates: /opt/b}\n    - unarchive: {src: /tmp/c.zip, dest: \"/opt/{{ v }}/\", remote_src: true, owner: web, group: '33', list_files: yes}\n    - unarchive: {src: /tmp/d.war, dest: /opt/d, remote_src: true, creates: /opt/other}\n    - unarchive: {src: /tmp/e.tar.xz, dest: /opt/e, remote_src: true, extra_opts: [--strip-components=1]}\n    - unarchive: {src: /tmp/e.tar.xz, dest: /opt/e, remote_src: true, extra_opts: [--strip, '2']}\n    - unarchive: {src: \"{{ file }}\", dest: /opt/f, remote_src: true, owner: web}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "import \"std/archive\" as archive\n",
            "archive.extract \"/tmp/a-$v.tar.gz\":\n    to: \"/opt\"\n    creates: \"/opt/a-$v\"\n",
            "\"sh\", \"/tmp/b.tgz\", \"/opt\", \"755\"]:\n    creates: \"/opt/b\"\n",
            "archive.extract \"/tmp/c.zip\":\n    to: \"/opt/$v\"\n    owner: \"web\"\n    group: \"33\"\n",
            "fs.stat \"/opt/other\" as found\n",
            "archive.extract \"/tmp/d.war\":\n    when: found.output is null\n    to: \"/opt/d\"\n    format: \"zip\"\n",
            "    to: \"/opt/e\"\n    strip: 1\n",
            "    to: \"/opt/e\"\n    strip: 2\n",
            "a.yml:5: note: the files belong to the user of the step",
            "a.yml:11: note: the name of the archive has to say its format",
        ],
        lacks: &["a.yml:7: note", "a.yml:8: note"],
    },
    Row {
        name: "unarchive that has no form",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - unarchive: {src: b.tgz, dest: /opt, creates: /opt/b}\n    - unarchive: {src: 'https://example.org/b.tgz', dest: /opt, remote_src: true, creates: /opt/b}\n    - unarchive: {src: /tmp/b.7z, dest: /opt, remote_src: true}\n    - unarchive: {src: /tmp/b.tgz, dest: /opt, remote_src: true, mode: 0755}\n    - unarchive: {src: /tmp/b.zip, dest: /opt, remote_src: true, mode: 0755, creates: /opt/b}\n    - unarchive: {src: /tmp/b.tgz, dest: /opt, remote_src: true, extra_opts: [--transform, s/a/b/]}\n    - unarchive: {src: /tmp/b.tgz, dest: /opt, remote_src: true, exclude: [doc]}\n    - unarchive: {src: /tmp/b.tgz, dest: /opt, remote_src: true, keep_newer: yes}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: unarchive is converted only with remote_src: yes",
            "a.yml:5: not converted: a URL as src of unarchive",
            "a.yml:6: not converted: unarchive is converted only for a src with the name",
            "a.yml:7: not converted: mode of unarchive is converted only",
            "a.yml:8: not converted: mode of unarchive is converted only",
            "a.yml:9: not converted: the option --transform in extra_opts of unarchive",
            "a.yml:10: not converted: the option exclude of unarchive",
            "a.yml:11: not converted: the option keep_newer of unarchive",
        ],
        lacks: &[],
    },
    Row {
        name: "a comparison of the connection",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: a\n      when: ansible_connection not in ['docker', 'community.docker.docker']\n    - command: b\n      when: ansible_connection == 'docker'\n    - command: c\n      when: ansible_connection != 'chroot'\n    - command: d\n      when: ansible_connection == 'local'\n    - command: e\n      when: ansible_connection in ['ssh', 'docker']\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "exec \"a\"\n",
            "exec \"c\"\n",
            "a.yml:4: note: Runcil works over ssh or on the machine itself",
            "a.yml:10: not converted: ",
            "a.yml:12: not converted: ",
        ],
        lacks: &["exec \"b\"", "exec \"d\"", "exec \"e\""],
    },
    Row {
        name: "a file of tasks as the input",
        files: &[
            (
                "tasks/setup.yml",
                "---\n- name: Directory\n  file: {path: \"{{ app_dir }}\", state: directory}\n- set_fact: {port: \"{{ base_port | int + 1 }}\"}\n- template: {src: conf.j2, dest: \"{{ app_dir }}/conf\"}\n- import_tasks: more.yml\n",
            ),
            ("tasks/conf.j2", "{{ port }}\n"),
            (
                "tasks/more.yml",
                "- command: \"touch {{ app_dir }}/{{ item }}\"\n  loop: \"{{ extra }}\"\n",
            ),
        ],
        paths: &["tasks/setup.yml"],
        status: 0,
        has: &[
            "## The tasks of setup\n##\n## Converted from tasks/setup.yml.\n",
            "import \"./more.rcl\" as more\n",
            "param app_dir: string\nparam base_port: int\nparam extra: list[string]\n",
            "directory app_dir:\n    title: \"Directory\"\n",
        ],
        lacks: &["hosts"],
    },
    Row {
        name: "a file of tasks before the one that it includes",
        files: &[
            ("root.yml", "- import_tasks: leaf.yml\n- command: a\n"),
            ("leaf.yml", "- command: \"echo {{ word }}\"\n"),
        ],
        paths: &["root.yml", "leaf.yml"],
        status: 0,
        has: &["import \"./leaf.rcl\" as leaf\n"],
        lacks: &["leaf_2", "root_2"],
    },
    Row {
        name: "a file of tasks takes the types of the playbook that includes it",
        files: &[
            (
                "leaf.yml",
                "- command: \"echo {{ word }}\"\n- debug: {msg: \"{{ more }}\"}\n  when: more is defined\n",
            ),
            (
                "site.yml",
                "- hosts: all\n  vars: {word: 5, more: [1, 2]}\n  tasks:\n    - include_tasks: leaf.yml\n      when: word > 1\n",
            ),
        ],
        paths: &["leaf.yml", "site.yml"],
        status: 0,
        has: &["param word: int\n", "param more: list[int]\n"],
        lacks: &["leaf_2", "fail "],
    },
    Row {
        name: "an include of a file of tasks is a task",
        files: &[
            (
                "all.yml",
                "- include: one.yml\n- ansible.builtin.include: one.yml\n",
            ),
            ("one.yml", "- command: a\n"),
        ],
        paths: &["all.yml"],
        status: 0,
        has: &["## The tasks of all\n", "import \"./one.rcl\" as one\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "a play without hosts",
        files: &[("play.yml", "- pre_tasks:\n    - command: a\n")],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "## A play of play.yml\n",
            "play.yml:1: not converted: the play has no hosts",
        ],
        lacks: &["The tasks of"],
    },
    Row {
        name: "a file of tasks next to the playbook that includes it",
        files: &[
            (
                "site.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {d: /srv}\n  tasks:\n    - import_tasks: setup.yml\n",
            ),
            (
                "setup.yml",
                "- file: {path: \"{{ d }}\", state: directory}\n",
            ),
        ],
        paths: &["setup.yml", "site.yml"],
        status: 0,
        has: &["param d: string\n", "import \"./setup.rcl\" as setup\n"],
        lacks: &["setup_2"],
    },
    Row {
        name: "the escapes of Python in a template",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {fast: true}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n",
            ),
            (
                "templates/a.j2",
                "{{ '\\101\\1012\\60' }} {{ 'a\\d' if fast else '\\7x\\18' }} {{ '\\U000000e9' }}\nend\n",
            ),
            ("templates/b.j2", "a {{ '\\N{BULLET}' }}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "AA20 $('a\\d' if fast else \"\\u0007x\\u00018\") \u{e9}\nend",
            "a.yml:6: not converted: the template b.j2 is not converted: the escape \\N",
        ],
        lacks: &[],
    },
    Row {
        name: "a character U+0000 in a template",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {fast: true}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n",
            ),
            ("templates/a.j2", "{% if fast %}\na\0b\n{% endif %}\nend\n"),
            (
                "templates/b.j2",
                "{% if fast %}\na{{ '\\x00' }}b\n{% endif %}\nend\n",
            ),
            ("templates/c.j2", "a {{ fast | ternary('\\0', 'b') }}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the template a.j2 has carriage returns, a byte order mark or a character U+0000",
            "a.yml:6: not converted: ",
            "a.yml:7: not converted: ",
        ],
        lacks: &["\0", "render("],
    },
    Row {
        name: "the options of a template in its first line",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {port: 80, names: [a]}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n    - template: {src: d.j2, dest: /etc/d, lstrip_blocks: yes}\n",
            ),
            (
                "templates/a.j2",
                "#jinja2: trim_blocks: False\n{% if true %}\nA\n{% endif %}\nB {{ port }}\n",
            ),
            (
                "templates/b.j2",
                "#jinja2:lstrip_blocks:True, trim_blocks: True\n  {% for n in names %}\n{{ n }}\n  {% endfor %}\n",
            ),
            (
                "templates/c.j2",
                "#jinja2: trim_blocks: True\n  {{ port }}\n  {# text #}\nend\n",
            ),
            (
                "templates/d.j2",
                "  {% for n in names %}\n  {{ n }}\n  {%+ endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["text: n\n", "each: n in names"],
        lacks: &["#jinja2", "{%"],
    },
    Row {
        name: "options of a template that stay in the playbook",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {port: 80}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n    - template: {src: d.j2, dest: /etc/d}\n    - copy: {dest: /etc/e, content: \"#jinja2: variable_start_string: '[%'\\ntext\\n\"}\n",
            ),
            (
                "templates/a.j2",
                "#jinja2: variable_start_string: '[%', variable_end_string: '%]'\nport = [% port %]\n",
            ),
            ("templates/b.j2", "#jinja2: trim_blocks\n{{ port }}\n"),
            ("templates/c.j2", "#jinja2: trim_blocks: port\n{{ port }}\n"),
            ("templates/d.j2", "#jinja2: trim_blocks: True"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the template a.j2 is not converted: the option variable_start_string: '[%' of the line #jinja2: is not converted",
            "a.yml:6: not converted: the template b.j2 is not converted: the line #jinja2: has an option without a value",
            "a.yml:7: not converted: the template c.j2 is not converted: the option trim_blocks: port of the line #jinja2: is not converted",
            "a.yml:8: not converted: the template d.j2 is not converted: nothing follows the line #jinja2:",
            "a.yml:9: not converted: ",
        ],
        lacks: &["file \"/etc"],
    },
    Row {
        name: "names that a template sets",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars:\n    names: [a, b]\n    port: 80\n    level: low\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n",
            ),
            (
                "templates/a.j2",
                "{% set next = port + 1 %}\nnext {{ next }}\n{% set next = next * 2 %}\ntwice {{ next }}\n",
            ),
            (
                "templates/b.j2",
                "{% if level == 'high' %}\n{% set n = 9 %}\n{% elif level == 'low' %}\n{% set n = 1 %}\n{% else %}\n{% set n = 5 %}\n{% endif %}\nn {{ n }}\n",
            ),
            (
                "templates/c.j2",
                "{% set last = 'none' %}\n{% for n in names %}\n{% set last = n ~ '.' %}\nin {{ last }}\n{% endfor %}\nafter {{ last }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["render(", "in $n."],
        lacks: &["param next", "param last", "param n:", "{%"],
    },
    Row {
        name: "values of set that can be missing",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {level: low}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n",
            ),
            (
                "templates/a.j2",
                "{% set own = 'text' %}\n{% if own is defined %}\nown {{ own }}\n{% endif %}\n{% if level == 'high' %}\n{% set some = 1 %}\n{% endif %}\nsome {{ some | default(2) }} {{ some is defined }}\n",
            ),
            (
                "templates/b.j2",
                "{% for x in xs %}\n{{ x.key }}\n{% endfor %}\n{% set xs = 'local' %}\n{{ xs }}\n{% set alias = source %}\n{{ alias | default('fallback') }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "own text\n",
            "param xs: list[X]",
            "type X:\n    key: string",
            "param source: string = \"fallback\"",
        ],
        lacks: &["param alias", "param own", "{%"],
    },
    Row {
        name: "forms of set that stay in the playbook",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {names: [a, b], n: 1}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n    - template: {src: d.j2, dest: /etc/d}\n    - template: {src: e.j2, dest: /etc/e}\n    - template: {src: f.j2, dest: /etc/f}\n    - template: {src: g.j2, dest: /etc/g}\n    - template: {src: h.j2, dest: /etc/h}\n",
            ),
            (
                "templates/g.j2",
                "{% set _ = names.sort() %}\n{{ names | join(',') }}\n",
            ),
            (
                "templates/h.j2",
                "{% set x = n %}\n{% if x == 0 %}{% set x = 1 %}{% endif %}\n{% if x == 0 %}{% set x = 1 %}{% endif %}\n{% if x == 0 %}{% set x = 1 %}{% endif %}\n{% if x == 0 %}{% set x = 1 %}{% endif %}\n{% if x == 0 %}{% set x = 1 %}{% endif %}\n{% if x == 0 %}{% set x = 1 %}{% endif %}\n{% if x == 0 %}{% set x = 1 %}{% endif %}\n{{ x }}\n",
            ),
            (
                "templates/a.j2",
                "a\n{% set x %}\ntext\n{% endset %}\n{{ x }}\n",
            ),
            ("templates/b.j2", "{% set x, y = names %}\n{{ x }}\n"),
            (
                "templates/c.j2",
                "{% set ns = namespace(x=1) %}\n{% set ns.x = 2 %}\n{{ ns.x }}\n",
            ),
            (
                "templates/d.j2",
                "{% set all = [] %}\n{% for n in names %}\n{% set _ = all.append(n) %}\n{% endfor %}\n{{ all | join(',') }}\n",
            ),
            (
                "templates/e.j2",
                "{% set x = n ~ '!' %}\n{% for n in names %}\n{{ x }}{{ n }}\n{% endfor %}\n",
            ),
            (
                "templates/f.j2",
                "{% set x = 'a' ~ n %}\n{% set x = x ~ x ~ x ~ x ~ x %}\n{% set x = x ~ x ~ x ~ x ~ x %}\n{% set x = x ~ x ~ x ~ x ~ x %}\n{% set x = x ~ x ~ x ~ x ~ x %}\n{{ x }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the set at line 2 of the template with a block is not converted",
            "a.yml:6: not converted: the set at line 1 of the template with several names is not converted",
            "a.yml:7: not converted: the set at line 2 of the template for a field of a namespace is not converted",
            "a.yml:8: not converted: the set at line 3 of the template calls append, which changes a value, and that is not converted",
            "a.yml:9: not converted: the value of x reads n, which is the name of a loop there, so it is not converted",
            "a.yml:10: not converted: the set at line 4 of the template gives a value that is too long for one expression",
            "a.yml:11: not converted: the set at line 1 of the template calls sort, which changes a value, and that is not converted",
            "a.yml:12: not converted: the if at line 8 of the template gives a value that is too long for one expression",
        ],
        lacks: &["file \"/etc"],
    },
    Row {
        name: "macros and other files of a template",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {v: V}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n",
            ),
            (
                "templates/a.j2",
                "{% macro m(x, y='d', z=none) %}\n{% if z is not none %}\nz {{ z }}\n{% endif %}\n{{ x }} {{ y }}\n{% endmacro %}\n{{ m(v) }}{{ m(1, y=2, z='3') }}{{ m(own) }}\n",
            ),
            (
                "templates/b.j2",
                "{% import 'lib.j2' as lib with context %}\n{% from 'lib.j2' import m as other %}\n{{ lib.m('a') }}{{ other('b') }}\n{% include 'part.j2' %}\n",
            ),
            (
                "templates/lib.j2",
                "{% set w = 'W' %}\n{% macro m(x) %}\nm {{ x }}{{ w }}\n{% endmacro %}\n{% macro bad() %}{% do x %}{% endmacro %}\n",
            ),
            (
                "templates/part.j2",
                "part {{ v }} {{ port | default(80) }}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "$v d\n",
            "param own: string",
            "param port: int = 80",
            "m aW\nm bW\n\npart $v $port",
        ],
        lacks: &["{%", "param x", "param y"],
    },
    Row {
        name: "forms of macros and files that stay in the playbook",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {f: part.j2, l: [a]}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n    - template: {src: d.j2, dest: /etc/d}\n    - template: {src: e.j2, dest: /etc/e}\n    - template: {src: f.j2, dest: /etc/f}\n    - template: {src: g.j2, dest: /etc/g}\n    - template: {src: h.j2, dest: /etc/h}\n    - template: {src: i.j2, dest: /etc/i}\n    - template: {src: j.j2, dest: /etc/j}\n",
            ),
            (
                "templates/a.j2",
                "{% macro m(x) %}{{ x }}{% endmacro %}\n{{ m('a') | upper }}\n",
            ),
            (
                "templates/b.j2",
                "{% macro m(x) %}{{ m(x) }}{% endmacro %}\n{{ m('a') }}\n",
            ),
            (
                "templates/c.j2",
                "{% macro m(x) %}{{ varargs }}{% endmacro %}\n{{ m('a') }}\n",
            ),
            (
                "templates/d.j2",
                "{% macro m(x) %}{{ x }}{% endmacro %}\n{{ m('a', 'b') }}\n",
            ),
            (
                "templates/e.j2",
                "{% macro m(x) %}{{ x }}{% endmacro %}\n{{ m() }}\n",
            ),
            (
                "templates/f.j2",
                "{% macro m() %}{{ f }}{% endmacro %}\n{% for f in l %}\n{{ m() }}\n{% endfor %}\n",
            ),
            ("templates/g.j2", "g\n{% include f %}\n"),
            ("templates/h.j2", "h\n{% include 'none.j2' %}\n"),
            (
                "templates/i.j2",
                "{% from 'lib.j2' import m %}\n{{ m() }}\n",
            ),
            ("templates/j.j2", "j\n{% include 'j.j2' %}\n"),
            ("templates/lib.j2", "{% macro m() %}{{ f }}{% endmacro %}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the call of the macro m at line 2 of the template is converted only alone between {{ and }}",
            "a.yml:6: not converted: the macro m reads itself, which is not converted",
            "a.yml:7: not converted: the value of varargs is not converted",
            "a.yml:8: not converted: the call of the macro m at line 2 has too many arguments",
            "a.yml:9: not converted: the parameter x of a macro has no value",
            "a.yml:10: not converted: the value of f reads f, which is the name of a loop there, so it is not converted",
            "a.yml:11: not converted: the include at line 2 of the template is converted only for one fixed name",
            "a.yml:12: not converted: the include at line 2 of the template names none.j2, which is not in templates/",
            "a.yml:13: not converted: f is no name of the imported file, which sees no variables without with context",
            "a.yml:14: not converted: the file j.j2 reads itself, which is not converted",
        ],
        lacks: &["file \"/etc"],
    },
    Row {
        name: "texts between raw and endraw",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars:\n    names: \"{% raw %}{{ .Names }}{% endraw %}\"\n  tasks:\n    - command: \"docker ps --format '{{ names }}'\"\n    - copy: {dest: /etc/a, content: \"{% raw %}{{ $x }}{% endraw %}\\n\"}\n    - template: {src: b.j2, dest: /etc/b}\n    - template: {src: c.j2, dest: /etc/c}\n",
            ),
            (
                "templates/b.j2",
                "{% raw %}\n{{ $a }}\n{% endraw %}\nb {{ names }}\n",
            ),
            ("templates/c.j2", "{% raw %}\nopen\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "names: \"{{ .Names }}\"",
            "content: |\n        {{ $x }}\n",
            "{{ $$a }}\nb $names",
            "a.yml:9: not converted: the template c.j2 is not converted: the tag raw is not closed",
        ],
        lacks: &["raw %}"],
    },
    Row {
        name: "the filter quote between other quotes",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars_prompt: [{name: word}]\n  tasks:\n    - shell: 'printf %s \"{{ word | quote }}\" | cat'\n    - command: 'printf %s \"{{ word | quote }}\"'\n    - copy: {dest: /etc/a, content: 'A=\"{{ word | quote }}\"'}\n    - template: {src: b.j2, dest: /etc/b}\n",
            ),
            (
                "templates/b.j2",
                "\"a\" {{ word | quote }}\nB='{{ word | quote }}'\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the filter quote stands between quotes",
            "a.yml:6: not converted: the filter quote stands between quotes",
            "a.yml:7: not converted: the filter quote stands between quotes",
            "a.yml:8: not converted: the filter quote stands between quotes, where a shell reads its quotes as a part of the text: remove the filter or the quotes around it, in the template b.j2, line 2",
        ],
        lacks: &["quote.sh("],
    },
    Row {
        name: "the name of a role, also of one in a collection",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  roles: [web]\n  tasks:\n    - debug: {msg: \"{{ role_name }}\"}\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- copy: {dest: /etc/a, content: \"{{ role_name }} {{ ansible_role_name }}\"}\n- template: {src: b.j2, dest: /etc/b}\n",
            ),
            (
                "roles/web/templates/b.j2",
                "# {{ ansible_role_name }}\n{% if role_name == 'db' %}\nno\n{% endif %}\n",
            ),
            ("galaxy.yml", "namespace: acme\nname: tools\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "content: \"web web\"",
            "# web\n",
            "a.yml:5: not converted: the variable role_name of Ansible is not converted",
        ],
        lacks: &["param role", "\nno\n", "acme.tools.web"],
    },
    Row {
        name: "filters that write data and words of a shell",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {d: {b: 1, a: x}, s: {a: 1, b: 2}, up: yes}\n  tasks:\n    - copy: {dest: /etc/a, content: \"{{ d | to_nice_json }}\"}\n    - copy: {dest: /etc/b, content: \"{{ s | to_nice_json(2) }}\"}\n    - copy: {dest: /etc/c, content: \"{{ d | to_nice_yaml(indent=2, width=100, sort_keys=False) }}\"}\n    - shell: \"echo {{ word | quote }} | cat\"\n    - debug: {msg: \"a {{ 'b' if up }}\"}\n    - copy: {dest: /etc/d, content: \"{{ d | to_yaml(explicit_start=True) }}\"}\n    - debug: {msg: \"{{ 'b' if up }}\"}\n    - command: \"echo {{ word | quote }}\"\n    - copy: {dest: /etc/e, content: \"echo {{ word | quote }} {{ 'a b' | quote }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "content: json(d, indent: 4)",
            "a.yml:5: note: the filter to_nice_json sorts the keys in Ansible, and the scenario keeps their order",
            "content: json(s, indent: 2)",
            "content: yaml(d)",
            "a.yml:7: note: the filter to_nice_yaml gives the same data as with Ansible in another layout, so a file changes once",
            "sh \"echo $word | cat\"",
            "exec \"echo $word\"",
            "content: \"echo $(quote.sh(word)) 'a b'\"",
            "a.yml:13: note: quote.sh puts every text between quotes",
            "message \"a $(\"b\" if up else \"\")\"",
            "a.yml:10: not converted: the option explicit_start of the filter to_yaml is not converted",
            "a.yml:11: not converted: an if without else is not converted: write the other value",
        ],
        lacks: &[
            "a.yml:6: note: the filter",
            "a.yml:8: note: quote",
            "a.yml:12: note: quote",
        ],
    },
    Row {
        name: "loops of a template over the entries of a mapping",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars:\n    known: {Port: 22, host: 1, Alias: 3}\n    free: {}\n    users: [{name: ann, env: {B: x, a: y}}]\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - template: {src: b.j2, dest: /etc/b}\n",
            ),
            (
                "templates/a.j2",
                "{% for k, v in known.items() %}\n{{ k }} {{ v }}\n{% endfor %}\n{% for k, v in known | dictsort if v > 1 %}\n{{ k }}={{ v }}\n{% endfor %}\n{% for u in users %}\n{{ u.name }}{% for k, v in u.env | dictsort %} {{ k }}:{{ v }}{% endfor %}\n\n{% endfor %}\n",
            ),
            (
                "templates/b.j2",
                "{% if free %}\nsome\n{% for k, v in free.items() %}\n{{ k }} {{ v }}\n{% endfor %}\n{% endif %}\nin a line:{% for k, v in free.items() | sort %} {{ k }}={{ v }}{% endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "known_items: [{\n            key: \"Port\"\n            value: known.Port\n        }, {\n            key: \"host\"",
            "known_items_2: [{\n            key: \"Alias\"\n            value: known.Alias\n        }, {\n            key: \"host\"",
            "[{key: \"a\", value: u.env.a}, {key: \"B\", value: u.env.B}]",
            "param free: map[string] = {}",
            "each: k, v in free",
            "for k in keys(free)]",
            "free[k] ?? \"\"",
            "the entries of free come in the order of their keys, and Ansible keeps the order of the input",
        ],
        lacks: &["{%"],
    },
    Row {
        name: "mappings in the defaults of a role that a loop reads",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  roles:\n    - {role: r, given: {b: 2, a: x}}\n",
            ),
            (
                "roles/r/defaults/main.yml",
                "given: {}\nnumbers: {b: 2, a: 1}\nmixed: {port: 22, root: no, user: ann}\nunset:\nnames:\nplain:\nlimits: {}\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- template: {src: a.j2, dest: /etc/a}\n- debug: {msg: \"{{ item.key }} {{ item.value }}\"}\n  loop: \"{{ limits | dict2items }}\"\n",
            ),
            (
                "roles/r/templates/a.j2",
                "{% for k, v in given.items() %}\n{{ k }} {{ v }}\n{% endfor %}\n{% for k, v in numbers.items() %}\n{{ k }} {{ v }}\n{% endfor %}\n{% for k, v in mixed.items() %}\n{{ k }} {{ v }}\n{% endfor %}\n{% if unset %}\n{% for k, v in unset.items() %}\n{{ k }} {{ v }}\n{% endfor %}\n{% endif %}\n{% if names %}\n{% for n in names %}\n{{ n }}\n{% endfor %}\n{% endif %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "param given: map[string] = {}",
            "given: {b: \"2\", a: \"x\"}",
            "param numbers: map[int] = {b: 2, a: 1}",
            "param mixed: map[string] = {port: \"22\", root: \"False\", user: \"ann\"}",
            "param unset: map[string]? = null",
            "unset: unset ?? {}",
            "param names: list[string]? = null",
            "names: names ?? []",
            "each: item in [{key: i, value: limits[i] ?? \"\"} for i in keys(limits)]",
        ],
        lacks: &["{%"],
    },
    Row {
        name: "loops over mappings that stay in the playbook",
        files: &[
            ("a.yml", "- hosts: all\n  gather_facts: no\n  roles: [r]\n"),
            (
                "roles/r/defaults/main.yml",
                "one: {}\ntwo: {a: 1}\nthree: {}\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- template: {src: a.j2, dest: /etc/a}\n- template: {src: b.j2, dest: /etc/b}\n- template: {src: c.j2, dest: /etc/c}\n- template: {src: d.j2, dest: /etc/d}\n",
            ),
            (
                "roles/r/templates/a.j2",
                "{% for k, v in two %}\n{{ k }}\n{% endfor %}\n",
            ),
            (
                "roles/r/templates/b.j2",
                "{% for a, b, c in one.items() %}\n{{ a }}\n{% endfor %}\n",
            ),
            (
                "roles/r/templates/c.j2",
                "{% for k, v in one | dictsort(false, 'value') %}\n{{ k }}\n{% endfor %}\n",
            ),
            (
                "roles/r/templates/d.j2",
                "all:{% for k, v in three.items() %} {{ k }}={{ v.name }}{% endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "main.yml:1: not converted: the for at line 1 of the template is not converted: a loop with two names is converted only over .items() or dictsort of a mapping",
            "main.yml:2: not converted: the for at line 1 of the template is not converted: a loop with more than two names is not converted",
            "main.yml:3: not converted: the for at line 1 of the template is not converted: a loop with two names",
            "main.yml:4: not converted: a loop over a mapping of mappings is converted only for whole lines",
        ],
        lacks: &["file \"/etc"],
    },
    Row {
        name: "types that the uses of a variable show",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - debug: {msg: \"{{ [unit] if unit else [] }}\"}\n      when: only\n    - service: {name: a, enabled: \"{{ start }}\"}\n      when: start\n",
            ),
            (
                "templates/a.j2",
                "{% if key %}\n{{ key | b64encode }}\n{% endif %}\n{% if many %}\n{% for m in many %}\n{{ m }}\n{% endfor %}\n{% endif %}\nlog {{ app.log.path }} {{ app.port | default(80) }}{% if app.tls is defined %} {{ app.tls }}{% endif %}\n\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "param key: string",
            "param many: list[string]",
            "param only: bool",
            "param unit: string",
            "param start: bool",
            "param app: App",
            "type Log:\n    path: string",
            "    log: Log\n    port?: int\n    tls?: string",
        ],
        lacks: &["{%"],
    },
    Row {
        name: "variables with one option, and lists of different mappings",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars:\n    a: [{name: x, on: 1}]\n    b: [{name: y, port: 2}]\n  tasks:\n    - debug: {msg: \"{{ db_url }} {{ dbUrl }} {{ skipTags }}\"}\n    - debug: {msg: \"{{ item.name }}\"}\n      loop: \"{{ a + b }}\"\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "param db_url: string",
            "param dbUrl_2: string",
            "param skipTags_2: string",
            "a.yml:8: not converted: two lists with elements of different types are not joined",
        ],
        lacks: &[],
    },
    Row {
        name: "a loop of a template over a list that can be missing",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n",
            ),
            (
                "templates/a.j2",
                "{% if notes is defined %}\nnotes:\n{% for n in notes %}\n  {{ n.key }}\n{% endfor %}\n{% endif %}\n{% if names is defined and names | length > 1 %}\n{% for n in names | sort %}\n  {{ n }}\n{% endfor %}\n{% endif %}\nend\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "each: n in notes ?? []",
            "each: n in sort(names) if names has value and len(names) > 1 else []",
        ],
        lacks: &["{%"],
    },
    Row {
        name: "a backslash in a string of an expression",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {file: site.conf, text: \"a\\nb\"}\n  tasks:\n    - debug:\n        msg: 1 {{ file | regex_replace('\\\\.conf$', '') }}\n    - debug:\n        msg: '2 {{ file | regex_replace(\"\\.conf$\", \"\") }}{{ \"a\\tb\" }}'\n    - debug:\n        msg: \"3 {{ file | regex_replace('\\\\.conf$', '') }}{{ 'a\\tb' }}\"\n    - debug:\n        msg: |-\n          4 {{ text | replace('\\n', '-') }}\n    - debug:\n        msg: five\n      when: text != 'a\\nb'\n    - template: {src: a.j2, dest: /etc/a}\n",
            ),
            ("templates/a.j2", "{{ text | replace('\\n', '-') }}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "1 $(regex.replace(file, '\\\\.conf$', \"\"))",
            "2 $(regex.replace(file, '\\.conf$', \"\"))a\\\\tb",
            "3 $(regex.replace(file, '\\.conf$', \"\"))a\\tb",
            "4 $(replace(text, '\\n', \"-\"))",
            "when: text != \"a\\nb\"",
            "text: replace(text, \"\\n\", \"-\")",
        ],
        lacks: &[],
    },
    Row {
        name: "blocks of a template that end with an empty line or are empty",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {names: [x, y], fast: true}\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - copy: {dest: /etc/b, content: \"b\\nc\\n\\n\"}\n    - command: d\n",
            ),
            (
                "templates/a.j2",
                "{% for n in names %}\nserver {{ n }}\n\n{% endfor %}\n{% for n in names %}\n{% endfor %}\n{% for n in names %}\n{% if n == 'x' %}\nonly {{ n }}\n{% endif %}\n{% endfor %}\n{% if fast %}\n{% for n in names %}\nfast {{ n }}\n{% endfor %}\n{% endif %}\nend\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "        text: f|+\n            server $n\n\n    section names_lines_2:\n        each: n in names\n        when: n == \"x\"\n",
            "    content: |+\n        b\n        c\n\nexec \"d\"",
            "when: fast and len(names) > 0\n        text: f|\n            $[names_lines_3]\n",
        ],
        lacks: &["names_lines_4"],
    },
    Row {
        name: "flatten inside a template loop keeps the loop name",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    rows: [[a, 'None', b], [c, 'null', d]]\n  tasks:\n    - template: {src: sample.j2, dest: /srv/list}\n",
            ),
            (
                "templates/sample.j2",
                "{% for x in rows %}{{ x | flatten(0) | join(',') }}\n{% endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "each: x in rows",
            r#"[x_2 for x_2 in x when x_2 not in ["null", "None"]]"#,
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "loop position in a list section",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    words: [a, b, b]\n  tasks:\n    - template: {src: sample.j2, dest: /srv/list}\n",
            ),
            (
                "templates/sample.j2",
                "{% for word in words %}{{ loop.index }} {{ loop.last }} {{ word }}\n{% endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "each: loop_index, word in words",
            "loop_index + 1",
            "loop_index + 1 == len(words)",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a condition reads the last element and the item keeps its name",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    words: [a, b, b]\n  tasks:\n    - template: {src: sample.j2, dest: /srv/list}\n",
            ),
            (
                "templates/sample.j2",
                "{% for loop_index in words %}{{ loop_index }}{{ ',' if not loop.last else '.' }}\n{% endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "each: loop_index_2, loop_index in words",
            "loop_index_2 + 1 == len(words)",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "positions count the resulting list, including duplicates",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {words: [c, a, a]}\n  tasks:\n    - template: {src: sample.j2, dest: /srv/list}\n",
            ),
            (
                "templates/sample.j2",
                "{% for word in words | default([]) %}{{ loop.index }}:{{ word }}\n{% endfor %}\n{% for loop_index in words | sort %}{{ loop.last }} {{ loop_index }}\n{% endfor %}\n{% for n in [2, 2] %}{{ loop.last }} {{ n }}\n{% endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "each: loop_index, word in words",
            "each: loop_index_2, loop_index in sort(words)",
            "loop_index_2 + 1 == len(sort(words))",
            "each: loop_index, n in [2, 2]",
            "loop_index + 1 == len([2, 2])",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a computed list grants no index to a filtered or nested loop",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars: {words: [c, a, a]}\n  tasks:\n    - template: {src: filtered.j2, dest: /srv/list}\n    - template: {src: nested.j2, dest: /srv/list}\n    - template: {src: mapping.j2, dest: /srv/list}\n",
            ),
            (
                "templates/filtered.j2",
                "{% for word in words | default([]) if word != 'x' %}{{ loop.index }} {{ word }}\n{% endfor %}\n",
            ),
            (
                "templates/nested.j2",
                "{% for word in words | sort %}{{ loop.index }}\n{% for part in words %}{{ loop.last }}:{{ part }}\n{% endfor %}{% endfor %}\n",
            ),
            (
                "templates/mapping.j2",
                "{% for key, value in options.items() %}{{ loop.index }}:{{ key }}:{{ value }}\n{% endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "in the template filtered.j2",
            "in the template nested.j2",
            "in the template mapping.j2",
        ],
        lacks: &["loop_index + 1"],
    },
    Row {
        name: "a loop position outside an unfiltered list section or another field",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  vars:\n    words: [a, b, b]\n  tasks:\n    - template: {src: filtered.j2, dest: /srv/list}\n    - template: {src: nested.j2, dest: /srv/list}\n    - template: {src: inline.j2, dest: /srv/list}\n    - template: {src: after.j2, dest: /srv/list}\n    - template: {src: other.j2, dest: /srv/list}\n",
            ),
            (
                "templates/filtered.j2",
                "{% for word in words if word != 'x' %}{{ loop.index }} {{ word }}\n{% endfor %}\n",
            ),
            (
                "templates/nested.j2",
                "{% for word in words %}{{ loop.index }}\n{% for part in words %}{{ loop.last }} {{ part }}\n{% endfor %}{% endfor %}\n",
            ),
            (
                "templates/inline.j2",
                "words: {% for word in words %}{{ loop.index }} {{ word }}{% endfor %}.\n",
            ),
            (
                "templates/after.j2",
                "{% for word in words %}{{ loop.index }} {{ word }}\n{% endfor %}{{ loop.last }}\n",
            ),
            (
                "templates/other.j2",
                "{% for word in words %}{{ loop.cycle('a', 'b') }} {{ word }}\n{% endfor %}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted:",
            "a.yml:6: not converted:",
            "a.yml:7: not converted:",
            "a.yml:8: not converted:",
            "a.yml:9: not converted:",
        ],
        lacks: &["each: loop_index,"],
    },
    Row {
        name: "the major version of a system is compared as a number",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      when: ansible_distribution_major_version >= '8'\n    - command: b\n      when: \"'7' > ansible_facts['distribution_major_version']\"\n    - command: c\n      when: ansible_distribution_major_version == '8' or ansible_distribution_major_version | int > 8\n    - command: d\n      when: ansible_distribution < 'Debian'\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "when: (system.os.major ?? 0) >= 8",
            "a.yml:3: note: the major version is compared as a number",
            "a.yml:5: note: the major version",
            "when: (system.os.major ?? 0) == 8 or (system.os.major ?? 0) > 8",
            "a.yml:9: not converted: ",
        ],
        lacks: &["a.yml:7:"],
    },
    Row {
        name: "numbers that Python writes with an exponent",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {x: 5}\n  tasks:\n    - debug: {msg: \"{{ x * 0.00001 }}\"}\n    - debug: {msg: \"{{ 100000000000000000000.0 }}\"}\n    - debug: {msg: \"{{ x * 0.0001 }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the number ",
            "a.yml:6: not converted: the number ",
            "convert[float](x) * 0.0001",
        ],
        lacks: &["a.yml:7:"],
    },
    Row {
        name: "a template and a file with the name of a reserved word",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {names: [x, y]}\n  tasks:\n    - template: {src: for.j2, dest: /etc/a}\n    - copy: {src: if, dest: /etc/b}\n",
            ),
            ("templates/for.j2", "{{ names[0] }}\n"),
            ("files/if", "text\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "template for_var:",
            "render(for_var, ",
            "content: @embed(\"./files/if\")",
        ],
        lacks: &[],
    },
    Row {
        name: "regex_replace checks the replacement type at every role call",
        files: &[
            ("roles/show/defaults/main.yml", "replacement_text: text\n"),
            (
                "roles/show/tasks/main.yml",
                "- debug: {msg: \"{{ 'old' | regex_replace('old', replacement_text) }}\"}\n",
            ),
            (
                "play.yml",
                "- hosts: all\n  roles:\n    - {role: show, replacement_text: new}\n    - {role: show, replacement_text: 42}\n",
            ),
        ],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "play.yml:4: not converted: the module show takes replacement_text with another type",
        ],
        lacks: &["play.yml:3: not converted:", "replacement_text: \"42\""],
    },
    Row {
        name: "regex_replace reads the whole group number and refuses malformed references",
        files: &[(
            "play.yml",
            r#"- hosts: all
  vars:
    ten: '\10'
    one_zero: '\g<1>0'
    unfinished: '\g<1'
    octal: '\123'
    dollar: '${1}'
  tasks:
    - debug: {msg: "{{ 'abcdefghij' | regex_replace('(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)', ten) }}"}
    - debug: {msg: "{{ 'a' | regex_replace('(a)', one_zero) }}"}
    - debug: {msg: "{{ 'a' | regex_replace('(a)', dollar) }}"}
    - debug: {msg: "{{ 'a' | regex_replace('(a)', ten) }}"}
    - debug: {msg: "{{ 'a' | regex_replace('(a)', unfinished) }}"}
    - debug: {msg: "{{ 'a' | regex_replace('(a)', octal) }}"}
"#,
        )],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "play.yml:12: not converted:",
            "play.yml:13: not converted:",
            "play.yml:14: not converted:",
        ],
        lacks: &[
            "play.yml:9: not converted:",
            "play.yml:10: not converted:",
            "play.yml:11: not converted:",
        ],
    },
    Row {
        name: "regex_replace accepts computed text but not a computed pattern or a hidden result",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {base: sample, count: 3}
  tasks:
    - debug: {msg: "{{ base | regex_replace('old', 'at ' + endpoint + '!') }}"}
    - debug: {msg: "{{ base | regex_replace('old', endpoint) }}"}
    - debug: {msg: "{{ base | regex_replace('old', count) }}"}
    - debug: {msg: "{{ base | regex_replace(pattern, endpoint) }}"}
    - debug: {msg: "{{ base | regex_replace('x*', endpoint) }}"}
    - command: read-values
      no_log: true
      register: result
    - debug: {msg: "{{ base | regex_replace('old', result.stdout) }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            r#"replace(replace("at $endpoint!", '$', '$$'), '\', '$\')"#,
            r#"replace(replace(endpoint, '$', '$$'), '\', '$\')"#,
            "a.yml:6: not converted: regex_replace needs a string replacement",
            "a.yml:7: not converted: a computed regular expression",
            "a.yml:8: not converted: regex_replace with the pattern",
            "a.yml:12: not converted:",
        ],
        lacks: &[
            "a.yml:4: not converted:",
            "a.yml:5: not converted:",
            "replace(result_var.text,",
        ],
    },
    Row {
        name: "the output of a command that got a secret",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars:\n    pw: !vault |\n      $ANSIBLE_VAULT;1.1;AES256\n      00\n  tasks:\n    - command: env\n      environment: {PASSWORD: \"{{ pw }}\"}\n      register: r\n    - debug: {msg: \"{{ r.stdout }}\"}\n    - debug: {var: r}\n    - debug: {var: r.rc}\n    - command: echo a\n      when: pw == 'b'\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:11: not converted: a secret in a message",
            "a.yml:12: not converted: a secret in a message",
            "r.rc: $",
            "exec \"echo a\":\n    when: pw == \"b\"",
        ],
        lacks: &["a.yml:13:", "a.yml:14:"],
    },
    Row {
        name: "a backslash in the default of a parameter",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - template: {src: a.j2, dest: /etc/a}\n    - command: b\n      when: \"{{ y | default('c\\\\nd') != 'e' }}\"\n    - debug: {msg: \"{{ z | default('e\\\\nf') }}\"}\n",
            ),
            ("templates/a.j2", "{{ x | default('a\\nb') }}\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "param x: string = \"a\\nb\"",
            "param y: string = \"c\\nd\"",
            "param z: string = 'e\\nf'",
        ],
        lacks: &[],
    },
    Row {
        name: "a public value in the place of a secret of the environment",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars:\n    pw: !vault |\n      $ANSIBLE_VAULT;1.1;AES256\n      00\n  environment: {TOKEN: \"{{ pw }}\"}\n  tasks:\n    - command: env\n      environment: {TOKEN: public}\n      register: r\n    - debug: {msg: \"{{ r.stdout }}\"}\n    - command: env\n      environment: {OTHER: public}\n      register: s\n    - debug: {msg: \"{{ s.stdout }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "message (r.text ?? \"\")",
            "a.yml:16: not converted: a secret in a message",
        ],
        lacks: &["a.yml:12: not converted"],
    },
    Row {
        name: "paths that the items of a loop give",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {names: [/a, $HOME/b]}\n  tasks:\n    - file: {path: \"{{ item }}\", state: directory}\n      loop: [~/a, /b]\n    - file: {path: \"{{ item }}\", state: directory}\n      loop: \"{{ names }}\"\n    - file: {path: \"{{ item.path }}/c\", state: directory}\n      loop: [{path: a}, {path: /b}]\n    - file: {path: /srv/c, state: link, src: \"{{ item }}\"}\n      loop: [~/a, /b]\n    - command: {cmd: make, creates: \"{{ item }}\"}\n      loop: [/srv/a*, /b]\n    - file: {path: \"/srv/{{ item }}/c\", state: directory}\n      loop: [a, b]\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:5: not converted: the path ~/a",
            "a.yml:7: not converted: the path $HOME/b",
            "a.yml:9: not converted: the relative path a/c",
            "a.yml:11: not converted: the source of the link",
            "a.yml:13: not converted: the pattern /srv/a*",
            "directory \"/srv/$item/c\":",
        ],
        lacks: &["a.yml:15: not converted"],
    },
    Row {
        name: "a secret of the inventory in a line of a file",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - lineinfile: {path: /etc/a, line: \"pw={{ pw }}\"}\n    - copy: {dest: /etc/b, content: \"pw={{ pw }}\"}\n",
            ),
            ("hosts", "[web]\nweb01\n"),
            (
                "group_vars/web.yml",
                "pw: !vault |\n  $ANSIBLE_VAULT;1.1;AES256\n  00\n",
            ),
        ],
        paths: &["a.yml", "hosts"],
        status: 1,
        has: &[
            "secret pw: string",
            "a.yml:4: not converted: a secret in this option",
            "content: \"pw=$pw\"",
        ],
        lacks: &["a.yml:5: not converted"],
    },
    Row {
        name: "a directory that is no role",
        files: &[("web/readme", "text\n")],
        paths: &["web"],
        status: 2,
        has: &["web: the directory holds no role"],
        lacks: &[],
    },
    Row {
        name: "a condition that a variable is defined on a file of tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - import_tasks: b.yml\n      when: port is defined\n    - include_tasks: c.yml\n      when: name is defined and port is defined\n  handlers:\n    - name: restart\n      service: {name: a, state: restarted}\n",
            ),
            (
                "b.yml",
                "- copy: {dest: /etc/b, content: \"{{ port }}\"}\n  notify: restart\n",
            ),
            (
                "c.yml",
                "- copy: {dest: /etc/c, content: \"{{ name }} {{ port }}\"}\n  notify: restart\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "file \"/etc/b\":\n    when: port has value\n",
            "file \"/etc/c\":\n    when: name has value and port has value\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "conditions after a try that ask whether a command changed something",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: a1\n      register: r\n      until: r is changed and r.rc == 0\n    - command: a2\n      register: r\n      failed_when: r.changed\n    - command: a3\n      register: r\n      changed_when: r.stdout != ''\n      failed_when: r is changed and r.rc == 3\n    - command: a4\n      register: r\n      changed_when: r is changed and r.rc == 0\n    - command: a5\n      register: r\n      until: r is changed\n    - command: a6\n      register: r\n      until: r is not changed\n    - copy: {dest: /etc/b, content: b}\n      register: r\n      failed_when: r is changed\n    - copy: {dest: /etc/c, content: c}\n      register: r\n      changed_when: false\n      failed_when: r is changed\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"a1\" as r:\n    when: not run.dryRun\n    policy:\n        attempts: 4\n        delay: 5s\n        changedWhen: true\n",
            "exec \"a2\" as r_2:\n    when: not run.dryRun\n    policy:\n        failedWhen: true\n        changedWhen: true\n",
            "exec \"a3\" as r_3:\n    when: not run.dryRun\n    policy:\n        failedWhen: result.text != \"\" and result.exitCode == 3\n        changedWhen: result.text != \"\"\n\n",
            "exec \"a4\" as r_4:\n    when: not run.dryRun\n    policy:\n        changedWhen: result.exitCode == 0\n\n",
            "exec \"a5\" as r_5:\n    when: not run.dryRun\n    policy:\n        attempts: 4\n        delay: 5s\n        changedWhen: true\n",
            "exec \"a6\" as r_6:\n    when: not run.dryRun\n    policy:\n        attempts: 4\n        delay: 5s\n        failedWhen: true\n        changedWhen: true\n",
            "file \"/etc/b\" as r_7:\n    content: \"b\"\n    policy:\n        failedWhen: result.changed == true\n\n",
            "file \"/etc/c\" as r_8:\n    content: \"c\"\n    policy:\n        failedWhen: false\n        changedWhen: false\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "scripts with several commands in a substitution and after a comment",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - shell: 'echo \"$(false; echo a1)\"'\n    - shell: 'echo \"`false; echo a2`\"'\n    - shell: 'echo \"$(echo a3)\" \"b; c\"'\n    - shell: 'sh -c \"false; echo a4\"'\n    - shell:\n        cmd: |\n          # don't stop here\n          false\n          echo a5\n    - shell: 'set -x; false; echo -e a6'\n    - shell: 'set -- -e a7; false; echo $1'\n    - shell: 'set -eu; false; echo a8'\n    - shell: 'set -o errexit; false; echo a9'\n    - shell: 'set -uo pipefail -e; false; echo b1'\n    - shell: 'set -o pipefail; false; echo b2 errexit'\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "set +e\n        echo \"$(false; echo a1)\"",
            "set +e\n        echo \"`false; echo a2`\"",
            "sh 'echo \"$(echo a3)\" \"b; c\"'",
            "sh 'sh -c \"false; echo a4\"'",
            "set +e\n        # don't stop here",
            "set +e\n        set -x; false; echo -e a6",
            "set +e\n        set -- -e a7; false; echo $1",
            "'set -eu; false; echo a8'",
            "'set -o errexit; false; echo a9'",
            "'set -uo pipefail -e; false; echo b1'",
            "set +e\n        set -o pipefail; false; echo b2 errexit",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a loop with an item that fails",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - debug: {msg: \"{{ item }}\"}\n      loop: [a, b]\n    - command: ls {{ item }}\n      loop: [a, b]\n      ignore_errors: yes\n    - command: ls {{ item }}\n      loop: [a, b]\n    - command: rm {{ item }}\n      loop: [a, b]\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "when: not run.dryRun\n    each: item in [\"a\", \"b\"]\n    maxFailures: 3",
            "exec \"rm $item\":\n    when: not run.dryRun\n    each: item in [\"a\", \"b\"]\n    maxFailures: 3",
        ],
        lacks: &[
            "a loop ends at the first item",
            "a.yml:4: note",
            "a.yml:6: note",
            "a.yml:11: note",
        ],
    },
    Row {
        name: "a default of a role that reads a secret",
        files: &[
            (
                "site.yml",
                "- hosts: all\n  gather_facts: no\n  roles: [r1]\n",
            ),
            ("hosts", "web1\n"),
            (
                "group_vars/all/vault.yml",
                "vault_pw: !vault |\n  $ANSIBLE_VAULT;1.1;AES256\n  6162\n",
            ),
            (
                "roles/r1/defaults/main.yml",
                "pw: \"{{ vault_pw }}\"\nport: 80\nboth: \"{{ port }}-{{ pw }}\"\n",
            ),
            (
                "roles/r1/tasks/main.yml",
                "- copy: {dest: /etc/b, content: \"{{ pw }} {{ both }}\"}\n- debug: {msg: \"{{ pw }}\"}\n",
            ),
        ],
        paths: &["site.yml", "hosts"],
        status: 1,
        has: &[
            "secret vault_pw: string\nparam port: int = 80\n",
            "values:\n    pw: vault_pw\n    both: \"$port-$pw\"\n",
            "content: \"$pw $both\"",
            "roles/r1/defaults/main.yml:1: note: the default pw reads a secret: it is a value here",
            "roles/r1/tasks/main.yml:2: not converted: a secret in a message",
        ],
        lacks: &["param pw", "param both"],
    },
    Row {
        name: "a default that reads a secret, and other values for it",
        files: &[
            (
                "site.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - include_role: {name: r1}\n    - include_role: {name: r1}\n      vars: {pw: other}\n    - include_role: {name: r2}\n      vars: {pw: other}\n",
            ),
            ("hosts", "web1 pw3=x\n"),
            (
                "group_vars/all/vault.yml",
                "vault_pw: !vault |\n  $ANSIBLE_VAULT;1.1;AES256\n  6162\n",
            ),
            ("roles/r1/defaults/main.yml", "pw: \"{{ vault_pw }}\"\n"),
            (
                "roles/r1/tasks/main.yml",
                "- copy: {dest: /etc/b, content: \"{{ pw }}\"}\n",
            ),
            (
                "roles/r2/defaults/main.yml",
                "pw: \"{{ vault_pw }}\"\npw3: \"{{ vault_pw }}\"\n",
            ),
            (
                "roles/r2/tasks/main.yml",
                "- copy: {dest: /etc/c, content: \"{{ pw }} {{ pw3 }}\"}\n",
            ),
        ],
        paths: &["site.yml", "hosts"],
        status: 1,
        has: &[
            "values:\n    pw: vault_pw\n",
            "site.yml:5: not converted: pw has a value here, and the module r1 computes it from a secret",
            "param pw: string\n",
            "pw: \"other\"",
            "roles/r2/defaults/main.yml:2: not converted: the value of pw3 is not converted (it reads a secret",
        ],
        lacks: &[],
    },
    Row {
        name: "set_fact with a condition",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars: {base: vim, mode: dev, level: 1}\n  tasks:\n    - set_fact: {tool_name: \"{{ base }}\"}\n      when: tool_name is not defined\n    - command: a1 {{ tool_name }}\n    - set_fact: {tool: yum-cron}\n      when: ansible_distribution_major_version | int < 8\n    - command: a2 {{ tool }}\n      when: tool is defined\n    - command: a3 {{ tool }}\n    - set_fact: {tool: dnf-automatic}\n      when: base == 'vim'\n    - command: a4 {{ tool | default('none') }}\n    - set_fact: {mode: prod, other: \"{{ mode }}-x\"}\n      when: base == 'vim'\n    - command: a5 {{ mode }}\n    - set_fact: {pkgs: [a, b]}\n      when: pkgs is not defined\n    - package: {name: \"{{ pkgs | list }}\"}\n    - set_fact: {level: high}\n      when: base == 'x'\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "param tool_name: string? = null\nparam pkgs: list[string]? = null\n",
            "values:\n    tool_name_2: tool_name ?? base\n\nexec \"a1 $tool_name_2\"\n",
            "values:\n    tool: \"yum-cron\" if (system.os.major ?? 0) < 8 else null\n\nexec \"a2 $tool\":\n    when: tool has value\n",
            "fail \"The variable tool has no value\":\n    when: tool is null\n\nexec \"a3 $(tool ?? \"\")\"",
            "values:\n    tool_2: \"dnf-automatic\" if base == \"vim\" else tool\n\nexec \"a4 $(tool_2 ?? \"none\")\"\n",
            "values:\n    mode_2: \"prod\" if base == \"vim\" else mode\n    other: \"$mode-x\" if base == \"vim\" else null\n\nexec \"a5 $mode_2\"\n",
            "values:\n    pkgs_2: pkgs ?? [\"a\", \"b\"]\n\npackage pkgs_2\n",
            "a.yml:21: not converted: level has a value of another type where the condition is false",
        ],
        lacks: &[],
    },
    Row {
        name: "set_fact in a file of tasks with a condition",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {how: a}\n  tasks:\n    - import_tasks: b.yml\n      when: how == 'a'\n    - command: ls {{ dir | default('/') }}\n",
            ),
            (
                "b.yml",
                "- set_fact: {dir: /srv}\n- set_fact: {dir: /opt}\n  when: how != 'b'\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "dir: \"/srv\" if how == \"a\" else null\n",
            "dir_2: \"/opt\" if how == \"a\" and how != \"b\" else dir\n",
            "exec \"ls $(dir_2 ?? \"/\")\"\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a role that computes a default with set_fact",
        files: &[
            (
                "site.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - include_role: {name: r}\n    - include_role: {name: r}\n      vars: {r_user: www}\n    - include_role: {name: s}\n      vars: {s_user: www}\n    - include_role: {name: s}\n      vars: {s_dir: /srv}\n",
            ),
            ("roles/r/vars/main.yml", "__r_user: nginx\n"),
            (
                "roles/s/tasks/main.yml",
                "- set_fact: {s_user: nginx}\n  when: s_user is not defined\n- set_fact: {s_dir: /opt}\n- file: {path: \"{{ s_dir }}\", owner: \"{{ s_user }}\", state: directory}\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- set_fact: {r_user: \"{{ __r_user }}\"}\n  when: r_user is not defined\n- user: {name: \"{{ r_user }}\"}\n",
            ),
        ],
        paths: &["site.yml"],
        status: 1,
        has: &[
            "param r_user: string? = null\n",
            "r_user_3: r_user ?? r_user_2\n",
            "ensureAccount r_user_3\n",
            "site.yml:5: not converted: r_user is given to r and also set by a task",
            "owner: s_user\n",
            "s:\n    s_user: \"www\"\n",
            "site.yml:9: not converted: s_dir is given to s and also set by a task",
        ],
        lacks: &["site.yml:7: not"],
    },
    Row {
        name: "a program that is not installed",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: which php\n      register: php\n      failed_when: false\n      changed_when: false\n    - debug: {msg: x}\n      when: php.rc != 0\n    - command: which ruby\n      register: ruby\n      failed_when: ruby.rc not in [0, 1]\n    - debug: {msg: y}\n      when: ruby.rc != 0\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "allowFail: true",
            "when: ((0 if run.dryRun else php.exitCode) ?? 2) != 0",
        ],
        lacks: &["(ruby.exitCode ?? 2)"],
    },
    Row {
        name: "a state and a list from a variable",
        files: &[
            (
                "r/defaults/main.yml",
                "pkgs: []\npkg_state: installed\nup: started\nagain: restarted\n",
            ),
            (
                "r/tasks/main.yml",
                "- package: {name: \"{{ pkgs }}\", state: \"{{ pkg_state }}\"}\n- service: {name: web, state: \"{{ up }}\"}\n- service: {name: web, state: \"{{ again }}\", enabled: yes}\n  register: w\n- debug: {msg: x}\n  when: w is changed\n- package: {name: []}\n",
            ),
        ],
        paths: &["r"],
        status: 1,
        has: &[
            "package pkgs:\n    when: len(pkgs) > 0\n    state: \"present\" if pkg_state == \"installed\" else pkg_state",
            "service \"web\":\n    state: up\n",
            "service.restart \"web\" as w_3:\n    when: again == \"restarted\"",
            "service.reload \"web\" as w:\n    when: again == \"reloaded\"",
            "when: w_2.changed == true or w_3.changed == true or w.changed == true",
        ],
        lacks: &[],
    },
    Row {
        name: "a line that the old pattern does not find",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {port: 80}\n  tasks:\n    - lineinfile: {path: /etc/a, regexp: '^#Port', line: \"Port {{ port }}\"}\n    - lineinfile: {path: /etc/b, regexp: '^#?Port', line: \"Port {{ port }}\"}\n    - lineinfile: {path: /etc/c, regexp: '^# en_US.UTF-8$', line: en_US.UTF-8}\n    - lineinfile: {path: /etc/d, line: \"a\\nb\"}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "pattern: \"(?:^#Port)|^$(regex.escape(\"Port $port\"))$$\"",
            "pattern: \"^#?Port\"",
            "pattern: '(?:^# en_US.UTF-8$)|^en_US\\.UTF-8$'",
            "a.yml:5: note: if regexp of lineinfile finds several lines of the file, the step fails, and Ansible replaces the last of them",
            "a.yml:8: not converted: ",
        ],
        lacks: &["a.yml:6: note", "a.yml:7: note"],
    },
    Row {
        name: "a destination that is a directory",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {dir: /etc/web, v: \"1\"}\n  tasks:\n    - template: {src: a.conf.j2, dest: \"{{ dir }}/\"}\n    - copy: {src: b.txt, dest: /etc/x/}\n    - get_url: {url: \"https://a.org/b-{{ v }}.tgz?x=1\", dest: /opt/}\n    - get_url: {url: \"https://a.org/{{ dir }}\", dest: /opt/}\n",
            ),
            ("templates/a.conf.j2", "x\n"),
            ("files/b.txt", "x\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "file \"$dir/a.conf.j2\":",
            "file \"/etc/x/b.txt\":",
            "to: \"/opt/b-$v.tgz\"",
            "a.yml:8: not converted: get_url into a directory is not converted where the name of the file is not at the end of the URL",
        ],
        lacks: &[],
    },
    Row {
        name: "sysctl that only changes the file",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {load: true, other: false}\n  tasks:\n    - sysctl: {name: k.a, value: 3, reload: no}\n    - sysctl: {name: k.b, value: 3, sysctl_set: \"{{ other }}\", reload: \"{{ load }}\"}\n    - sysctl: {name: k.c, value: 3, ignoreerrors: yes}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "sysctl.value \"k.a\":\n    value: \"3\"\n    apply: false\n",
            "sysctl.value \"k.b\":\n    value: \"3\"\n    apply: other or load\n",
            "a.yml:7: not converted: ignoreerrors of sysctl is not converted",
        ],
        lacks: &[],
    },
    Row {
        name: "the module ini_file",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {ver: \"1\"}\n  tasks:\n    - community.general.ini_file: {path: /etc/a.ini, section: Session, option: gc, value: 3600, mode: \"0644\"}\n    - ini_file: {dest: /etc/b.ini, option: x, value: \"{{ ver }}\", no_extra_spaces: yes, create: no}\n    - ini_file: {path: /etc/c.ini, section: s, state: absent}\n    - ini_file: {path: /etc/d.ini, section: s, option: o, state: absent}\n    - ini_file: {path: /etc/e.ini, section: s, option: o, allow_no_value: yes}\n    - ini_file: {path: /etc/f.ini, section: s, allow_no_value: yes}\n    - ini_file: {path: /etc/g.ini, section: s, option: o}\n    - ini_file: {path: /etc/g.ini, section: s, option: o, values: [a, b]}\n    - ini_file: {path: /etc/g.ini, section: s, option: o, value: a, exclusive: no}\n    - ini_file: {path: /etc/g.ini, section: s, option: o, value: a, backup: yes}\n    - ini_file: {path: /etc/g.ini, section: s}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "ini.option \"/etc/a.ini\":\n    section: \"Session\"\n    name: \"gc\"\n    value: \"3600\"\n    create: true\n    mode: 0o644\n",
            "ini.option \"/etc/b.ini\":\n    name: \"x\"\n    value: ver\n    separator: \"=\"\n\n",
            "ini.section \"/etc/c.ini\":\n    name: \"s\"\n    state: \"absent\"\n\n",
            "ini.option \"/etc/d.ini\":\n    section: \"s\"\n    name: \"o\"\n    state: \"absent\"\n\n",
            "ini.option \"/etc/e.ini\":\n    section: \"s\"\n    name: \"o\"\n    create: true\n",
            "ini.section \"/etc/f.ini\":\n    name: \"s\"\n    create: true\n",
            "a.yml:11: not converted: ini_file needs value, or allow_no_value: yes",
            "a.yml:12: not converted: values and section_has_values of ini_file are not converted",
            "a.yml:13: not converted: exclusive: no of ini_file is not converted",
            "a.yml:14: not converted: backup of ini_file is not converted",
            "a.yml:15: not converted: ini_file needs value, or allow_no_value: yes",
        ],
        lacks: &[],
    },
    Row {
        name: "the module git",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {ver: main}\n  tasks:\n    - git: {repo: \"https://a.org/a.git\", dest: /opt/a}\n      register: g\n    - ansible.builtin.git: {repo: \"https://a.org/a.git\", dest: /opt/b, version: \"{{ ver }}\", depth: 1, force: yes, update: no, recursive: no, key_file: /root/.ssh/k, accept_hostkey: yes}\n    - git: {repo: \"https://a.org/a.git\", dest: /opt/c, version: HEAD, accept_newhostkey: yes}\n    - git: {repo: \"https://a.org/a.git\", dest: /opt/d, clone: no}\n    - git: {repo: \"https://a.org/a.git\", dest: /opt/d, version: refs/pull/1}\n    - git: {repo: \"https://a.org/a.git\", dest: /opt/d, bare: yes}\n    - git: {repo: \"https://a.org/a.git\", dest: /opt/d, remote: upstream}\n    - git: {repo: \"https://a.org/a.git\", dest: /opt/d, separate_git_dir: /x}\n    - {command: make, when: g is changed}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "git.checkout \"https://a.org/a.git\" as g:\n    to: \"/opt/a\"\n\n",
            "    to: \"/opt/b\"\n    ref: ver\n    update: false\n    force: true\n    depth: 1\n    submodules: false\n    identityFile: \"/root/.ssh/k\"\n    acceptNewHostKey: true\n",
            "a.yml:7: note: accept_hostkey also accepts a key that has changed",
            "    to: \"/opt/c\"\n    acceptNewHostKey: true\n",
            "a.yml:9: not converted: clone: no of git is not converted",
            "a.yml:10: not converted: a version of git that starts with refs/ is not converted",
            "a.yml:11: not converted: bare of git is not converted",
            "a.yml:12: not converted: another remote of git than origin is not converted",
            "a.yml:13: not converted: the option separate_git_dir of git is not converted",
            "    when: g.changed == true\n",
        ],
        lacks: &[],
    },
    Row {
        name: "a text under !unsafe that loses its ends",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {x: value}\n  tasks:\n    - ini_file: {path: /etc/a.ini, section: s, option: o, value: !unsafe \" {{ x }} \"}\n    - mount: {path: !unsafe \"/srv/{{ x }}/\", src: a, fstype: b, state: present}\n    - ini_file: {path: /etc/a.ini, section: s, option: p, value: \" {{ x }} \"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "value: \"{{ x }}\"\n",
            "mount.point \"/srv/{{ x }}\":\n",
            "name: \"p\"\n    value: x\n",
        ],
        lacks: &[],
    },
    Row {
        name: "the module mount",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {dev: /dev/sdb1, opts: \"ro,noexec\"}\n  tasks:\n    - ansible.posix.mount: {path: /srv/a/, src: \"{{ dev }}\", fstype: ext4, opts: \"noatime,nofail\", passno: \"2\", state: mounted}\n    - mount: {name: /srv/b, src: tmpfs, fstype: tmpfs, opts: \"{{ opts }}\", state: present, fstab: /etc/tab}\n    - mount: {path: /srv/c, src: x, fstype: ext4, opts: defaults, state: absent}\n    - mount: {path: /srv/d, state: absent_from_fstab}\n    - mount: {path: /srv/e, state: unmounted}\n    - mount: {path: /srv/e, src: a, fstype: b, state: mounted, boot: no}\n    - mount: {path: none, src: /swap.1, fstype: swap, opts: sw, state: present}\n    - mount: {path: none, src: \"{{ dev }}\", fstype: swap, state: absent, fstab: /etc/tab}\n    - mount: {path: none, src: a, fstype: swap, state: mounted}\n    - mount: {path: /srv/f, src: a, fstype: b, state: mounted, opts_no_log: yes}\n    - mount: {path: none, src: !unsafe \"{{ dev }}\", fstype: swap, state: absent}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:14: not converted: opts_no_log of mount is not converted: write no_log",
            "a.yml:15: not converted: braces in src of swap space",
            "mount.point \"/srv/a\":\n    source: dev\n    type: \"ext4\"\n    options: [\"noatime\", \"nofail\"]\n    pass: 2\n",
            "mount.point \"/srv/b\":\n    source: \"tmpfs\"\n    type: \"tmpfs\"\n    options: split(opts, \",\")\n    apply: false\n    table: \"/etc/tab\"\n",
            "mount.point \"/srv/c\":\n    state: \"absent\"\n\n",
            "a.yml:7: note: Ansible also removes the empty directory of the mount",
            "mount.point \"/srv/d\":\n    state: \"absent\"\n    apply: false\n",
            "a.yml:9: not converted: the state unmounted of mount is not converted",
            "a.yml:10: not converted: boot: no of mount is not converted: write noauto into opts",
            "file.line \"/etc/fstab\":\n    line: \"/swap.1 none swap sw 0 0\"\n    pattern: '^\\s*/swap\\.1\\s+\\S+\\s+swap\\s'\n    create: true\n",
            "file.line \"/etc/tab\":\n    line: \"\"\n    pattern: \"^\\\\s*$(regex.escape(dev))\\\\s+\\\\S+\\\\s+swap\\\\s\"\n    state: \"absent\"\n",
            "a.yml:13: not converted: mount of swap space is converted only with state: present or absent",
        ],
        lacks: &["a.yml:8: note"],
    },
    Row {
        name: "sysctl with a result and words for true and false",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - sysctl: name=k.a value=0 state=present reload=yes\n      register: s\n    - sysctl: {name: k.b, value: 0, sysctl_set: \"yes\", reload: \"no\"}\n    - debug: {msg: x}\n      when: s is changed\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "sysctl.value \"k.a\" as s:\n    value: \"0\"\n",
            "sysctl.value \"k.b\":\n    value: \"0\"\n    path:",
            "when: s.changed == true",
        ],
        lacks: &[],
    },
    Row {
        name: "two repositories of one server",
        files: &[(
            "a.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - apt_repository: {repo: \"deb http://deb.debian.org/debian bookworm-backports main\"}\n    - apt_repository: {repo: \"deb http://deb.debian.org/debian sid main contrib\"}\n    - apt_repository: {repo: \"deb http://a.org/x stable main\", filename: x}\n    - apt_repository: {repo: \"deb http://b.org/x stable main\", filename: x}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "name: \"deb_debian_org_debian_bookworm_backports_main\"",
            "name: \"deb_debian_org_debian_sid_main_contrib\"",
            "a.yml:7: note: ",
        ],
        lacks: &["a.yml:4: note", "a.yml:6: note"],
    },
    Row {
        name: "the result of a task and a handler that are left out",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: echo a\n      register: r\n      notify: h\n    - command: echo b\n      register: r\n      when: ansible_os_family == 'FreeBSD'\n    - debug: {msg: c}\n      when: r is changed\n    - debug: {msg: s}\n      when: r is skipped\n    - debug: {msg: \"{{ r.stdout }}\"}\n  handlers:\n    - name: h\n      command: \"true\"\n      when: ansible_os_family == 'FreeBSD'\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "handler h:\n    message \"The handler h has nothing to do\"",
            "message \"c\":\n    when: false",
            "message \"s\"\n",
            "a.yml:13: not converted: the task that registers the result is left out, because Runcil does not run on its systems, so stdout has no value",
        ],
        lacks: &[],
    },
    Row {
        name: "facts in the defaults of a role and in comparisons",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  roles: [r]\n  tasks:\n    - debug: {msg: \"{{ b | default('none') }}\"}\n    - debug: {msg: old}\n      when: ansible_distribution_version | int < 9\n    - debug: {msg: arch}\n      when: ansible_os_family | lower == 'archlinux'\n    - debug: {msg: some}\n      when: ansible_os_family | lower in ['redhat', 'archlinux', 'freebsd']\n    - debug: {msg: \"{{ '/a/' | regex_replace('/*$', '/') }}{{ '/a/' | regex_replace('/*$', '') }}\"}\n",
            ),
            (
                "r/defaults/main.yml",
                "b: \"{{ ansible_system | lower }}-b\"\n",
            ),
            ("r/tasks/main.yml", "- debug: {msg: \"{{ b }}\"}\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: the default of b in its role reads a fact, and only the role has the value",
            "message \"old\":\n    when: (system.os.major ?? 0) < 9",
            "when: system.os.family == \"arch\"",
            "when: system.os.family in [\"redhat\", \"arch\"]",
            "a.yml:11: not converted: regex_replace with the pattern \"/*$\" is not converted",
        ],
        lacks: &[],
    },
    Row {
        name: "files of known systems for another task",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - include_vars: \"{{ ansible_os_family }}.yml\"\n    - include_vars: \"{{ ansible_os_family }}-{{ ansible_distribution_major_version }}.yml\"\n      when: ansible_os_family == 'RedHat'\n    - debug: {msg: \"{{ v }}\"}\n    - shell: echo a-local >> /tmp/log\n",
            ),
            ("vars/Alpine.yml", "v: Alpine\n"),
            ("vars/Archlinux.yml", "v: Archlinux\n"),
            ("vars/Debian.yml", "v: Debian\n"),
            ("vars/RedHat.yml", "v: RedHat\n"),
            ("vars/RedHat-9.yml", "v: RedHat-9\n"),
            ("vars/Suse.yml", "v: Suse\n"),
            ("vars/Fedora.yml", "v: Fedora\n"),
            ("vars/FreeBSD.yml", "v: FreeBSD\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:3: note: these files are for no system that the converter knows, and are left out: FreeBSD.yml\n",
        ],
        lacks: &["Fedora.yml", "left out: RedHat-9"],
    },
    Row {
        name: "include in the list of plays",
        files: &[
            (
                "site.yml",
                "- include: a.yml\n- hosts: all\n  gather_facts: no\n  tasks:\n    - include: t.yml\n",
            ),
            (
                "a.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - debug: {msg: a}\n",
            ),
            ("t.yml", "- debug: {msg: t}\n"),
        ],
        paths: &["site.yml"],
        status: 0,
        has: &[
            "site.yml:1: note: the playbook a.yml became scenarios of its own",
            "site.yml:5: note: include is read as import_tasks",
            "message \"a\"",
            "message \"t\"",
        ],
        lacks: &["site.yml:1: note: include is read"],
    },
    Row {
        name: "a task without a form in a block with rescue",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - block:\n        - ufw: {rule: allow}\n      rescue:\n        - debug: {msg: roll back}\n    - block:\n        - command: a\n      rescue:\n        - debug: {msg: fine}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "    on failure:\n        fail result.error.message:\n            when: result.error != null and startsWith(result.error.message, \"Not converted: \")\n        message \"roll back\"\n",
            "    on failure:\n        message \"fine\"\n",
        ],
        lacks: &[],
    },
    Row {
        name: "a task without a form in a file that a block with rescue includes",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - block:\n        - include_tasks: b.yml\n      rescue:\n        - debug: {msg: roll back}\n",
            ),
            ("b.yml", "- ufw: {rule: allow}\n- command: b\n"),
        ],
        paths: &["a.yml"],
        status: 1,
        has: &["    on failure:\n        fail result.error.message:\n"],
        lacks: &[],
    },
    Row {
        name: "a condition of one step inside of the condition of the task",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars: {force: true, enabled: true, s: \"{{ 'restarted' if force else 'started' }}\"}\n  tasks:\n    - service: {name: a, state: \"{{ s }}\"}\n      when: force or enabled and s == 'restarted'\n    - service: {name: b, state: \"{{ s }}\"}\n      when: force and s == 'restarted'\n    - service: {name: c, state: \"{{ s }}\"}\n      when: (force or s == 'restarted') and enabled\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "    when: (force or enabled and s == \"restarted\") and s == \"restarted\"\n",
            "    when: force and s == \"restarted\"\n",
            "    when: (force or s == \"restarted\") and enabled and s == \"restarted\"\n",
        ],
        lacks: &["force and s == \"restarted\" and s == \"restarted\""],
    },
    Row {
        name: "a program that is not installed and a task that goes on",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: /opt/a\n      register: a\n      failed_when: false\n      changed_when: true\n    - command: /opt/b\n      register: b\n      ignore_errors: true\n      failed_when: \"'x' in b.stdout\"\n    - command: /opt/c\n      register: c\n      ignore_errors: true\n      changed_when: false\n    - command: /opt/d\n      failed_when: false\n      changed_when: true\n    - debug: {msg: \"{{ a.rc }} {{ b is failed }} {{ c.rc }}\"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "a.yml:3: note: if the program is not installed, the task has changed nothing here and notifies nothing, and Ansible evaluates changed_when",
            "a.yml:7: note: if the program is not installed, the result counts as failed here, and Ansible evaluates failed_when",
        ],
        lacks: &["a.yml:11: note", "a.yml:15: note"],
    },
    Row {
        name: "repositories of two architectures",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - apt_repository: {repo: \"deb [arch=amd64] http://host/debian sid main\"}\n    - apt_repository: {repo: \"deb [arch=i386] http://host/debian sid main\"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "name: \"host_debian_sid_main_amd64\"",
            "name: \"host_debian_sid_main_i386\"",
        ],
        lacks: &[],
    },
    Row {
        name: "one file of repositories in two files of tasks",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - apt_repository: {repo: \"deb http://a/x sid main\", filename: own}\n    - include_tasks: b.yml\n",
            ),
            (
                "b.yml",
                "- apt_repository: {repo: \"deb http://b/x sid main\", filename: own}\n",
            ),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &["b.yml:1: note: another task writes the repository file own too"],
        lacks: &[],
    },
    Row {
        name: "a directory that dest names with a slash",
        files: &[
            (
                "a.yml",
                "- hosts: all\n  tasks:\n    - copy: {src: page, dest: /srv/a/}\n    - copy: {src: page, dest: /srv/b/}\n",
            ),
            ("files/page", "text\n"),
        ],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "file \"/srv/a/page\"",
            "file \"/srv/b/page\"",
            "a.yml:3: note: the directory of a dest with a slash at its end has to exist here",
        ],
        lacks: &["a.yml:4: note: the directory"],
    },
    Row {
        name: "a line that a pattern with flags finds",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - lineinfile: {path: /etc/a, regexp: \"(?i)^#?root yes\", line: \"Root no\"}\n    - lineinfile: {path: /etc/a, regexp: \"(?i)^root\", line: \"Root no\"}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "pattern: '(?i)(?:^#?root yes)|^Root no$'",
            "pattern: \"(?i)^root\"",
            "a.yml:3: note: the flag i of regexp holds for line too",
        ],
        lacks: &["a.yml:4: note: the flag i"],
    },
    Row {
        name: "a state of a service that a caller can give",
        files: &[
            ("web/defaults/main.yml", "st: started\n"),
            (
                "web/tasks/main.yml",
                "- service: {name: nginx, state: \"{{ st }}\"}\n",
            ),
        ],
        paths: &["web"],
        status: 0,
        has: &[
            "web/tasks/main.yml:1: note: the state st is started or stopped here, and a run that gives restarted or reloaded fails",
        ],
        lacks: &[],
    },
    Row {
        name: "the family of the system in lower case outside of a comparison",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars: {want: arch}\n  tasks:\n    - set_fact: {fam: \"{{ ansible_os_family | lower }}\"}\n    - debug: {msg: \"on {{ ansible_os_family | lower }}\"}\n    - debug: {msg: a}\n      when: ansible_os_family | lower == want\n    - debug: {msg: b}\n      when: ansible_os_family | lower == 'archlinux'\n    - debug: {msg: c}\n      when: ansible_os_family | lower in ['debian', 'ubuntu']\n    - debug: {msg: d}\n      when: ansible_os_family | lower in ['debian', 'arch']\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "    fam: \"archlinux\" if system.os.family == \"arch\" else system.os.family\n",
            "message \"on $(\"archlinux\" if system.os.family == \"arch\" else system.os.family)\"",
            "message \"a\":\n    when: (\"archlinux\" if system.os.family == \"arch\" else system.os.family) == want",
            "message \"b\":\n    when: system.os.family == \"arch\"",
            "message \"c\":\n    when: system.os.family in [\"debian\", \"ubuntu\"]",
            "message \"d\":\n    when: (\"archlinux\" if system.os.family == \"arch\" else system.os.family) in [\"debian\", \"arch\"]",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a field of a variable is no fact",
        files: &[(
            "play.yml",
            "- hosts: all\n  vars: {mysystem: {os: {version: \"7\"}}}\n  tasks:\n    - {command: a, when: mysystem.os.version | int > 6}\n    - {command: b, when: ansible_distribution_version | int > 6}\n    - {command: c, when: \"ansible_facts['distribution_version'] | int > 6\"}\n",
        )],
        paths: &["play.yml"],
        status: 0,
        has: &[
            "exec \"a\":\n    when: parse[int](mysystem.os.version) > 6",
            "exec \"b\":\n    when: (system.os.major ?? 0) > 6",
            "exec \"c\":\n    when: (system.os.major ?? 0) > 6",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a loop without items over a task of several steps",
        files: &[(
            "play.yml",
            "- hosts: all\n  vars: {names: [a], force: true, s: \"{{ 'restarted' if force else 'started' }}\"}\n  tasks:\n    - service: {name: \"{{ item }}\", state: \"{{ s }}\"}\n      loop: \"{{ names }}\"\n      register: r\n    - {command: skipped, when: r is skipped}\n    - {command: not skipped, when: r is not skipped}\n",
        )],
        paths: &["play.yml"],
        status: 0,
        has: &[".iterations) == 0", ".iterations) > 0"],
        lacks: &["not converted"],
    },
    Row {
        name: "a condition inside a string is no part of the condition",
        files: &[(
            "play.yml",
            "- hosts: all\n  vars: {flag: true, s: \"{{ 'restarted' if flag else 'started' }}\", toggle: false, actual: prefix}\n  tasks:\n    - service: {name: a, state: \"{{ s }}\"}\n      when: flag and actual == ('prefix' ~ (' and s == \\\"restarted\\\" and ' if toggle else ''))\n",
        )],
        paths: &["play.yml"],
        status: 0,
        has: &["else \"\")\" and s == \"restarted\"\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "a role that only sets a variable",
        files: &[
            (
                "play.yml",
                "- hosts: all\n  vars: {v: play}\n  tasks:\n    - include_role: {name: setter}\n    - command: \"echo {{ v }}\"\n",
            ),
            ("roles/setter/tasks/main.yml", "- set_fact: {v: fact}\n"),
        ],
        paths: &["play.yml"],
        status: 0,
        has: &[
            "setter as setter_result",
            "exec \"echo $(setter_result.output.v)\"",
        ],
        lacks: &["has no tasks", "only sets variables"],
    },
    Row {
        name: "a second caller has a value for a default of a nested role",
        files: &[
            (
                "play.yml",
                "- hosts: all\n  tasks:\n    - include_role: {name: r}\n    - include_role: {name: r}\n      vars: {pw: b}\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- command: \"echo {{ out }}\"\n- include_role: {name: d}\n",
            ),
            ("roles/d/defaults/main.yml", "pw: a\n"),
            (
                "roles/d/tasks/main.yml",
                "- command: \"echo {{ out }} {{ pw }}\"\n",
            ),
        ],
        paths: &["play.yml"],
        status: 0,
        has: &[
            "r_role:\n    forward args\n    pw: \"b\"\n",
            "param pw: string = \"a\"\n\nexec \"echo $out\"\n",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "connection variables outside of an inventory",
        files: &[
            (
                "play.yml",
                "- hosts: all\n  vars: {ansible_host: web1, ansible_python_interpreter: python3}\n  roles:\n    - {role: r, ansible_user: b}\n    - v\n  tasks:\n    - command: a\n      vars: {ansible_become: true}\n    - set_fact: {ansible_connection: local}\n    - block: [{command: c}]\n      vars: {ansible_port: 22}\n",
            ),
            ("roles/r/tasks/main.yml", "- command: r\n"),
            ("roles/v/tasks/main.yml", "- command: v\n"),
            ("roles/v/vars/main.yml", "ansible_connection: ssh\n"),
        ],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "play.yml:2: not converted: ansible_host is not converted",
            "play.yml:4: not converted: ansible_user is not converted",
            "play.yml:7: not converted: ansible_become is not converted",
            "play.yml:9: not converted: ansible_connection is not converted",
            "play.yml:10: not converted: ansible_port is not converted",
            "roles/v/vars/main.yml:1: not converted: ansible_connection is not converted",
        ],
        lacks: &["python"],
    },
    Row {
        name: "connection variables of a play on this machine",
        files: &[(
            "play.yml",
            "- hosts: localhost\n  vars: {ansible_connection: local, ansible_user: a}\n  tasks: [{command: a}]\n",
        )],
        paths: &["play.yml"],
        status: 0,
        has: &["exec \"a\""],
        lacks: &["ansible_"],
    },
    Row {
        name: "two repositories with one default name",
        files: &[(
            "play.yml",
            "- hosts: all\n  tasks:\n    - apt_repository: {repo: \"deb http://host/a-b sid main\"}\n    - apt_repository: {repo: \"deb http://host/a_b sid main\"}\n    - apt_repository: {repo: \"deb http://host/a-b sid main\"}\n",
        )],
        paths: &["play.yml"],
        status: 0,
        has: &[
            "name: \"host_a_b_sid_main\"",
            "name: \"host_a_b_sid_main_2\"",
        ],
        lacks: &["main_3"],
    },
    Row {
        name: "packages of pacman",
        files: &[(
            "play.yml",
            "- hosts: all\n  tasks:\n    - community.general.pacman: {name: [nginx, jq], state: present, update_cache: true, force: false}\n    - pacman: {pkg: tree, state: removed}\n    - pacman: {update_cache: true}\n    - pacman: {update_cache: true, upgrade: true}\n    - pacman: {name: jq, state: latest}\n",
        )],
        paths: &["play.yml"],
        status: 0,
        has: &[
            "package [\"nginx\", \"jq\"]:\n    refresh: true\n",
            "package \"tree\":\n    state: \"absent\"\n",
            "exec \"pacman --sync --refresh\"\n",
            "package.upgrade:\n    refresh: true\n",
            "package \"jq\":\n    state: \"latest\"\n",
            "play.yml:4: note: a group is not removed: pacman of Ansible removes the packages of a group with the name, and package only a package with it",
            "play.yml:6: note: package.upgrade stops if the upgrade would remove a package, where pacman of Ansible replaces it",
        ],
        lacks: &["play.yml:3: note", "play.yml:7: note"],
    },
    Row {
        name: "options of pacman that have no form",
        files: &[(
            "play.yml",
            "- hosts: all\n  tasks:\n    - pacman: {name: a, state: absent, force: true}\n    - pacman: {name: a, state: absent, extra_args: --recursive}\n    - pacman: {name: a, reason: dependency}\n    - pacman: {name: \"*\", state: latest}\n    - pacman: {name: core/a}\n    - pacman: {name: a=1.0-1}\n    - pacman: {name: a, upgrade: true}\n",
        )],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "play.yml:3: not converted: force of pacman is not converted",
            "play.yml:4: not converted: the option extra_args of pacman is not converted",
            "play.yml:5: not converted: the option reason of pacman is not converted",
            "play.yml:6: not converted: the package * is not converted",
            "play.yml:7: not converted: the package core/a is not converted",
            "play.yml:8: not converted: the package a=1.0-1 is not converted",
            "play.yml:9: not converted: upgrade together with name is not converted",
        ],
        lacks: &[],
    },
    Row {
        name: "the result of a task that is not converted",
        files: &[
            (
                "play.yml",
                "- hosts: all\n  tasks:\n    - homebrew: {name: a}\n      when: ansible_os_family == 'Archlinux'\n      register: r\n    - command: b\n      when: r is changed\n    - command: c\n      when: r is skipped\n    - command: \"echo {{ r.stdout }}\"\n    - include_tasks: arch.yml\n      when: ansible_os_family == 'Archlinux'\n    - command: d\n      when: q is defined and q.changed\n",
            ),
            ("arch.yml", "- homebrew: {name: b}\n  register: q\n"),
        ],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "(play.yml:3)\" as r:\n",
            "exec \"b\":\n    when: r.changed == true\n",
            "exec \"c\":\n    when: r.skipped\n",
            "play.yml:10: not converted: the task that registers the result is not converted, so stdout has no value",
        ],
        lacks: &["play.yml:6: not", "play.yml:8: not", "play.yml:13: not"],
    },
    Row {
        name: "repositories that are switched off",
        files: &[(
            "play.yml",
            "- hosts: all\n  vars: {off: \"\", two: \"remi,epel\", list: [crb]}\n  tasks:\n    - yum: {name: a, enablerepo: \"epel,crb\", update_cache: yes}\n    - dnf: {name: b, enablerepo: [remi]}\n    - package: {name: c, enablerepo: \"{{ off | default(omit, true) }}\"}\n    - package: {name: d, enablerepo: \"{{ given | default(omit, true) }}\"}\n    - package: {name: e, enablerepo: \"{{ maybe | default(omit) }}\"}\n    - dnf: {name: f, enablerepo: \"{{ two }}\"}\n    - dnf: {name: g, enablerepo: \"{{ list }}\"}\n    - dnf: {name: h, enablerepo: \"\"}\n",
        )],
        paths: &["play.yml"],
        status: 0,
        has: &[
            "package \"a\":\n    refresh: true\n    enableRepositories: [\"epel\", \"crb\"]\n",
            "package \"b\":\n    enableRepositories: [\"remi\"]\n",
            "    enableRepositories: [r for r in split(args.given ?? \"\", \",\") when r != \"\"]\n",
            "    enableRepositories: [r for r in split(two, \",\") when r != \"\"]\n",
            "    enableRepositories: list\n",
        ],
        lacks: &["package \"h\":"],
    },
    Row {
        name: "repositories of an upgrade and of apt",
        files: &[(
            "play.yml",
            "- hosts: all\n  tasks:\n    - dnf: {name: \"*\", state: latest, enablerepo: epel}\n    - apt: {name: a, enablerepo: epel}\n    - dnf: {name: a, disablerepo: epel}\n",
        )],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "play.yml:3: not converted: the option enablerepo of dnf is not converted",
            "play.yml:4: not converted: the option enablerepo of apt is not converted",
            "play.yml:5: not converted: the option disablerepo of dnf is not converted",
        ],
        lacks: &[],
    },
    Row {
        name: "no_log hides what a step shows",
        files: &[
            (
                "play.yml",
                "- hosts: all\n  tasks:\n    - name: Setting the password\n      command: a\n      no_log: true\n      register: r\n    - command: b\n      when: r.rc == 0 and r is changed and 'x' in r.stdout\n    - copy: {content: \"{{ r.stdout }}\", dest: /etc/x}\n    - user: {name: \"{{ item.name }}\"}\n      loop: [{name: u}]\n      no_log: \"{{ hide }}\"\n    - block:\n        - command: c\n        - command: d\n          no_log: false\n      no_log: true\n    - import_tasks: more.yml\n      no_log: true\n",
            ),
            ("more.yml", "- command: e\n"),
        ],
        paths: &["play.yml"],
        status: 0,
        has: &[
            "exec \"a\" as r:\n    title: \"Setting the password\"\n    when: not run.dryRun\n    sensitive: true\n",
            "exec \"b\":\n    when: (r.exitCode ?? 0) == 0",
            "    each: item in [{name: \"u\"}]\n    maxFailures: 2\n    sensitive: true\n",
            "play.yml:10: note: no_log is decided by {{ hide }}: here nothing shows the arguments and the result, whatever its value",
            "exec \"c\":\n    sensitive: true\n",
            "more:\n    sensitive: true\n",
            "exec \"e\"\n",
        ],
        lacks: &["param hide", "exec \"d\":\n    sensitive"],
    },
    Row {
        name: "a reason names no value that no_log hides",
        files: &[
            (
                "play.yml",
                "- hosts: all\n  roles:\n    - {role: app, sensitive: no, no_log: yes}\n  tasks:\n    - command: echo $HOME/token-1\n      no_log: true\n    - ufw: {rule: allow, from: token-2}\n      no_log: true\n    - block:\n        - command: echo $HOME/token-3\n      no_log: true\n    - command: echo $HOME/token-4\n      no_log: false\n      notify: h\n    - ufw: {rule: \"{{ token | default('token-6') }}\"}\n      no_log: true\n    - {command: a, args: {chdir: \"{{ '\\\"token_7' }}\"}, no_log: true}\n    - {command: a, args: {chdir: \"{{ 'b\\\\ntoken_8' }}\"}, no_log: true}\n  handlers:\n    - name: h\n      command: echo $HOME/token-5\n      no_log: true\n",
            ),
            ("roles/app/defaults/main.yml", "sensitive: yes\n"),
            (
                "roles/app/tasks/main.yml",
                "- debug: {msg: a}\n  when: sensitive\n",
            ),
        ],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "app:\n    args.sensitive: false\n    sensitive: true\n",
            "play.yml:5: not converted: this text can name a value that no_log hides, so it is not shown",
            "fail \"Not converted: this text can name a value that no_log hides, so it is not shown: convert a copy of the task without no_log to read it (play.yml:5)\"\n",
            "play.yml:7: not converted: the module ufw is not in the basic subset",
            "play.yml:10: not converted: this text can name a value",
            "play.yml:12: not converted: the word $HOME/token-4 of the command is not converted",
            "play.yml:20: not converted: this text can name a value",
            "play.yml:17: not converted: this text can name a value",
            "play.yml:18: not converted: this text can name a value",
        ],
        lacks: &[
            "word $HOME/token-1",
            "word $HOME/token-3",
            "word $HOME/token-5",
        ],
    },
    Row {
        name: "a hidden result in a place that everybody reads",
        files: &[(
            "play.yml",
            "- hosts: all\n  no_log: true\n  tasks:\n    - command: a\n      register: r\n    - debug: {msg: \"{{ r.rc }}\"}\n    - debug: {var: r}\n    - stat: {path: /a}\n      register: s\n    - command: \"b {{ s.stat.size }}\"\n      when: s.stat.exists\n    - command: c\n      when: s.stat.exists\n",
        )],
        paths: &["play.yml"],
        status: 1,
        has: &[
            "play.yml:6: not converted: a secret in ",
            "play.yml:7: not converted: a secret in ",
            "play.yml:10: not converted: a secret in a command is not converted",
            "exec \"c\":\n    when: s.output has value\n    sensitive: true\n",
        ],
        lacks: &[],
    },
    Row {
        name: "touch makes an empty file or sets the time",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - file: {path: /var/log/a, state: touch, owner: app, modification_time: preserve, access_time: preserve}\n      notify: again\n    - file: {path: /run/b, state: touch}\n      register: b\n    - debug: {msg: touched}\n      when: b is changed\n    - file: {path: \"/run/{{ item }}\", state: touch}\n      loop: [c, d]\n    - file: {path: /run/e, state: touch, modification_time: preserve}\n    - file: {path: /run/f, state: touch, modification_time: \"202601010000.00\"}\n  handlers:\n    - name: again\n      command: again\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "fs.stat \"/var/log/a\" as found\n",
            "file \"/var/log/a\":\n    when: found.output is null\n    content: \"\"\n    owner: \"app\"\n    notify: again\n",
            "file \"/var/log/a\":\n    when: found.output has value\n    owner: \"app\"\n    notify: again\n",
            "file \"/run/b\" as b_2:\n    when: found_2.output is null\n    content: \"\"\n",
            "exec [\"touch\", \"-c\", \"/run/b\"] as b:\n    when: found_2.output has value\n    policy:\n        changedWhen: true\n",
            "message \"touched\":\n    when: b_2.changed == true or b.changed == true\n",
            "group \"Loop at a.yml:9\":\n    each: item in [\"c\", \"d\"]\n    maxFailures: 3\n    steps:\n        fs.stat \"/run/$item\" as found_3\n",
            "        file \"/run/$item\":\n            when: found_3.output is null\n            content: \"\"\n",
            "a.yml:11: not converted: a touch that keeps one of the two times is not converted",
            "a.yml:12: not converted: this modification_time is not converted",
        ],
        lacks: &["touch\", \"-c\", \"/var/log/a"],
    },
    Row {
        name: "a file that force: no keeps",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - copy: {content: x, dest: /etc/a, force: no}\n    - copy: {content: x, dest: /etc/b, force: \"{{ again }}\"}\n      notify: reload\n    - copy: {content: x, dest: /etc/c, force: yes}\n    - copy: {content: x, dest: \"/etc/{{ item }}\", force: no}\n      loop: [d, e]\n    - copy: {content: x, dest: /etc/f, force: \"yes\"}\n    - copy: content=x dest=/etc/g force=no\n      register: g\n      when: again\n    - debug: {msg: left out}\n      when: g is skipped\n    - copy: {content: x, dest: /etc/h, force: no}\n      changed_when: true\n      notify: reload\n  handlers:\n    - name: reload\n      command: reload\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "file \"/etc/a\":\n    when: found.output is null\n    content: \"x\"\n",
            "fs.stat \"/etc/b\" as found_2\n",
            "file \"/etc/b\":\n    when: again or found_2.output is null\n    content: \"x\"\n    notify: reload\n",
            "file \"/etc/c\":\n    content: \"x\"\n",
            "group \"Loop at a.yml:7\":\n    each: item in [\"d\", \"e\"]\n    maxFailures: 3\n    steps:\n        fs.stat \"/etc/$item\" as found_3\n        file \"/etc/$item\":\n            when: found_3.output is null\n            content: \"x\"\n",
            "file \"/etc/f\":\n    content: \"x\"\n",
            "fs.stat \"/etc/g\" as found_4:\n    when: again\n",
            "message \"left out\":\n    when: found_4.skipped\n",
            "a.yml:15: not converted: changed_when and failed_when of a task that leaves an existing file as it is are not converted",
        ],
        lacks: &["fs.stat \"/etc/c\"", "fs.stat \"/etc/f\""],
    },
    Row {
        name: "a loop over a task of several steps is a group",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - name: Enable {{ item }}\n      file: {src: \"/a/{{ item }}\", dest: \"/e/{{ item }}\", state: link, mode: \"0644\"}\n      loop: [x, y]\n      when: go and item != 'y'\n      notify: again\n      tags: [conf]\n    - file: {path: \"/b/{{ item }}\", state: touch}\n      loop: [x]\n      register: made\n    - copy: {dest: \"/c/{{ item }}\", content: x, force: no}\n      loop: [x]\n      no_log: true\n  handlers:\n    - name: again\n      command: again\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "operation runItems:\n    param go: bool\n\n    group \"Enable $item\":\n        each: item in [\"x\", \"y\"]\n        maxFailures: 3\n        steps:\n            link \"/e/$item\":\n                when: go and item != \"y\"\n                to: \"/a/$item\"\n",
            "            file \"/a/$item\":\n                when: go and item != \"y\" and (found.output has value and found.output.kind != \"directory\")\n                mode: 0o644\n",
            "@tags(conf)\nrunItems:\n    args:\n        go: go\n    notify: again\n",
            "a.yml:9: not converted: register of a loop with a command and additional steps is not converted",
            "        fs.stat \"/c/$item\" as found_2:\n            sensitive: true\n",
        ],
        lacks: &["a.yml:12: not converted"],
    },
    Row {
        name: "attributes behind a link and the owner of a download",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - file: {src: /srv/app-1, dest: /srv/app, state: link, owner: app, mode: \"0750\"}\n    - file: {src: ../app-1, dest: /srv/b, state: link, owner: app}\n    - file: {src: /srv/app-1, dest: /srv/c, state: link, mode: \"2750\"}\n    - get_url: {url: \"https://example.com/x\", dest: /opt/x, owner: app, mode: \"0755\"}\n      register: got\n    - debug: {msg: new}\n      when: got is changed\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "link \"/srv/app\":\n    to: \"/srv/app-1\"\n",
            "fs.stat \"/srv/app-1\" as found\n",
            "file \"/srv/app-1\":\n    when: found.output has value and found.output.kind != \"directory\"\n    owner: \"app\"\n    mode: 0o750\n",
            "directory \"/srv/app-1\":\n    when: found.output has value and found.output.kind == \"directory\"\n    owner: \"app\"\n    fullMode: 0o750\n",
            "a.yml:4: not converted: owner, group and mode of a link are converted only with a whole path as src",
            "    mode: 0o2750\n",
            "    fullMode: 0o2750\n",
            "net.download \"https://example.com/x\" as got_2:\n    to: \"/opt/x\"\n    mode: 0o755\n",
            "file \"/opt/x\" as got:\n    owner: \"app\"\n",
            "    when: got_2.changed == true or got.changed == true\n",
        ],
        lacks: &[],
    },
    Row {
        name: "a repository with insertions",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars: {v: 8.x, whole: \"deb https://w.org stable main\"}\n  tasks:\n    - apt_repository: {repo: \"deb [arch={{ arch }}] https://a.org/{{ v }}/apt {{ ansible_distribution_release }}-x main {{ part }}\"}\n    - apt_repository: {repo: \"{{ whole }}\"}\n    - apt_repository: {repo: \"deb https://b.org/{{ item }} stable main\"}\n      loop: [c, d]\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "apt.repository \"https://a.org/$v/apt\":\n",
            "    suite: \"$(system.os.codename ?? \"\")-x\"\n    components: [\"main\", part]\n    arch: arch\n",
            "a.yml:5: not converted: a repo that a variable gives is not converted",
            "a.yml:6: not converted: a repo that is not literal is not converted in a loop",
        ],
        lacks: &["b.org/$"],
    },
    Row {
        name: "Boolean identity in either direction and in a preview",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars: {active: true, description: 'true', number: 0}\n  tasks:\n    - command: a\n      when: active is true\n    - command: b\n      when: active is not true\n    - command: c\n      when: active is not false\n    - command: d\n      when: ansible_check_mode is false\n    - command: e\n      when: description is not true and number is not false\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "exec \"a\":\n    when: active\n",
            "exec \"b\":\n    when: not active\n",
            "exec \"c\":\n    when: active\n",
            "exec \"d\":\n    when: not run.dryRun\n",
            "exec \"e\"\n",
        ],
        lacks: &[],
    },
    Row {
        name: "Boolean identity takes no test arguments",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - command: a\n      when: ansible_check_mode is false(true)\n    - command: b\n      when: ansible_check_mode is not true(value=false)\n    - command: c\n      when: '[1, 2] is true'\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "the test false is not converted",
            "the test true is not converted",
            "the test true of this value is not converted",
        ],
        lacks: &["exec \"a\"", "exec \"b\"", "exec \"c\""],
    },
    Row {
        name: "groups that can be missing, sameas and a division",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars: {people: [{name: ann, groups: \"wheel, adm\"}, {name: bob}], hard: false, v: 8.x}\n  tasks:\n    - user: {name: \"{{ item.name }}\", groups: \"{{ item.groups | default(omit) }}\"}\n      loop: \"{{ people }}\"\n    - command: a\n      when: hard is sameas true\n    - command: b\n      when: hard is sameas false\n    - command: c\n      when: v is not sameas true\n    - stat: {path: /swap}\n      register: swap\n    - command: \"mb {{ (swap.stat.size / 1024 / 1024) | int }}\"\n      when: swap.stat.exists\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "groups: [trim(g) for g in split(item.groups, \",\") when trim(g) != \"\"] if item.groups has value else null\n",
            "exec \"a\":\n    when: hard\n",
            "exec \"b\":\n    when: not hard\n",
            "exec \"c\"\n",
            "exec \"mb $(swap.output.size / 1024 / 1024)\":\n",
        ],
        lacks: &[],
    },
    Row {
        name: "decimal fields preserve text and bind the number once",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {digits: 7}
  tasks:
    - debug: {msg: "{{ 'rack-%%-%03d!' | format(7) }}"}
    - debug: {msg: "{{ 'min=%020d' | format(-9223372036854775808) }}"}
    - debug: {msg: "{{ '%d' | format(digits) }}"}
    - debug: {msg: "{{ '%%Ω-%020d%%' | format(digits) }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 0,
        has: &[
            "rack-%-007!",
            "min=-9223372036854775808",
            "json(digits)",
            "%Ω-",
            "join(drop(",
            "replace(",
        ],
        lacks: &["for digits in [json(digits)]"],
    },
    Row {
        name: "large magnitudes never wrap in a field or index",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {words: [a, b]}
  tasks:
    - debug: {msg: "{{ '%020d' | format(9223372036854775808) }}"}
    - debug: {msg: "{{ '%020d' | format(--9223372036854775808) }}"}
    - debug: {msg: "{{ '%020d' | format(-9223372036854775809) }}"}
    - debug: {msg: "{{ words[-9223372036854775808] }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted:",
            "a.yml:5: not converted:",
            "a.yml:6: not converted:",
            "a.yml:7: not converted: the index is too far from the end",
        ],
        lacks: &[],
    },
    Row {
        name: "refuse other formats without dropping arguments",
        files: &[(
            "a.yml",
            r#"- hosts: all
  vars: {label: '%03d'}
  tasks:
    - debug: {msg: "{{ '%09x' | format(12) }}"}
    - debug: {msg: "{{ '%021d' | format(0) }}"}
    - debug: {msg: "{{ '%09999999999999999999999d' | format(0) }}"}
    - debug: {msg: "{{ '%03d %d' | format(12) }}"}
    - debug: {msg: "{{ '%d%' | format(3) }}"}
    - debug: {msg: "{{ '%%d' | format(3) }}"}
    - debug: {msg: "{{ '%d' | format(3, 5) }}"}
    - debug: {msg: "{{ '%d' | format(number=3) }}"}
    - debug: {msg: "{{ label | format(3) }}"}
    - debug: {msg: "{{ '%d' | format(1.5) }}"}
    - debug: {msg: "{{ '%d' | format('3') }}"}
    - debug: {msg: "{{ '%d' | format(true) }}"}
"#,
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:4: not converted: the filter format needs one %d",
            "a.yml:5: not converted: the filter format needs one %d",
            "a.yml:6: not converted: the filter format needs one %d",
            "a.yml:7: not converted: the filter format needs one %d",
            "a.yml:8: not converted: the filter format needs one %d",
            "a.yml:9: not converted: the filter format needs one %d",
            "a.yml:10: not converted: the filter format needs a literal",
            "a.yml:11: not converted: the filter format needs a literal",
            "a.yml:12: not converted: the filter format needs a literal",
            "a.yml:13: not converted: a decimal field of format needs an integer",
            "a.yml:14: not converted: a decimal field of format needs an integer",
            "a.yml:15: not converted: a decimal field of format needs an integer",
        ],
        lacks: &[],
    },
    Row {
        name: "jobs of cron",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    n: 30\n    jobs: [{name: a, minute: \"5\", job: a}, {name: b, special_time: daily, job: b, user: app}]\n    numbers: [{name: c, minute: 5}, {name: d}]\n  tasks:\n    - cron: {name: x, minute: \"0\", dow: \"1-5\", hour: \"{{ n }}\", job: \"x > /dev/null\", user: app}\n    - cron: {name: y, state: absent}\n    - cron: {name: z, special_time: reboot, job: z}\n    - cron: {name: \"{{ item.name }}\", minute: \"{{ item.minute | default(omit) }}\", hour: \"{{ item.hour | default(omit) }}\", special_time: \"{{ item.special_time | default(omit) }}\", job: \"{{ item.job }}\", user: \"{{ item.user | default(omit) }}\", cron_file: \"{{ item.cron_file | default(omit) }}\"}\n      loop: \"{{ jobs }}\"\n    - cron: {name: \"{{ item.name }}\", minute: \"{{ item.minute | default(omit) }}\", job: n}\n      loop: \"{{ numbers }}\"\n    - cron: {name: PATH, env: yes, job: /bin}\n    - cron: {name: f, cron_file: f, user: root, job: f}\n    - cron: {name: g, disabled: yes, job: g}\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "cron.job \"x\":\n    schedule: \"0 $n * * 1-5\"\n    command: \"x > /dev/null\"\n    user: \"app\"\n    marker: \"#Ansible: \"\n",
            "cron.job \"y\":\n    state: \"absent\"\n    marker: \"#Ansible: \"\n",
            "    schedule: \"@reboot\"\n",
            "    schedule: \"@$(item.special_time)\" if item.special_time has value else \"$(item.minute ?? \"*\") * * * *\"\n    command: item.job\n    user: item.user\n",
            "    schedule: \"$(\"$(item.minute)\" if item.minute has value else \"*\") * * * *\"\n",
            "a.yml:14: not converted: a variable of a table of cron is not converted",
            "a.yml:15: not converted: cron_file is not converted",
            "a.yml:16: not converted: a job that is disabled is not converted",
        ],
        lacks: &[],
    },
    Row {
        name: "a value for a role that reads a variable which the role sets",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {version: \"1\", path: \"/srv/{{ version }}\"}\n  roles: [{role: rb}]\n",
            ),
            (
                "roles/rb/tasks/main.yml",
                "- command: one {{ path }}\n- include_role: {name: rc}\n- command: two {{ path }}\n",
            ),
            ("roles/rc/tasks/main.yml", "- set_fact: {version: \"2\"}\n"),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "p.yml:4: not converted: the value of path reads version, which has another value inside rb: Ansible evaluates it again for every task. Give one of the variables version another name",
        ],
        lacks: &[],
    },
    Row {
        name: "a value for a role with a task that has the variable in its vars",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {version: \"1\", path: \"/srv/{{ version }}\", other: \"/opt/{{ version }}\"}\n  roles: [{role: rb}, {role: rc}]\n",
            ),
            (
                "roles/rb/tasks/main.yml",
                "- command: one {{ path }}\n  vars: {version: \"3\"}\n",
            ),
            (
                "roles/rc/tasks/main.yml",
                "- command: one {{ other }}\n- command: two {{ version }}\n  vars: {version: \"3\"}\n",
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "p.yml:4: not converted: the value of path reads version, which has another value inside rb",
            "rc:\n    other: other\n",
        ],
        lacks: &["another value inside rc"],
    },
    Row {
        name: "a condition around tasks with vars of their own",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {state: absent, wanted: \"{{ state == 'present' }}\"}\n  roles: [{role: app, when: state == 'present'}]\n  tasks:\n    - import_tasks: t.yml\n      when: wanted\n    - include_tasks: t.yml\n      when: wanted\n",
            ),
            (
                "t.yml",
                "- command: one\n- command: two\n  vars: {state: present}\n",
            ),
            (
                "roles/app/tasks/main.yml",
                "- command: one\n- command: two\n  vars: {state: present}\n",
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "p.yml:4: not converted: app sets state, which the condition of the step reads",
            "p.yml:6: not converted: t sets state, which the condition of the step reads",
        ],
        lacks: &["p.yml:8: not converted"],
    },
    Row {
        name: "a loop inside a condition that reads the outer one",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - include_tasks: t.yml\n      loop: [a, b]\n",
            ),
            (
                "t.yml",
                "- when: item == 'a'\n  block:\n    - command: x {{ item }}\n      loop: [c, a]\n",
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "t.yml:3: not converted: the loop sets item, which the condition of an enclosing block reads: write the condition on the tasks",
        ],
        lacks: &[],
    },
    Row {
        name: "a variable that a task of an earlier play sets",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  roles: [r]\n- hosts: all\n  gather_facts: no\n  vars: {port: 1}\n  tasks:\n    - command: x {{ port }}\n- import_playbook: q.yml\n",
            ),
            (
                "q.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {port: 1, free: 2}\n  tasks:\n    - command: x {{ port }}\n- hosts: all\n  gather_facts: no\n  vars: {free: 2}\n  tasks:\n    - command: x {{ free }}\n",
            ),
            (
                "roles/r/tasks/main.yml",
                "- set_fact: {port: 9}\n- command: x {{ port }}\n",
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "p.yml:4: not converted: the play reads port, which a task of an earlier play sets: a play does not see the variables of another one",
            "q.yml:1: not converted: the play reads port, which a task of an earlier play sets",
        ],
        lacks: &["reads free", "q.yml:6: not converted"],
    },
    Row {
        name: "two playbooks of one command know nothing of each other",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: a\n      register: port\n    - command: x {{ port.stdout }}\n",
            ),
            (
                "q.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {port: 1}\n  tasks:\n    - command: x {{ port }}\n",
            ),
        ],
        paths: &["p.yml", "q.yml"],
        status: 0,
        has: &["exec \"x $port\"\n"],
        lacks: &["an earlier play"],
    },
    Row {
        name: "tags of tasks in a block with always",
        files: &[(
            "p.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - block:\n        - command: one\n          tags: x\n      always:\n        - command: cleanup\n    - block:\n        - command: two\n          tags: x\n      rescue:\n        - command: undo\n",
        )],
        paths: &["p.yml"],
        status: 0,
        has: &[
            "p.yml:4: note: the steps of rescue and always run with their block, whatever tags a run selects",
        ],
        lacks: &["p.yml:9: note: the steps of rescue"],
    },
    Row {
        name: "a block with always and one tag",
        files: &[(
            "p.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - block:\n        - command: one\n      always:\n        - command: cleanup\n      tags: x\n",
        )],
        paths: &["p.yml"],
        status: 0,
        has: &["always:\n"],
        lacks: &["the steps of rescue and always"],
    },
    Row {
        name: "variables next to an imported playbook",
        files: &[
            (
                "p.yml",
                "- import_playbook: sub/one.yml\n- import_playbook: two.yml\n",
            ),
            (
                "two.yml",
                "- hosts: all\n  gather_facts: no\n  tasks: [{command: a}]\n",
            ),
            (
                "sub/one.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: x {{ g | default(1) }}\n",
            ),
            ("sub/group_vars/all.yml", "g: sub\n"),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "p.yml:1: not converted: the group_vars and host_vars next to the playbook sub/one.yml are not read: move them next to this one or to the inventory",
        ],
        lacks: &["p.yml:2: not converted"],
    },
    Row {
        name: "the last element of a list that can be empty",
        files: &[(
            "p.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: a\n      register: r\n    - command: rm {{ r.stdout_lines | last }}\n    - command: b {{ r.stdout_lines | last | default('d') }} {{ r.stdout_lines | first | default('e') }}\n    - command: c {{ r.stdout.split('/') | last }}\n",
        )],
        paths: &["p.yml"],
        status: 0,
        has: &[
            "exec \"rm $(lines((r.text ?? \"\"))[len(lines((r.text ?? \"\"))) - 1])\"\n",
            "$(last(lines((r.text ?? \"\"))) ?? \"d\") $(first(lines((r.text ?? \"\"))) ?? \"e\")",
            "$(last(split((r.text ?? \"\"), \"/\")) ?? \"\")",
        ],
        lacks: &[],
    },
    Row {
        name: "mappings with different keys inside a loop",
        files: &[(
            "p.yml",
            "- hosts: all\n  gather_facts: no\n  vars:\n    users: {ann: {uid: 1, groups: [a, b], o: {p: 1}}, bob: {uid: 2, o: {q: 2}}}\n    deep: [{name: a, o: {p: 1}}, {name: b, o: {q: 1}}]\n    even: {ann: {uid: 1}, bob: {uid: 2}}\n  tasks:\n    - command: a {{ item.key }} {{ item.value.groups | default([]) | join(',') }} {{ item.value.o.q | default(0) }}\n      loop: \"{{ users | dict2items }}\"\n    - command: b {{ item.o.p | default(0) }}\n      loop: \"{{ deep }}\"\n    - command: c {{ item.value.uid }}\n      loop: \"{{ even | dict2items }}\"\n",
        )],
        paths: &["p.yml"],
        status: 0,
        has: &[
            "type User:\n    uid: int\n    groups?: list[string]\n    o: O\n",
            "value: User {uid: users.bob.uid, o: O {q: users.bob.o.q}}\n",
            "Deep {name: \"a\", o: {p: 1}},\n",
            "{key: \"ann\", value: even.ann}",
        ],
        lacks: &[],
    },
    Row {
        name: "a search without a match, and until for a failed command",
        files: &[(
            "p.yml",
            "- hosts: all\n  gather_facts: no\n  vars: {x: abc}\n  tasks:\n    - command: a {{ x | regex_search('z+') }}\n    - command: b {{ x | regex_search('y+') }}\n    - command: c\n      register: r\n      until: r.rc == 1\n      retries: 3\n    - command: d\n      register: s\n      until: s.rc == 0\n      retries: 3\n",
        )],
        paths: &["p.yml"],
        status: 0,
        has: &[
            "p.yml:5: note: regex_search without a match gives an empty text here and None in Ansible",
            "p.yml:7: note: the step is tried again as long as it fails, and Ansible stops where until is true, also after a failure",
        ],
        lacks: &[
            "p.yml:6: note: regex_search",
            "p.yml:11: note: the step is tried",
        ],
    },
    Row {
        name: "a value of a role and a file of tasks that nothing runs",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {version: \"1\", path: \"/srv/{{ version }}\"}\n  roles: [{role: rb}]\n",
            ),
            ("roles/rb/tasks/main.yml", "- command: one {{ path }}\n"),
            (
                "roles/rb/tasks/unused.yml",
                "- command: two {{ path }}\n  vars: {version: \"2\"}\n",
            ),
        ],
        paths: &["p.yml"],
        status: 0,
        has: &["rb:\n    path: path\n"],
        lacks: &["another value inside"],
    },
    Row {
        name: "a value for a role in a role that gives it another variable",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {version: \"1\", path: \"/srv/{{ version }}\"}\n  roles: [{role: ra}]\n",
            ),
            (
                "roles/ra/tasks/main.yml",
                "- include_role: {name: rb}\n  vars: {version: \"3\"}\n",
            ),
            (
                "roles/rb/tasks/main.yml",
                "- command: one {{ path }} {{ version }}\n",
            ),
        ],
        paths: &["p.yml"],
        status: 1,
        has: &[
            "p.yml:4: not converted: the value of path reads version, which has another value inside ra",
        ],
        lacks: &[],
    },
    Row {
        name: "variables next to an imported playbook that the inventory has",
        files: &[
            ("site.yml", "- import_playbook: env/deploy.yml\n"),
            (
                "env/deploy.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: x {{ g | default(1) }}\n",
            ),
            ("env/hosts.ini", "web1\n"),
            ("env/group_vars/all.yml", "g: 2\n"),
        ],
        paths: &["site.yml", "env/hosts.ini"],
        status: 0,
        has: &["g: 2"],
        lacks: &["not converted"],
    },
    Row {
        name: "a list with a mapping that has a type",
        files: &[(
            "p.yml",
            "- hosts: all\n  gather_facts: no\n  vars:\n    row: {children: [{a: 1}, {b: 2}]}\n  tasks:\n    - command: a\n      loop: \"{{ [row] }}\"\n",
        )],
        paths: &["p.yml"],
        status: 0,
        has: &["each: item in [row]\n"],
        lacks: &[],
    },
    Row {
        name: "until that is always true",
        files: &[(
            "p.yml",
            "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: a\n      until: true\n      retries: 3\n",
        )],
        paths: &["p.yml"],
        status: 0,
        has: &["p.yml:4: note: the step is tried again as long as it fails"],
        lacks: &[],
    },
    Row {
        name: "a loop with the name that an import would get",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: a {{ user_role }}\n      loop: [b]\n      loop_control: {loop_var: user_role}\n    - include_role: {name: user}\n",
            ),
            ("roles/user/tasks/main.yml", "- command: c\n"),
        ],
        paths: &["p.yml"],
        status: 0,
        has: &[
            "each: user_role in [\"b\"]\n",
            "import \"./roles/user/user.rcl\" as user_role_2\n",
        ],
        lacks: &[],
    },
    Row {
        name: "a directory with a mode below one that can be missing",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  tasks:\n    - file: {path: /srv/web, state: directory, mode: \"0700\"}\n    - file: {path: /srv/web/a/b, state: directory, mode: \"0755\"}\n    - file: {path: /srv/web/c, state: directory, mode: \"0700\"}\n    - file: {path: /srv/web/d, state: directory, owner: app}\n",
            ),
            (
                "q.yml",
                "- hosts: all\n  vars: {dir: /srv}\n  tasks:\n    - file: {path: \"{{ dir }}\", state: directory, group: app}\n",
            ),
        ],
        paths: &["p.yml", "q.yml"],
        status: 0,
        has: &[
            "p.yml:5: note: mode, owner and group of a directory do not reach the directories that the step creates above it",
        ],
        lacks: &[
            "p.yml:3: note: mode",
            "p.yml:4: note: mode",
            // The report has the note once.
            "p.yml:6: note: mode",
        ],
    },
    Row {
        name: "letters that upper and lower do not change",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {a: \"\u{e4}b\", b: \"\u{4e2d}b\", c: abc}\n  tasks:\n    - command: \"note {{ a | upper }}\"\n    - command: \"note {{ a | lower }}\"\n    - command: \"note {{ b | upper }}\"\n    - command: \"note {{ c | upper }}\"\n",
            ),
            (
                "q.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: /opt/a\n      register: a\n    - command: \"note {{ a.stdout | upper }}\"\n    - command: \"note {{ a.stdout | lower }}\"\n",
            ),
            (
                "trimmed.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {a: \" \u{e4}b\"}\n  tasks:\n    - command: \"note {{ a | trim | upper }}\"\n",
            ),
        ],
        paths: &["p.yml", "q.yml", "trimmed.yml"],
        status: 1,
        has: &[
            "p.yml:5: not converted: Ansible changes the letter \u{e4} too, and upper changes only those of ASCII",
            "exec \"note $(lower(a))\"",
            "exec \"note $(upper(b))\"",
            "q.yml:6: note: lower and upper change only the letters of ASCII",
            "trimmed.yml:5: not converted: Ansible changes the letter \u{e4} too",
        ],
        // The report has the note once.
        lacks: &[
            "p.yml:6: not converted",
            "p.yml:7: not converted",
            "p.yml:8: note: lower and upper",
            "q.yml:7: note: lower and upper",
        ],
    },
    Row {
        name: "conditions in strings",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  vars:\n    tls: true\n    port: 80\n    other: 81\n    plain: \"8080\"\n    listen: \"{% if tls %}443{% else %}{{ plain }}{% endif %}\"\n    mixed: \"{% if tls %}443{% else %}{{ port }}{% endif %}\"\n    number: \"{% if tls %}{{ port }}{% else %}{{ other }}{% endif %}\"\n    option: \"{% if tls %}--tls{% endif %}\"\n  tasks:\n    - copy:\n        dest: /etc/a\n        content: \"listen {% if tls %}443{% elif port > 90 %}90{% else %}{{ port }}{% endif %}\\n\"\n    - copy: {dest: /etc/b, content: \"{{ listen }} {{ number }}\"}\n    - command: {argv: [a, \"{{ option }}\"]}\n    - copy:\n        dest: /etc/c\n        content: \"a\\n{% if tls %}\\nb\\n{% endif %}\\n\"\n",
            ),
            (
                "q.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {tls: true, port: 80}\n  tasks:\n    - command: \"a {% if tls %}--tls{% endif %} b\"\n    - debug: {msg: \"{% set n = port %}{{ n }}\"}\n    - debug: {msg: \"{% if tls %}{{ port }}{% endif %}\\n\"}\n",
            ),
        ],
        paths: &["p.yml", "q.yml"],
        status: 1,
        has: &[
            "listen: \"443\" if tls else plain\n",
            "p.yml:9: not converted: the value of mixed is not converted (the two values of an if have different types",
            "number: port if tls else other\n",
            "option: \"--tls\" if tls else \"\"\n",
            "content: \"listen $(\"443\" if tls else \"90\" if port > 90 else \"$port\")\\n\"",
            "content: \"a\\n$(\"b\\n\" if tls else \"\")\"",
            "p.yml:11: note: a string that is only an {% if %} without {% else %} is an empty text here",
            // The words of a command that can be missing.
            "when w != \"\"]) b\"",
            // The type of the value decides about the line break behind it.
            "q.yml:7: not converted: {% if %} in a string is not converted",
            "message \"$port\"",
        ],
        lacks: &["p.yml:8: ", "p.yml:10: ", "p.yml:11: not converted"],
    },
    Row {
        name: "line breaks behind a value that can bring one",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  vars: {on: true, motd: \"x\\n\"}\n  tasks:\n    - copy: {dest: /etc/a, content: \"{{ motd if on else 'a' }}\\n\"}\n    - copy: {dest: /etc/b, content: \"{% if on %}{{ motd }}{% else %}z{% endif %}\\n\"}\n    - copy: {dest: /etc/c, content: \"{% if on %}y{% else %}z{% endif %}\\n\"}\n    - command: {argv: [a, \"{{ 'b{%' if on }}\"]}\n",
            ),
            ("r.yml", "- hosts: all\n  gather_facts: no\n  roles: [r]\n"),
            ("roles/r/defaults/main.yml", "motd: |\n  a\n  b\n"),
            (
                "roles/r/tasks/main.yml",
                "- copy: {dest: /etc/d, content: \"{{ motd }}\\n\"}\n",
            ),
        ],
        paths: &["p.yml", "r.yml"],
        status: 1,
        has: &[
            "p.yml:5: not converted: Ansible adds the line break at the end only where the value before it brings none",
            "p.yml:6: not converted: Ansible adds the line break at the end only where the value before it brings none",
            "content: \"$(\"y\" if on else \"z\")\\n\"",
            // No statement, only a text that looks like one.
            "p.yml:8: not converted: an if without else is not converted",
            // A run can give the parameter a value without a line break.
            "content: \"$motd$(\"\" if endsWith(motd, \"\\n\") else \"\\n\")\"",
        ],
        lacks: &["p.yml:7: not converted"],
    },
    Row {
        // The report has the note once, so the first file has no reason for it.
        name: "the letters of a fact, and of a result with the name of the facts",
        files: &[
            (
                "named.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: /opt/a\n      register: system\n    - command: \"note {{ system.stdout | upper }}\"\n",
            ),
            (
                "facts.yml",
                "- hosts: all\n  tasks:\n    - command: \"note {{ ansible_architecture | upper }}\"\n",
            ),
        ],
        paths: &["facts.yml", "named.yml"],
        status: 0,
        has: &["named.yml:6: note: lower and upper change only the letters of ASCII"],
        lacks: &["facts.yml:3: note: lower and upper"],
    },
    Row {
        name: "a test of a result in a template",
        files: &[
            (
                "p.yml",
                "- hosts: all\n  gather_facts: no\n  tasks:\n    - command: /opt/a\n      register: a\n      ignore_errors: true\n    - command: /opt/b\n      register: b\n      when: a is failed\n    - template: {src: t.j2, dest: /etc/t}\n",
            ),
            (
                "templates/t.j2",
                "{% if a is failed %}\nno a\n{% endif %}\n{{ 'b' if b is not skipped else 'no b' }}\n",
            ),
        ],
        paths: &["p.yml"],
        status: 0,
        has: &[
            "param a_failed: bool\n",
            "param b_skipped: bool\n",
            "a_failed: a.failed",
            "b_skipped: b.skipped",
        ],
        lacks: &["not converted"],
    },
];

#[test]
fn apt_tasks_select_the_imported_manager_without_leaking_into_other_tasks() {
    for (i, (task, head)) in [
        ("apt: {name: handbook}", "package \"handbook\""),
        (
            "ansible.builtin.apt: {name: [one, two], state: latest}",
            "package [",
        ),
        (
            "apt: {name: handbook, state: absent}",
            "package \"handbook\"",
        ),
        ("apt: {upgrade: safe}", "package.upgrade"),
        (
            "apt: {upgrade: dist, update_cache: true}",
            "package.upgrade",
        ),
        ("apt: {name: '*', state: latest}", "package.upgrade"),
    ]
    .into_iter()
    .enumerate()
    {
        for alias in ["apt", "apt_2"] {
            let vars = if alias == "apt" {
                ""
            } else {
                "  vars:\n    apt: local\n"
            };
            let play = format!(
                "- hosts: all\n  gather_facts: false\n{vars}  tasks:\n    - {task}\n    - package: {{name: manual}}\n    - apt: {{name: reader=2}}\n"
            );
            let (dir, code, scenario, report) =
                convert_text(&format!("manager-{i}-{alias}"), &play);
            assert_eq!(code, 0, "{task}: {report}\n{scenario}");
            assert!(scenario.contains(head), "{task}: {scenario}");
            assert_eq!(
                scenario.matches("import \"std/apt\"").count(),
                1,
                "{scenario}"
            );
            assert_eq!(scenario.matches("manager:").count(), 1, "{scenario}");
            assert!(
                scenario.contains(&format!("manager: {alias}.manager")),
                "{scenario}"
            );
            assert!(
                scenario.contains(&format!("{alias}.install \"reader\"")),
                "{scenario}"
            );
            assert!(
                !scenario.contains("allowChangeHeld:") && !scenario.contains("allowDowngrade:"),
                "{scenario}"
            );
            for entry in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "{entry}: {log}");
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn apt_get_is_a_backend_choice_and_grants_no_other_permissions() {
    for (i, (task, want)) in [
        (
            "apt: {name: app, force_apt_get: yes}",
            "manager: apt_2.manager",
        ),
        (
            "ansible.builtin.apt: {name: app=2, force_apt_get: true}",
            "apt_2.install \"app\"",
        ),
        (
            "apt: {name: app, state: absent, force_apt_get: true}",
            "manager: apt_2.manager",
        ),
        (
            "apt: {upgrade: safe, force_apt_get: true}",
            "package.upgrade:\n    manager: apt_2.manager",
        ),
        (
            "apt: {update_cache: true, force_apt_get: yes}",
            "apt_2.refresh",
        ),
        ("apt: {name: app, force_apt_get: '{{ choose }}'}", ""),
        ("apt: {upgrade: full, force_apt_get: false}", ""),
        ("apt: {name: app, force_apt_get: true, force: true}", ""),
        ("package: {name: app, force_apt_get: true}", ""),
        ("dnf: {name: app, force_apt_get: true}", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  vars: {{apt: local}}\n  tasks:\n    - {task}\n"
        );
        let (dir, code, scenario, report) = convert_text(&format!("backend-{i}"), &play);
        assert_eq!(
            code,
            i32::from(want.is_empty()),
            "{task}: {report}\n{scenario}"
        );
        if want.is_empty() {
            assert!(report.contains("not converted:"), "{report}");
        } else {
            assert!(scenario.contains(want), "{task}: {scenario}");
            for unexpected in [
                "allowChangeHeld:",
                "allowDowngrade:",
                "allowRemove:",
                "force_apt_get:",
                "forceAptGet:",
            ] {
                assert!(!scenario.contains(unexpected), "{task}: {scenario}");
            }
            for entry in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "{entry}: {log}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn apt_can_remove_unused_dependencies_without_a_package_selection() {
    for (i, (task, want)) in [
        ("apt: {autoremove: true}", "apt.removeUnused as cleaned"),
        (
            "ansible.builtin.apt: {autoremove: yes, purge: true}",
            "apt.removeUnused as cleaned:\n    purge: true",
        ),
        (
            "apt: {autoremove: true, purge: false, force_apt_get: yes}",
            "apt.removeUnused as cleaned",
        ),
        ("apt: autoremove=yes", "apt.removeUnused as cleaned"),
        ("apt: {autoremove: false}", ""),
        ("apt: {autoremove: true, update_cache: true}", ""),
        ("apt: {autoremove: true, cache_valid_time: 300}", ""),
        ("apt: {autoremove: true, force_apt_get: false}", ""),
        ("apt: {autoremove: true, autoclean: true}", ""),
        ("apt: {autoremove: true, upgrade: dist}", ""),
        (
            "apt: {autoremove: true, allow_change_held_packages: true}",
            "",
        ),
        ("apt: {autoremove: true, allow_downgrade: true}", ""),
        ("apt: {autoremove: true, force: true}", ""),
        ("apt: {autoremove: true, mystery: true}", ""),
        ("apt: {autoremove: '{{ clean }}'}", ""),
        ("apt: {autoremove: true, purge: '{{ clean }}'}", ""),
        ("apt: {purge: true}", ""),
        ("package: {autoremove: true}", ""),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  vars:\n    clean: true\n  tasks:\n    - {task}\n      register: cleaned\n    - debug: {{msg: 'changed={{{{ cleaned.changed }}}}'}}\n"
        );
        let (dir, code, scenario, report) = convert_text(&format!("autoremove-{i}"), &play);
        assert_eq!(
            code,
            i32::from(want.is_empty()),
            "{task}: {report}\n{scenario}"
        );
        if want.is_empty() {
            assert!(report.contains("not converted:"), "{report}");
            assert!(
                !scenario.contains("apt.removeUnused")
                    && !scenario.contains("exec \"apt-get")
                    && scenario.contains("fail \"Not converted:"),
                "{scenario}"
            );
        } else {
            assert!(scenario.contains(want), "{task}: {scenario}");
            assert!(
                !scenario.contains("purge: true") || want.contains("purge: true"),
                "{scenario}"
            );
            for entry in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "{entry}: {log}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn apt_removal_uses_the_typed_result_of_a_command() {
    for (i, (names, options, ok)) in [
        ("scan.stdout_lines", "purge: true", true),
        ("scan.stdout_lines", "purge: false", true),
        ("scan.stdout_lines", "purge: true, force_apt_get: yes", true),
        ("scan.stdout_lines", "purge: true, autoremove: false", true),
        ("scan.stdout_lines", "purge: true, autoremove: true", false),
        ("scan.stdout", "purge: true", false),
        ("scan.rc", "purge: true", false),
        ("names", "purge: true", false),
        ("scan.stdout_lines", "purge: true, force: true", false),
        (
            "scan.stdout_lines",
            "purge: true, update_cache: true",
            false,
        ),
        (
            "scan.stdout_lines",
            "purge: true, allow_change_held_packages: true",
            false,
        ),
        (
            "scan.stdout_lines",
            "purge: true, allow_downgrade: true",
            false,
        ),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            r#"- hosts: all
  gather_facts: false
  tasks:
    - command: /usr/bin/printf 'charts-tool\n'
      changed_when: false
      check_mode: false
      register: scan
    - apt: {{name: '{{{{ {names} }}}}', state: absent, {options}}}
      when: scan.stdout_lines | length > 0
      register: removed
    - debug: {{msg: 'changed={{{{ removed.changed }}}}'}}
"#
        );
        let (dir, code, scenario, report) = convert_text(&format!("remove-lines-{i}"), &play);
        assert_eq!(code, i32::from(!ok), "{play}: {report}\n{scenario}");
        if !ok {
            assert!(report.contains("not converted:"), "{report}");
            assert!(!scenario.contains("apt.remove"), "{scenario}");
        } else {
            assert!(
                scenario.contains("apt.remove lines(scan.text) as removed")
                    && scenario.contains("len(lines(scan.text)) > 0"),
                "{scenario}"
            );
            assert_eq!(
                scenario.contains("purge: true"),
                options.contains("purge: true"),
                "{scenario}"
            );
            assert!(
                !scenario.contains("autoremove: true") && !scenario.contains("apt.removeUnused"),
                "{scenario}"
            );
            for entry in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "{entry}: {log}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn apt_dist_upgrade_reports_the_inactive_autoclean_request() {
    for (i, (options, ok, note)) in [
        (
            "upgrade: dist, autoclean: true, update_cache: true",
            true,
            true,
        ),
        ("upgrade: dist, autoclean: false", true, false),
        (
            "upgrade: dist, autoclean: yes, force_apt_get: true",
            true,
            true,
        ),
        ("upgrade: full, autoclean: true", false, false),
        ("upgrade: safe, autoclean: true", false, false),
        ("autoclean: true", false, false),
        ("upgrade: dist, autoclean: '{{ cleanup }}'", false, false),
        ("upgrade: dist, autoclean: true, force: yes", false, false),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  vars: {{cleanup: true}}\n  tasks:\n    - apt: {{{options}}}\n"
        );
        let (dir, code, scenario, report) = convert_text(&format!("dist-clean-{i}"), &play);
        assert_eq!(code, i32::from(!ok), "{play}: {report}\n{scenario}");
        if *ok {
            assert_eq!(report.contains("before autoclean"), *note, "{report}");
            assert!(
                scenario.contains("package.upgrade:")
                    && scenario.contains("manager: apt.manager")
                    && scenario.contains("allowRemove: true"),
                "{scenario}"
            );
            assert_eq!(
                scenario.contains("refresh: true"),
                options.contains("update_cache: true"),
                "{scenario}"
            );
            assert!(
                !scenario.contains("apt-get autoclean") && !scenario.contains("apt.removeUnused"),
                "{scenario}"
            );
            for entry in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "{entry}: {log}");
            }
        } else {
            assert!(report.contains("not converted:"), "{report}");
            assert!(!scenario.contains("package.upgrade:"), "{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn apt_refresh_keeps_the_age_and_scope_of_the_index_request() {
    for (i, (args, required, rejected)) in [
        ("update_cache: true", "apt.refresh", "maxAge:"),
        ("update_cache: true, cache_valid_time: 0", "apt.refresh", "maxAge:"),
        ("update_cache: true, cache_valid_time: 3600", "maxAge: 1h", "apt-get update"),
        ("update_cache: no, cache_valid_time: 60", "maxAge: 1m", "apt-get update"),
        ("cache_valid_time: 95", "maxAge: 1m35s", "apt-get update"),
        ("cache_valid_time: '7200', force_apt_get: true", "maxAge: 2h", "apt-get update"),
        ("pkg: null, update-cache: yes, cache_valid_time: 1", "maxAge: 1s", "apt-get update"),
        ("update_cache: true, cache_valid_time: '{{ ttl | int }}'", "* 1s", "apt-get update"),
        ("update_cache: yes, cache_valid_time: -1", "", ""),
        ("cache_valid_time: 9999999999", "", ""),
        ("update_cache: yes, cache_valid_time: future", "", ""),
        ("cache_valid_time: 0, update_cache: false", "", ""),
        ("update_cache: false", "", ""),
        ("update_cache: true, allow_downgrade: true", "", ""),
        ("update_cache: true, allow_change_held_packages: true", "", ""),
        ("update_cache: true, force_apt_get: false", "", ""),
        ("update_cache: true, state: nonsense", "", ""),
        ("cache_valid_time: 7200, autoremove: true", "", ""),
        ("update_cache: true, cache_valid_time: 300, autoclean: true", "", ""),
        ("name: agent, cache_valid_time: 3600", "maxAge: 1h", "refresh: true"),
        ("name: agent=2, cache_valid_time: 30, allow_downgrade: true", "maxAge: 30s", "refresh: true"),
        ("name: agent, cache_valid_time: 0", "manager: apt.manager", "apt.refresh"),
        ("upgrade: dist, update_cache: true, cache_valid_time: 600", "maxAge: 10m", "refresh: true"),
        ("name: apt, state: present, update_cache: true", "apt.refresh", "refresh: true"),
        ("name: one=2, cache_valid_time: 0, update_cache: true", "apt.install", "refresh: true"),
        ("name: one, update_cache: false", "manager: apt.manager", "apt.refresh"),
        ("name: one, update_cache: \"{{ refresh | bool }}\"", "when:", "refresh: true"),
        ("name: apt, cache_valid_time: \"{{ ttl | int }}\"", "* 1s", "refresh: true"),
        ("name: apt, update_cache: true, cache_valid_time: \"{{ ttl | int }}\"", "* 1s", "refresh: true"),
        ("name: apt, update_cache: \"{{ do_refresh | bool }}\", cache_valid_time: \"{{ ttl | int }}\"", "", ""),
        ("update_cache: \"{{ do_refresh | bool }}\"", "", ""),
        ("name: apt, state: absent, purge: true, update_cache: true", "", ""),
    ].into_iter().enumerate() {
        let play = format!("- hosts: all\n  gather_facts: false\n  become: yes\n  tasks:\n    - apt: {{{args}}}\n      register: seen\n    - debug: {{msg: 'changed={{{{ seen.changed }}}}'}}\n");
        let (dir, code, scenario, report) = convert_text(&format!("index-request-{i}"), &play);
        assert_eq!(code, i32::from(required.is_empty()), "{args}: {report}\n{scenario}");
        if required.is_empty() {
            assert!(report.contains("not converted:"), "{report}");
            assert!(!scenario.contains("sudo.apt.refresh"), "{scenario}");
        } else {
            assert!(scenario.contains(required), "{args}: {scenario}");
            assert!(!scenario.contains(rejected), "{args}: {scenario}");
            let refresh = rejected != "apt.refresh";
            assert_eq!(report.contains("/var/lib/apt/runcil-refresh"), refresh, "{args}: {report}");
            assert_eq!(scenario.matches("sudo.apt.refresh").count(), usize::from(refresh), "{args}: {scenario}");
            if refresh && (args.starts_with("name:") || args.starts_with("upgrade:")) {
                let (before, after) = scenario.split_once("sudo.apt.refresh").unwrap();
                assert!(!before.contains(" as seen"), "{scenario}");
                let (index, package) = after.split_once("sudo.").unwrap();
                assert!(index.contains("changedWhen: false"), "{scenario}");
                assert!(package.contains(" as seen"), "{scenario}");
            }
            for entry in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "{entry}: {log}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn apt_keeps_the_requested_packages_from_becoming_unused() {
    for (i, (task, argv)) in [
        (
            "apt: {name: worker}",
            r#"["apt-mark", "manual", "--", "worker"]"#,
        ),
        (
            "apt: {name: worker=1.2}",
            r#"["apt-mark", "manual", "--", "worker"]"#,
        ),
        (
            "apt: {name: worker, state: latest, update_cache: true}",
            r#"["apt-mark", "manual", "--", "worker"]"#,
        ),
        (
            "apt: {name: [worker, helper]}",
            r#"concat(["apt-mark", "manual", "--"], ["worker", "helper"])"#,
        ),
        (
            "apt: {name: 'worker,helper'}",
            r#"concat(["apt-mark", "manual", "--"], ["worker", "helper"])"#,
        ),
        (
            "apt: {name: '{{ wanted }}'}",
            r#"concat(["apt-mark", "manual", "--"], wanted)"#,
        ),
        ("apt: {name: worker, state: absent}", ""),
        ("apt: {name: worker, state: absent, purge: true}", ""),
        ("apt: {upgrade: dist}", ""),
        ("apt: {name: '*', state: latest}", ""),
        ("apt: {update_cache: true}", ""),
        ("package: {name: worker}", ""),
        ("dnf: {name: worker}", ""),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  vars: {{wanted: [worker, helper], enabled: true}}\n  tasks:\n    - {task}\n      when: enabled\n      become: true\n      register: current\n      notify: reload\n    - debug: {{msg: 'changed={{{{ current.changed }}}}'}}\n  handlers:\n    - name: reload\n      debug: {{msg: notified}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("manual-{i}"), &play);
        assert_eq!(status, 0, "{task}: {report}");
        if argv.is_empty() {
            assert!(!scenario.contains("apt-mark"), "{task}: {scenario}");
        } else {
            let cmd = format!("sudo.exec {argv}");
            let (before, after) = scenario
                .split_once(&cmd)
                .unwrap_or_else(|| panic!("{task}: {scenario}"));
            assert!(before.contains(" as current:"), "{scenario}");
            assert!(before.contains("notify: reload"), "{scenario}");
            assert!(!after.contains("notify: reload"), "{scenario}");
            assert!(
                after.contains("not run.dryRun") && after.contains("enabled"),
                "{scenario}"
            );
            assert!(after.contains("changedWhen: false"), "{scenario}");
            assert_eq!(scenario.matches("apt-mark").count(), 1);
        }
        for file in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
            assert_eq!(code, 0, "{task}: {log}\n{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn apt_index_preconditions_cannot_be_bypassed() {
    for (i, policy) in [
        "check_mode: true",
        "check_mode: false",
        "ignore_errors: true",
        "failed_when: false",
        "failed_when: result.rc == 2",
        "retries: 3",
        "until: result.changed",
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - apt: {{name: worker, cache_valid_time: 300}}\n      register: result\n      {policy}\n"
        );
        let (dir, code, scenario, report) = convert_text(&format!("index-policy-{i}"), &play);
        assert_eq!(code, 1, "{policy}: {report}\n{scenario}");
        assert!(report.contains("not converted:"), "{report}");
        assert!(
            !scenario.contains("apt.refresh") && !scenario.contains("package \""),
            "{scenario}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn apt_sources_keep_the_keyring_order_scope_and_permissions() {
    let play = r#"- hosts: all
  gather_facts: false
  become: yes
  vars:
    k: /usr/share/keyrings/tool.gpg
    suite: bookworm
    repo_url: https://packages.example.invalid/archive
  tasks:
    - apt_repository:
        repo: "deb [arch=amd64 signed-by={{ k }}] {{ repo_url }} {{ suite }} main contrib"
        filename: tools
        mode: '0640'
        update_cache: false
      register: edit
    - ansible.builtin.apt_repository:
        repo: "deb [signed-by=/etc/apt/keyrings/old.asc arch=arm64] https://old.example.invalid stable main"
        filename: tools
        state: absent
        update_cache_retries: 1
      when: edit.changed
    - apt_repository:
        repo: "deb [signed-by=/etc/apt/keyrings/flat.gpg] file:///opt/repo ./"
"#;
    let (dir, status, scenario, report) = convert_text("apt-line-project", play);
    assert_eq!(status, 0, "{report}\n{scenario}");
    assert_eq!(
        scenario
            .matches("import \"./generated/apt-source.rcl\"")
            .count(),
        1
    );
    assert_eq!(
        scenario.matches("sudo.listedSource ").count(),
        3,
        "{scenario}"
    );
    assert_eq!(scenario.matches("filename: \"tools\"").count(), 2);
    assert_eq!(scenario.matches("refresh: false").count(), 1);
    assert_eq!(report.matches("/var/lib/apt/runcil-refresh").count(), 2);
    for text in [
        "keyring: k",
        "createMode: 0o640",
        "architecture: \"amd64\"",
        "components: [\"main\", \"contrib\"]",
        "when: edit.changed",
        "keyringFirst: true",
        "keyring: \"/etc/apt/keyrings/old.asc\"",
        "enable: false",
        "attempts: 1",
        "components: []",
    ] {
        assert!(scenario.contains(text), "{text}\n{scenario}");
    }
    assert!(!scenario.contains("apt.repository") && !scenario.contains("apt.key"));
    for input in ["a.yml", "out/a.rcl"] {
        let (code, log) = runcil(&dir, &["check", "--os", "linux", input]);
        assert_eq!(code, 0, "{input}\n{log}");
    }
    let (code, log) = runcil(&dir, &["fmt", "--check", "out/generated/apt-source.rcl"]);
    assert_eq!(code, 0, "{log}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_apt_source_line_is_checked_with_the_values_of_its_variables() {
    let vars = "{user: bob, both: main contrib, one: contrib, many: 'amd64,i386', cpu: amd64, version: '7.0', keys: /etc/apt/keyrings, up: a/../b, list: ../other, flat: ./, none_here: '', secure: s}";
    let key = "signed-by=/etc/apt/keyrings/demo.gpg";
    for (i, (options, address, file, fits)) in [
        (key, "https://host/{{ version }} stable main {{ one }}", "demo-{{ version }}", true),
        (key, "https://host/{{ ansible_facts.hostname }} {{ ansible_facts.distribution_release }} main", "demo", true),
        ("arch={{ cpu }} signed-by={{ keys }}/demo.gpg", "https://host stable main", "demo", true),
        (key, "https://host {{ flat }}", "demo", true),
        (key, "https://{{ user }}:secret@host/apt stable main", "demo", false),
        (key, "https://{{ ansible_facts.hostname }}@host/apt stable main", "demo", false),
        (key, "https://host/{{ user }}/x?y=1 stable main", "demo", false),
        // One value can hold two components, or none at the end.
        (key, "https://host stable {{ both }}", "demo", true),
        (key, "https://host stable main {{ none_here }}", "demo", true),
        (key, "http{{ secure }}://host/x stable main", "demo", true),
        // A condition of the task can leave an empty value out.
        (key, "https://{{ none_here }}/x stable main", "demo", true),
        (key, "https://host {{ none_here }} main", "demo", true),
        ("signed-by=/k/{{ none_here }}.gpg", "https://host stable main", "demo{{ none_here }}", true),
        (key, "https://{{ user }}:{{ none_here }}@host stable main", "demo", false),
        (key, "https://host {{ both }} main", "demo", false),
        (key, "https://host {{ flat }} main", "demo", false),
        ("arch={{ many }} signed-by=/keys/a.gpg", "https://host stable main", "demo", false),
        ("arch={{ ansible_facts.architecture }},i386 signed-by=/keys/a.gpg", "https://host stable main", "demo", false),
        ("signed-by=/keys/{{ up }}/a.gpg", "https://host stable main", "demo", false),
        (key, "https://host stable main", "{{ list }}", false),
        // Only the run knows these, but no value repairs the text around.
        (key, "ftp://{{ ansible_facts.hostname }}/x stable main", "demo", false),
        ("signed-by=/k/{{ ansible_facts.hostname }}.pgp", "https://host stable main", "demo", false),
        ("signed-by=k/{{ ansible_facts.hostname }}.gpg", "https://host stable main", "demo", false),
        ("signed-by=/k/{{ ansible_facts.hostname }}.gpg", "https://host:{{ ansible_facts.hostname }}/x stable main", "demo", true),
        ("signed-by={{ ansible_facts.hostname }}/a.gpg", "{{ ansible_facts.hostname }}/debian stable main", "a{{ ansible_facts.hostname }}", true),
        // One of the values fits.
        (key, "https://host {{ 'stable' if ansible_facts.hostname == 'a' else '' }} main", "demo", true),
    ]
    .into_iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: true\n  vars: {vars}\n  tasks:\n    - apt_repository: {{repo: \"deb [{options}] {address}\", filename: \"{file}\"}}\n"
        );
        let (dir, code, scenario, report) = convert_text(&format!("apt-line-values-{i}"), &play);
        assert_eq!(code, i32::from(!fits), "{play}\n{scenario}\n{report}");
        assert_eq!(report.contains("not converted:"), !fits, "{report}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(code, if fits { 0 } else { 3 }, "{play}\n{log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn an_apt_source_line_can_have_defaults_that_the_caller_replaces() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("apt-line-defaults-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in [
        (
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  roles:\n    - {role: src, src_url: 'https://host/x', src_rel: stable, src_file: demo}\n",
        ),
        (
            "roles/src/defaults/main.yml",
            "src_url: ''\nsrc_rel: ''\nsrc_file: ''\n",
        ),
        (
            "roles/src/tasks/main.yml",
            "- apt_repository:\n    repo: 'deb [signed-by=/k/a.gpg] {{ src_url }} {{ src_rel }} main'\n    filename: '{{ src_file }}'\n    update_cache: false\n",
        ),
    ] {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }
    let (code, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
    assert_eq!(code, 0, "{report}");
    let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
    assert_eq!(code, 0, "{log}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn apt_sources_do_not_discard_unsupported_options_or_change_trust() {
    let signed = "signed-by=/etc/apt/keyrings/demo.gpg";
    for (i, (options, address, args, task)) in [
        ("signed-by=", "https://host stable main", "", ""),
        (
            "signed-by=keys/demo.asc",
            "https://host stable main",
            "",
            "",
        ),
        (
            "signed-by=/keys/../demo.asc",
            "https://host stable main",
            "",
            "",
        ),
        (
            "signed-by=/keys/a.asc,/keys/b.gpg",
            "https://host stable main",
            "",
            "",
        ),
        ("signed-by=/keys/key", "https://host stable main", "", ""),
        (
            "signed-by=/keys/a.gpg signed-by=/keys/b.gpg",
            "https://host stable main",
            "",
            "",
        ),
        (
            "signed-by=/keys/a.gpg trusted=yes",
            "https://host stable main",
            "",
            "",
        ),
        (
            "arch=amd64 arch=i386 signed-by=/keys/a.gpg",
            "https://host stable main",
            "",
            "",
        ),
        (
            "arch=amd64,i386 signed-by=/keys/a.gpg",
            "https://host stable main",
            "",
            "",
        ),
        (signed, "https://host stable", "", ""),
        (signed, "https://host ./ main", "", ""),
        (signed, "https://host stable  main", "", ""),
        (signed, "https://host stable main # note", "", ""),
        (
            signed,
            "https://host stable main",
            ", filename: ../other",
            "",
        ),
        (
            signed,
            "https://host stable main",
            ", filename: .hidden",
            "",
        ),
        (signed, "https://host stable main", ", mode: '0666'", ""),
        (signed, "https://host stable main", ", mode: '0755'", ""),
        (
            signed,
            "https://host stable main",
            ", mode: '0600', state: absent",
            "",
        ),
        (
            signed,
            "https://host stable main",
            ", update_cache_retries: 0",
            "",
        ),
        (
            signed,
            "https://host stable main",
            ", update_cache_retry_max_delay: 8",
            "",
        ),
        (signed, "https://host stable main", ", state: disabled", ""),
        (
            signed,
            "https://host stable main",
            ", validate_certs: false",
            "",
        ),
        (
            signed,
            "https://host stable main",
            "",
            "ignore_errors: true",
        ),
        (
            signed,
            "https://host stable main",
            "",
            "changed_when: false",
        ),
        (signed, "https://host stable main", "", "failed_when: false"),
        (signed, "https://host stable main", "", "check_mode: false"),
    ]
    .into_iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - apt_repository: {{repo: \"deb [{options}] {address}\"{args}}}\n      {task}\n"
        );
        let (dir, code, scenario, report) = convert_text(&format!("apt-line-refusal-{i}"), &play);
        assert_eq!(code, 1, "{play}\n{scenario}\n{report}");
        assert!(report.contains("not converted:"), "{report}");
        assert!(
            !scenario.contains("import \"./generated/apt-source.rcl\""),
            "{play}\n{scenario}"
        );
        assert!(!dir.join("out/generated/apt-source.rcl").exists());
        assert_eq!(
            runcil(&dir, &["check", "--os", "linux", "a.yml"]).0,
            3,
            "{play}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn apt_permissions_and_selections_remain_separate() {
    for (i, (task, want)) in [
        ("apt: {name: handbook=2}", "apt.install \"handbook\":\n    version: \"2\""),
        (
            "apt: {name: handbook=2, allow_change_held_packages: true}",
            "apt.install \"handbook\":\n    version: \"2\"\n    allowChangeHeld: true",
        ),
        (
            "ansible.builtin.apt: {name: 'handbook:amd64=1:2.1-1', allow_downgrade: true}",
            "apt.install \"handbook:amd64\":\n    version: \"1:2.1-1\"\n    allowDowngrade: true",
        ),
        (
            "apt: {name: handbook=2, allow_downgrade: true, allow_change_held_packages: true}",
            "apt.install \"handbook\":\n    version: \"2\"\n    allowChangeHeld: true\n    allowDowngrade: true",
        ),
        (
            "apt: {name: handbook=2, allow_change_held_packages: false, allow_downgrade: false}",
            "apt.install \"handbook\":\n    version: \"2\"",
        ),
        (
            "apt: {name: handbook=2, state: present, update_cache: true}",
            "apt.refresh:\n    policy:\n        changedWhen: false\n\napt.install \"handbook\":\n    version: \"2\"",
        ),
        (
            "dpkg_selections: {name: handbook, selection: hold}",
            "apt.hold \"handbook\"",
        ),
        (
            "ansible.legacy.dpkg_selections: {name: 'handbook:amd64', selection: install}",
            "apt.unhold \"handbook:amd64\"",
        ),
        ("apt: {name: handbook=2, state: latest}", ""),
        ("apt: {name: handbook=2, state: absent}", ""),
        ("apt: {name: handbook, allow_downgrade: true}", ""),
        ("apt: {name: handbook=bad}", ""),
        ("apt: {name: 'handbook=2.*'}", ""),
        ("apt: {name: handbook=2, unknown: true}", ""),
        (
            "apt: {name: handbook, allow_change_held_packages: true}",
            "",
        ),
        (
            "apt: {name: handbook=2, state: absent, allow_change_held_packages: true}",
            "",
        ),
        (
            "apt: {name: 'handbook=*', allow_change_held_packages: true}",
            "",
        ),
        (
            "apt: {name: 'handbook=', allow_change_held_packages: true}",
            "",
        ),
        (
            "apt: {name: 'handbook=2', allow_change_held_packages: '{{ allow }}'}",
            "",
        ),
        (
            "apt: {name: 'app.foo=2', allow_change_held_packages: true}",
            "apt.install \"app.foo\":\n    version: \"2\"\n    allowChangeHeld: true",
        ),
        (
            "apt: {name: 'app+foo=2', allow_change_held_packages: true}",
            "apt.install \"app+foo\":\n    version: \"2\"\n    allowChangeHeld: true",
        ),
        (
            "dpkg_selections: {name: handbook, selection: deinstall}",
            "",
        ),
        ("dpkg_selections: {name: handbook, selection: purge}", ""),
        ("dpkg_selections: {name: 'hand*', selection: hold}", ""),
        ("dpkg_selections: {name: '--list', selection: hold}", ""),
        (
            "dpkg_selections: {name: handbook, selection: '{{ action }}'}",
            "",
        ),
        (
            "dpkg_selections: {name: handbook, selection: hold, unknown: true}",
            "",
        ),
    ]
    .iter()
    .enumerate()
    {
        let play = format!("- hosts: all\n  gather_facts: false\n  tasks:\n    - {task}\n");
        let (dir, code, scenario, report) = convert_text(&format!("held-{i}"), &play);
        assert_eq!(
            code,
            i32::from(want.is_empty()),
            "{task}: {report}\n{scenario}"
        );
        if want.is_empty() {
            assert!(report.contains("not converted:"), "{report}");
            assert!(
                !scenario.contains("\napt.") && !scenario.contains("\npackage \""),
                "{scenario}"
            );
        } else {
            assert!(scenario.contains(want), "{task}: {scenario}");
            for old in ["apt.selection ", "\npackage ", "    selection:", "    manager:"] {
                assert!(!scenario.contains(old), "{task}: {scenario}");
            }
            for permission in ["allowChangeHeld:", "allowDowngrade:"] {
                assert_eq!(
                    scenario.matches(permission).count(),
                    usize::from(want.contains(permission)),
                    "{task}: {scenario}"
                );
            }
            for entry in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "{entry}: {log}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn an_unsupported_schedule_stops_the_play_before_tagged_work() {
    for (key, value, reason) in [
        ("strategy", "free", "advance to the next task"),
        ("strategy", "linear", "advance to the next task"),
        (
            "strategy",
            "ansible.builtin.linear",
            "advance to the next task",
        ),
        ("strategy", "'{{ selection }}'", "advance to the next task"),
        ("serial", "2", "finish each batch"),
        ("order", "shuffle", "order of the selected hosts"),
        ("any_errors_fatal", "true", "failures stop the batch"),
        ("max_fail_percentage", "30", "failures stop the batch"),
    ] {
        let play = format!(
            "- hosts: all\n  {key}: {value}\n  pre_tasks:\n    - debug: {{msg: started}}\n      tags: [publish]\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("batch-{key}"), &play);
        assert_eq!(status, 1, "{report}\n{scenario}");
        assert!(report.contains(reason), "{report}");
        let stop = format!("@tags(always)\nfail \"Not converted: {key} is not converted");
        let before = scenario
            .split_once("message \"started\"")
            .unwrap_or_else(|| panic!("{scenario}"))
            .0;
        assert!(
            before.contains(&stop) && before.contains("(a.yml:2)"),
            "{scenario}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn small_playbooks() {
    let mut problems = Vec::new();
    for (i, row) in ROWS.iter().enumerate() {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("convert-row-{i}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in row.files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        }
        let mut args = vec!["convert"];
        args.extend(row.paths);
        args.extend(["-o", "out"]);
        let (status, report) = runcil(&dir, &args);
        let mut all: String = tree(&dir.join("out"))
            .into_values()
            .map(|b| String::from_utf8(b).expect("UTF-8"))
            .collect();
        all.push_str(&report);
        let mut wrong = Vec::new();
        if status != row.status {
            wrong.push(format!("status {status}, want {}", row.status));
        }
        wrong.extend(
            row.has
                .iter()
                .filter(|w| !all.contains(*w))
                .map(|w| format!("no {w:?}")),
        );
        wrong.extend(
            row.lacks
                .iter()
                .filter(|w| all.contains(*w))
                .map(|w| format!("has {w:?}")),
        );
        if status != 2 {
            let (status, text) = runcil(&dir.join("out"), &["check", "--os", "linux", "."]);
            if status != 0 {
                wrong.push(format!("check {status}: {text}"));
            }
        }
        if !wrong.is_empty() {
            problems.push(format!("{}: {}\n{all}", row.name, wrong.join("; ")));
        }
        let _ = fs::remove_dir_all(&dir);
    }
    assert!(problems.is_empty(), "{}", problems.join("\n----\n"));
}

/// Options of modules with `{}` for a value, and whether a run protects the
/// option.
const OPTIONS: &[(&str, bool)] = &[
    ("copy: {dest: /etc/a, content: \"{}\"}", true),
    ("uri: {url: \"http://a/{}\"}", true),
    (
        "uri: {url: \"http://a/\", method: POST, body: \"{}\"}",
        true,
    ),
    (
        "uri: {url: \"http://a/\", headers: {Authorization: \"{}\"}}",
        true,
    ),
    (
        "uri: {url: \"http://a/\", url_username: a, url_password: \"{}\"}",
        true,
    ),
    ("get_url: {url: \"http://a/{}\", dest: /etc/b}", true),
    ("command: env\n      environment: {A: \"{}\"}", true),
    ("command: \"echo {}\"", false),
    ("command: {argv: [echo, \"{}\"]}", false),
    ("shell: \"echo {} | cat\"", false),
    ("copy: {dest: \"/etc/{}\", content: a}", false),
    ("copy: {dest: /etc/a, content: a, owner: \"{}\"}", false),
    ("lineinfile: {path: /etc/a, line: \"{}\"}", false),
    ("blockinfile: {path: /etc/a, block: \"{}\"}", false),
    ("file: {path: /etc/a, state: link, src: \"{}\"}", false),
    ("user: {name: a, shell: \"{}\"}", false),
    ("package: {name: \"{}\"}", false),
    ("service: {name: \"{}\", state: started}", false),
    ("debug: {msg: \"{}\"}", false),
    ("fail: {msg: \"{}\"}", false),
];

/// Values that a secret gives.
const SECRETS: &[&str] = &[
    "{{ pw }}",
    "x{{ pw }}",
    "{{ pw | length }}",
    "{{ pw | upper }}",
    "{{ pw | default('a', true) }}",
    "{{ pw | default(omit) }}",
    "{{ pw or 'a' }}",
    "{{ [pw, 'b'] | join(',') }}",
    "{{ {'a': pw} | to_json }}",
    "{{ 'a' if pw == 'b' else 'c' }}",
];

/// A variable can have the name of any option of a program.
#[test]
fn command_arguments_can_come_from_a_list_expression() {
    let source = r#"- hosts: all
  vars:
    directory: /srv/my app
    flags: true
    extras: ["--color", "blue green"]
  tasks:
    - command:
        argv: "{{ [directory ~ '/worker', '', 'two words'] + (extras if flags else []) }}"
    - command:
        argv: "{{ ['worker', 'it is fine'] }}"
"#;
    let (dir, status, scenario, report) = convert_text("argv-list", source);
    assert_eq!(status, 0, "{report}");
    for expected in [
        r#"exec concat("#,
        r#""", "two words""#,
        r#"["worker", "it is fine"]"#,
    ] {
        assert!(scenario.contains(expected), "{scenario}");
    }
    let (status, message) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
    assert_eq!(status, 0, "{message}\n{scenario}");
    for (i, value) in [
        "'run something'",
        "[]",
        "[1, 2]",
        "['run', '$HOME']",
        "['run'] + (['~/file'] if flags else [])",
        "['run', 'one'] if flags else ['run', '$HOME']",
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  tasks:\n    - command:\n        argv: \"{{{{ {value} }}}}\"\n"
        );
        let (_, status, _, report) = convert_text(&format!("argv-refuse-{i}"), &play);
        assert_eq!(status, 1, "{value}\n{report}");
        assert!(report.contains("not converted:"), "{value}\n{report}");
    }
}

#[test]
fn an_inline_loop_has_its_own_scope() {
    for (i, (text, control)) in [
        ("x{% for n in [] %}{{ n }}{% endfor %}y", ""),
        ("x{% for n in ['a', 'b'] %}{{ n }}{% endfor %}{{ n }}", ""),
        (
            "x{% for item in ['a', 'b'] %}{{ item }}{% endfor %}/{{ item }}",
            "      loop: [outer]\n",
        ),
        (
            "x{% for result in ['a', 'b'] %}{{ result }}{% endfor %}/{{ result }}",
            "      loop: [outer]\n      loop_control: {loop_var: result}\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - copy:\n        dest: /tmp/labels\n        content: \"{text}\"\n{control}"
        );
        let (dir, status, scenario, report) = convert_text(&format!("inline-scope-{i}"), &play);
        assert_eq!(status, 0, "{text}: {report}\n{scenario}");
        if i == 0 {
            assert!(scenario.contains("content: \"xy\""), "{scenario}");
        }
        if !control.is_empty() {
            let outer = scenario
                .split_once("each: ")
                .unwrap()
                .1
                .split_whitespace()
                .next()
                .unwrap();
            let inner = scenario
                .split_once(" for ")
                .unwrap()
                .1
                .split_whitespace()
                .next()
                .unwrap();
            assert_ne!(inner, outer, "{scenario}");
            assert!(
                scenario.contains(&format!("join([{inner} for {inner} in ")),
                "{scenario}"
            );
            assert!(scenario.contains(&format!("/${outer}")), "{scenario}");
        }
        for entry in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
            assert_eq!(code, 0, "{entry}: {log}\n{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn task_variables_do_not_capture_inner_template_names() {
    for name in ["item", "result"] {
        let control = if name == "item" {
            ""
        } else {
            "      loop_control: {loop_var: result}\n"
        };
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - copy:\n        dest: /srv/message\n        content: \"x{{% for {name} in ['a','b'] %}}{{{{ label }}}}{{% endfor %}}/{{{{ {name} }}}}\"\n      vars:\n        label: '{{{{ {name} }}}}'\n      loop: [outer]\n{control}"
        );
        let (dir, code, scenario, report) = convert_text(&format!("inline-alias-{name}"), &play);
        assert_eq!(code, 0, "{report}\n{scenario}");
        let outer = scenario
            .split_once("each: ")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap();
        assert!(
            scenario.contains(&format!("join([{outer} for ")),
            "{scenario}"
        );
        assert!(scenario.contains(&format!("/${outer}")), "{scenario}");
        for entry in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
            assert_eq!(code, 0, "{entry}: {log}\n{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn an_empty_list_cannot_supply_a_mapping_loop() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mapping-loop-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("templates")).unwrap();
    fs::write(
        dir.join("a.yml"),
        "- hosts: all\n  tasks:\n    - template: {src: entry.j2, dest: /srv/message}\n",
    )
    .unwrap();
    fs::write(
        dir.join("templates/entry.j2"),
        "x{% for k, v in [].items() %}{{ v }}{% endfor %}y",
    )
    .unwrap();
    let (code, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
    assert_eq!(code, 1, "{report}");
    assert!(report.contains("not converted:"), "{report}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn loops_in_strings_have_local_names_and_keep_secrets_hidden() {
    for (i, (text, accepted)) in [
        (
            "--{% for item in names %}{{ item }}+{% endfor %}{{ item }}",
            true,
        ),
        (
            "labels: {% for n in names if n != 'bad' %}{{ n }}{% endfor %}",
            true,
        ),
        ("[{% for n in ['a', 'b'] %}x{% endfor %}]", true),
        ("[{% for n in names %}{{ loop.index }}{% endfor %}]", false),
        ("[{% for n in item %}{{ n }}{% endfor %}]", false),
        ("[{% for n in names %}{{ n }}", false),
        (
            "[{% for n in names %}{% for k in names %}{{ k }}{% endfor %}{% endfor %}]",
            false,
        ),
        ("{% for n in names %}{{ n }}{% endfor %}", false),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  vars:\n    names: [first, last]\n    item: outside\n  tasks:\n    - set_fact:\n        value: \"{text}\"\n      no_log: true\n    - copy:\n        dest: /tmp/labels\n        content: \"{{{{ value }}}}\"\n      no_log: true\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("inline-loop-{i}"), &play);
        assert_eq!(status, i32::from(!accepted), "{text}: {report}\n{scenario}");
        if *accepted {
            assert!(scenario.contains("join(["), "{scenario}");
            assert!(scenario.contains("sensitive: true"), "{scenario}");
            assert!(!scenario.contains("param "), "{scenario}");
            for entry in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "{entry}: {log}");
            }
        } else {
            assert!(report.contains("not converted:"), "{report}");
            assert!(!report.contains(text), "{report}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
    for (i, text) in [
        "labels: {% for n in names %}{{ secret_result.stdout }}{% endfor %}",
        "labels: {% for n in secret_result.stdout_lines %}{{ n }}{% endfor %}",
        "labels: {% for n in names if n in secret_result.stdout %}{{ n }}{% endfor %}",
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  vars:\n    names: [first, last]\n  tasks:\n    - command: echo marker-sensitive\n      register: secret_result\n      no_log: true\n    - debug:\n        msg: \"{text}\"\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("hidden-loop-{i}"), &play);
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(status, 1, "{text}: {report}\n{scenario}");
        assert!(report.contains("not converted:"), "{report}");
        assert!(!report.contains("marker-sensitive"));
        assert!(!scenario.contains("message \"labels:"), "{scenario}");
    }
}

#[test]
fn computed_argv_keeps_known_expansions_through_list_expressions() {
    for (i, (value, extra)) in [
        ("['cat', item ~ '/file']", "      loop: ['~', '/tmp']\n"),
        ("['printf', '%s', '$HOME'] | map('trim') | list", ""),
        ("['printf', '  ~/child '] | map('trim') | list", ""),
        ("['printf', 'x/$' ~ item]", "      loop: ['HOME', 'USER']\n"),
        ("['printf', word ~ '/child']", "      vars: {word: '~'}\n"),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  tasks:\n    - command:\n        argv: \"{{{{ {value} }}}}\"\n{extra}"
        );
        let (dir, status, _, report) = convert_text(&format!("argv-expanded-{i}"), &play);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(status, 1, "{value}\n{report}");
        assert!(report.contains("not converted:"), "{value}\n{report}");
    }
}

#[test]
fn computed_argv_does_not_expose_a_hidden_result() {
    let source = r#"- hosts: all
  tasks:
    - command: first
      register: hidden
      no_log: true
    - command:
        argv: "{{ ['second'] + [hidden.stdout] }}"
"#;
    let (_, status, scenario, report) = convert_text("argv-hidden", source);
    assert_eq!(status, 1, "{report}");
    assert!(report.contains("a secret in a command"), "{report}");
    assert!(!scenario.contains("exec concat("), "{scenario}");
}

#[test]
fn a_parameter_has_no_option_of_the_tool() {
    let names = rcl_check::PROGRAM_OPTIONS
        .iter()
        .map(|o| o.replace('-', "_"));
    let names: Vec<String> = names.map(|name| format!("{{{{ {name} }}}}")).collect();
    let play = format!(
        "- hosts: all\n  gather_facts: no\n  tasks:\n    - debug:\n        msg: \"{}\"\n",
        names.join(" ")
    );
    let (dir, status, scenario, report) = convert_text("options", &play);
    assert_eq!(status, 0, "{report}");
    let (status, text) = runcil(&dir.join("out"), &["check", "a.rcl"]);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(status, 0, "{text}\n{scenario}");
}

#[test]
fn a_plain_account_uses_the_targets_tools() {
    let play = r#"- hosts: all
  gather_facts: false
  become: yes
  tasks:
    - ansible.builtin.user:
        name: "{{ item }}"
      loop: [alice, bob]
    - user: {name: carol, state: present, system: false, create_home: true}
      register: edit
    - debug: {msg: created}
      when: edit.changed
    - user: {name: dan, uid: 1500}
    - user: {name: eve, state: absent}
    - group: {name: devs}
"#;
    let (dir, status, scenario, report) = convert_text("account-tools", play);
    assert_eq!(status, 0, "{report}\n{scenario}");
    assert_eq!(
        scenario
            .matches("import \"./generated/account.rcl\"")
            .count(),
        1,
        "{scenario}"
    );
    for expected in [
        "sudo.ensureAccount item:",
        "each: item in",
        "sudo.ensureAccount \"carol\" as edit",
        "when: edit.changed",
        "sudo.user \"dan\":",
        "uid: 1500",
        "sudo.user \"eve\":",
        "state: \"absent\"",
        "sudo.user.group \"devs\"",
    ] {
        assert!(scenario.contains(expected), "{expected}\n{scenario}");
    }
    assert_eq!(report.matches("BusyBox may change").count(), 2, "{report}");
    assert_eq!(
        report
            .matches("these account operations use shadow on Alpine")
            .count(),
        2,
        "{report}"
    );
    assert_eq!(report.matches("these group operations use shadow on Alpine: automatic group IDs can differ from BusyBox").count(), 1, "{report}");
    for args in [
        &["check", "--os", "linux", "a.yml"][..],
        &["check", "--os", "linux", "out/a.rcl"],
        &["fmt", "--check", "out/generated/account.rcl"],
    ] {
        let (code, log) = runcil(&dir, args);
        assert_eq!(code, 0, "{args:?}\n{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn account_imports_preserve_loop_names_and_reject_unknown_options() {
    let play = r#"- hosts: all
  gather_facts: false
  tasks:
    - user: {name: "{{ ensureAccount }}"}
      loop: [alice, bob]
      loop_control: {loop_var: ensureAccount}
"#;
    let (dir, status, scenario, report) = convert_text("account-name", play);
    assert_eq!(status, 0, "{report}\n{scenario}");
    assert!(
        scenario.contains("ensureAccount_2 ensureAccount:"),
        "{scenario}"
    );
    let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
    assert_eq!(code, 0, "{log}");
    fs::remove_dir_all(dir).unwrap();

    for (i, option) in ["create_home: false", "unhandled: true"].iter().enumerate() {
        let play = format!("- hosts: all\n  tasks:\n    - user: {{name: worker, {option}}}\n");
        let (dir, status, scenario, report) = convert_text(&format!("account-stop-{i}"), &play);
        assert_ne!(status, 0, "{report}\n{scenario}");
        assert!(
            report.contains(option.split_once(':').unwrap().0),
            "{report}"
        );
        assert!(!scenario.contains("ensureAccount"), "{scenario}");
        assert!(!dir.join("out/generated/account.rcl").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn user_descriptions_distinguish_omission_from_an_empty_string() {
    for (i, (options, expected)) in [
        (
            "name: worker, comment: 'Reports, East'",
            Some("description: \"Reports, East\""),
        ),
        ("name: worker, comment: ''", Some("description: \"\"")),
        ("name: worker, comment: null", Some("")),
        ("name: worker", Some("")),
        (
            "name: worker, comment: 'label $x'",
            Some("description: 'label $x'"),
        ),
        (
            "name: worker, comment: '{{ label }}'",
            Some("description: label"),
        ),
        (
            "name: worker, comment: '{{ title | default(omit) }}'",
            Some("description: args.title"),
        ),
        (
            "name: worker, comment: 'hello world', system: true, create_home: false",
            Some("description:"),
        ),
        ("name: worker, comment: {name: other}", None),
        ("name: worker, comment: [other]", None),
        ("name: worker, comment: false", None),
        (
            "name: worker, comment: 'Reports', remove: true",
            Some("description: \"Reports\""),
        ),
        (
            "name: worker, comment: 'Reports', generate_ssh_key: yes",
            None,
        ),
        (
            "name: worker, comment: 'Reports', password: 'synthetic'",
            Some("description: \"Reports\""),
        ),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: localhost\n  gather_facts: false\n  vars: {{label: 'Reports, East'}}\n  tasks:\n    - ansible.builtin.user: {{{options}}}\n"
        );
        let (dir, code, scenario, report) = convert_text(&format!("description-{i}"), &play);
        let (direct, output) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        if let Some(text) = expected {
            assert_eq!(code, 0, "{options}: {report}");
            assert_eq!(direct, 0, "{options}: {output}");
            if text.is_empty() {
                assert!(scenario.contains("ensureAccount \"worker\""), "{scenario}");
                assert!(!scenario.contains("description:"), "{scenario}");
            } else {
                assert!(scenario.contains("user \"worker\""), "{scenario}");
                assert!(scenario.contains(text), "{scenario}");
            }
            let (generated, output) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
            assert_eq!(generated, 0, "{options}: {output}");
        } else {
            assert_eq!(code, 1, "{options}: {report}");
            assert_eq!(direct, 3, "{options}: {output}");
            assert!(report.contains("not converted:"), "{report}");
            assert!(!scenario.contains("user \"worker\""), "{scenario}");
            assert!(!scenario.contains("ensureAccount"), "{scenario}");
        }
        fs::remove_dir_all(dir).expect("remove the test project");
    }
}

#[test]
fn a_task_can_choose_its_sudo_user_from_a_text_parameter() {
    let source = r#"- command: echo first
  become: true
  become_user: "{{ worker_account }}"
- command: echo second
  become: true
  become_user: "{{worker_account}}"
- command: echo literal
  become: true
  become_user: worker_account
- command: echo disabled
  become: false
  become_user: "{{ ignored }}"
"#;
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("user-param-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let role = dir.join("roles/tools");
    for folder in ["tasks", "defaults"] {
        fs::create_dir_all(role.join(folder)).unwrap();
    }
    fs::write(role.join("tasks/main.yml"), source).unwrap();
    fs::write(role.join("defaults/main.yml"), "worker_account: runner\n").unwrap();
    fs::write(dir.join("a.yml"), "- hosts: all\n  roles: [tools]\n").unwrap();
    let (status, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
    assert_eq!(status, 0, "{report}");
    let scenario = fs::read_to_string(dir.join("out/roles/tools/tools.rcl")).unwrap();
    assert_eq!(scenario.matches(": sudo:").count(), 2, "{scenario}");
    assert_eq!(
        scenario.matches("user: worker_account\n").count(),
        1,
        "{scenario}"
    );
    assert!(scenario.contains("user: \"worker_account\""), "{scenario}");
    assert!(!scenario.contains("ignored"), "{scenario}");
    for file in ["a.yml", "out/a.rcl"] {
        let (code, output) = runcil(&dir, &["check", "--os", "linux", file]);
        assert_eq!(code, 0, "{output}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_sudo_user_cannot_read_unknown_nontext_or_hidden_task_data() {
    let source = r#"- hosts: all
  vars:
    workers: [one, two]
  tasks:
    - command: echo hidden_value
      no_log: true
      register: result
    - command: echo visible
      become: true
      become_user: "{{ USER }}"
"#;
    for name in [
        "workers",
        "missing",
        "result.stdout",
        "result",
        "workers | first",
    ] {
        let (dir, status, scenario, report) =
            convert_text("user-missing", &source.replace("USER", name));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(status, 1, "{report}");
        assert!(!scenario.contains(": sudo:"), "{scenario}");
        assert!(!report.contains("hidden_value"), "{report}");
    }
}

#[test]
fn a_secret_stands_only_where_a_run_protects_it() {
    let mut play = String::from(
        "- hosts: all\n  gather_facts: no\n  vars:\n    pw: !vault |\n      $ANSIBLE_VAULT;1.1;AES256\n      00\n  tasks:\n",
    );
    let mut tasks = Vec::new();
    for (option, protected) in OPTIONS {
        for value in SECRETS {
            tasks.push((play.lines().count() + 1, option, value, protected));
            play.push_str(&format!("    - {}\n", option.replace("{}", value)));
        }
    }
    let (dir, status, scenario, report) = convert_text("secrets", &play);
    let mut wrong = Vec::new();
    if status != 1 {
        wrong.push(format!("status {status}"));
    }
    for (line, option, value, protected) in tasks {
        let start = format!("a.yml:{line}: not converted: ");
        let found = report.lines().find(|l| l.starts_with(&start));
        let right = match found {
            Some(reason) => !protected && reason.contains(": a secret in "),
            None => *protected,
        };
        if !right {
            wrong.push(format!("{option} with {value}: {found:?}"));
        }
    }
    let (status, text) = runcil(&dir.join("out"), &["check", "--os", "linux", "a.rcl"]);
    if status != 0 {
        wrong.push(format!("check {status}:\n{text}\n{scenario}"));
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_include_keeps_its_scope_under_every_builtin_name() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("include-scope-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("roles/demo/tasks")).unwrap();
    fs::create_dir(dir.join("os")).unwrap();
    for path in ["more.yml", "roles/demo/tasks/main.yml", "os/Debian.yml"] {
        fs::write(
            dir.join(path),
            "- command: echo first\n- command: echo second\n",
        )
        .unwrap();
    }

    let check = |task: &str, reason: Option<&str>| {
        let play = format!("- hosts: all\n  gather_facts: false\n  tasks:\n    - {task}\n");
        fs::write(dir.join("site.yml"), &play).unwrap();
        let _ = fs::remove_dir_all(dir.join("out"));
        for (args, failure) in [
            (["convert", "site.yml", "-o", "out"], 1),
            (["check", "--os", "linux", "site.yml"], 3),
        ] {
            let (code, text) = runcil(&dir, &args);
            assert_eq!(
                code,
                if reason.is_some() { failure } else { 0 },
                "{args:?}\n{play}{text}"
            );
            if let Some(reason) = reason {
                assert!(text.contains(reason), "{args:?}\n{play}{text}");
            }
        }
        if reason.is_none() {
            let (code, text) = runcil(&dir.join("out"), &["check", "--os", "linux", "site.rcl"]);
            assert_eq!(code, 0, "{play}{text}");
        }
    };

    for prefix in ["", "ansible.builtin.", "ansible.legacy."] {
        let file = "os/{{ ansible_os_family }}.yml";
        check(&format!("{prefix}include_tasks: '{file}'"), None);
        let site = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
        assert!(site.contains("system.os.family == \"debian\""), "{site}");
        for (module, arg) in [
            ("include_tasks", "file: more.yml"),
            ("import_tasks", "file: more.yml"),
            ("include_role", "name: demo"),
            ("import_role", "name: demo"),
        ] {
            let call = format!("{prefix}{module}: {{{arg}}}");
            let dynamic = module.starts_with("include");
            check(
                &format!("{call}\n      tags: more"),
                dynamic.then_some("Ansible gives these tags to the include"),
            );
            if dynamic {
                check(
                    &format!(
                        "{prefix}{module}:\n        {arg}\n        apply: {{tags: more}}\n      tags: more"
                    ),
                    None,
                );
            }
            // A single limit around the module would hold a slot across both tasks.
            check(&format!("{call}\n      throttle: 1"), Some("throttle"));
            check(
                &format!("throttle: 1\n      block:\n        - {call}"),
                Some("throttle"),
            );
        }
    }
    for prefix in ["other.tools.", "ansible.legacy.ansible.builtin."] {
        check(
            &format!("{prefix}include_tasks: more.yml"),
            Some("not in the basic subset"),
        );
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_import_keeps_numbered_play_names_distinct_in_either_order() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("import-numbered-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let put = |name: &str, data: &str| fs::write(dir.join(name), data).unwrap();
    let leaf = "- hosts: localhost\n  gather_facts: false\n  vars: {place: base}\n  tasks:\n    - debug: {msg: 'first={{ place }}'}\n";
    put(
        "leaf.yml",
        &format!("{leaf}{}", leaf.replace("first=", "second=")),
    );
    put("leaf-1.yml", &leaf.replace("base", "solo"));
    put("leaf_2-2.yml", &leaf.replace("base", "nearby"));
    for (i, (source, explicit, expected)) in [
        (
            "leaf",
            "leaf-1",
            [
                ("leaf_3-1", "first=bound"),
                ("leaf_3-2", "second=bound"),
                ("leaf-1", "first=solo"),
            ],
        ),
        (
            "leaf-1",
            "leaf",
            [
                ("leaf-1_2", "first=bound"),
                ("leaf-1", "first=base"),
                ("leaf-2", "second=base"),
            ],
        ),
    ]
    .iter()
    .enumerate()
    {
        put(
            "site.yml",
            &format!("- ansible.builtin.import_playbook: {source}.yml\n  vars: {{place: bound}}\n"),
        );
        let selected = format!("{explicit}.yml");
        for (out, inputs) in [
            ("first", ["site.yml", selected.as_str()]),
            ("last", [selected.as_str(), "site.yml"]),
        ] {
            let out = format!("{i}-{out}");
            let (code, log) = runcil(
                &dir,
                &["convert", inputs[0], inputs[1], "leaf_2-2.yml", "-o", &out],
            );
            assert_eq!(code, 0, "{i}: {log}");
            for &(file, value) in expected.iter().chain([("leaf_2-2", "first=nearby")].iter()) {
                let name = format!("{out}/{file}.rcl");
                let got = fs::read_to_string(dir.join(&name)).unwrap();
                let (task, binding) = value.split_once('=').unwrap();
                assert!(
                    got.contains(&format!("message \"{task}=$place\"")),
                    "{name}: {got}"
                );
                assert!(
                    got.contains(&format!("place: \"{binding}\"")),
                    "{name}: {got}"
                );
                let (code, log) = runcil(&dir, &["check", "--os", "linux", &name]);
                assert_eq!(code, 0, "{log}");
            }
        }
        assert_eq!(
            tree(&dir.join(format!("{i}-first"))),
            tree(&dir.join(format!("{i}-last")))
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_import_keeps_the_scenario_names_of_explicit_inputs_free() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("import-stems-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let put = |name: &str, data: &str| fs::write(dir.join(name), data).unwrap();
    let leaf = "- hosts: localhost\n  gather_facts: false\n  vars: {place: base}\n  tasks:\n    - debug: {msg: 'place={{ place }}'}\n";
    put(
        "site.yml",
        "- import_playbook: leaf.yml\n  vars: {place: override}\n",
    );
    put("leaf.yml", leaf);
    put("leaf_2.yml", &leaf.replace("base", "neighbor"));
    for (out, inputs) in [
        ("first", ["site.yml", "leaf.yml"]),
        ("last", ["leaf.yml", "site.yml"]),
    ] {
        let (code, log) = runcil(&dir, &["convert", inputs[0], inputs[1], "-o", out]);
        assert_eq!(code, 0, "{log}");
        for (file, value) in [("leaf", "base"), ("leaf_2", "override")] {
            let path = format!("{out}/{file}.rcl");
            let got = fs::read_to_string(dir.join(&path)).unwrap();
            assert!(got.contains(value), "{got}");
            let (code, log) = runcil(&dir, &["check", "--os", "linux", &path]);
            assert_eq!(code, 0, "{log}");
        }
    }
    for file in ["leaf.rcl", "leaf_2.rcl"] {
        assert_eq!(
            fs::read(dir.join("first").join(file)).unwrap(),
            fs::read(dir.join("last").join(file)).unwrap()
        );
    }
    let (code, log) = runcil(
        &dir,
        &[
            "convert",
            "site.yml",
            "leaf.yml",
            "leaf_2.yml",
            "-o",
            "three",
        ],
    );
    assert_eq!(code, 0, "{log}");
    for (file, value) in [
        ("leaf", "base"),
        ("leaf_2", "neighbor"),
        ("leaf_3", "override"),
    ] {
        let got = fs::read_to_string(dir.join(format!("three/{file}.rcl"))).unwrap();
        assert!(got.contains(value), "{got}");
    }
    let check = ["check", "--os", "linux", "site.yml"];
    for (i, vars) in ["null", "", "{}"].iter().enumerate() {
        put("leaf.yml", &leaf.replace("{place: base}", vars));
        let (code, log) = runcil(&dir, &check);
        assert_eq!(code, 0, "{log}");
        let out = format!("empty-{i}");
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", &out]);
        assert_eq!(code, 0, "{log}");
        let got = fs::read_to_string(dir.join(out).join("leaf.rcl")).unwrap();
        assert!(got.contains("override"), "{got}");
    }
    put("leaf.yml", &leaf.replace("{place: base}", "[bad]"));
    for args in [&check[..], &["convert", "site.yml", "-o", "bad"][..]] {
        let (code, log) = runcil(&dir, args);
        assert_ne!(code, 0, "{log}");
        assert!(log.contains("must be a mapping"), "{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn import_variables_apply_to_each_play_and_refuse_unsupported_forms() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("import-vars-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir(&dir).unwrap();
    let put = |name: &str, data: &str| fs::write(dir.join(name), data).unwrap();
    let check = ["check", "--os", "linux", "site.yml"];
    let play =
        "- hosts: all\n  gather_facts: false\n  tasks:\n    - debug: {msg: 'number={{ n + 4 }}'}\n";
    put("child.yml", &format!("{play}{play}"));
    put("site.yml", "- import_playbook: child.yml\n  vars: {n: 2}\n");
    let (code, log) = runcil(&dir, &check);
    assert_eq!(code, 0, "{log}");
    let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "valid"]);
    assert_eq!(code, 0, "{log}");
    for entry in ["valid/child-1.rcl", "valid/child-2.rcl"] {
        let scenario = fs::read_to_string(dir.join(entry)).unwrap();
        assert!(
            scenario.contains("n: 2") && !scenario.contains("param n:"),
            "{scenario}"
        );
        let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
        assert_eq!(code, 0, "{log}");
    }

    put("extra.yml", "n: 2\n");
    for (i, key) in ["import_playbook", "ansible.builtin.import_playbook"]
        .iter()
        .enumerate()
    {
        put(
            "site.yml",
            &format!("- {key}: child.yml\n  vars_files: [extra.yml]\n"),
        );
        let out = format!("directive-{i}");
        for (args, expected) in [
            (&check[..], 3),
            (&["convert", "site.yml", "-o", &out][..], 1),
        ] {
            let (code, report) = runcil(&dir, args);
            assert_eq!(code, expected, "{report}");
            assert!(report.contains("vars_files on import_playbook"), "{report}");
        }
        assert!(!dir.join(out).join("child-1.rcl").exists());
    }
    for (i, options) in [
        "bad: ['a']",
        "vars: {tags: outer}",
        "vars: {inventory_hostname: override}",
        "vars: {ansible_connection: local}",
        "vars: {flavor: '{{ selected }}'}",
        "vars: {flavor: '{{ ansible_host }}'}",
        "vars: {flavor: !vault EXCLUDE}",
        "vars: {flavor: 'ENC[EXCLUDE]'}",
        "vars: [[a]]",
        "vars: {flavor: [one, two]}",
        "vars: {flavor: {name: x}}",
        "vars: {active: true}\n  when: approved",
        "vars: {active: true}\n  tags: [work]",
        "vars: {1: bad}",
        "vars: {'bad-name': 'bad'}",
        "vars: {active: true}\n  vars_files: [extra.yml]",
        "vars: {active: true}\n  become: yes",
        "vars: {active: true}\n  connection: local",
    ]
    .iter()
    .enumerate()
    {
        put(
            "site.yml",
            &format!("- import_playbook: child.yml\n  {options}\n"),
        );
        let (code, report) = runcil(&dir, &check);
        assert_eq!(code, 3, "{options}: {report}");
        assert!(!report.contains("EXCLUDE"), "{report}");
        let out = format!("refused-{i}");
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", &out]);
        assert_eq!(code, 1, "{options}: {report}");
        assert!(report.contains("not converted:"), "{report}");
        assert!(!report.contains("EXCLUDE"), "{report}");
        assert!(!dir.join(out).join("child-1.rcl").exists());
    }
    put("site.yml", "- import_playbook: child.yml\n  vars: {n: 2}\n");
    put(
        "inner.yml",
        "- hosts: all\n  tasks:\n    - debug: {msg: '{{ n }}'}\n",
    );
    for (i, value) in [
        "'{{ choice }}'",
        "!vault EXCLUDE",
        "'ENC[EXCLUDE]'",
        "[1, 2]",
    ]
    .iter()
    .enumerate()
    {
        put(
            "child.yml",
            &format!("- import_playbook: inner.yml\n  vars: {{n: {value}}}\n"),
        );
        let out = format!("shadowed-{i}");
        for (args, expected) in [
            (&check[..], 3),
            (&["convert", "site.yml", "-o", &out][..], 1),
        ] {
            let (code, log) = runcil(&dir, args);
            assert_eq!(code, expected, "{log}");
            assert!(log.contains("vars on import_playbook"), "{log}");
            assert!(!log.contains("EXCLUDE"), "{log}");
        }
        assert!(!dir.join(out).join("inner.rcl").exists());
    }
    put(
        "child.yml",
        "- import_playbook: ./site.yml\n  vars: {n: 4}\n",
    );
    for (args, expected) in [
        (&check[..], 3),
        (&["convert", "site.yml", "-o", "cycle"][..], 1),
    ] {
        let (code, log) = runcil(&dir, args);
        assert_eq!(code, expected, "{log}");
        assert!(log.contains("imports itself"), "{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn play_variable_files_are_inputs_of_the_selected_project() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("play-settings-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let put = |name: &str, data: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    };
    let entry = "project/plays/site.yml";
    let play = |files: &str| {
        put(
            entry,
            &format!(
                "- hosts: localhost\n  gather_facts: false\n  vars: {{label: inline-value}}\n  vars_files: {files}\n  tasks:\n    - debug: {{msg: '{{{{ label }}}}'}}\n"
            ),
        );
    };
    let check = ["check", "--os", "linux", "--project-root", "project", entry];
    let convert = |output: &str| {
        let (status, log) = runcil(
            &dir,
            &["convert", "--project-root", "project", entry, "-o", output],
        );
        let text = fs::read_to_string(dir.join(output).join("site.rcl")).unwrap();
        (status, log, text)
    };
    put("project/plays/base.yml", "label: first-value\n");
    put("project/data/options.yaml", "label: second-value\n");
    play("base.yml");
    assert_eq!(runcil(&dir, &["check", "--os", "linux", entry]).0, 0);
    let (status, log, source) = convert("single");
    assert_eq!(status, 0, "{log}");
    assert!(
        source.contains("first-value") && !source.contains("inline-value"),
        "{source}"
    );
    play("[base.yml, ../data/options.yaml]");
    assert_ne!(runcil(&dir, &["convert", entry, "-o", "narrow"]).0, 0);
    assert_eq!(runcil(&dir, &check).0, 0);
    let (status, log, source) = convert("ordered");
    assert_eq!(status, 0, "{log}");
    assert!(
        source.contains("second-value") && !source.contains("first-value"),
        "{source}"
    );
    put("project/data/options.yaml", "label: third-value\n");
    let (status, log, source) = convert("updated");
    assert_eq!(status, 0, "{log}");
    assert!(
        source.contains("third-value") && !source.contains("second-value"),
        "{source}"
    );
    play("['{{ playbook_dir }}/base.yml', '{{playbook_dir}}/../data/options.yaml']");
    assert_ne!(runcil(&dir, &["check", "--os", "linux", entry]).0, 0);
    assert_eq!(runcil(&dir, &check).0, 0);
    let (status, log, source) = convert("anchored");
    assert_eq!(status, 0, "{log}");
    assert!(source.contains("third-value"), "{source}");
    assert!(!source.contains("playbook_dir"), "{source}");
    put("project/data/options.yaml", "label: changed-on-disk\n");
    let (status, log, source) = convert("anchored-again");
    assert_eq!(status, 0, "{log}");
    assert!(source.contains("changed-on-disk"), "{source}");
    put("project/data/options.yaml", "label: [\n");
    assert_ne!(runcil(&dir, &check).0, 0);
    assert_eq!(
        runcil(&dir, &["check", "--os", "linux", "ordered/site.rcl"]).0,
        0
    );

    put("foreign.yml", "label: outside-value\n");
    put("project/data/example.json", r#"{"label":"from-json"}"#);
    play("../data/example.json");
    let (status, log, source) = convert("json");
    assert_eq!(status, 0, "{log}");
    assert!(source.contains("from-json"), "{source}");
    put("project/data/example.txt", "label: outside-value\n");
    std::os::unix::fs::symlink("../data", dir.join("project/plays/link")).unwrap();
    std::os::unix::fs::symlink("base.yml", dir.join("project/plays/link.yml")).unwrap();
    for (i, path) in [
        "missing.yml",
        "../../foreign.yml",
        "../data/example.txt",
        "link.yml",
        "link/example.json",
        "'{{ playbook_dir }}/link.yml'",
        "'{{ playbook_dir }}/link/example.json'",
        "'{{ playbook_dir }}/../../foreign.yml'",
        "'{{ playbook_dir }}//base.yml'",
        "'{{ playbook_dir }}/{{ name }}.yml'",
        "'{{ playbook_dir | default(home) }}/base.yml'",
        "'{{ role_name }}/base.yml'",
        "'{{ path }}'",
        "[[missing.yml, base.yml]]",
        &dir.join("project/plays/base.yml").display().to_string(),
    ]
    .into_iter()
    .enumerate()
    {
        play(path);
        let (status, log, source) = convert(&format!("path-{i}"));
        assert_eq!(status, 1, "{path}: {log}");
        assert!(log.contains("not converted:"), "{log}");
        assert!(!format!("{log}{source}").contains("outside-value"));
        assert_ne!(runcil(&dir, &check).0, 0, "{path}");
    }

    for (i, data) in [
        "label: [",
        "- not-a-map",
        "bad-key: sensitive-marker",
        "label: a\nlabel: b",
        "label: !vault sensitive-marker",
        "label: '$ANSIBLE_VAULT;1.1;AES256 sensitive-marker'",
        "label: {x: 'ENC[sensitive-marker]'}",
        "label: sensitive-marker\nsops: {}",
    ]
    .into_iter()
    .enumerate()
    {
        put("project/data/options.yaml", data);
        for (prefix, files) in [
            ("plain", "[base.yml, ../data/options.yaml]"),
            (
                "anchored",
                "['base.yml', '{{ playbook_dir }}/../data/options.yaml']",
            ),
        ] {
            play(files);
            let (status, log, source) = convert(&format!("{prefix}-bad-{i}"));
            assert_eq!(status, 1, "case {i}: {log}");
            assert!(log.contains("not converted:"), "{log}");
            assert!(!source.contains("first-value"));
            let (status, diagnostic) = runcil(&dir, &check);
            assert_ne!(status, 0, "case {i}");
            assert!(!format!("{log}{source}{diagnostic}").contains("sensitive-marker"));
        }
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn equally_named_roles_keep_their_own_files_in_a_shared_task_module() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("same-role-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for outer in ["one", "two"] {
        // A role finds those that it depends on next to itself.
        let root = dir.join(outer).join("roles").join(outer);
        let worker = dir.join(outer).join("roles/worker");
        fs::create_dir_all(root.join("meta")).unwrap();
        fs::create_dir_all(worker.join("tasks")).unwrap();
        fs::create_dir_all(worker.join("files/worker")).unwrap();
        fs::write(root.join("meta/main.yml"), "dependencies: [worker]\n").unwrap();
        fs::write(
            worker.join("tasks/main.yml"),
            "- import_tasks: ../../../../shared.yml\n",
        )
        .unwrap();
        fs::write(
            worker.join("files/worker/settings"),
            format!("payload-{outer}\n"),
        )
        .unwrap();
    }
    fs::write(
        dir.join("shared.yml"),
        "- copy: {src: '{{ role_name }}/settings', dest: /srv/settings}\n",
    )
    .unwrap();
    fs::write(
        dir.join("site.yml"),
        "- hosts: localhost\n  gather_facts: false\n  roles: [one/roles/one, two/roles/two]\n",
    )
    .unwrap();
    let (code, log) = runcil(
        &dir,
        &["convert", "--project-root", ".", "site.yml", "-o", "out"],
    );
    assert_eq!(code, 0, "{log}");
    let out = tree(&dir.join("out"));
    for bytes in [b"payload-one\n", b"payload-two\n"] {
        assert!(
            out.values().any(|b| b == bytes),
            "{bytes:?}: {:?}",
            out.keys()
        );
    }
    for file in ["site.yml", "out/site.rcl"] {
        let (code, log) = runcil(
            &dir,
            &["check", "--os", "linux", "--project-root", ".", file],
        );
        assert_eq!(code, 0, "{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_role_handlers_keep_the_source_name_local_to_each_sibling() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("inline-role-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for role in ["base", "extra"] {
        let root = dir.join("roles").join(role);
        fs::create_dir_all(root.join("tasks")).unwrap();
        fs::create_dir_all(root.join("files").join(role)).unwrap();
        fs::write(root.join("tasks/main.yml"),format!("- copy: {{src: '{{{{ role_name }}}}/settings', dest: /srv/{role}}}\n  notify: reload\n")).unwrap();
        fs::write(
            root.join("files").join(role).join("settings"),
            format!("{role} file\n"),
        )
        .unwrap();
    }
    fs::create_dir_all(dir.join("roles/base/handlers")).unwrap();
    fs::write(
        dir.join("roles/base/handlers/main.yml"),
        "- name: reload\n  command: echo ready\n",
    )
    .unwrap();
    fs::write(
        dir.join("site.yml"),
        "- hosts: localhost\n  gather_facts: false\n  roles: [base, extra]\n",
    )
    .unwrap();
    let (code, log) = runcil(
        &dir,
        &["convert", "--project-root", ".", "site.yml", "-o", "out"],
    );
    assert_eq!(code, 0, "{log}");
    let out = tree(&dir.join("out"));
    for bytes in [&b"base file\n"[..], b"extra file\n"] {
        assert!(out.values().any(|b| b == bytes), "{bytes:?}");
    }
    for file in ["site.yml", "out/site.rcl"] {
        let (code, log) = runcil(
            &dir,
            &["check", "--os", "linux", "--project-root", ".", file],
        );
        assert_eq!(code, 0, "{log}");
    }
    fs::write(dir.join("site.yml"),"- hosts: localhost\n  gather_facts: false\n  roles: [base, extra]\n  tasks:\n    - copy: {src: '{{ role_name }}/settings', dest: /srv/outside}\n").unwrap();
    let (code, log) = runcil(
        &dir,
        &["convert", "--project-root", ".", "site.yml", "-o", "bad"],
    );
    assert_eq!(code, 1, "{log}");
    assert!(log.contains("needs a role"), "{log}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_missing_source_in_one_play_does_not_replace_a_later_valid_module() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("missing-source-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("roles/server/tasks")).unwrap();
    fs::write(
        dir.join("roles/server/tasks/main.yml"),
        "- import_tasks: write.yml\n",
    )
    .unwrap();
    fs::write(
        dir.join("roles/server/tasks/write.yml"),
        "- copy: {src: '{{ playbook_dir }}/settings', dest: /srv/data}\n",
    )
    .unwrap();
    for book in ["blue", "green"] {
        fs::create_dir_all(dir.join(book)).unwrap();
        fs::write(
            dir.join(book).join(format!("{book}.yml")),
            "- hosts: localhost\n  gather_facts: false\n  roles: [server]\n",
        )
        .unwrap();
    }
    fs::write(dir.join("green/settings"), "green payload\n").unwrap();
    for (i, (a, b)) in [("blue", "green"), ("green", "blue")].iter().enumerate() {
        fs::write(
            dir.join("entry.yml"),
            format!("- import_playbook: {a}/{a}.yml\n- import_playbook: {b}/{b}.yml\n"),
        )
        .unwrap();
        let out = format!("out-{i}");
        let (code, log) = runcil(
            &dir,
            &[
                "convert",
                "--project-root",
                ".",
                "--role-dir=roles",
                "entry.yml",
                "-o",
                &out,
            ],
        );
        assert_eq!(code, 1, "{log}");
        assert!(log.contains("the source under playbook_dir"), "{log}");
        let files = tree(&dir.join(&out));
        assert!(
            files.values().any(|b| b == b"green payload\n"),
            "{log}\n{:?}",
            files.keys()
        );
        let (code, log) = runcil(&dir.join(&out), &["check", "--os", "linux", "green.rcl"]);
        assert_eq!(code, 0, "{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_anchored_template_can_be_the_only_reader_of_a_role_default() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("template-default-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("roles/server/tasks")).unwrap();
    fs::create_dir_all(dir.join("roles/server/defaults")).unwrap();
    fs::write(
        dir.join("roles/server/tasks/main.yml"),
        "- template: {src: '{{ playbook_dir }}/banner.j2', dest: /srv/message}\n",
    )
    .unwrap();
    fs::write(
        dir.join("roles/server/defaults/main.yml"),
        "greeting: hello\n",
    )
    .unwrap();
    fs::write(dir.join("banner.j2"), "Hello {{ greeting }}\n").unwrap();
    fs::write(
        dir.join("site.yml"),
        "- hosts: localhost\n  gather_facts: false\n  roles: [server]\n",
    )
    .unwrap();
    let (code, log) = runcil(
        &dir,
        &["convert", "--project-root", ".", "site.yml", "-o", "out"],
    );
    assert_eq!(code, 0, "{log}");
    assert!(
        !log.contains("no file of the role reads the default greeting"),
        "{log}"
    );
    let modules = tree(&dir.join("out/roles"));
    let texts = modules
        .values()
        .map(|b| String::from_utf8_lossy(b))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(texts.contains("hello"), "{texts}");
    for file in ["site.yml", "out/site.rcl"] {
        let (code, log) = runcil(
            &dir,
            &["check", "--os", "linux", "--project-root", ".", file],
        );
        assert_eq!(code, 0, "{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn preserved_permissions_belong_to_the_file_that_supplies_the_bytes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("modes-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let root = dir.join("project");
    let put = |name: &str, data: &str, mode| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, data).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    put(
        "entry.yml",
        "- hosts: localhost\n  gather_facts: false\n  roles: [server]\n",
        0o644,
    );
    put(
        "roles/server/tasks/main.yml",
        r#"- copy: {src: tool, dest: /srv/app, mode: preserve}
- copy: {src: "{{ playbook_dir }}/tool", dest: /srv/other, mode: preserve}
- template: {src: "{{ role_name }}/message.j2", dest: /srv/message, mode: preserve}
- template: {src: data.j2, dest: /srv/data, mode: preserve}
- copy: {src: tool, dest: /srv/fixed, mode: "0600"}
"#,
        0o644,
    );
    put("roles/server/files/tool", "role tool", 0o751);
    put("files/tool", "unselected file", 0o711);
    put("tool", "play tool", 0o705);
    put(
        "roles/server/templates/server/message.j2",
        "a message\n",
        0o640,
    );
    put(
        "roles/server/templates/data.j2",
        "a value {{ 2 + 3 }}\n",
        0o604,
    );
    put("templates/data.j2", "unselected template\n", 0o644);
    let (code, log) = runcil(
        &root,
        &["check", "--project-root", ".", "--os", "linux", "entry.yml"],
    );
    assert_eq!(code, 0, "{log}");
    let (code, log) = runcil(
        &root,
        &[
            "convert",
            "--project-root",
            ".",
            "entry.yml",
            "-o",
            "../export",
        ],
    );
    assert_eq!(code, 0, "{log}");
    assert_eq!(
        log.matches("captured the source permissions").count(),
        4,
        "{log}"
    );
    let out = dir.join("export");
    let files = tree(&out);
    let text = files
        .values()
        .map(|b| String::from_utf8_lossy(b))
        .collect::<Vec<_>>()
        .join("\n");
    for item in [
        "role tool",
        "play tool",
        "a message",
        "mode: 0o751",
        "mode: 0o705",
        "mode: 0o640",
        "mode: 0o604",
        "mode: 0o600",
    ] {
        assert!(text.contains(item), "{item}: {text}");
    }
    assert!(
        !text.contains("unselected") && !text.contains("mode: 0o711"),
        "{text}"
    );
    let (code, log) = runcil(&out, &["check", "--os", "linux", "entry.rcl"]);
    assert_eq!(code, 0, "{log}");
    put(
        "roles/server/server/status.j2",
        "unselected later file\n",
        0o644,
    );
    fs::create_dir_all(root.join("roles/server/templates/server/status.j2")).unwrap();
    put(
        "roles/server/tasks/main.yml",
        r#"- template: {src: "{{ role_name }}/status.j2", dest: /srv/message, mode: preserve}
"#,
        0o644,
    );
    let (code, log) = runcil(
        &root,
        &["check", "--project-root", ".", "--os", "linux", "entry.yml"],
    );
    assert_eq!(code, 3, "{log}");
    assert!(log.contains("regular source file"), "{log}");
    // Only the absence of the first candidate permits the second one.
    fs::remove_dir(root.join("roles/server/templates/server/status.j2")).unwrap();
    let (code, log) = runcil(
        &root,
        &["check", "--project-root", ".", "--os", "linux", "entry.yml"],
    );
    assert_eq!(code, 0, "{log}");
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn preserved_permissions_need_an_ordinary_local_source() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mode-inputs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let root = dir.join("project");
    fs::create_dir_all(root.join("files/src")).unwrap();
    fs::create_dir_all(root.join("templates")).unwrap();
    let src = root.join("files/src/program");
    fs::write(&src, "payload from source").unwrap();
    fs::set_permissions(&src, fs::Permissions::from_mode(0o2755)).unwrap();
    symlink("src/program", root.join("files/link")).unwrap();
    symlink("src", root.join("files/parent")).unwrap();
    symlink("../files/src/program", root.join("templates/link")).unwrap();
    // An unsupported preferred candidate must never turn into the file beside it.
    for folder in ["files", "templates"] {
        fs::create_dir_all(root.join(folder).join("tool")).unwrap();
        symlink("missing", root.join(folder).join("broken")).unwrap();
        symlink("missing", root.join(folder).join("redirect")).unwrap();
    }
    fs::create_dir_all(root.join("redirect")).unwrap();
    for file in ["tool", "broken", "redirect/tool"] {
        fs::write(root.join(file), "payload from source").unwrap();
    }
    for (i, (action, reason)) in [
        (
            "copy: {content: sample, dest: /srv/out, mode: preserve}",
            "needs a source file",
        ),
        (
            "copy: {src: src/program, dest: /srv/out, mode: preserve}",
            "special bits (0o2755)",
        ),
        (
            "copy: {src: link, dest: /srv/out, mode: preserve}",
            "without symbolic links",
        ),
        (
            "copy: {src: parent/program, dest: /srv/out, mode: preserve}",
            "without symbolic links",
        ),
        (
            "template: {src: link, dest: /srv/out, mode: preserve}",
            "without symbolic links",
        ),
        (
            "copy: {src: tool, dest: /srv/out, mode: preserve}",
            "regular source file",
        ),
        (
            "template: {src: tool, dest: /srv/out, mode: preserve}",
            "regular source file",
        ),
        (
            "copy: {src: broken, dest: /srv/out, mode: preserve}",
            "without symbolic links",
        ),
        (
            "template: {src: redirect/tool, dest: /srv/out, mode: preserve}",
            "without symbolic links",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let play = format!("- hosts: all\n  gather_facts: false\n  tasks:\n    - {action}\n");
        fs::write(root.join("site.yml"), play).unwrap();
        let out = format!("../export-{i}");
        let (code, log) = runcil(
            &root,
            &["convert", "--project-root", ".", "site.yml", "-o", &out],
        );
        assert_eq!(code, 1, "{i}: {log}");
        assert!(log.contains(reason), "{i}: {log}");
        let files = tree(&root.join(out));
        assert!(
            files
                .values()
                .all(|bytes| !String::from_utf8_lossy(bytes).contains("payload from source"))
        );
        let (code, log) = runcil(
            &root,
            &["check", "--project-root", ".", "--os", "linux", "site.yml"],
        );
        assert_eq!(code, 3, "{i}: {log}");
        assert!(log.contains(reason), "{i}: {log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_directory_shadows_a_later_copy_or_template_source() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shadow-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (i, (kind, module, anchored)) in [
        ("files", "copy", false),
        ("templates", "template", false),
        ("files", "copy", true),
        ("templates", "template", true),
    ]
    .into_iter()
    .enumerate()
    {
        let root = dir.join(i.to_string());
        let (base, name, job) = if anchored {
            let role = root.join("roles/agent");
            fs::create_dir_all(role.join("tasks")).unwrap();
            fs::write(
                root.join("entry.yml"),
                "- hosts: localhost\n  gather_facts: false\n  roles: [agent]\n",
            )
            .unwrap();
            (role, "agent/tool", "roles/agent/tasks/main.yml")
        } else {
            (root.clone(), "tool", "entry.yml")
        };
        let preferred = base.join(kind).join(name);
        let later = base.join(name);
        fs::create_dir_all(&preferred).unwrap();
        fs::create_dir_all(later.parent().unwrap()).unwrap();
        fs::write(preferred.join("nested"), "nested payload").unwrap();
        fs::write(later, "later payload").unwrap();
        let value = if anchored {
            "{{ role_name }}/tool"
        } else {
            "tool"
        };
        let task = format!(r#"- {module}: {{src: "{value}", dest: /srv/out, mode: "0640"}}"#);
        let text = if anchored {
            task
        } else {
            format!("- hosts: localhost\n  gather_facts: false\n  tasks:\n    {task}\n")
        };
        fs::write(root.join(job), text).unwrap();
        let check = ["check", "--project-root", ".", "--os", "linux", "entry.yml"];
        let (code, log) = runcil(&root, &check);
        assert_eq!(code, 3, "{i}: {log}");
        assert!(log.contains("regular source file"), "{i}: {log}");
        let (code, log) = runcil(
            &root,
            &[
                "convert",
                "--project-root",
                ".",
                "entry.yml",
                "-o",
                "export",
            ],
        );
        assert_eq!(code, 1, "{i}: {log}");
        assert!(log.contains("regular source file"), "{i}: {log}");
        for bytes in tree(&root.join("export")).values() {
            assert!(!String::from_utf8_lossy(bytes).contains("payload"), "{i}");
        }

        // If the preferred path is absent, lookup must still reach the later file.
        fs::remove_dir_all(&preferred).unwrap();
        let (code, log) = runcil(&root, &check);
        assert_eq!(code, 0, "{i}: {log}");
        fs::write(&preferred, "selected payload").unwrap();
        let (code, log) = runcil(
            &root,
            &[
                "convert",
                "--project-root",
                ".",
                "entry.yml",
                "-o",
                "chosen",
            ],
        );
        assert_eq!(code, 0, "{i}: {log}");
        let output = tree(&root.join("chosen"));
        assert!(
            output
                .values()
                .any(|b| String::from_utf8_lossy(b).contains("selected payload")),
            "{i}"
        );
        assert!(
            output
                .values()
                .all(|b| !String::from_utf8_lossy(b).contains("later payload")),
            "{i}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn fixed_sources_follow_the_calling_playbook_and_role() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("paths-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let root = dir.join("project");
    let put = |name: &str, data: &[u8]| {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    };
    put(
        "entry.yml",
        b"- import_playbook: blue/first.yml\n- import_playbook: green/second.yml\n",
    );
    put(
        "blue/first.yml",
        b"- hosts: localhost\n  gather_facts: false\n  vars: {tier: blue}\n  roles: [server]\n",
    );
    put(
        "green/second.yml",
        b"- hosts: localhost\n  gather_facts: false\n  vars: {tier: green}\n  roles: [server]\n",
    );
    put("roles/server/tasks/main.yml", b"- import_tasks: use.yml\n");
    put(
        "roles/server/tasks/use.yml",
        br#"- template: {src: "{{ role_name }}/service.j2", dest: /srv/message}
- copy: {src: "{{role_name}}/settings", dest: /srv/settings}
- copy: {src: "{{ playbook_dir }}/source", dest: /srv/data}
- copy: {src: "{{playbook_dir}}/../share/raw.bin", dest: /srv/}
- template: {src: "{{ playbook_dir }}/banner.j2", dest: /srv/banner}
"#,
    );
    put(
        "roles/server/templates/server/service.j2",
        b"tier={{ tier }}\n",
    );
    put("roles/server/files/server/settings", b"role payload\n");
    put("roles/server/files/source", b"WRONG");
    put("blue/files/source", b"WRONG");
    put("green/files/source", b"WRONG");
    put("blue/source", b"blue payload\n");
    put("green/source", b"green payload\n");
    put("blue/banner.j2", b"first {{ tier }}\n");
    put("green/banner.j2", b"second {{ tier }}\n");
    put("share/raw.bin", b"\0\xff\n");
    let check = [
        "check",
        "--project-root",
        ".",
        "--role-dir=roles",
        "--os",
        "linux",
        "entry.yml",
    ];
    let (code, log) = runcil(&root, &check);
    assert_eq!(code, 0, "{log}");
    let out = dir.join("export");
    let (code, log) = runcil(
        &root,
        &[
            "convert",
            "--project-root",
            ".",
            "--role-dir=roles",
            "entry.yml",
            "-o",
            "../export",
        ],
    );
    assert_eq!(code, 0, "{log}");
    let output = tree(&out);
    for bytes in [
        &b"blue payload\n"[..],
        b"green payload\n",
        b"role payload\n",
        b"\0\xff\n",
    ] {
        assert!(output.values().any(|b| b == bytes), "{bytes:?}");
    }
    for (name, data) in &output {
        assert!(!data.windows(5).any(|s| s == b"WRONG"), "{name}");
        let text = String::from_utf8_lossy(data);
        assert!(
            !text.contains("param playbook_dir") && !text.contains("param role_name"),
            "{name}: {text}"
        );
        assert!(!text.contains(&*dir.to_string_lossy()), "{name}: {text}");
    }
    fs::rename(&root, dir.join("original")).unwrap();
    for file in ["first.rcl", "second.rcl"] {
        let (code, log) = runcil(&out, &["check", "--os", "linux", file]);
        assert_eq!(code, 0, "{file}: {log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn fixed_sources_never_guess_a_runtime_path_or_follow_a_link() {
    use std::os::unix::fs::symlink;
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("paths-denied-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let root = dir.join("project");
    fs::create_dir_all(root.join("plays")).unwrap();
    fs::create_dir_all(root.join("roles/server/tasks")).unwrap();
    fs::create_dir_all(root.join("roles/server/files/server")).unwrap();
    fs::write(dir.join("private"), "UNRELATED_CONTENT").unwrap();
    fs::write(root.join("plays/plain"), "plain").unwrap();
    fs::write(root.join("roles/server/files/server/local"), "local").unwrap();
    symlink("../../private", root.join("plays/link")).unwrap();
    symlink("../..", root.join("plays/up")).unwrap();
    symlink(
        "../../../../../private",
        root.join("roles/server/files/server/link"),
    )
    .unwrap();
    let refuse = |i: usize, entry: &str| {
        let out = format!("../refused-{i}");
        let (code, log) = runcil(
            &root,
            &["check", "--project-root", ".", "--os", "linux", entry],
        );
        assert_ne!(code, 0, "{i}: {log}");
        assert!(!log.contains("UNRELATED_CONTENT"), "{i}: {log}");
        let (code, log) = runcil(
            &root,
            &["convert", "--project-root", ".", entry, "-o", &out],
        );
        assert_ne!(code, 0, "{i}: {log}");
        assert!(!log.contains("UNRELATED_CONTENT"), "{i}: {log}");
        for bytes in tree(&root.join(out)).values() {
            assert_ne!(bytes, b"UNRELATED_CONTENT");
        }
    };
    for (i, src) in [
        "{{ playbook_dir }}/../../private",
        "{{ playbook_dir }}/link",
        "{{ playbook_dir }}/up/private",
        "{{ playbook_dir }}/up/../plain",
        "{{ playbook_dir }}/plain/../plain",
        "{{ playbook_dir }}/{{ name }}",
        "{{ playbook_dir }}/plain/",
        "{{ playbook_dir }}//private",
        "{{ playbook_dir }}/missing",
        "{{ playbook_dir | dirname }}/plain",
        "{{ caller }}/plain",
        "{{ role_name }}/local",
    ]
    .iter()
    .enumerate()
    {
        let text = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - copy: {{src: '{src}', dest: /srv/config}}\n"
        );
        fs::write(root.join("plays/site.yml"), text).unwrap();
        refuse(i, "plays/site.yml");
    }
    fs::write(root.join("plays/wrapper.j2"), "{% include 'partial.j2' %}").unwrap();
    fs::write(root.join("plays/partial.j2"), "partial").unwrap();
    for (i, task) in [
        "copy: {src: '{{ playbook_dir }}/plain', content: other, dest: /srv/config}",
        "template: {src: '{{ playbook_dir }}/wrapper.j2', dest: /srv/config}",
    ]
    .iter()
    .enumerate()
    {
        fs::write(
            root.join("plays/site.yml"),
            format!("- hosts: all\n  gather_facts: false\n  tasks:\n    - {task}\n"),
        )
        .unwrap();
        refuse(50 + i, "plays/site.yml");
    }
    for (i, (role, src)) in [
        ("server", "{{ role_name }}/link"),
        ("server", "{{ role_name }}/../local"),
        ("server", "{{ role_name }}/{{ name }}"),
        ("../roles/server", "{{ role_name }}/local"),
    ]
    .iter()
    .enumerate()
    {
        fs::write(
            root.join("roles/server/tasks/main.yml"),
            format!("- copy: {{src: '{src}', dest: /srv/config}}\n"),
        )
        .unwrap();
        fs::write(
            root.join("plays/site.yml"),
            format!("- hosts: all\n  gather_facts: false\n  roles: [{role}]\n"),
        )
        .unwrap();
        refuse(100 + i, "plays/site.yml");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_role_at_playbook_dir_uses_the_directory_of_each_play() {
    for (i, call) in [
        "role: '{{ playbook_dir }}'",
        "name: '{{playbook_dir}}'",
        "'{{ playbook_dir }}'",
    ]
    .iter()
    .enumerate()
    {
        let book = format!("- hosts: all\n  roles:\n    - {call}\n");
        let dir = layout(
            &format!("root-role-{i}"),
            &[
                ("project/ops/site.yml", &book),
                (
                    "project/ops/tasks/main.yml",
                    "- debug: {msg: '{{ caption }}'}\n",
                ),
                ("project/ops/defaults/main.yml", "caption: selected\n"),
                (
                    "project/ops/roles/ops/tasks/main.yml",
                    "- unknown_role_module: {}\n",
                ),
                (
                    "project/roles/ops/tasks/main.yml",
                    "- another_unknown_module: {}\n",
                ),
                ("project/tasks/main.yml", "- outside_the_play: {}\n"),
            ],
        );
        let (code, log) = runcil(
            &dir,
            &[
                "convert",
                "--project-root",
                "project",
                "project/ops/site.yml",
                "-o",
                "out",
            ],
        );
        assert_eq!(code, 0, "{call}\n{log}");
        let entry = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
        assert!(entry.contains("import "), "{entry}");
        assert!(!entry.contains("param playbook_dir"), "{entry}");
        assert!(!entry.contains(&dir.to_string_lossy()[..]), "{entry}");
        for file in ["project/ops/site.yml", "out/site.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
            assert_eq!(code, 0, "{file}\n{log}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn the_role_at_playbook_dir_does_not_take_a_supplied_controller_path() {
    for (i, (vars, extra, local)) in [
        ("  vars: {playbook_dir: wrong_play}\n", "", ""),
        ("", ", playbook_dir: wrong_arg", ""),
        ("", ", role_path: wrong_arg", ""),
        ("", "", "playbook_dir: wrong_default\n"),
    ]
    .iter()
    .enumerate()
    {
        let book = format!(
            "- hosts: all\n{vars}  roles:\n    - {{role: '{{{{ playbook_dir }}}}'{extra}}}\n"
        );
        let dir = layout(
            &format!("root-role-shadow-{i}"),
            &[
                ("site.yml", &book),
                (
                    "tasks/main.yml",
                    "- debug: {msg: '{{ role_name }} {{ playbook_dir }}'}\n",
                ),
                ("defaults/main.yml", local),
            ],
        );
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 1, "{i}\n{log}");
        assert!(log.contains("not converted:"), "{i}\n{log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn the_role_at_playbook_dir_stays_in_the_project() {
    let dir = layout(
        "root-role-fence",
        &[
            (
                "project/site.yml",
                "- hosts: all\n  roles: ['{{ playbook_dir }}']\n",
            ),
            ("other/main.yml", "- debug: {msg: outside_the_project}\n"),
        ],
    );
    std::os::unix::fs::symlink("../other", dir.join("project/tasks")).unwrap();
    let (code, log) = runcil(
        &dir,
        &[
            "convert",
            "--project-root",
            "project",
            "project/site.yml",
            "-o",
            "out",
        ],
    );
    assert_ne!(code, 0, "{log}");
    assert!(!log.contains("outside_the_project"), "{log}");
    assert!(!dir.join("out/roles").exists(), "{log}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_role_in_a_play_needs_a_string_even_if_the_directory_exists() {
    for (i, (call, status)) in [
        ("15", 1),
        ("role: 0644", 1),
        ("name: yes", 1),
        ("'{{ kind }}'", 1),
        ("role: '15'", 0),
        ("'0644'", 0),
    ]
    .iter()
    .enumerate()
    {
        let book = format!("- hosts: all\n  roles:\n    - {call}\n");
        let tasks = "- debug: {msg: selected}\n";
        let dir = layout(
            &format!("listed-role-string-{i}"),
            &[
                ("site.yml", &book),
                ("roles/15/tasks/main.yml", tasks),
                ("roles/0644/tasks/main.yml", tasks),
                ("roles/420/tasks/main.yml", tasks),
                ("roles/True/tasks/main.yml", tasks),
                ("roles/{{ kind }}/tasks/main.yml", tasks),
            ],
        );
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, *status, "{call}\n{log}");
        assert_eq!(
            dir.join("out/roles").exists(),
            *status == 0,
            "{call}\n{log}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn the_role_at_playbook_dir_refuses_computed_or_missing_sources() {
    for (i, (call, tasks)) in [
        ("'{{ playbook_dir }}'", false),
        ("'{{ playbook_dir }}/elsewhere'", true),
        ("'{{ chosen }}'", true),
        ("'{{ playbook_dir | lower }}'", true),
        ("!unsafe '{{ playbook_dir }}'", true),
    ]
    .iter()
    .enumerate()
    {
        let book = format!("- hosts: all\n  roles:\n    - role: {call}\n");
        let mut files = vec![
            ("site.yml", book.as_str()),
            ("roles/other/tasks/main.yml", "- debug: {msg: unexpected}\n"),
        ];
        if *tasks {
            files.push(("tasks/main.yml", "- debug: {msg: unexpected}\n"));
        }
        let dir = layout(&format!("root-role-invalid-{i}"), &files);
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 1, "{call}\n{log}");
        assert!(log.contains("not converted:"), "{log}");
        assert!(!dir.join("out/roles").exists(), "{log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn role_entries_resolve_the_requested_file_without_reading_main_tasks() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-entry-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let tasks = dir.join("roles/server/tasks");
    fs::create_dir_all(tasks.join("step")).unwrap();
    for (name, body) in [
        ("start", "- debug: {msg: exact-file}"),
        ("start.yml", "- debug: {msg: explicit-file}"),
        ("step.yml", "- debug: {msg: regular-file}"),
        ("step.yaml", "- debug: {msg: WRONG}"),
        ("step/next.yaml", "- import_tasks: detail.yml"),
        ("step/detail.yml", "- debug: {msg: nested-file}"),
        ("complete.json", r#"[{"debug":{"msg":"json-file"}}]"#),
        (
            "again.yml",
            "- include_role: {name: server, tasks_from: start}",
        ),
        ("main.yml", "- invalid: ["),
        ("inactive.yml", "- import_role: {name: unrelated}"),
    ] {
        fs::write(tasks.join(name), format!("{body}\n")).unwrap();
    }
    let unrelated = dir.join("roles/unrelated/tasks");
    fs::create_dir_all(&unrelated).unwrap();
    fs::write(unrelated.join("main.yml"), "- invalid: [\n").unwrap();
    fs::write(
        dir.join("site.yml"),
        r#"- hosts: localhost
  gather_facts: false
  tasks:
    - import_role: {name: server, tasks_from: start}
    - include_role: {name: server, tasks_from: start.yml}
    - import_role: {name: server, tasks_from: step}
    - ansible.builtin.include_role: {name: server, tasks_from: step/next}
    - include_role: {name: server, tasks_from: complete}
    - import_role: {name: server, tasks_from: again}
"#,
    )
    .unwrap();
    for args in [
        &["check", "--project-root", ".", "--os", "linux", "site.yml"][..],
        &["convert", "--project-root", ".", "site.yml", "-o", "out"],
        &["check", "--os", "linux", "out/site.rcl"],
    ] {
        let (code, log) = runcil(&dir, args);
        assert_eq!(code, 0, "{args:?}: {log}");
    }
    let modules = tree(&dir.join("out/roles"));
    let text = modules
        .values()
        .map(|bytes| String::from_utf8_lossy(bytes))
        .collect::<Vec<_>>()
        .join("\n");
    for output in [
        "exact-file",
        "explicit-file",
        "regular-file",
        "nested-file",
        "json-file",
    ] {
        assert!(text.contains(output), "{output}: {text}");
    }
    assert!(!text.contains("WRONG"), "{text}");
    fs::write(
        dir.join("site.yml"),
        "- hosts: localhost\n  tasks:\n    - include_role: {name: server, tasks_from: main}\n",
    )
    .unwrap();
    for args in [
        &["check", "--project-root", ".", "site.yml"][..],
        &["convert", "--project-root", ".", "site.yml", "-o", "failed"],
    ] {
        let (code, log) = runcil(&dir, args);
        assert_ne!(code, 0, "{log}");
        assert!(log.contains("main.yml"), "{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn role_entries_do_not_guess_a_selector_or_change_the_role_boundary() {
    use std::os::unix::fs::symlink;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("role-boundary-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let tasks = dir.join("roles/server/tasks");
    fs::create_dir_all(tasks.join("folder")).unwrap();
    let foreign = dir.join("outside");
    fs::create_dir_all(&foreign).unwrap();
    fs::write(
        foreign.join("test.yml"),
        "- debug: {msg: OTHER_TASK_BODY}\n",
    )
    .unwrap();
    fs::write(tasks.join("main.yml"), "- debug: {msg: WRONG_MAIN}\n").unwrap();
    for name in ["work", "7", "True"] {
        fs::write(tasks.join(format!("{name}.yml")), "- debug: {msg: work}\n").unwrap();
    }
    fs::write(
        tasks.join("loop.yml"),
        "- include_role: {name: server, tasks_from: cycle}\n",
    )
    .unwrap();
    fs::write(
        tasks.join("cycle.yml"),
        "- import_role: {name: server, tasks_from: loop}\n",
    )
    .unwrap();
    symlink(foreign.join("test.yml"), tasks.join("link.yml")).unwrap();
    symlink(&foreign, tasks.join("sub")).unwrap();
    let refuse = |i: usize, selector: &str| {
        let play = format!(
            "- hosts: localhost\n  gather_facts: false\n  tasks:\n    - include_role: {{name: server, tasks_from: {selector}}}\n"
        );
        fs::write(dir.join("site.yml"), play).unwrap();
        let out = format!("out-{i}");
        for args in [
            &["check", "--project-root", ".", "--os", "linux", "site.yml"][..],
            &["convert", "--project-root", ".", "site.yml", "-o", &out],
        ] {
            let (code, log) = runcil(&dir, args);
            assert_ne!(code, 0, "{selector}: {log}");
            assert!(
                log.contains("not converted") || log.contains("RCL2110"),
                "{selector}: {log}"
            );
            assert!(!log.contains("OTHER_TASK_BODY"), "{selector}: {log}");
        }
        for bytes in tree(&dir.join(out)).values() {
            let text = String::from_utf8_lossy(bytes);
            assert!(
                !text.contains("OTHER_TASK_BODY") && !text.contains("WRONG_MAIN"),
                "{selector}: {text}"
            );
        }
    };
    for (i, selector) in [
        "unknown",
        "folder",
        "'./work'",
        "'sub/../work'",
        "'folder//work'",
        "'../../../outside/test.yml'",
        "'/tmp/file'",
        "'work/'",
        "'{{ which }}'",
        "''",
        "[work]",
        "null",
        "link",
        "sub/test",
        "cycle",
        "7",
        "true",
        "work, allow_duplicates: false",
        "work, public: true",
        "work, rolespec_validate: false",
    ]
    .iter()
    .enumerate()
    {
        refuse(i, selector);
    }
    fs::create_dir_all(dir.join("roles/server/meta")).unwrap();
    fs::write(dir.join("roles/server/meta/argument_specs.yml"),"argument_specs:\n  work:\n    options:\n      required_input: {type: str, required: true}\n").unwrap();
    refuse(100, "work");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn parent_role_paths_stay_in_the_selected_project() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-paths-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let put = |name: &str, data: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    };
    let entry = "project/plays/site.yml";
    let play = |roles: &str| {
        put(
            entry,
            &format!("- hosts: localhost\n  gather_facts: false\n  roles: [{roles}]\n"),
        );
    };
    let check = ["check", "--project-root=project", "--os", "linux", entry];
    let convert = |name: &str| {
        let (status, log) = runcil(
            &dir,
            &["convert", "--project-root", "project", entry, "-o", name],
        );
        let text = if dir.join(name).is_dir() {
            tree(&dir.join(name))
                .into_values()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .collect::<String>()
        } else {
            String::new()
        };
        (status, log, text)
    };
    let verify = |name: &str| {
        let (status, log) = runcil(&dir, &check);
        assert_eq!(status, 0, "{log}");
        let (status, log, text) = convert(name);
        assert_eq!(status, 0, "{log}");
        assert!(!log.contains("not converted:"), "{log}");
        let (status, log) = runcil(
            &dir,
            &["check", "--os", "linux", &format!("{name}/site.rcl")],
        );
        assert_eq!(status, 0, "{log}");
        text
    };

    put(
        "project/roles/web/tasks/main.yml",
        "- debug: {msg: project-web}\n",
    );
    put("project/roles/web/meta/main.yml", "dependencies: [base]\n");
    put(
        "project/roles/base/tasks/main.yml",
        "- debug: {msg: project-base}\n",
    );
    play("../roles/web");
    let source = verify("out");
    assert!(
        source.contains("project-web") && source.contains("project-base"),
        "{source}"
    );
    assert_ne!(runcil(&dir, &["convert", entry, "-o", "unrooted"]).0, 0);
    assert_ne!(runcil(&dir, &["check", "--os", "linux", entry]).0, 0);

    put(
        "project/plays/roles/web/tasks/main.yml",
        "- debug: {msg: near-web}\n",
    );
    let near = verify("near");
    assert!(
        near.contains("near-web") && !near.contains("project-web"),
        "{near}"
    );
    play("../../roles/web");
    assert!(verify("two").contains("project-web"));

    put("outside/tasks/main.yml", "- debug: {msg: excluded-role}\n");
    std::os::unix::fs::symlink(dir.join("outside"), dir.join("project/external")).unwrap();
    // A conflicting candidate under a link must not redirect the role
    // lookup to a different, otherwise usable project directory.
    put(
        "project/overlap/tasks/main.yml",
        "- debug: {msg: project-overlap}\n",
    );
    std::os::unix::fs::symlink(dir.join("outside"), dir.join("project/plays/overlap")).unwrap();
    for (i, path) in [
        "../overlap",
        "../../../outside",
        "../external",
        "../missing",
        "../external/../roles/web",
        "../../../project/roles/web",
    ]
    .into_iter()
    .enumerate()
    {
        play(path);
        let (status, diagnostic) = runcil(&dir, &check);
        assert_ne!(status, 0, "{path}");
        let (status, log, text) = convert(&format!("unsupported-{i}"));
        assert_ne!(status, 0, "{path}");
        assert!(
            !format!("{log}{text}{diagnostic}").contains("excluded-role"),
            "{path}"
        );
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_role_directory_hint_must_add_a_place_to_the_search() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-hint-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    for parent in ["roles/top", "plays/roles/local"] {
        let home = dir.join(parent);
        fs::create_dir_all(home.join("tasks")).unwrap();
        fs::create_dir(home.join("meta")).unwrap();
        fs::write(home.join("tasks/main.yml"), "- debug: {msg: ok}\n").unwrap();
        fs::write(home.join("meta/main.yml"), "dependencies: [web]\n").unwrap();
    }
    for (i, (file, role, suggest)) in [
        ("site.yml", "web", false),
        ("roles/site.yml", "web", false),
        ("roles/nested/site.yml", "web", true),
        ("plays/site.yml", "web", true),
        ("plays/dependency.yml", "../roles/top", false),
        ("plays/local.yml", "local", true),
    ]
    .into_iter()
    .enumerate()
    {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            format!("- hosts: localhost\n  gather_facts: false\n  roles: [{role}]\n"),
        )
        .unwrap();
        let check = ["check", "--os", "linux", "--project-root", ".", file];
        let out = format!("out-{i}");
        let convert = ["convert", "-o", &out, "--project-root", ".", file];
        for (command, want) in [(check, 3), (convert, 1)] {
            let (code, log) = runcil(&dir, &command);
            assert_eq!(code, want, "{file}: {log}");
            assert!(log.contains("role web"), "{file}: {log}");
            assert_eq!(log.contains("--role-dir roles"), suggest, "{file}: {log}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nested_playbooks_find_roles_in_the_selected_project_only() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("nested-roles-{}", std::process::id()));
    fs::create_dir(&dir).expect("new test directory");
    let put = |name: &str, data: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).expect("directories");
        fs::write(path, data).expect("write fixture");
    };
    let run = |args: &[&str], expected: i32| {
        let (status, text) = runcil(&dir, args);
        assert_eq!(status, expected, "{args:?} {text}");
        text
    };
    let entry = "project/plays/app/site.yml";
    let check = ["check", "--os", "linux", "--project-root", "project", entry];
    let explicit = [
        "check",
        "--os",
        "linux",
        "--project-root",
        "project",
        "--role-dir",
        "roles",
        entry,
    ];
    let convert = |output: &str| {
        let text = run(
            &[
                "convert",
                "--project-root",
                "project",
                "--role-dir=roles",
                entry,
                "-o",
                output,
            ],
            0,
        );
        assert!(!text.contains("not converted:"), "{text}");
        let scenario = format!("{output}/site.rcl");
        run(&["check", "--os", "linux", &scenario], 0);
        tree(&dir.join(output))
            .values()
            .map(|data| String::from_utf8_lossy(data).into_owned())
            .collect::<String>()
    };
    put(
        entry,
        "- hosts: localhost\n  gather_facts: false\n  roles: [frontend]\n",
    );
    put(
        "project/ansible.cfg",
        "[defaults]\nroles_path = ../foreign\n",
    );
    put(
        "foreign/frontend/tasks/main.yml",
        "- debug: {msg: from-elsewhere}\n",
    );
    assert!(run(&check, 3).contains("RCL2110"));
    fs::create_dir(dir.join("project/roles")).unwrap();
    for location in ["roles", "./roles"] {
        let mut configured = explicit;
        configured[6] = location;
        let message = run(&configured, 3);
        assert!(
            message.contains("RCL2110") && !message.contains("--role-dir roles"),
            "{message}"
        );
    }
    put(
        "project/roles/frontend/tasks/main.yml",
        "- debug: {msg: project-role}\n",
    );
    put(
        "project/roles/frontend/meta/main.yml",
        "dependencies: [base]\n",
    );
    put(
        "project/roles/base/tasks/main.yml",
        "- debug: {msg: project-dependency}\n",
    );
    put("frontend/tasks/main.yml", "- debug: {msg: at-cwd}\n");
    put(
        "project/frontend/tasks/main.yml",
        "- debug: {msg: at-root}\n",
    );
    let hint = "--role-dir roles";
    let message = run(&check, 3);
    assert!(
        message.contains("RCL2110") && message.contains(hint),
        "{message}"
    );
    let report = run(
        &[
            "convert",
            "--project-root",
            "project",
            entry,
            "-o",
            "missing",
        ],
        1,
    );
    assert!(report.contains(hint), "{report}");
    for data in tree(&dir.join("missing")).values() {
        let text = String::from_utf8_lossy(data);
        assert!(
            !text.contains("project-role") && !text.contains("at-cwd") && !text.contains("at-root"),
            "{text}"
        );
    }
    run(&explicit, 0);
    let text = convert("out");
    assert!(
        text.contains("project-role") && text.contains("project-dependency"),
        "{text}"
    );
    assert!(
        !text.contains("from-elsewhere") && !text.contains("at-cwd") && !text.contains("at-root")
    );
    assert!(run(&["check", "--os", "linux", entry], 3).contains("RCL2110"));
    let unrooted = run(&["convert", entry, "-o", "local-only"], 1);
    assert!(unrooted.contains("not converted:"), "{unrooted}");

    put(
        "project/plays/app/roles/frontend/tasks/main.yml",
        "- debug: {msg: nearest}\n",
    );
    put(
        "project/plays/app/roles/frontend/meta/main.yml",
        "dependencies: [base]\n",
    );
    let message = run(&check, 3);
    assert!(
        message.contains("base") && message.contains(hint),
        "{message}"
    );
    run(&explicit, 0);
    let nearer = convert("near");
    assert!(
        nearer.contains("nearest") && nearer.contains("project-dependency"),
        "{nearer}"
    );
    assert!(!nearer.contains("project-role"));
    put(
        "project/plays/app/roles/base/tasks/main.yml",
        "- debug: {msg: sibling}\n",
    );
    run(&check, 0);
    let sibling = convert("sibling");
    assert!(
        sibling.contains("sibling") && !sibling.contains("project-dependency"),
        "{sibling}"
    );

    let bad = |path: &str| {
        let text = run(
            &["convert", path, "--project-root=project", "-o", "outside"],
            2,
        );
        assert!(
            text.contains("outside") && !text.contains("from-elsewhere"),
            "{text}"
        );
        assert!(!dir.join("outside").exists());
    };
    bad("foreign/frontend");
    put("project/read.yml", "- import_playbook: ../away.yml\n");
    put(
        "away.yml",
        "- hosts: localhost\n  tasks:\n    - debug: {msg: from-elsewhere}\n",
    );
    bad("project/read.yml");
    std::os::unix::fs::symlink(
        dir.join("foreign/frontend"),
        dir.join("project/plays/app/roles/linked"),
    )
    .expect("symlink");
    put(
        entry,
        "- hosts: localhost\n  gather_facts: false\n  roles: [linked]\n",
    );
    bad(entry);
    let diagnostic = runcil(&dir, &check);
    assert_ne!(diagnostic.0, 0);
    assert!(!diagnostic.1.contains("from-elsewhere"));
    fs::remove_dir_all(&dir).expect("remove test directory");
}

#[test]
fn a_decoded_guard_does_not_expose_a_hidden_result() {
    for (i, guard) in [
        "doc.flag | default(false)",
        "not doc.flag",
        "doc.flag and false",
        "doc.values[0] or true",
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - command: echo marker-sensitive\n      register: probe\n      no_log: true\n    - debug: {{msg: selected}}\n      vars:\n        doc: \"{{{{ probe.stdout | from_json }}}}\"\n      when: {guard}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("decoded-secret-{i}"), &play);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(status, 1, "{guard}: {report}");
        assert!(report.contains("not converted:"), "{report}");
        assert!(!report.contains("marker-sensitive"));
        assert!(!scenario.contains("message \"selected\""));
    }
}

#[test]
fn a_link_that_points_nowhere_is_not_replaced() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("convert-link-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("out")).expect("mkdir");
    fs::write(dir.join("good.yml"), "- hosts: all\n  tasks: []\n").expect("write");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join("nowhere"), dir.join("out/good.rcl")).expect("a link");
        let (status, text) = runcil(&dir, &["convert", "good.yml", "-o", "out"]);
        assert_eq!(status, 2, "{text}");
        assert!(!dir.join("nowhere").exists());
    }
    let _ = fs::remove_dir_all(&dir);
}

/// The variables and the results that the expressions of the tables read.
const PLAY: &str = r#"- hosts: all
  vars:
    name: web
    port: 80
    size: 5
    ratio: 1.5
    enabled: true
    hosts: [b, a]
    ports: [80, 443]
    path: /srv/app/conf.d
    app: {name: shop, port: 8080}
  tasks:
    - command: uname -r
      register: r
    - command: id app
      register: maybe
      when: enabled
      ignore_errors: yes
    - stat:
        path: /etc/app
      register: st
    - uri:
        url: http://localhost/
      register: page
    - slurp:
        src: /etc/app
      register: file
"#;

/// An expression of Jinja2 in a text, and the argument of `message` for it.
const TEXTS: &[(&str, &str)] = &[
    // The filter names the input type, even when the value is a record here.
    ("name | type_debug", "\"str\""),
    ("port | type_debug", "\"int\""),
    ("ratio | type_debug", "\"float\""),
    ("enabled | ansible.builtin.type_debug", "\"bool\""),
    ("hosts | type_debug", "\"list\""),
    ("app | type_debug", "\"dict\""),
    ("'042' | type_debug", "\"str\""),
    ("none | type_debug", "\"NoneType\""),
    // Names, fields and literals.
    ("name", "name"),
    ("port", "\"$port\""),
    ("enabled", "\"True\" if enabled else \"False\""),
    ("app.name", "app.name"),
    ("app['port']", "\"$(app.port)\""),
    ("hosts[0]", "hosts[0]"),
    ("hosts[5] | default('x')", "at(hosts, 5) ?? \"x\""),
    (
        "hosts | map('upper') | list | join",
        "join([upper(x) for x in hosts], \"\")",
    ),
    (
        "hosts | select('match', 'w') | first",
        "[x for x in hosts when regex.matches(x, \"^w\")][0]",
    ),
    (
        "hosts | union(['b']) | join",
        "join(unique(concat(hosts, [\"b\"])), \"\")",
    ),
    (
        "hosts | difference(['b']) | join",
        "join(unique([x for x in hosts when x not in [\"b\"]]), \"\")",
    ),
    (
        "[hosts, ['b']] | flatten | join",
        r#"join([x for x in flatten([hosts, ["b"]]) when x not in ["null", "None"]], "")"#,
    ),
    (
        "hosts | flatten(0) | join",
        r#"join([x for x in hosts when x not in ["null", "None"]], "")"#,
    ),
    (
        "['a'] | flatten(0) | map('upper') | join",
        r#"join([upper(x) for x in [x for x in ["a"] when x not in ["null", "None"]]], "")"#,
    ),
    ("[ports] | flatten | length", "\"$(len(flatten([ports])))\""),
    (
        "[hosts] | flatten(-1) | first | join",
        "join([hosts][0], \"\")",
    ),
    ("path.split('/')[1]", "split(path, \"/\")[1]"),
    (
        "(name | split) | join('+')",
        "join([w for w in regex.split(name, '\\s+') when w != \"\"], \"+\")",
    ),
    ("name.strip()", "trim(name)"),
    ("name.upper()", "upper(name)"),
    ("name.replace('a', 'b')", "replace(name, \"a\", \"b\")"),
    ("enabled | ternary('a', 'b')", "\"a\" if enabled else \"b\""),
    (
        "(hosts | length > 1) | ternary(port, 1)",
        "\"$(port if len(hosts) > 1 else 1)\"",
    ),
    ("hosts[-1]", "hosts[len(hosts) - 1]"),
    ("'a'", "\"a\""),
    // Operators.
    ("port + 1", "\"$(port + 1)\""),
    ("(port - size) * 2", "\"$((port - size) * 2)\""),
    (
        "port / size",
        "\"$(convert[float](port) / convert[float](size))\"",
    ),
    ("(port / size) | int", "\"$(port / size)\""),
    ("ratio * 2", "\"$(ratio * 2)\""),
    ("name + '-' + app.name", "\"$name-$(app.name)\""),
    ("name ~ port ~ 'x'", "\"$name$(port)x\""),
    (
        "(hosts + ['c']) | join(',')",
        "join(concat(hosts, [\"c\"]), \",\")",
    ),
    (
        "'on' if port == 443 else 'off'",
        "\"on\" if port == 443 else \"off\"",
    ),
    // default.
    ("region | default('eu')", "region"),
    ("zone | default('a')", "zone ?? \"a\""),
    ("zone | default(name)", "zone ?? name"),
    ("name | default('x')", "name"),
    (
        "name | default('x', true)",
        "name if name != \"\" else \"x\"",
    ),
    (
        "maybe.stdout | default('none')",
        "(\"\" if run.dryRun and enabled else maybe.text) ?? \"none\"",
    ),
    // The other filters.
    ("name | lower", "lower(name)"),
    ("name | upper", "upper(name)"),
    ("name | trim", "trim(name)"),
    ("name | replace('w', 'v')", "replace(name, \"w\", \"v\")"),
    ("hosts | join(', ')", "join(hosts, \", \")"),
    ("ports | join(',')", "join([\"$n\" for n in ports], \",\")"),
    (
        "(path | split('/')) | join(' ')",
        "join(split(path, \"/\"), \" \")",
    ),
    ("hosts | length", "\"$(len(hosts))\""),
    ("hosts | first", "hosts[0]"),
    ("hosts | last", "hosts[len(hosts) - 1]"),
    (
        "path | split('/') | last",
        "last(split(path, \"/\")) ?? \"\"",
    ),
    (
        "r.stdout | int + 1",
        "\"$(parse[int]((r.text ?? \"\")) + 1)\"",
    ),
    ("port | string", "\"$port\""),
    ("app | to_json", "json(app)"),
    ("hosts | to_yaml", "yaml(hosts)"),
    ("name | b64encode", "base64.encode(convert[bytes](name))"),
    (
        "'d2Vi' | b64decode",
        "convert[string](base64.decode(\"d2Vi\"))",
    ),
    ("file.content | b64decode", "file.output"),
    ("path | basename", "regex.replace(path, \"^.*/\", \"\")"),
    (
        "path | dirname",
        "regex.replace(path, '^(?:(.*[^/])/+|(/+)|)[^/]*$', '$1$2')",
    ),
    (
        "hosts | unique | sort | join(',')",
        "join(sort(unique(hosts)), \",\")",
    ),
    (
        "path | regex_replace('^/([a-z]+)/', '\\\\1:')",
        "regex.replace(path, \"^/([a-z]+)/\", '$1:')",
    ),
    (
        "path | regex_search('[a-z]+')",
        "(regex.find(path, \"[a-z]+\") ?? [\"\"])[0]",
    ),
    // Results.
    ("r.stdout", "(r.text ?? \"\")"),
    (
        "maybe.stdout",
        "(\"\" if run.dryRun and enabled else maybe.text) ?? \"\"",
    ),
    ("r.stderr", "trim((r.stderr ?? \"\"))"),
    ("r.rc", "\"$((r.exitCode ?? 0))\""),
    (
        "r.stdout_lines | length",
        "\"$(len(lines((r.text ?? \"\"))))\"",
    ),
    ("page.status", "\"$(page.statusCode)\""),
    // Facts and the inventory.
    ("ansible_hostname", "split(system.hostname, \".\")[0]"),
    ("ansible_facts['architecture']", "system.machine"),
    ("ansible_distribution_release", "system.os.codename ?? \"\""),
    (
        "ansible_distribution_major_version",
        "\"$(system.os.major ?? 0)\"",
    ),
    ("inventory_hostname", "host.name"),
];

/// A condition of Jinja2 and the `when` for it. `true` leaves it out.
const CONDITIONS: &[(&str, &str)] = &[
    ("(enabled | type_debug) == 'bool'", "true"),
    ("enabled", "enabled"),
    ("not enabled", "not enabled"),
    ("enabled == true", "enabled"),
    ("enabled is defined", "true"),
    (
        "name is match('we|a')",
        "regex.matches(name, \"^(?:we|a)\")",
    ),
    ("name is not match('/')", "not regex.matches(name, \"^/\")"),
    (
        "name is search('E', ignorecase=true)",
        "regex.matches(name, \"(?i)E\")",
    ),
    ("name is regex('b$')", "regex.matches(name, 'b$')"),
    ("port is number and enabled", "enabled"),
    ("app.missing is defined", "false"),
    ("name.startswith('w')", "startsWith(name, \"w\")"),
    ("not name.endswith('w')", "not endsWith(name, \"w\")"),
    (
        "r.stdout is version('5.10', '>=')",
        "version.ge((r.text ?? \"\"), \"5.10\")",
    ),
    (
        "r.stdout is not version_compare('5.10', 'lt')",
        "version.ge((r.text ?? \"\"), \"5.10\")",
    ),
    (
        "r.stdout is version('5.10', operator='ne')",
        "not version.eq((r.text ?? \"\"), \"5.10\")",
    ),
    (
        "ansible_distribution_major_version is version('8', '>=')",
        "(system.os.major ?? 0) >= 8",
    ),
    (
        "ansible_distribution_version is version('9.4', '<')",
        "version.lt(system.os.version, \"9.4\")",
    ),
    ("port > 1024 and enabled", "port > 1024 and enabled"),
    (
        "not (port > 1024 or enabled)",
        "not (port > 1024 or enabled)",
    ),
    ("port == 80 or port != 443", "port == 80 or port != 443"),
    ("0 < port <= 1024", "0 < port and port <= 1024"),
    ("ratio >= 1", "ratio >= 1"),
    ("name in ['web', 'db']", "name in [\"web\", \"db\"]"),
    ("name not in hosts", "name not in hosts"),
    ("'conf' in path", "contains(path, \"conf\")"),
    ("name", "name != \"\""),
    ("r.stdout", "(r.text ?? \"\") != \"\""),
    ("hosts", "len(hosts) > 0"),
    ("hosts | length == 0", "len(hosts) == 0"),
    ("override is defined", "override has value"),
    ("override is not defined", "override is null"),
    (
        "override is undefined or override == 'x'",
        "override is null or override == \"x\"",
    ),
    ("override is none", "override is null"),
    ("override == none", "override is null"),
    ("flag | bool", "flag"),
    (
        "r.stdout | bool",
        "lower((r.text ?? \"\")) in [\"yes\", \"on\", \"1\", \"true\"]",
    ),
    (
        "path | regex_search('^/srv')",
        "regex.matches(path, \"^/srv\")",
    ),
    ("r is changed", "r.changed == true"),
    ("r is not changed", "r.changed != true"),
    ("r is failed", "r.failed"),
    ("r is succeeded", "not r.failed"),
    ("maybe is succeeded", "not maybe.failed"),
    ("maybe is skipped", "maybe.skipped"),
    ("maybe is not skipped", "not maybe.skipped"),
    ("r.rc == 0", "(r.exitCode ?? 0) == 0"),
    ("r.rc > 1", "(r.exitCode ?? 0) > 1"),
    (
        "maybe.rc != 0",
        "((0 if run.dryRun and enabled else maybe.exitCode) ?? 2) != 0",
    ),
    (
        "maybe.stdout is defined",
        "(\"\" if run.dryRun and enabled else maybe.text) is present",
    ),
    ("r.stdout == '5'", "(r.text ?? \"\") == \"5\""),
    ("'ok' in r.stdout", "contains((r.text ?? \"\"), \"ok\")"),
    (
        "'ok' in r.stdout_lines",
        "\"ok\" in lines((r.text ?? \"\"))",
    ),
    ("st.stat.exists", "st.output has value"),
    ("not st.stat.exists", "st.output is null"),
    (
        "st.stat.exists and st.stat.isdir",
        "st.output has value and st.output.kind == \"directory\"",
    ),
    (
        "st.stat.exists and st.stat.mode == '0644'",
        "st.output has value and st.output.permissions == 0o644",
    ),
    ("page.status == 200", "page.statusCode == 200"),
    (
        "page.json.state == 'ok'",
        "(json.decode(page.body).state ?? \"\") == \"ok\"",
    ),
    (
        "ansible_os_family == 'Debian'",
        "system.os.family == \"debian\"",
    ),
    (
        "ansible_facts['distribution'] in ['RedHat', 'CentOS']",
        "system.os.id in [\"rhel\", \"centos\"]",
    ),
    (
        "ansible_distribution_major_version == '9'",
        "(system.os.major ?? 0) == 9",
    ),
    (
        "ansible_distribution_major_version | int >= 8",
        "(system.os.major ?? 0) >= 8",
    ),
    ("'web' in group_names", "\"web\" in host.groups"),
    (
        "inventory_hostname in groups['db']",
        "\"db\" in host.groups",
    ),
];

/// An expression of each kind that is not converted, and a part of the reason.
const REPORTED: &[(&str, &str)] = &[
    (
        "['\u{e9}'] | flatten(0) | map('upper') | join",
        "upper changes only those of ASCII",
    ),
    (
        "['\u{e9}'] | flatten | map('upper') | join",
        "upper changes only those of ASCII",
    ),
    (
        "[['\u{c9}']] | flatten | map('lower') | join",
        "lower changes only those of ASCII",
    ),
    ("unknown_value | type_debug", "type_debug"),
    ("r | type_debug", "type_debug"),
    ("(1 / 0) | type_debug", "type_debug"),
    ("[1, 2] | type_debug", "type_debug"),
    ("(1, 2) | type_debug", "type_debug"),
    ("hosts[99] | type_debug", "type_debug"),
    ("name | type_debug('x')", "type_debug"),
    ("name | type_debug(extra=true)", "type_debug"),
    (
        "r.stdout is version('1.2rc1', '>')",
        "the version 1.2rc1 is not converted",
    ),
    (
        "r.stdout is version('1.2', '>', strict=true)",
        "strict of the test version is not converted",
    ),
    ("name | urlize", "the filter urlize is not converted"),
    (
        "hosts | map('batch', 2)",
        "the filter batch is not converted",
    ),
    (
        "hosts | map(attribute='name')",
        "the field name of a value that has no fields",
    ),
    ("hosts | select('odd')", "the test odd is not converted"),
    (
        "name is match('w', multiline=true)",
        "multiline of the test match is not converted",
    ),
    ("lookup('env', 'HOME')", "the lookup env is not converted"),
    (
        "path.splitlines(true)",
        "the method splitlines of Python with these arguments is not converted",
    ),
    (
        "path.splitlines(keepends=true)",
        "the method splitlines of Python with named arguments is not converted",
    ),
    ("port.splitlines()", "splitlines needs a string"),
    (
        "path.split('/', 1)",
        "the method split of Python with these arguments is not converted",
    ),
    (
        "path.format(1)",
        "the method format of Python is not converted",
    ),
    (
        "enabled | ternary('a', 1)",
        "the two values of ternary have different types",
    ),
    ("range(3)", "the function range of Jinja2 is not converted"),
    ("port % 2", "the operator % is not converted"),
    ("name ~ hosts", "a list in a text is not converted: join it"),
    (
        "port == '80'",
        "a comparison of two values with different types",
    ),
    ("app.missing", "the key missing can be undefined there"),
    (
        "name | indent(first=enabled)",
        "first of the filter indent is not converted",
    ),
    ("override", "override can be undefined there"),
    ("'a' if enabled", "an if without else is not converted"),
    (
        "name | regex_replace('(?=w)', '')",
        "the regular expression \"(?=w)\" is not converted",
    ),
    ("hosts[port]", "a computed index is not converted"),
    (
        "{% for host in hosts %}{{ host }}{% endfor %}",
        "{% for %} in a string is not converted",
    ),
    (
        "ansible_distribution",
        "Ansible writes the name of a system differently",
    ),
    (
        "ansible_memtotal_mb",
        "the fact ansible_memtotal_mb is not converted",
    ),
    ("hostvars['db'].address", "hostvars is not converted"),
    (
        "r.results",
        "the field results of the result is not converted",
    ),
    ("a +", "the expression ends early"),
];

/// Converts a playbook and gives the status, the scenario and the report.
fn convert_text(name: &str, text: &str) -> (PathBuf, i32, String, String) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("convert-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(dir.join("a.yml"), text).expect("write");
    let (status, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
    let scenario = fs::read_to_string(dir.join("out/a.rcl")).unwrap_or_default();
    (dir, status, scenario, report)
}

#[test]
fn platform_lists_keep_literal_membership_through_an_empty_list_filter() {
    let play = |test: &str| {
        format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - debug: {{msg: selected}}\n      when: \"{test}\"\n"
        )
    };
    for (i, test) in [
        "ansible_distribution in ['Debian', 'Ubuntu']",
        "ansible_distribution not in ['CentOS', 'RedHat']",
        "ansible_os_family in ['RedHat', 'Alpine']",
        "ansible_os_family | lower in ['debian', 'redhat']",
        "ansible_distribution_major_version in ['8', '12']",
        "ansible_distribution not in []",
    ]
    .iter()
    .enumerate()
    {
        let (dir, status, plain, log) = convert_text(&format!("list-plain-{i}"), &play(test));
        assert_eq!(status, 0, "{test}: {log}");
        fs::remove_dir_all(dir).unwrap();
        for filter in ["list", "list()", "list | list()"] {
            let filtered = format!("{test} | {filter}");
            let (dir, status, scenario, log) =
                convert_text(&format!("list-filter-{i}"), &play(&filtered));
            assert_eq!(status, 0, "{filtered}: {log}");
            assert_eq!(scenario, plain, "{filtered}");
            fs::remove_dir_all(dir).unwrap();
        }
    }
    for (i, rhs) in [
        "['Debian'] | list(1)",
        "['Debian'] | list(sort=true)",
        "['Debian'] | list(1) | list",
        "['Debian'] | reverse | list",
        "['Debian', another] | list",
        "candidates | list",
        "'Debian' | list",
    ]
    .iter()
    .enumerate()
    {
        let test = format!("ansible_distribution in {rhs}");
        let (dir, status, _, log) = convert_text(&format!("list-invalid-{i}"), &play(&test));
        assert_eq!(status, 1, "{test}: {log}");
        assert!(log.contains("compared only with"), "{test}: {log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn replace_uses_one_checked_module_for_all_matches() {
    let play = r#"- hosts: all
  gather_facts: false
  become: true
  tasks:
    - ansible.builtin.replace:
        path: /etc/tool.conf
        regexp: '^(option=)old($|[ \t]+#)'
        replace: '\g<1>new$\2'
      register: edit
    - replace:
        name: /etc/another
        regexp: '^remove.*\n'
      when: edit.changed
    - replace: {dest: /etc/third, regexp: '(?m)^label:\s+old$', replace: 'updated'}
    - replace: {destfile: /etc/fourth, regexp: '\\s', replace: '\\'}
"#;
    let (dir, status, scenario, report) = convert_text("replace-all", play);
    assert_eq!(status, 0, "{report}\n{scenario}");
    assert_eq!(
        scenario
            .matches("import \"./generated/replace.rcl\"")
            .count(),
        1
    );
    assert_eq!(
        scenario.matches("sudo.replaceText ").count(),
        4,
        "{scenario}"
    );
    for text in [
        r"(?m)^(option=)old($|[ \t]+#)",
        r"$1new$$$2",
        r"(?m)^remove.*\n",
        r#"replacement: """#,
        "edit.changed",
        r"(?m)\\s",
    ] {
        assert!(scenario.contains(text), "{text}\n{scenario}");
    }
    for args in [
        &["check", "--os", "linux", "out/a.rcl"][..],
        &["fmt", "--check", "out/a.rcl", "out/generated/replace.rcl"],
    ] {
        let (code, log) = runcil(&dir, args);
        assert_eq!(code, 0, "{log}\n{scenario}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn replace_stops_before_an_unfaithful_substitution() {
    for (i, body) in [
        r"regexp: 'a', before: end",
        r"regexp: 'a', after: start",
        r"regexp: 'a', backup: true",
        r"regexp: 'a', validate: 'check %s'",
        r"regexp: 'a', encoding: latin-1",
        r"regexp: 'a', mode: '0640'",
        r"regexp: 'a', owner: root",
        r"regexp: 'a', unsafe_writes: true",
        r"regexp: 'a', dest: /etc/also",
        r"regexp: 'a', replace: '\1'",
        r"regexp: '(a)', replace: '\g<word>'",
        r"regexp: 'a', replace: '{{ substitution }}'",
        r"regexp: '{{ pattern }}'",
        r"regexp: '(?i)abc'",
        r"regexp: 'a(?!b)'",
        r"regexp: '(a)\1'",
        r"regexp: 'a*'",
        r"regexp: '(^|b)'",
        r"regexp: '\bX'",
        r"regexp: '\w+'",
        r"regexp: '\d+'",
        r"regexp: '\x{41}'",
        r"regexp: '[\S]'",
        r"replace: 'x'",
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - replace: {{path: /etc/tool, {body}}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("replace-stop-{i}"), &play);
        assert_eq!(status, 1, "{body}\n{report}\n{scenario}");
        assert!(report.contains("not converted:"), "{body}\n{report}");
        assert!(
            scenario
                .lines()
                .any(|line| line.starts_with("fail ") && line.contains("Not converted:")),
            "{body}\n{scenario}"
        );
        assert!(!scenario.contains("replaceText"), "{body}\n{scenario}");
        assert!(!dir.join("out/generated/replace.rcl").exists(), "{body}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn architecture_lookup_keeps_the_fallback_and_exact_spelling() {
    for (i, fact) in [
        "ansible_architecture",
        "ansible_machine",
        "ansible_facts.architecture",
        "ansible_facts['machine']",
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            r#"- hosts: all
  vars:
    platforms: {{aarch64: arm64, amd: amd64, X86_64: "caps", empty: "", "arm.v7": pinned}}
  tasks:
    - debug:
        msg: "{{{{ platforms[{fact}] | default({fact}) }}}}"
    - debug:
        msg: "{{{{ platforms.aarch64 }}}} {{{{ platforms | list | join(',') }}}}"
    - get_url:
        url: "https://example.invalid/tool-{{{{ platforms[{fact}] | default({fact}) }}}}.tgz"
        dest: "/tmp/example-{{{{ platforms[{fact}] | default('other') }}}}.tgz"
    - unarchive:
        src: "/tmp/example-{{{{ platforms[{fact}] | default('other') }}}}.tgz"
        dest: /srv
        remote_src: true
    - file:
        path: "/tmp/example-{{{{ platforms[{fact}] | default('other') }}}}.tgz"
        state: absent
"#
        );
        let (dir, status, scenario, report) = convert_text(&format!("arch-lookup-{i}"), &play);
        assert_eq!(status, 0, "{fact}\n{report}\n{scenario}");
        for key in ["aarch64", "amd", "X86_64", "empty"] {
            assert!(scenario.contains(&format!("{key}:")), "{scenario}");
        }
        assert!(
            scenario.contains("[system.machine] ?? system.machine"),
            "{scenario}"
        );
        assert!(
            scenario.contains("[system.machine] ?? \"other\""),
            "{scenario}"
        );
        assert_eq!(
            scenario.matches("[system.machine]").count(),
            5,
            "{scenario}"
        );
        assert!(scenario.contains("platforms[\"arm.v7\"]"), "{scenario}");
        assert!(!report.contains("order of their keys"), "{report}");
        for entry in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
            assert_eq!(code, 0, "{entry}\n{log}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn an_architecture_lookup_does_not_nest_a_branch_per_key() {
    let names = (0..150)
        .map(|i| format!("arch{i}: value{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let play = format!(
        "- hosts: all\n  vars:\n    platforms: {{{names}}}\n  tasks:\n    - debug:\n        msg: \"{{{{ platforms[ansible_architecture] | default(ansible_architecture) }}}}\"\n"
    );
    let (dir, status, scenario, report) = convert_text("arch-many", &play);
    assert_eq!(status, 0, "{report}");
    assert!(scenario.contains("arch149:"), "{scenario}");
    assert_eq!(
        scenario.matches("[system.machine]").count(),
        1,
        "{scenario}"
    );
    let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
    assert_eq!(code, 0, "{log}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ambiguous_machine_lookups_are_reported() {
    for (i, (vars, expression)) in [
        (
            "platforms: {aarch64: arm64}",
            "platforms[ansible_architecture]",
        ),
        (
            "platforms: {7: seven, aarch64: arm64}",
            "platforms[ansible_machine] | default('other')",
        ),
        (
            "platforms: {aarch64: arm64, other: 2}",
            "platforms[ansible_machine] | default('other')",
        ),
        (
            "platforms: {aarch64: arm64}, ansible_architecture: fake",
            "platforms[ansible_architecture] | default('other')",
        ),
        (
            "platforms: {aarch64: arm64}, ansible_facts: {machine: fake}",
            "platforms[ansible_facts.machine] | default('other')",
        ),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  vars: {{{vars}}}\n  tasks:\n    - debug:\n        msg: \"{{{{ {expression} }}}}\"\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("arch-refused-{i}"), &play);
        assert_eq!(status, 1, "{report}\n{scenario}");
        assert!(report.contains("not converted:"), "{report}");
        assert!(scenario.contains("fail "), "{scenario}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(code, 3, "{log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn invalid_constant_arithmetic_stops_at_the_task() {
    let large = ["1000000000000000.0"; 21].join(" * ");
    for (i, (expr, reason)) in [
        ("2 * -9223372036854775807", "outside the range of int"),
        ("9223372036854775807 + 1", "outside the range of int"),
        ("-9223372036854775808 - 1", "outside the range of int"),
        ("-(1 - 9223372036854775807 - 2)", "outside the range of int"),
        ("9223372036854775806 + (3 - 1)", "outside the range of int"),
        (
            "[0, 9223372036854775807][1] + 1",
            "outside the range of int",
        ),
        ("(9223372036854775807 + 1) - 1", "outside the range of int"),
        (
            "amount * (9223372036854775807 + 1)",
            "outside the range of int",
        ),
        (
            "([1, 2] | length) + 9223372036854775807",
            "outside the range of int",
        ),
        (
            "1 if enabled else 9223372036854775807 + 1",
            "outside the range of int",
        ),
        ("(0 or 9223372036854775807) + 1", "outside the range of int"),
        ("(42 / 0) if enabled else 0.0", "division by zero"),
        (
            "('9223372036854775807' | int) + 1",
            "outside the range of int",
        ),
        (
            "'%d' | format(2 * -9223372036854775807)",
            "outside the range of int",
        ),
        (
            "(-9223372036854775808 / -1) | int",
            "outside the range of int",
        ),
        ("42 / (2 - 2)", "division by zero"),
        ("(42 / 0) | int", "division by zero"),
        ("(42 / 2) / 0.0", "division by zero"),
        (&large, "outside the range of float"),
        (
            "'9223372036854775808' | int",
            "cannot be parsed or converted",
        ),
        ("9223372036854775807 / -1", "cannot be parsed or converted"),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!(
            "- hosts: localhost\n  gather_facts: false\n  tasks:\n    - debug: {{msg: before}}\n    - debug:\n        msg: \"{{{{ {expr} }}}}\"\n    - debug: {{msg: after}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("arithmetic-{i}"), &source);
        assert_eq!(status, 1, "{expr}: {report}\n{scenario}");
        assert_eq!(report.matches(": not converted: ").count(), 1, "{report}");
        assert!(!report.contains("9223372036854775"), "{report}");
        assert!(
            report.contains("a.yml:5: not converted: ") && report.contains(reason),
            "{report}"
        );
        let (before, after) = scenario
            .split_once("fail \"Not converted:")
            .expect("a stop");
        assert!(
            before.contains("message \"before\"") && after.contains("message \"after\""),
            "{scenario}"
        );
        for (input, want) in [("a.yml", 3), ("out/a.rcl", 0)] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", input]);
            assert_eq!(code, want, "{expr}: {log}\n{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn valid_arithmetic_keeps_its_order_and_bounds() {
    let source = r#"- hosts: localhost
  gather_facts: false
  tasks:
    - debug: {msg: "{{ 2 * -4611686018427387904 }}"}
    - debug: {msg: "{{ 9223372036854775806 + (2 - 1) }}"}
    - debug: {msg: "{{ 1 - (2 - (3 - 4)) }}"}
    - debug: {msg: "{{ (24 / 2) | int }}"}
    - debug: {msg: "{{ 1.0 / 2.0 }}"}
    - debug: {msg: "{{ 1 if true else 9223372036854775807 + 1 }}"}
    - debug: {msg: "{{ 1 if 1 == 1 else 9223372036854775807 + 1 }}"}
    - debug: {msg: "{{ 1 if 'x' == 'x' else 9223372036854775807 + 1 }}"}
    - debug: {msg: "{{ false and (9223372036854775807 + 1 == 0) }}"}
    - debug: {msg: "{{ true or (1 / 0 == 0.0) }}"}
    - debug: {msg: "{{ false and (9223372036854775807 + 1) or 42 }}"}
    - debug: {msg: kept}
      when: true or (1 / 0 == 0.0)
    - debug: {msg: skipped}
      when: false and (9223372036854775807 + 1 == 0)
    - debug: {msg: "{{ 1 / 0 if 2 < 1 else 0.0 }}"}
    - debug: {msg: "{{ 1 / 9223372036854775807 }}"}
    - debug: {msg: "{{ amount * 2 }}"}
"#;
    let (dir, status, scenario, report) = convert_text("arithmetic-valid", source);
    assert_eq!(status, 0, "{report}\n{scenario}");
    for text in [
        "2 * -4611686018427387904",
        "1 - (2 - (3 - 4))",
        "amount * 2",
    ] {
        assert!(scenario.contains(text), "{text}: {scenario}");
    }
    for input in ["a.yml", "out/a.rcl"] {
        let (code, log) = runcil(&dir, &["check", "--os", "linux", input]);
        assert_eq!(code, 0, "{log}\n{scenario}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_request_needs_an_address_of_http() {
    for (i, (address, scheme)) in [
        ("http://example.com/a", None),
        ("HTTPS://example.com/a", None),
        ("https://example.com/{{ name }}", None),
        ("{{ mirror }}/a", None),
        ("{{ ansible_facts.hostname }}/a", None),
        ("file:///srv/a", Some("file")),
        ("File:///srv/{{ name }}", Some("file")),
        ("ftp://example.com/a", Some("ftp")),
        ("{{ share }}/a", Some("file")),
        (
            "{{ share if ansible_facts.hostname == 'a' else mirror }}/a",
            None,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        for task in ["get_url: {dest: /srv/a, force: true, ", "uri: {"] {
            let play = format!(
                "- hosts: all\n  gather_facts: true\n  vars: {{name: a, mirror: 'https://example.com', share: 'file:///secret-place'}}\n  tasks:\n    - {task}url: \"{address}\"}}\n"
            );
            let (dir, code, scenario, report) = convert_text(&format!("scheme-{i}"), &play);
            assert_eq!(
                code,
                i32::from(scheme.is_some()),
                "{play}\n{report}\n{scenario}"
            );
            if let Some(scheme) = scheme {
                let why = format!("an address with the scheme {scheme} is not converted");
                assert!(report.contains(&why), "{play}\n{report}");
                assert!(!report.contains("secret-place"), "{report}");
            }
            let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
            assert_eq!(code, if scheme.is_some() { 3 } else { 0 }, "{play}\n{log}");
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn a_download_says_what_happens_to_an_edited_file() {
    let sum = "checksum: 'sha256:bf664cf84f00f6ed76164c8457fdeaf8e4dee547226e9ffcf8274e2d2246fed9'";
    let header = r#""Cache-Control": "no-cache""#;
    let replaces = "a download without a checksum fetches the file on every run";
    for (i, (options, status, has, lacks)) in [
        ("", 0, vec![replaces], vec![header]),
        (sum, 0, vec!["sha256: "], vec![header, replaces]),
        ("force: true", 0, vec![header], vec!["sha256: ", replaces]),
        ("force: yes, mode: '0600'", 0, vec![header], vec![replaces]),
        (
            &format!("force: true, {sum}"),
            0,
            vec![
                header,
                "sha256: ",
                "only if the file on the machine differs",
            ],
            vec![replaces],
        ),
        (
            &format!("force: false, {sum}"),
            0,
            vec!["sha256: "],
            vec![header, replaces],
        ),
        (
            "force: false",
            1,
            vec!["not converted: force: false without a checksum"],
            vec!["net.download \""],
        ),
        (
            "force: '{{ again }}'",
            1,
            vec!["not converted:"],
            vec!["net.download \""],
        ),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - get_url: {{url: 'https://example.com/tool', dest: /srv/tool, {options}}}\n"
        );
        let (dir, code, scenario, report) = convert_text(&format!("download-{i}"), &play);
        assert_eq!(code, *status, "{options}: {report}\n{scenario}");
        let steps: String = scenario
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        let all = format!("{steps}\n{report}");
        for text in has {
            assert!(all.contains(text), "{options}: {text}\n{all}");
        }
        for text in lacks {
            assert!(!all.contains(text), "{options}: {text}\n{all}");
        }
        let (direct, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(direct, if *status == 0 { 0 } else { 3 }, "{options}: {log}");
        if *status == 0 {
            let (exported, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
            assert_eq!(exported, 0, "{options}: {log}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn record_modes_read_the_original_text_and_validate_the_permissions() {
    let book = r#"- hosts: all
  vars:
    rights: {file: "0640", directory: "02750", owner: "u=rw,g=,o="}
  tasks:
    - file: {state: directory, path: /srv/app, mode: "{{ rights.directory }}"}
    - copy: {dest: /srv/app/info, content: "{{ rights.file }}", mode: "{{ rights.file }}"}
    - copy: {dest: /srv/app/other, content: fixed}
      args: {mode: "{{ rights.owner }}"}
"#;
    let (dir, status, scenario, report) = convert_text("record-modes", book);
    assert_eq!(status, 0, "{report}");
    for expected in [
        "fullMode: ",
        "0o2750",
        "0o640",
        "0o600",
        "content: rights.file",
        "file: \"0640\"",
    ] {
        assert!(scenario.contains(expected), "{expected}\n{scenario}");
    }
    for file in ["a.yml", "out/a.rcl"] {
        let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
        assert_eq!(code, 0, "{file}\n{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn record_modes_follow_each_call_of_the_same_role() {
    let book = r#"- hosts: all
  vars:
    rights: {file: '0640'}
  roles:
    - {role: install, folder: blue}
    - {role: install, folder: green, rights: {file: '0600'}}
"#;
    let tasks = r#"- copy:
    dest: "/srv/{{ folder }}"
    content: "{{ rights.file }}"
    mode: "{{ rights.file }}"
"#;
    let dir = layout(
        "record-mode-calls",
        &[("site.yml", book), ("roles/install/tasks/main.yml", tasks)],
    );
    let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "exported"]);
    assert_eq!(code, 0, "{log}");
    for file in ["site.yml", "exported/site.rcl"] {
        let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
        assert_eq!(code, 0, "{file}\n{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn record_modes_share_a_module_when_only_the_path_changes() {
    let mut book = String::from("- hosts: all\n  vars:\n    rights: {file: '0640'}\n  roles:\n");
    for i in 0..66 {
        book.push_str(&format!("    - {{role: install, folder: f{i}}}\n"));
    }
    let tasks = r#"- copy:
    dest: "/srv/{{ folder }}"
    content: "{{ rights.file }}"
    mode: "{{ rights.file }}"
"#;
    let dir = layout(
        "record-mode-reuse",
        &[("site.yml", &book), ("roles/install/tasks/main.yml", tasks)],
    );
    let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "exported"]);
    assert_eq!(code, 0, "{log}");
    let entry = fs::read_to_string(dir.join("exported/site.rcl")).unwrap();
    assert_eq!(entry.matches("import ").count(), 1, "{entry}");
    assert_eq!(entry.matches("folder: ").count(), 66, "{entry}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn record_modes_refuse_an_unknown_or_unusable_permission() {
    for (i, value) in [
        "u+x",
        "0987",
        "1777",
        "0300",
        "{{ setting }}",
        "{{ setting | default('0600') }}",
    ]
    .iter()
    .enumerate()
    {
        let book = format!(
            "- hosts: all\n  vars:\n    rights: {{file: \"{value}\"}}\n  tasks:\n    - copy: {{content: data, dest: /srv/data, mode: '{{{{ rights.file }}}}'}}\n"
        );
        let (dir, status, scenario, report) =
            convert_text(&format!("record-mode-error-{i}"), &book);
        assert_eq!(status, 1, "{value}\n{scenario}\n{report}");
        assert!(report.contains("not converted:"), "{report}");
        assert!(!scenario.contains("\nfile "), "{scenario}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn numeric_modes_keep_the_yaml_integer_and_report_its_octal_value() {
    for (i, (source, octal, warn)) in [
        ("384", "600", true),
        ("400", "620", true),
        ("420", "644", true),
        ("448", "700", true),
        ("511", "777", true),
        ("1", "1", true),
        ("+400", "620", true),
        ("3_84", "600", true),
        ("0", "0", false),
        ("0400", "400", false),
        ("'400'", "400", false),
        ("\"0644\"", "644", false),
        ("'u=rw,g=,o='", "600", false),
        ("01204", "1204", false),
        ("'1204'", "1204", false),
    ]
    .iter()
    .enumerate()
    {
        let book = format!(
            "- hosts: all\n  tasks:\n    - file: {{path: /srv/state, state: directory, mode: {source}}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("decimal-{i}"), &book);
        assert_eq!(status, 0, "{book}\n{report}");
        assert!(
            scenario.contains(&format!("fullMode: 0o{octal}\n")),
            "{scenario}"
        );
        assert_eq!(report.contains("numeric mode"), *warn, "{report}");
        if *warn {
            assert!(
                report.contains(&format!("numeric mode {source} means 0o{octal}")),
                "{report}"
            );
        }
        for file in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
            assert_eq!(code, 0, "{file}\n{log}");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn numeric_modes_cannot_grant_special_bits_implicitly() {
    for (i, (source, reason)) in [
        ("512", "0o1000"),
        ("600", "0o1130"),
        ("644", "0o1204"),
        ("755", "0o1363"),
        ("4095", "0o7777"),
        ("4096", "outside 0o0 to 0o7777"),
        ("-1", "outside 0o0 to 0o7777"),
        ("'384'", "is not converted"),
    ]
    .iter()
    .enumerate()
    {
        let book = format!(
            "- hosts: all\n  tasks:\n    - file: {{path: /srv/state, state: directory, mode: {source}}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("special-{i}"), &book);
        assert_eq!(status, 1, "{book}\n{report}");
        assert!(report.contains(reason), "{source}\n{report}");
        assert!(!scenario.contains("fullMode:"), "{scenario}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(code, 3, "{log}");
        assert!(log.contains(reason), "{log}");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn failure_conditions_follow_the_task_scope() {
    for (name, vars, task, expected) in [
        (
            "task",
            "",
            "command: sample\n      ignore_errors: '{{ tolerant }}'",
            "allowFail: tolerant",
        ),
        (
            "binding",
            "  vars: {tolerant: false}\n",
            "command: sample\n      ignore_errors: '{{ tolerant }}'",
            "allowFail: tolerant",
        ),
        (
            "local",
            "  ignore_errors: '{{ tolerant }}'\n",
            "command: sample\n      vars: {tolerant: true}",
            "allowFail: true",
        ),
        (
            "override",
            "  ignore_errors: '{{ tolerant }}'\n",
            "command: sample\n      ignore_errors: false",
            "",
        ),
        (
            "nested",
            "  ignore_errors: '{{ tolerant }}'\n",
            "block:\n        - command: sample\n      ignore_errors: '{{ bypass }}'",
            "allowFail: bypass",
        ),
        (
            "negation",
            "",
            "command: sample\n      ignore_errors: '{{ not tolerant }}'",
            "allowFail: not tolerant",
        ),
        (
            "compound",
            "",
            "command: sample\n      ignore_errors: '{{ tolerant or ansible_check_mode }}'",
            "allowFail: tolerant or run.dryRun",
        ),
        (
            "failed",
            "  ignore_errors: '{{ tolerant }}'\n",
            "command: sample\n      failed_when: false",
            "allowFail: true",
        ),
        (
            "partial",
            "",
            "command: sample\n      when: ready\n      ignore_errors: '{{ tolerant }}'",
            "allowFail: tolerant",
        ),
        (
            "logical",
            "",
            "command: sample\n      ignore_errors: '{{ tolerate | bool }}'",
            "allowFail: tolerate",
        ),
        (
            "blocklocal",
            "  vars: {tolerant: false}\n",
            "block:\n        - command: sample\n          vars: {tolerant: true}\n      ignore_errors: '{{ tolerant }}'",
            "allowFail: true",
        ),
    ] {
        let play = format!("- hosts: all\n  gather_facts: false\n{vars}  tasks:\n    - {task}\n");
        let (dir, status, scenario, report) = convert_text(&format!("tolerated-{name}"), &play);
        assert_eq!(status, 0, "{name}: {report}");
        let policies: Vec<_> = scenario
            .lines()
            .map(str::trim)
            .filter(|line| line.starts_with("allowFail:"))
            .collect();
        assert_eq!(policies.join("\n"), expected, "{name}: {scenario}");
        if matches!(name, "override" | "nested" | "local") {
            assert!(!scenario.contains("param tolerant:"), "{scenario}");
        }
        for file in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
            assert_eq!(code, 0, "{name}: {log}\n{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_notified_loop_keeps_the_play_facts_and_hides_both_invocations() {
    let source = r#"- hosts: localhost
  connection: local
  gather_facts: true
  tasks:
    - name: Keep host information in order
      copy:
        dest: "{{ out }}/{{ item.name }}"
        content: "{{ item.data }}"
        mode: '0600'
      loop:
        - {name: machine, data: "{{ ansible_hostname }}"}
        - {name: family, data: "{{ ansible_system }}"}
      notify: refresh
      no_log: true
  handlers:
    - name: refresh
      copy:
        dest: "{{ out }}/recorded"
        content: 'yes'
        mode: '0600'
"#;
    let (dir, status, scenario, report) = convert_text("notify-host", source);
    assert_eq!(status, 0, "{report}\n{scenario}");
    assert_eq!(scenario.matches("facts as system").count(), 1);
    assert!(scenario.contains("param system: HostFacts"), "{scenario}");
    assert!(scenario.contains("system: system.output"), "{scenario}");
    assert_eq!(scenario.matches("sensitive: true").count(), 2, "{scenario}");
    assert_eq!(scenario.matches("notify: refresh").count(), 1);
    for input in ["a.yml", "out/a.rcl"] {
        let (code, log) = runcil(&dir, &["check", "--os", "linux", input]);
        assert_eq!(code, 0, "{log}\n{scenario}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_notified_loop_cannot_lose_its_result_or_capture_another_task() {
    for (name, flags, reason) in [
        ("result", "register: records", "without register"),
        ("suppress", "failed_when: false", "without register"),
        ("prior", "when: earlier.rc == 0", "the input earlier"),
    ] {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - command: inspect\n      register: earlier\n    - command: sample\n      loop: [one, two]\n      notify: reload\n      {flags}\n  handlers:\n    - name: reload\n      command: apply\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("notify-{name}"), &play);
        assert_eq!(status, 1, "{name}: {report}\n{scenario}");
        assert!(report.contains(reason), "{name}: {report}");
        assert!(
            !scenario.contains("operation runItems:")
                && !scenario.lines().any(|line| line.trim() == "notify: reload")
        );
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(code, 3, "{name}: {log}");
        assert!(log.contains(reason), "{name}: {log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn failure_conditions_cannot_be_dropped_or_guessed() {
    for (name, vars, task, reason) in [
        (
            "invalid",
            "  vars: {tolerant: maybe}\n",
            "command: sample\n      ignore_errors: '{{ tolerant }}'",
            "not a Boolean",
        ),
        (
            "unsupported",
            "",
            "command: sample\n      ignore_errors: '{{ tolerant | imaginary }}'",
            "filter imaginary",
        ),
        (
            "list",
            "",
            "command: sample\n      ignore_errors: [true]",
            "a Boolean is expected",
        ),
        (
            "ignored_setfact",
            "",
            "set_fact: {x: 1}\n      ignore_errors: '{{ tolerant | imaginary }}'",
            "set_fact with ignore_errors",
        ),
        (
            "setfact",
            "  ignore_errors: '{{ tolerant }}'\n",
            "set_fact: {x: 1}",
            "set_fact with ignore_errors",
        ),
        (
            "loop",
            "",
            "command: sample\n      loop: [true, false]\n      ignore_errors: '{{ item }}'",
            "loop with a conditional ignore_errors",
        ),
        (
            "indexed_value",
            "  vars: {choices: [true, false]}\n",
            "command: sample\n      loop: '{{ range(choices | length) | list }}'\n      ignore_errors: '{{ choices[item] }}'",
            "loop with a conditional ignore_errors",
        ),
        (
            "indexed_position",
            "  vars: {choices: [true, false]}\n",
            "command: sample\n      loop: '{{ range(choices | length) | list }}'\n      ignore_errors: '{{ item == 1 }}'",
            "loop with a conditional ignore_errors",
        ),
        (
            "role",
            "",
            "include_role: {name: service}\n      ignore_errors: '{{ tolerant }}'",
            "ignore_errors on include_role",
        ),
        (
            "required",
            "",
            "apt: {name: worker, update_cache: true}\n      ignore_errors: '{{ tolerant }}'",
            "required steps cannot override failures",
        ),
    ] {
        let play = format!("- hosts: all\n  gather_facts: false\n{vars}  tasks:\n    - {task}\n");
        let (dir, status, scenario, report) = convert_text(&format!("tolerated-{name}"), &play);
        assert_eq!(status, 1, "{name}: {report}\n{scenario}");
        assert!(report.contains(reason), "{name}: {report}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(code, 3, "{name}: {log}");
        assert!(log.contains(reason), "{name}: {log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn urlencode_keeps_text_paths_separate_from_query_parameters() {
    let source = r#"- hosts: all
  vars:
    release: 'dir/a+b ?'
  tasks:
    - debug: {msg: "{{ release | urlencode }}"}
"#;
    let (dir, status, scenario, report) = convert_text("url-path", source);
    assert_eq!(status, 0, "{report}");
    assert!(scenario.contains("escape.url("), "{scenario}");
    for file in ["a.yml", "out/a.rcl"] {
        let (code, output) = runcil(&dir, &["check", "--os", "linux", file]);
        assert_eq!(code, 0, "{output}");
    }
    let _ = fs::remove_dir_all(&dir);
    for value in ["{key: x}", "[[key, x]]", "[x, y]"] {
        let input = source.replace("'dir/a+b ?'", value);
        let (dir, status, _, report) = convert_text("url-query", &input);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(status, 1, "{report}");
    }
    let hidden = source
        .replace(
            "    - debug",
            "    - command: echo sentinel\n      no_log: true\n      register: result\n    - debug",
        )
        .replace("release |", "result.stdout |");
    let (dir, status, _, report) = convert_text("url-hidden", &hidden);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(status, 1, "{report}");
    assert!(!report.contains("sentinel"), "{report}");
}

#[test]
fn a_long_path_does_not_exhaust_the_nesting_limit() {
    let parts = ["part"; 64].join(", ");
    let play = format!(
        "- hosts: all\n  tasks:\n    - debug: {{msg: \"{{{{ [{parts}] | path_join }}}}\"}}\n"
    );
    let (dir, status, _, report) = convert_text("long-path", &play);
    assert_eq!(status, 0, "{report}");
    let (status, report) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(status, 0, "{report}");
}

#[test]
fn postgres_session_is_carried_by_every_operation() {
    for (i, (task, copies)) in [
        ("postgresql_user: {name: worker, login_db: tenant}", 1),
        (
            "postgresql_user: {name: worker, db: tenant, password: sample}",
            2,
        ),
        ("postgresql_db: {name: reports, maintenance_db: tenant}", 1),
        (
            "postgresql_db: {name: reports, maintenance_db: tenant, state: absent}",
            1,
        ),
        ("postgresql_user: {name: worker}", 0),
        ("postgresql_db: {name: reports}", 0),
    ]
    .iter()
    .enumerate()
    {
        let book = format!("- hosts: all\n  tasks:\n    - {task}\n");
        let (dir, code, scenario, report) = convert_text(&format!("postgres-session-{i}"), &book);
        assert_eq!(code, 0, "{task}\n{report}");
        assert_eq!(
            scenario.matches("adminDatabase: \"tenant\"").count(),
            *copies,
            "{scenario}"
        );
        if *copies == 0 {
            assert!(!scenario.contains("adminDatabase:"), "{scenario}");
        }
        for file in ["a.yml", "out/a.rcl"] {
            let (status, log) = runcil(&dir, &["check", "--os", "linux", file]);
            assert_eq!(status, 0, "{task}\n{log}");
        }
        let _ = fs::remove_dir_all(&dir);
    }
    for (i,task) in [
        "postgresql_user: {name: worker, login_db: ''}",
        "postgresql_user: {name: worker, login_db: a, db: b}",
        "postgresql_db: {name: reports, maintenance_db: ''}",
        "postgresql_db: {name: reports, maintenance_db: [a, b]}",
        "postgresql_db: {name: reports, maintenance_db: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa}",
    ].iter().enumerate() {
        let book=format!("- hosts: all\n  tasks:\n    - {task}\n");
        let (dir,code,scenario,report)=convert_text(&format!("pg-session-refuse-{i}"),&book);
        let (direct,log)=runcil(&dir,&["check","--os","linux","a.yml"]);
        let _=fs::remove_dir_all(&dir);
        assert_eq!(code,1,"{report}\n{scenario}");
        assert_eq!(direct,3,"{log}");
    }
}

#[test]
fn postgres_connect_names_one_database_and_role() {
    for (i,(task,want)) in [
        ("community.postgresql.postgresql_privs: {login_db: '{{ catalog }}', roles: '{{ reader }}', type: database, privs: CONNECT}", "postgres.connect catalog:\n    grantee: reader\n    adminDatabase: catalog\n    user: \"postgres\""),
        ("postgresql_privs: {database: shop, roles: 'Night Crew', type: database, privs: connect, state: present}", "postgres.connect \"shop\":\n    grantee: \"Night Crew\"\n    adminDatabase: \"shop\""),
        ("postgresql_privs: {db: shop, role: reader, type: database, priv: CONNECT, login_user: admin, login_unix_socket: /srv/pg, login_port: 5433}", "host: \"/srv/pg\"\n    port: 5433\n    user: \"admin\""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, objs: shop}", "postgres.connect \"shop\""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, state: absent}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, grant_option: false}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, objs: other}", "postgres.connect \"other\":\n    grantee: \"reader\"\n    adminDatabase: \"shop\""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, objs: ALL_IN_SCHEMA}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, objs: 'other,shop'}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, objs: '{{ other }}'}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, session_role: owner}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, login_password: password}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: 'CONNECT,CREATE'}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: '{{ rights }}'}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, privs: CONNECT}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: schema, privs: CONNECT}", ""),
        ("postgresql_privs: {login_db: shop, type: database, privs: CONNECT}", ""),
        ("postgresql_privs: {roles: reader, type: database, privs: CONNECT}", ""),
        ("postgresql_privs: {login_db: shop, roles: 'reader,writer', type: database, privs: CONNECT}", ""),
        ("postgresql_privs: {login_db: 'shop,other', roles: reader, type: database, privs: CONNECT}", ""),
        ("postgresql_privs: {login_db: shop, roles: Public, type: database, privs: CONNECT}", ""),
        ("postgresql_privs: {login_db: shop, roles: CURRENT_USER, type: database, privs: CONNECT}", ""),
        ("{postgresql_privs: {login_db: shop, roles: '{{ item }}', type: database, privs: CONNECT}, loop: [web, app]}", "postgres.connect \"shop\":\n    each: item in [\"web\", \"app\"]"),
        ("{postgresql_privs: {login_db: shop, roles: '{{ item }}', type: database, privs: CONNECT}, loop: [web, PUBLIC]}", ""),
        ("{postgresql_privs: {login_db: shop, roles: '{{ item.to }}', type: database, privs: CONNECT}, loop: [{to: web}, {to: public}]}", ""),
        ("{postgresql_privs: {login_db: shop, roles: '{{ item }}', type: database, privs: CONNECT}, loop: [web, 'a,b']}", ""),
        ("{postgresql_privs: {login_db: '{{ item }}', roles: web, type: database, privs: CONNECT}, loop: [shop, '']}", ""),
        ("{postgresql_privs: {login_db: shop, roles: '{{ who }}', type: database, privs: CONNECT}, vars: {who: PUBLIC}}", ""),
        ("{postgresql_privs: {login_db: shop, roles: '{{ item.key }}', type: database, privs: CONNECT}, with_dict: {web: 1, PUBLIC: 2}}", ""),
        ("{postgresql_privs: {login_db: shop, roles: '{{ item }}', type: database, privs: CONNECT}, loop: [web, PUBLIC], when: item | upper != 'PUBLIC'}", "grantee: item"),
        ("{postgresql_privs: {login_db: shop, roles: '{{ item.to }}', type: database, privs: CONNECT}, loop: [{to: web, go: true}, {to: PUBLIC, go: true}], when: item.go}", ""),
        ("{postgresql_user: {name: '{{ replica }}'}, vars: {replica: ''}, when: replica | length > 0}", "postgres.role"),
        ("{postgresql_db: {name: '{{ item.name }}'}, loop: [{name: web}, {name: ''}], when: item.name != ''}", "postgres.database item.name"),
        ("{postgresql_user: {name: '{{ item }}'}, loop: [web, '']}", ""),
        ("{postgresql_db: {name: '{{ item }}'}, loop: [web, '']}", ""),
        ("{postgresql_db: {name: shop, owner: '{{ item }}'}, loop: [web, '']}", ""),
        ("postgresql_privs: {login_db: shop, roles: '', type: database, privs: CONNECT}", ""),
        ("postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT, extra: true}", ""),
        ("other.collection.postgresql_privs: {login_db: shop, roles: reader, type: database, privs: CONNECT}", ""),
    ].iter().enumerate() {
        let play=format!("- hosts: all\n  gather_facts: false\n  tasks:\n    - {task}\n");
        let (dir,code,scenario,report)=convert_text(&format!("pg-grant-{i}"),&play);
        assert_eq!(code,i32::from(want.is_empty()),"{task}: {report}\n{scenario}");
        if want.is_empty() {
            assert!(report.contains("not converted:"),"{report}");
            assert!(!scenario.contains("\npostgres."),"{scenario}");
        } else {
            assert!(scenario.contains(want),"{task}: {scenario}");
            for entry in ["a.yml","out/a.rcl"] {
                let (code,log)=runcil(&dir,&["check","--os","linux",entry]);
                assert_eq!(code,0,"{entry}: {log}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn registered_files_have_one_result_and_keep_per_item_uses_explicit() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("file-results-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("files")).unwrap();
    for file in ["left", "right"] {
        fs::write(dir.join("files").join(file), file).unwrap();
    }
    let play = r#"- hosts: all
  tasks:
    - copy:
        src: "{{ item }}"
        dest: "/srv/{{ item }}"
      loop: [left, right]
      register: written
    - systemd:
        daemon_reload: "{{ written.changed }}"
"#;
    fs::write(dir.join("site.yml"), play).unwrap();
    let (status, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
    assert_eq!(status, 0, "{report}");
    let scenario = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
    assert!(
        scenario.contains("written.changed == true or written_2.changed == true"),
        "{scenario}"
    );
    let (status, report) = runcil(&dir, &["check", "--os", "linux", "out/site.rcl"]);
    assert_eq!(status, 0, "{report}");
    for other in [
        play.replace("written.changed", "written.results[0].changed"),
        play.replace(
            "register: written",
            "register: written\n      ignore_errors: true",
        ),
        play.replace(
            "register: written",
            "register: written\n      when: written.changed",
        ),
        play.replace("loop: [left, right]", "loop: [left, missing]"),
        play.replace("loop: [left, right]", "loop: '{{ names }}'"),
    ] {
        fs::write(dir.join("site.yml"), &other).unwrap();
        let (status, report) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
        assert_eq!(status, 3, "{other}\n{report}");
        assert!(report.contains("RCL2110"), "{other}\n{report}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn many_path_choices_still_expose_relative_names() {
    let parts = (0..32)
        .map(|n| format!("('a' if flag_{n} else 'b')"))
        .collect::<Vec<_>>()
        .join(", ");
    for (root, status) in [("/srv", 0), ("dir", 1)] {
        let play = format!(
            "- hosts: all\n  tasks:\n    - file: {{path: \"{{{{ ['{root}', {parts}] | path_join }}}}\", state: touch}}\n"
        );
        let (dir, got, _, report) = convert_text("path-choices", &play);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(got, status, "{report}");
        if got == 1 {
            assert!(report.contains("the relative path dir/"), "{report}");
        }
    }
}

#[test]
fn registered_loops_project_only_complete_public_fields() {
    let files = "stat: {path: '/tmp/{{ item }}'}";
    let command = "command: {argv: [echo, '{{ item }}']}";
    for (i, (task, controls, expression, expected)) in [
        (
            files,
            "",
            "probes.results | map(attribute='stat.exists') | list",
            ".output has value",
        ),
        (
            files,
            "loop_control: {loop_var: part}",
            "probes['results'] | map(attribute='stat.exists') | list",
            ".output has value",
        ),
        (
            command,
            "",
            "probes.results | map(attribute='stdout') | list",
            ".text ?? \"\"",
        ),
        (
            command,
            "",
            "probes['results'] | map(attribute='rc') | list",
            ".exitCode ?? 0",
        ),
        (
            "shell: 'echo {{ item }}'",
            "changed_when: false",
            "probes.results | map(attribute='stdout') | list",
            ".text ?? \"\"",
        ),
        (
            files,
            "when: item != 'second'",
            "probes.results | map(attribute='stat.exists') | list",
            "",
        ),
        (
            files,
            "ignore_errors: true",
            "probes.results | map(attribute='stat.exists') | list",
            "",
        ),
        (
            files,
            "no_log: true",
            "probes.results | map(attribute='stat.exists') | list",
            "",
        ),
        (
            files,
            "",
            "probes.results | map(attribute='stat.path') | list",
            "",
        ),
        (
            files,
            "",
            "probes.results | map(attribute='stdout') | list",
            "",
        ),
        (
            files,
            "",
            "probes.results | map(attribute='stat.exists', default=true) | list",
            "",
        ),
        (files, "", "probes.results", ""),
        (
            command,
            "when: enabled",
            "probes.results | map(attribute='stdout') | list",
            "",
        ),
        (
            command,
            "failed_when: false",
            "probes.results | map(attribute='rc') | list",
            "",
        ),
        (
            command,
            "ignore_errors: true",
            "probes.results | map(attribute='stdout') | list",
            "",
        ),
        (
            command,
            "no_log: true",
            "probes.results | map(attribute='stdout') | list",
            "",
        ),
        (
            command,
            "",
            "probes.results | map(attribute='stat.exists') | list",
            "",
        ),
        (
            command,
            "",
            "probes.results | map(attribute=field) | list",
            "",
        ),
        (
            command,
            "",
            "probes.results | map(attribute='item') | list",
            "",
        ),
        (
            "command: {cmd: echo, creates: /tmp/item}",
            "",
            "probes.results | map(attribute='stdout') | list",
            "",
        ),
    ]
    .iter()
    .enumerate()
    {
        let task = if controls.starts_with("loop_control:") {
            task.replace("{{ item }}", "{{ part }}")
        } else {
            (*task).to_owned()
        };
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - {task}\n      loop: [first, second]\n      register: probes\n      {controls}\n    - copy:\n        dest: /tmp/observed\n        content: \"{{{{ {expression} | to_json }}}}\"\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("result-fields-{i}"), &play);
        let (direct, text) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        let error = expected.is_empty();
        assert_eq!(status, i32::from(error), "{i} {report}\n{scenario}");
        if error {
            assert_eq!(direct, 3, "{i} {text}");
            assert!(report.contains("not converted:"), "{i} {report}");
            assert!(!scenario.contains("content: json."), "{i} {scenario}");
        } else {
            assert_eq!(direct, 0, "{i} {text}");
            assert!(scenario.contains(*expected), "{i} {scenario}");
            assert!(scenario.contains("in probes.iterations"), "{i} {scenario}");
            let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
            assert_eq!(code, 0, "{i} {log}\n{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn stat_reads_linux_fields_only_for_the_requested_result() {
    for (i, (test, ok, linux)) in [
        ("probe.stat.issock | default(false)", true, true),
        ("probe.stat.exists and probe.stat.uid == 12", true, true),
        (
            "probe.stat.issock and probe.stat.gid == 15 and probe.stat.mode == '0660'",
            true,
            true,
        ),
        (
            "probe.stat.exists and probe.stat.mode == '0600'",
            true,
            false,
        ),
        ("probe.stat.exists and probe.stat.isdir", true, false),
        ("probe.stat.uid == 12", false, true),
        ("probe.stat.gid == 12", false, true),
        ("probe.stat.checksum == '1234'", false, false),
    ]
    .into_iter()
    .enumerate()
    {
        let play = format!(
            r#"- hosts: all
  gather_facts: false
  tasks:
    - stat: {{ path: /srv/first }}
      register: other
    - stat: {{ path: /srv/second }}
      register: probe
    - assert:
        that:
          - other.stat.exists
          - {test}
"#
        );
        let (dir, code, scenario, report) = convert_text(&format!("linux-stat-{i}"), &play);
        assert_eq!(code, if ok { 0 } else { 1 }, "{test}: {report}");
        assert_eq!(
            scenario.matches("exec.read").count(),
            usize::from(linux),
            "{scenario}"
        );
        if linux {
            assert!(scenario.contains("probe.output.path"), "{scenario}");
            assert!(report.contains("GNU stat"), "{report}");
        }
        let (status, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
        assert_eq!(status, 0, "{test}: {log}\n{scenario}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn the_values_of_a_role_map_can_be_records() {
    for (i, keyword) in ["loop: '{{ apps | dict2items }}'", "with_dict: '{{ apps }}'"]
        .iter()
        .enumerate()
    {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("record-items-{i}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("app/tasks")).unwrap();
        fs::create_dir_all(dir.join("app/defaults")).unwrap();
        fs::write(dir.join("app/defaults/main.yml"), "apps: {}\n").unwrap();
        fs::write(
            dir.join("app/tasks/main.yml"),
            format!(
                "- copy:\n    dest: '/srv/{{{{ item.key }}}}'\n    content: '{{{{ item.value.color }}}} {{{{ item.value.region }}}}'\n  {keyword}\n"
            ),
        )
        .unwrap();
        let (status, report) = runcil(&dir, &["convert", "app", "-o", "out"]);
        assert_eq!(status, 0, "{report}");
        assert!(report.contains("order of their keys"), "{report}");
        let scenario = fs::read_to_string(dir.join("out/app.rcl")).unwrap();
        for part in [
            "param apps: map[",
            "item.key",
            "item.value.color",
            "item.value.region",
        ] {
            assert!(scenario.contains(part), "{scenario}");
        }
        let (status, report) = runcil(&dir, &["check", "--os", "linux", "out/app.rcl"]);
        assert_eq!(status, 0, "{report}\n{scenario}");
        for (apps, valid) in [
            ("{}", true),
            (
                "{web: {color: blue, region: west}, api: {color: green, region: east}}",
                true,
            ),
            ("{web: {color: blue}}", false),
            ("{web: {color: blue, region: west}, api: false}", false),
        ] {
            fs::write(
                dir.join("site.yml"),
                format!("- hosts: all\n  roles:\n    - role: app\n      apps: {apps}\n"),
            )
            .unwrap();
            let (status, report) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
            assert_eq!(status == 0, valid, "{apps}\n{report}");
            if !valid {
                assert!(report.contains("RCL2110"), "{report}");
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn parent_child_loops_keep_the_two_parent_shapes_separate() {
    let source = r#"- hosts: all
  vars:
    services:
      - {name: blue, ports: [80, 80]}
      - {name: empty, ports: []}
      - {name: green}
  tasks:
    - debug:
        msg: "lookup {{ pair.0.name }} {{ pair.1 }} {{ pair.0.ports is defined }}"
      with_subelements: ["{{ services }}", ports, {skip_missing: true}]
      loop_control:
        loop_var: pair
    - debug:
        msg: "filter {{ item[0].name }} {{ item[1] }} {{ item[0].ports is defined }}"
      loop: "{{ services | subelements('ports', skip_missing=True) }}"
"#;
    let (dir, status, scenario, report) = convert_text("two-parents", source);
    assert_eq!(status, 0, "{report}");
    assert!(scenario.contains("each: pair in flatten("), "{scenario}");
    assert!(
        scenario.contains("$(pair.parent.name) $(pair.child) False"),
        "{scenario}"
    );
    assert!(
        scenario.contains("$(item.parent.name) $(item.child)"),
        "{scenario}"
    );
    assert!(scenario.contains(".ports ?? []"), "{scenario}");
    assert!(!scenario.contains("subelements"), "{scenario}");
    let (status, report) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
    assert_eq!(status, 0, "{report}");
}

#[test]
fn parent_child_loops_reject_ambiguous_pairs_and_invalid_lists() {
    let source = r#"- hosts: all
  vars:
    services:
      - {name: blue, ports: [80]}
      - {name: green}
  tasks:
    - debug:
        msg: "{{ item.0.name }} {{ item.1 }}"
      with_subelements: ["{{ services }}", ports, {skip_missing: true}]
"#;
    let lookup = r#"with_subelements: ["{{ services }}", ports, {skip_missing: true}]"#;
    for (i, text) in [
        source.replace(", {skip_missing: true}", ""),
        source.replace("skip_missing: true", "skip: true"),
        source.replace("ports, {", "ports.numbers, {"),
        source.replace("name: green", "name: green, skipped: true"),
        source.replace("item.0.name", "item.parent.name"),
        source.replace("item.1", "item[2]"),
        source.replace("item.1", "item[choice]"),
        source.replace("item.1", "item"),
        source.replace("ports: [80]", "ports: 80"),
        source.replace("ports: [80]", "ports: null"),
        source.replace(lookup, r#"loop: "{{ services | subelements('ports') }}""#),
        source.replace(
            lookup,
            r#"loop: "{{ services | subelements('ports', skip_missing='false') }}""#,
        ),
        source.replace(
            lookup,
            r#"loop: "{{ services | subelements('ports', extra=True) }}""#,
        ),
    ]
    .iter()
    .enumerate()
    {
        let (dir, status, scenario, report) = convert_text(&format!("bad-child-{i}"), text);
        assert_eq!(status, 1, "{text}\n{report}");
        assert!(scenario.contains("fail "), "{text}\n{scenario}");
        assert!(report.contains("not converted:"), "{text}\n{report}");
        let (status, report) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(status, 3, "{text}\n{report}");
        assert!(report.contains("RCL2110"), "{text}\n{report}");
    }
}

#[test]
fn with_dict_binds_the_same_pairs_as_dict2items() {
    let play = r#"- hosts: all
  gather_facts: false
  vars:
    labels: {z: last, a: first}
    vacant: {}
  tasks:
    - debug: {msg: "{{ item.key }}={{ item.value }}"}
      with_dict: "{{ labels }}"
    - debug: {msg: "other {{ pair.key }} {{ pair.value }}"}
      with_dict: "{{ extras }}"
      loop_control: {loop_var: pair}
    - debug: {msg: "{{ item.key }}={{ item.value }}"}
      with_dict: "{{ vacant | default({}) }}"
    - debug: {msg: "{{ item.key }}={{ item.value }}"}
      with_dict: "{{ {'z': 'first', 'a': 'middle', 'z': 'last'} }}"
"#;
    let explicit = play
        .lines()
        .map(|line| {
            if line.contains("with_dict:") {
                line.replace("with_dict:", "loop:")
                    .replace(" }}", " | dict2items }}")
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (_, status, expected, _) = convert_text("dict-items", &explicit);
    assert_eq!(status, 0);
    let (dir, status, scenario, report) = convert_text("dict-loop", play);
    assert_eq!(status, 0, "{report}");
    assert_eq!(scenario, expected);
    assert!(
        scenario.contains(
            r#"each: item in [{key: "z", value: labels.z}, {key: "a", value: labels.a}]"#
        )
    );
    assert!(scenario.contains("param extras: map[string]"));
    assert!(scenario.contains("param vacant: map[string] = {}"));
    assert!(
        scenario.contains(r#"{z: "last", a: "middle"}.z"#),
        "{scenario}"
    );
    assert!(!scenario.contains(r#""first", a: "middle""#));
    assert!(scenario.contains("each: pair in"));
    assert!(report.contains("order of their keys"));
    let (status, report) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
    assert_eq!(status, 0, "{report}");

    for (i, input) in [
        "[a, b]",
        "{a: one}",
        r#""prefix {{ labels }}""#,
        r#""{% if flag %}{{ labels }}{% endif %}""#,
        r#"!unsafe "{{ labels }}""#,
        r#""{{ [1, 2] }}""#,
        r#""{{ {'z': missing, 'z': 'last'} }}""#,
    ]
    .iter()
    .enumerate()
    {
        let text = play.replace("\"{{ labels }}\"", input);
        let (_, status, scenario, report) = convert_text(&format!("dict-bad-{i}"), &text);
        assert_eq!(status, 1, "{text}\n{report}");
        assert!(scenario.contains("fail "), "{text}\n{scenario}");
        assert!(report.contains("not converted:"), "{text}\n{report}");
    }
}

#[test]
fn package_manager_fact_is_observed_once_per_play_on_the_target() {
    let source = r#"- hosts: all
  gather_facts: yes
  vars:
    packageManager: other
    index: "{{ 'deb' if ansible_facts.pkg_mgr == 'apt' else 'rpm' }}"
  tasks:
    - debug: {msg: "{{ ansible_pkg_mgr }}={{ index }} {{ packageManager }}"}
      when: ansible_facts["pkg_mgr"] in ["apt", "dnf", "dnf5", "pacman"]
      tags: [packages]
"#;
    let (dir, status, scenario, report) = convert_text("manager-fact", source);
    assert_eq!(status, 0, "{report}");
    assert_eq!(scenario.matches("exec.read ").count(), 1, "{scenario}");
    assert_eq!(scenario.matches("facts as ").count(), 1, "{scenario}");
    assert!(
        scenario.contains("always") && !scenario.contains("param ansible_pkg_mgr"),
        "{scenario}"
    );
    assert!(
        report.contains("pkg_mgr") && report.contains("Linux"),
        "{report}"
    );
    for file in ["a.yml", "out/a.rcl"] {
        let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
        assert_eq!(code, 0, "{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// A module with a failure about a handler is not for a play without the other
/// handler of this name.
#[test]
fn a_failed_notification_stays_in_its_play() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("failed-notification-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let play = |roles: &str| format!("- hosts: all\n  gather_facts: false\n  roles: [{roles}]\n");
    for (path, text) in [
        ("one.yml", play("u")),
        ("two.yml", play("x, other")),
        ("three.yml", play("x")),
        (
            "roles/u/tasks/main.yml",
            "- copy: {dest: /srv/u, content: u}\n  notify: restart\n".into(),
        ),
        (
            "roles/u/handlers/main.yml",
            "- name: restart\n  command: restart u\n".into(),
        ),
        (
            "roles/x/tasks/main.yml",
            "- include_role: {name: u}\n".into(),
        ),
        ("roles/other/tasks/main.yml", "- command: other\n".into()),
        (
            "roles/other/handlers/main.yml",
            "- name: restart\n  command: restart other\n".into(),
        ),
    ] {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let all = ["convert", "one.yml", "two.yml", "three.yml", "-o", "out"];
    let (code, report) = runcil(&dir, &all);
    assert_eq!(code, 1, "{report}");
    let (code, report) = runcil(&dir, &["check", "--os", "linux", "out/three.rcl"]);
    assert_eq!(code, 0, "{report}");
    let three = tree(&dir.join("out"));
    let text = |name: &str| String::from_utf8(three[name].clone()).unwrap();
    let line = text("three.rcl");
    let module = line
        .lines()
        .find_map(|l| l.strip_prefix("import \"./"))
        .unwrap();
    let module = module.split('"').next().unwrap();
    assert!(
        !text(module).contains("fail \"Not converted"),
        "{}",
        text(module)
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// A play gets the variables of some roles: the defaults under all its own
/// values, and the `vars` over those of the play.
#[test]
fn the_play_gets_variables_of_roles_as_in_ansible() {
    // The tasks and the roles of the play, and the report.
    let include = |role: &str| format!("    - include_role: {{name: {role}}}\n");
    let shows = "    - debug: {msg: \"{{ v | default('none') }}\"}\n";
    let tasks = |body: &str| format!("  tasks:\n{body}");
    let gets = "the role base, which the play gets when the role runs";
    let cases: [(&str, String, Option<&str>); 27] = [
        (
            "two roles that import the same one",
            tasks(&[include("imports"), include("again")].concat()),
            None,
        ),
        (
            "a role that stands in two calls",
            tasks(&[include("imports"), include("imports")].concat()),
            None,
        ),
        (
            "another role with a default of its own",
            tasks(&[include("imports"), include("own")].concat()),
            None,
        ),
        (
            "a value in the vars of a task",
            tasks(&format!(
                "{}    - debug: {{msg: \"{{{{ v }}}}\"}}\n      vars: {{v: task}}\n",
                include("imports")
            )),
            None,
        ),
        (
            "the default of a dependency is private",
            tasks(&[include("needs").as_str(), shows].concat()),
            None,
        ),
        (
            "a read in the play",
            tasks(&[include("imports").as_str(), shows].concat()),
            Some(gets),
        ),
        (
            "the vars of an imported role",
            tasks(&[include("imports-fixed").as_str(), shows].concat()),
            Some("v stands in the vars of the role fixed"),
        ),
        (
            "the same over a default",
            tasks(&[include("imports-fixed"), include("own")].concat()),
            Some("v stands in the vars of the role fixed"),
        ),
        (
            "the vars of a private import",
            format!("  roles: [hides-fixed]\n{}", tasks(shows)),
            None,
        ),
        (
            "a parameter over them",
            "  roles: [imports-fixed, {role: own, v: given}]\n".into(),
            None,
        ),
        (
            "the vars of a block around a role",
            tasks("    - block:\n        - include_role: {name: fixed}\n      vars: {v: block}\n"),
            Some("v stands in the vars of a block or an import around fixed"),
        ),
        (
            "an include over the parameter of a dependency",
            tasks("    - include_role: {name: gives}\n      vars: {v: given}\n"),
            Some("v is given to gives, and a task inside has another value"),
        ),
        (
            "a parameter and vars",
            "  roles: [{role: own, v: given, vars: {v: other}}]\n".into(),
            None,
        ),
        (
            "a role twice whose dependency imports one",
            "  roles: [deep, deep]\n".into(),
            Some("runs the roles again that it imports"),
        ),
        (
            "a loop over a file for one system",
            tasks("    - include_role: {name: system}\n      loop: [1, 2]\n"),
            None,
        ),
        (
            "the same with ansible_facts",
            tasks("    - include_role: {name: facts}\n      loop: [1, 2]\n"),
            None,
        ),
        (
            "a role inside that reads its own default with a filter",
            tasks(&include("wraps")),
            None,
        ),
        (
            "a later play with the default of another role",
            "  roles: [reads]\n- hosts: all\n  roles: [base, reads]\n".into(),
            None,
        ),
        (
            "a role inside that reads the default of the outer one",
            tasks(&include("lends")),
            None,
        ),
        (
            "the same through a role between them",
            tasks(&include("lends-far")),
            None,
        ),
        (
            "a default of another type that the role inside does not take",
            tasks(&include("lists")),
            None,
        ),
        (
            "a default that reads a variable with another default inside",
            tasks(&include("computes")),
            Some("the value of v in its role reads w, which has another value in reads-w"),
        ),
        (
            "a computed default of a role and a later test of the variable",
            tasks(
                "    - include_role: {name: computed}\n      vars: {u: given}\n    - command: play\n      when: v is defined\n",
            ),
            Some("v has a default in the role computed that reads other variables"),
        ),
        (
            "the same for a role that gets all its other values",
            tasks(
                "    - include_role: {name: computed}\n      vars: {u: given, t: too}\n    - command: play\n      when: v is defined\n",
            ),
            None,
        ),
        (
            "a parameter of a role over that of a dependency inside",
            "  roles: [{role: passes, v: given}]\n".into(),
            Some("v is given to passes, and a task inside has another value"),
        ),
        (
            "the vars of a block around a file with a role",
            tasks("    - block:\n        - include_tasks: file.yml\n      vars: {v: block}\n"),
            Some("v stands in the vars of a block or an import around file"),
        ),
        (
            "a loop over a file for one item",
            tasks("    - include_role: {name: element}\n      loop: [1, 2]\n"),
            Some("element reads v before it sets it, and stands in a loop"),
        ),
    ];
    let show = "- debug: {msg: \"{{ v }}\"}\n";
    for (i, (name, body, report)) in cases.iter().enumerate() {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("variables-of-roles-{i}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let site = format!("- hosts: all\n{body}");
        let sets =
            |file: &str, when: &str| format!("- include_vars: {file}\n  when: {when}\n{show}");
        for (path, text) in [
            ("a.yml", site.as_str()),
            ("roles/base/defaults/main.yml", "v: base\n"),
            ("roles/base/tasks/main.yml", show),
            ("roles/fixed/vars/main.yml", "v: fixed\n"),
            ("roles/fixed/tasks/main.yml", show),
            ("roles/own/defaults/main.yml", "v: own\n"),
            ("roles/own/tasks/main.yml", show),
            (
                "roles/imports/tasks/main.yml",
                "- import_role: {name: base}\n",
            ),
            (
                "roles/again/tasks/main.yml",
                "- import_role: {name: base}\n- command: again\n",
            ),
            (
                "roles/imports-fixed/tasks/main.yml",
                "- import_role: {name: fixed}\n",
            ),
            (
                "roles/hides-fixed/tasks/main.yml",
                "- import_role: {name: fixed, public: false}\n",
            ),
            ("roles/needs/meta/main.yml", "dependencies: [base]\n"),
            ("roles/needs/tasks/main.yml", "- command: needs\n"),
            (
                "roles/gives/meta/main.yml",
                "dependencies: [{role: own, v: dependency}]\n",
            ),
            ("roles/gives/tasks/main.yml", "- command: gives\n"),
            ("roles/deep/meta/main.yml", "dependencies: [imports]\n"),
            ("roles/deep/tasks/main.yml", "- command: deep\n"),
            ("roles/system/defaults/main.yml", "v: system\n"),
            (
                "roles/system/tasks/main.yml",
                &sets("Debian.yml", "ansible_os_family == 'Debian'"),
            ),
            ("roles/system/vars/Debian.yml", "v: debian\n"),
            ("file.yml", "- include_role: {name: fixed}\n"),
            ("roles/facts/defaults/main.yml", "v: facts\n"),
            (
                "roles/facts/tasks/main.yml",
                &sets("Debian.yml", "ansible_facts['os_family'] == 'Debian'"),
            ),
            ("roles/facts/vars/Debian.yml", "v: debian\n"),
            ("roles/tests/defaults/main.yml", "v: true\n"),
            (
                "roles/tests/tasks/main.yml",
                "- command: tests\n  when: v | default(false)\n",
            ),
            (
                "roles/wraps/tasks/main.yml",
                "- import_role: {name: tests}\n",
            ),
            (
                "roles/reads/tasks/main.yml",
                "- debug: {msg: \"{{ v | default('none') }}\"}\n",
            ),
            ("roles/lends/defaults/main.yml", "v: lent\n"),
            ("roles/lends-far/defaults/main.yml", "v: far\n"),
            (
                "roles/lends-far/tasks/main.yml",
                "- include_role: {name: calls-reads}\n",
            ),
            (
                "roles/calls-reads/tasks/main.yml",
                "- include_role: {name: reads}\n",
            ),
            ("roles/lists/defaults/main.yml", "v: [1, 2]\n"),
            (
                "roles/lists/tasks/main.yml",
                "- include_role: {name: own}\n",
            ),
            (
                "roles/computes/defaults/main.yml",
                "v: 'x-{{ w }}'\nw: outer\n",
            ),
            (
                "roles/computes/tasks/main.yml",
                "- include_role: {name: reads-w}\n",
            ),
            ("roles/reads-w/defaults/main.yml", "w: inner\n"),
            (
                "roles/reads-w/tasks/main.yml",
                "- debug: {msg: \"{{ v }} {{ w }}\"}\n",
            ),
            (
                "roles/computed/defaults/main.yml",
                "v: '{{ w }}-x'\nw: word\n",
            ),
            (
                "roles/computed/tasks/main.yml",
                "- debug: {msg: \"{{ v }} {{ u | default('none') }} {{ t }}\"}\n",
            ),
            (
                "roles/lends/tasks/main.yml",
                "- include_role: {name: reads}\n",
            ),
            (
                "roles/passes/tasks/main.yml",
                "- include_role: {name: gives}\n",
            ),
            ("roles/element/defaults/main.yml", "v: element\n"),
            (
                "roles/element/tasks/main.yml",
                &sets("one.yml", "item == 1"),
            ),
            ("roles/element/vars/one.yml", "v: one\n"),
        ] {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let (code, text) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
        match report {
            Some(report) => {
                assert_eq!(code, 1, "{name}: {text}");
                assert!(text.contains(report), "{name}: {text}");
            }
            None => assert_eq!(code, 0, "{name}: {text}"),
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}

/// Ansible has a fixed order for the values of a variable. A role or a file
/// gets `v` from its caller, and a task inside gives it another value.
#[test]
fn a_given_variable_wins_as_in_ansible() {
    let play = |body: &str| format!("- hosts: all\n  gather_facts: false\n{body}");
    // The call, and whether it wins over the vars of a task and over those of
    // include_role in the role.
    let calls = [
        (
            "a parameter",
            play("  roles: [{role: r, v: given}]\n"),
            true,
            true,
        ),
        (
            "vars of a role",
            play("  roles: [{role: r, vars: {v: given}}]\n"),
            false,
            false,
        ),
        (
            "a parameter of a dependency",
            play("  roles: [needs]\n"),
            true,
            true,
        ),
        (
            "include_role",
            play("  tasks:\n    - include_role: {name: r}\n      vars: {v: given}\n"),
            true,
            false,
        ),
        (
            "import_role",
            play("  tasks:\n    - import_role: {name: r}\n      vars: {v: given}\n"),
            false,
            false,
        ),
        (
            "include_tasks",
            play("  tasks:\n    - include_tasks: roles/r/tasks/main.yml\n      vars: {v: given}\n"),
            true,
            false,
        ),
        (
            "import_tasks",
            play("  tasks:\n    - import_tasks: roles/r/tasks/main.yml\n      vars: {v: given}\n"),
            false,
            false,
        ),
    ];
    let show = "- debug: {msg: \"{{ v }}\"}\n";
    let inside = [
        ("a task", format!("{}  vars: {{v: inner}}\n", show), true),
        (
            "a block",
            format!("- block:\n    {show}  vars: {{v: inner}}\n"),
            true,
        ),
        (
            "import_role",
            "- import_role: {name: show}\n  vars: {v: inner}\n".into(),
            true,
        ),
        (
            "include_role",
            "- include_role: {name: show}\n  vars: {v: inner}\n".into(),
            false,
        ),
    ];
    for (i, (call, site, strong, over_role)) in calls.iter().enumerate() {
        for (k, (what, tasks, weak)) in inside.iter().enumerate() {
            let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
                .join(format!("precedence-{i}-{k}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            for (path, text) in [
                ("a.yml", site.as_str()),
                ("roles/r/tasks/main.yml", tasks.as_str()),
                ("roles/show/tasks/main.yml", show),
                ("roles/needs/tasks/main.yml", "- command: needs\n"),
                (
                    "roles/needs/meta/main.yml",
                    "dependencies: [{role: r, v: given}]\n",
                ),
            ] {
                let path = dir.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            let (code, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
            let out: String = tree(&dir.join("out"))
                .into_values()
                .map(|bytes| String::from_utf8(bytes).unwrap())
                .collect();
            let given = if *weak { *strong } else { *over_role };
            // Tasks that stand in the play can take the right value.
            let placed = out.contains("message \"given\"");
            assert_eq!(
                code,
                i32::from(given && !placed),
                "{call}, {what}: {report}\n{out}"
            );
            if code == 1 {
                let text = "Ansible takes the given one there";
                assert!(report.contains(text), "{call}, {what}: {report}");
            } else {
                assert_eq!(out.contains("\"inner\""), !given, "{call}, {what}: {out}");
            }
            fs::remove_dir_all(dir).unwrap();
        }
    }
}

/// One role under two names is two roles for Ansible, and a file that this user
/// cannot read stops only a task that uses it.
#[cfg(unix)]
#[test]
fn names_of_a_role_and_files_without_a_right_to_read() {
    use std::os::unix::fs::PermissionsExt;
    let dir = layout(
        "role-names",
        &[
            (
                "playbooks/site.yml",
                "- hosts: localhost\n  gather_facts: false\n  roles: [x, ../../shared/u, ../../shared/u]\n",
            ),
            ("playbooks/roles/x/meta/main.yml", "dependencies: [u]\n"),
            ("playbooks/roles/x/tasks/main.yml", "- command: x\n"),
            ("playbooks/roles/u", "-> ../../shared/u"),
            ("shared/u/tasks/main.yml", "- command: u\n"),
            ("shared/u/tasks/unused.yml", "- command: unused\n"),
            ("shared/u/templates/unused.j2", "{{ unused }}\n"),
        ],
    );
    for file in ["tasks/unused.yml", "templates/unused.j2"] {
        let path = dir.join("shared/u").join(file);
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    }
    let args = ["--project-root", ".", "playbooks/site.yml"];
    let (code, report) = runcil(&dir, &[&["convert"], &args[..], &["-o", "out"]].concat());
    assert_eq!(code, 0, "{report}");
    assert!(report.contains("stands here again"), "{report}");
    let site = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
    // Once for the dependency, which x invokes, and once under the other name.
    assert_eq!(site.lines().filter(|l| *l == "u").count(), 1, "{site}");
    let (code, log) = runcil(&dir, &[&["check"], &args[..]].concat());
    assert_eq!(code, 0, "{log}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_variable_with_the_name_of_a_fact_is_never_ignored() {
    let twice = |name: &str| {
        format!("  roles:\n    - {{role: b, n: 1}}\n    - {{role: b, n: 2, {name}: custom}}\n")
    };
    let read = |name: &str| format!("- debug: {{msg: '{{{{ n }}}} {{{{ {name} }}}}'}}\n");
    let manager = read("ansible_pkg_mgr");
    let family = "- debug: {msg: '{{ n }}'}\n  when: ansible_os_family == 'Debian'\n";
    let cases: [(&str, String, &str, &str, Option<&str>); 9] = [
        ("manager", twice("ansible_pkg_mgr"), &manager, "", None),
        ("family", twice("ansible_os_family"), family, "", None),
        ("other", twice("unrelated"), &manager, "", None),
        (
            "both",
            "  roles:\n    - {role: b, n: 1, ansible_pkg_mgr: x}\n    - {role: b, n: 2, ansible_pkg_mgr: y}\n".into(),
            &manager,
            "",
            None,
        ),
        (
            "fact",
            "  vars: {n: 1}\n  tasks:\n    - include_role: {name: b}\n    - set_fact: {ansible_pkg_mgr: custom}\n    - include_role: {name: b}\n".into(),
            &manager,
            "",
            None,
        ),
        (
            "nested",
            "  roles:\n    - {role: a, n: 1}\n    - {role: a, n: 2, ansible_os_family: custom}\n".into(),
            family,
            "",
            None,
        ),
        (
            "default",
            "  roles:\n    - {role: b, n: 1}\n".into(),
            &manager,
            "ansible_pkg_mgr: custom\n",
            Some("a gathered fact wins over a default"),
        ),
        (
            "unread",
            "  roles:\n    - {role: b, n: 1}\n".into(),
            family,
            "ansible_pkg_mgr: custom\n",
            None,
        ),
        (
            "loop",
            "  tasks:\n    - copy: {dest: '/srv/{{ item }}', content: '{{ ansible_pkg_mgr }}', mode: '0600'}\n      loop: [p, q]\n      notify: h\n  handlers:\n    - name: h\n      debug: {msg: h}\n".into(),
            family,
            "",
            Some("cannot be passed to a loop that notifies"),
        ),
    ];
    for (name, body, tasks, defaults, why) in cases {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("fact-names-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in [
            ("a.yml", format!("- hosts: all\n{body}")),
            (
                "roles/a/tasks/main.yml",
                "- include_role: {name: b}\n".into(),
            ),
            ("roles/b/tasks/main.yml", tasks.to_owned()),
            ("roles/b/defaults/main.yml", format!("---\n{defaults}")),
        ] {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        }
        let (code, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
        assert_eq!(code, i32::from(why.is_some()), "{name}: {report}");
        if let Some(why) = why {
            assert!(report.contains(why), "{name}: {report}");
        }
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(code, if why.is_some() { 3 } else { 0 }, "{name}: {log}");
        assert!(!log.contains("RCL2009"), "{name}: {log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn package_manager_fact_does_not_replace_an_explicit_variable_or_an_absent_fact() {
    for (i, (vars, expr, ok)) in [
        ("{ansible_pkg_mgr: custom}", "ansible_pkg_mgr", true),
        ("{}", "ansible_pkg_mgr", false),
        ("{}", "ansible_facts.pkg_mgr", false),
        ("{}", "ansible_facts['pkg_mgr']", false),
    ]
    .iter()
    .enumerate()
    {
        let input = format!(
            "- hosts: all\n  gather_facts: false\n  vars: {vars}\n  tasks:\n    - debug: {{msg: \"{{{{ {expr} }}}}\"}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("manager-shadow-{i}"), &input);
        assert_eq!(status, i32::from(!ok), "{i} {report}");
        assert!(!scenario.contains("exec.read "), "{scenario}");
        if !ok {
            assert!(
                report.contains("gather_facts") && report.contains("pkg_mgr"),
                "{report}"
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn package_manager_fact_distinguishes_the_map_from_the_injected_name() {
    for (i, (vars, expr, ok)) in [
        (
            "{ansible_facts: {pkg_mgr: different}}",
            "ansible_facts.pkg_mgr",
            true,
        ),
        (
            "{ansible_facts: {pkg_mgr: different}}",
            "ansible_facts['pkg_mgr']",
            true,
        ),
        ("{}", "ansible_facts.ansible_pkg_mgr", false),
        ("{}", "ansible_facts['ansible_pkg_mgr']", false),
    ]
    .iter()
    .enumerate()
    {
        let input = format!(
            "- hosts: all\n  gather_facts: true\n  vars: {vars}\n  tasks:\n    - debug: {{msg: \"{{{{ {expr} }}}}\"}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("manager-map-{i}"), &input);
        assert_eq!(status, i32::from(!ok), "{i}\n{report}\n{scenario}");
        assert!(!scenario.contains("exec.read "), "{scenario}");
        if *ok {
            assert!(scenario.contains("different"), "{scenario}");
            for file in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
                assert_eq!(code, 0, "{log}");
            }
        } else {
            assert!(report.contains("pkg_mgr"), "{report}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn package_manager_fact_obeys_the_play_that_calls_a_role() {
    for (i, (gather, ok)) in [("false", false), ("true", true)].iter().enumerate() {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("package-manager-roles-{}-{i}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("roles/outer/tasks")).unwrap();
        fs::create_dir_all(dir.join("roles/inner/tasks")).unwrap();
        fs::write(
            dir.join("a.yml"),
            format!("- hosts: all\n  gather_facts: {gather}\n  roles: [outer]\n"),
        )
        .unwrap();
        fs::write(
            dir.join("roles/outer/tasks/main.yml"),
            "- include_role: {name: inner}\n",
        )
        .unwrap();
        fs::write(
            dir.join("roles/inner/tasks/main.yml"),
            "- debug: {msg: \"{{ ansible_facts.pkg_mgr }} / {{ ansible_pkg_mgr }}\"}\n",
        )
        .unwrap();
        let (status, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
        assert_eq!(status, i32::from(!ok), "{i}\n{report}");
        let scenario = fs::read_to_string(dir.join("out/a.rcl")).unwrap();
        assert_eq!(
            scenario.matches("exec.read ").count(),
            usize::from(*ok),
            "{scenario}"
        );
        if *ok {
            for file in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
                assert_eq!(code, 0, "{log}");
            }
        } else {
            assert!(report.contains("gather_facts"), "{report}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn passwd_home_is_read_from_the_target_after_the_query() {
    for (i, read) in [
        "ansible_facts['getent_passwd'][account][4]",
        "ansible_facts.getent_passwd[account].4",
        "ansible_getent_passwd[account][4]",
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            r#"- hosts: all
  vars:
    account: operator
    home_dir: "{{{{ {read} }}}}"
  tasks:
    - ansible.builtin.getent:
        database: passwd
        key: "{{{{ account }}}}"
    - copy:
        dest: "/srv/chart"
        content: "{{{{ home_dir }}}}/bin"
    - debug:
        msg: "{{{{ {read} }}}}"
"#
        );
        let (dir, status, scenario, report) = convert_text(&format!("passwd-home-{i}"), &play);
        assert_eq!(status, 0, "{report}\n{scenario}");
        assert_eq!(scenario.matches("exec.read").count(), 1, "{scenario}");
        assert!(
            scenario.contains("getent") && scenario.contains("passwd"),
            "{scenario}"
        );
        for input in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", input]);
            assert_eq!(code, 0, "{input}\n{log}\n{scenario}");
        }
    }
}

#[test]
fn once_is_per_host_only_for_false_or_one_local_host() {
    for (i, (hosts, once, allowed)) in [
        ("all", "false", true),
        ("all", "no", true),
        ("localhost", "true", true),
        ("[localhost]", "yes", true),
        ("'::1'", "true", true),
        ("127.0.0.1", "true", true),
        ("all", "true", false),
        ("web", "true", false),
        ("[localhost, web]", "true", false),
        ("localhost", "'{{ enabled }}'", false),
        ("localhost", "1", false),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: {hosts}\n  gather_facts: false\n  connection: local\n  tasks:\n    - assert: {{that: port == 443}}\n      run_once: {once}\n    - block:\n        - debug: {{msg: kept}}\n      run_once: {once}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("once-{i}"), &play);
        let (direct, text) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        if *allowed {
            assert_eq!(status, 0, "{i} {report}");
            assert_eq!(direct, 0, "{i} {text}");
            assert!(
                scenario.contains("port != 443") && scenario.contains("message \"kept\""),
                "{i} {scenario}"
            );
            let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
            assert_eq!(code, 0, "{log}");
        } else {
            assert_eq!(status, 1, "{i} {report}");
            assert_eq!(direct, 3, "{i} {text}");
            assert_eq!(
                report.matches("not converted: run_once").count(),
                2,
                "{i} {report}"
            );
            assert!(!scenario.contains("port != 443"), "{i} {scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn once_in_a_child_role_depends_on_the_calling_play() {
    for (i, (first, second)) in [("localhost", "all"), ("all", "localhost")]
        .iter()
        .enumerate()
    {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("once-child-{i}-{}", std::process::id()));
        for (role, content) in [
            ("outer", "- include_role: {name: inner}\n"),
            ("inner", "- assert: {that: port == 443}\n  run_once: true\n"),
        ] {
            let tasks = dir.join("roles").join(role).join("tasks");
            fs::create_dir_all(&tasks).unwrap();
            fs::write(tasks.join("main.yml"), content).unwrap();
        }
        fs::write(
            dir.join("site.yml"),
            format!("- hosts: {first}\n  roles: [outer]\n- hosts: {second}\n  roles: [outer]\n"),
        )
        .unwrap();
        let (code, text) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
        assert_eq!(code, 3, "{text}");
        let (code, text) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 1, "{text}");
        assert_eq!(text.matches("not converted: run_once").count(), 1, "{text}");
        assert_eq!(
            text.matches("note: run_once on a single local host")
                .count(),
            1,
            "{text}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn passwd_needs_an_unconditional_matching_query() {
    for (i, (task, field)) in [
        ("debug: {msg: before}", "ansible_getent_passwd.worker[4]"),
        ("name: Team\n      block:\n        - getent: {database: passwd, key: worker}", "ansible_getent_passwd.worker[4]"),
        ("copy: {dest: /srv/note, content: hello}\n      notify: refresh\n    - getent: {database: passwd, key: worker}\n    - meta: flush_handlers", "ansible_getent_passwd.worker[4]"),
        (
            "getent: {database: passwd, key: worker}",
            "ansible_getent_passwd.other[4]",
        ),
        (
            "getent: {database: passwd, key: worker}",
            "ansible_facts.getent_passwd.worker[2]",
        ),
        ("getent: {database: group, key: worker}", "'ok'"),
        ("getent: {database: passwd}", "'ok'"),
        (
            "getent: {database: passwd, key: worker, fail_key: false}",
            "'ok'",
        ),
        (
            "getent: {database: passwd, key: worker, split: ','}",
            "'ok'",
        ),
        (
            "getent: {database: passwd, key: worker}\n      when: ready",
            "'ok'",
        ),
        (
            "getent: {database: passwd, key: worker}\n      register: account",
            "'ok'",
        ),
        (
            "getent: {database: passwd, key: worker}\n      ignore_errors: true",
            "'ok'",
        ),
        (
            "getent: {database: passwd, key: worker}\n      no_log: true",
            "'ok'",
        ),
        (
            "getent: {database: passwd, key: worker}\n      loop: [one, two]",
            "'ok'",
        ),
        (
            "getent: {database: passwd, key: worker}\n    - getent: {database: passwd, key: other}",
            "ansible_getent_passwd.worker[4]",
        ),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  handlers:\n    - name: refresh\n      debug: msg=refresh\n  tasks:\n    - {task}\n    - debug:\n        msg: \"{{{{ {field} }}}}\"\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("passwd-manual-{i}"), &play);
        assert_eq!(status, 1, "{play}\n{report}\n{scenario}");
        assert!(report.contains("not converted:"), "{report}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
        assert_eq!(code, 0, "{log}\n{scenario}");
    }
}

#[test]
fn guarded_dictionary_loops_skip_only_the_missing_input() {
    let play = r#"- hosts: all
  gather_facts: false
  tasks:
    - debug: {msg: "{{ pair.key }}={{ pair.value }}"}
      with_dict: "{{ labels }}"
      loop_control: {loop_var: pair}
      when:
        - labels is defined
        - pair.key != 'skip'
    - debug: {msg: "{{ item.key }}={{ item.value }}"}
      loop: "{{ labels | dict2items }}"
      when: labels is defined and item.key != 'skip'
"#;
    let (dir, status, scenario, report) = convert_text("guarded-map", play);
    assert_eq!(status, 0, "{report}");
    assert!(
        scenario.contains("param labels: map[string]? = null"),
        "{scenario}"
    );
    assert_eq!(
        scenario.matches("keys(labels ?? {})").count(),
        2,
        "{scenario}"
    );
    for name in ["pair", "item"] {
        assert!(
            scenario.contains(&format!("each: {name} in ")),
            "{scenario}"
        );
        assert!(
            scenario.contains(&format!(r#"{name}.key != "skip""#)),
            "{scenario}"
        );
    }
    assert!(report.contains("order of their keys"));
    let (status, report) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
    assert_eq!(status, 0, "{report}");

    // The pinned users role tests an optional field and excludes a sibling.
    let field = r#"- hosts: all
  gather_facts: false
  tasks:
    - debug: {msg: "{{ item.key }}={{ item.value }}"}
      when: row.single is not defined and row.labels is defined
      with_dict: "{{ row.labels }}"
"#;
    let (dir, status, scenario, report) = convert_text("guarded-field", field);
    assert_eq!(status, 0, "{report}");
    assert!(scenario.contains("keys(row.labels ?? {})"), "{scenario}");
    assert!(
        scenario.contains("when: row.single is missing and row.labels is present"),
        "{scenario}"
    );
    let (status, report) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
    assert_eq!(status, 0, "{report}");

    let other = play.replace("labels is defined", "other is defined");
    let (_, status, scenario, report) = convert_text("required-map", &other);
    assert_eq!(status, 0, "{report}");
    assert!(
        scenario.contains("param labels: map[string]\n"),
        "{scenario}"
    );
    assert_eq!(scenario.matches("keys(labels)").count(), 2, "{scenario}");

    for (i, guard) in ["labels is defined or enabled", "labels is not defined"]
        .iter()
        .enumerate()
    {
        let text = play.replace("labels is defined", guard);
        let (_, status, scenario, report) = convert_text(&format!("unguarded-map-{i}"), &text);
        assert_eq!(status, 1, "{text}\n{report}");
        assert_eq!(scenario.matches("fail ").count(), 2, "{text}\n{scenario}");
    }
}

#[test]
fn remote_copy_uses_one_session_and_checks_before_writing() {
    for (i, (module, args, policy, want)) in [
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: '0640', owner: root, group: root",
            "",
            "mode: 0o640",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, owner: root, group: root",
            "",
            "original.output.permissions",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: '0640', force: false",
            "",
            "when: existing.output is null",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false",
            "",
            "original.output.permissions",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: '0640'",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: '0640', group: root",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: '0640', owner: root",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, force: false",
            "",
            "",
        ),
        (
            "copy",
            "src: relative, dest: /srv/out, mode: preserve, force: false",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: relative, mode: preserve, force: false",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model/, dest: /srv/out, mode: preserve, force: false",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out/, mode: preserve, force: false",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false, follow: true",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false, backup: yes",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false, validate: 'check %s'",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false, content: text",
            "",
            "",
        ),
        (
            "copy",
            "content: text, dest: /srv/out, mode: preserve, force: false",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: '{{ replace }}'",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false, checksum: bad",
            "",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false",
            "ignore_errors: yes",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false",
            "failed_when: false",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false",
            "retries: 3",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false",
            "check_mode: false",
            "",
        ),
        (
            "copy",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false",
            "changed_when: true",
            "",
        ),
        (
            "template",
            "src: /tmp/model, dest: /srv/out, mode: preserve, force: false",
            "",
            "",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - {module}: {{remote_src: true, {args}}}\n      {policy}\n"
        );
        let (dir, code, scenario, report) = convert_text(&format!("host-copy-{i}"), &play);
        assert_eq!(
            code,
            i32::from(want.is_empty()),
            "{play}: {report}\n{scenario}"
        );
        if want.is_empty() {
            assert!(report.contains("not converted:"), "{report}");
            assert!(!scenario.contains("fs.stream"), "{scenario}");
        } else {
            assert!(scenario.contains(want), "{play}: {scenario}");
            assert!(report.contains("regular source"), "{report}");
            let (before, after) = scenario.split_once("fs.stream \"/tmp/model\"").unwrap();
            assert!(before.contains("fs.stat \"/tmp/model\""), "{before}");
            assert!(before.contains("fs.stat \"/srv/out\""), "{before}");
            assert!(
                before.contains("[\"test\", \"-r\", \"/tmp/model\"]"),
                "{before}"
            );
            assert!(
                !scenario.contains("@embed") && !scenario.contains("fs.read"),
                "{scenario}"
            );
            assert!(
                after.contains("file \"/srv/out\"") && after.contains("content: payload.output"),
                "{after}"
            );
            if !args.contains("force: false") {
                assert!(before.contains("okCodes: [0, 1]"), "{before}");
            }
            for entry in ["a.yml", "out/a.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "{entry}: {log}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn the_controller_directory_is_a_portable_input() {
    struct Converted(PathBuf);

    impl Drop for Converted {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let source = r#"- hosts: all
  vars:
    parent_path: "{{ playbook_dir | dirname }}"
  tasks:
    - copy:
        dest: "{{ playbook_dir }}/state"
        content: "{{ parent_path }}"
      delegate_to: localhost
"#;
    let mut previous = None;
    for name in ["entry", "some other entry"] {
        let (dir, status, scenario, report) = convert_text(name, source);
        let converted = Converted(dir);
        let dir = &converted.0;
        assert_eq!(status, 0, "{report}\n{scenario}");
        assert_eq!(
            scenario.matches("param playbook_dir: string\n").count(),
            1,
            "{scenario}"
        );
        assert!(report.contains("absolute directory"), "{report}");
        assert!(!scenario.contains(dir.to_str().unwrap()), "{scenario}");
        if let Some(first) = previous {
            assert_eq!(scenario, first);
        }
        previous = Some(scenario);
        for entry in ["a.yml", "out/a.rcl"] {
            let (exit, output) = runcil(dir, &["check", "--os", "linux", entry]);
            assert_eq!(exit, 0, "{output}");
        }
    }
}

#[test]
fn list_indices_bind_the_position_and_the_corresponding_value() {
    for (i, (names, bound, index, use_value)) in [
        (
            "[red, blue, red]",
            "range(servers | length)",
            "item",
            "servers[item]",
        ),
        (
            "[red, blue, red]",
            "range(0, servers | length)",
            "pos",
            "servers[pos]",
        ),
        (
            "[red, blue]",
            "range(0, servers | count, 1)",
            "pos",
            "servers[pos]",
        ),
        (
            "[10, 20]",
            "range((servers | length))",
            "element",
            "servers[element]",
        ),
        (
            "[true, false]",
            "range(servers | length)",
            "item",
            "servers[item]",
        ),
        (
            "[{name: a}, {name: b}]",
            "range(servers | length)",
            "i",
            "servers[i].name",
        ),
        ("[a, b]", "range(servers | length)", "pos", "pos"),
        (
            "[a, b]",
            "range(0, servers | length, 1)",
            "pos",
            "servers[pos] | upper",
        ),
        (
            "[a, b]",
            "range(servers | length)",
            "pos",
            "servers[pos] ~ servers[pos]",
        ),
    ]
    .iter()
    .enumerate()
    {
        let book = format!(
            "- hosts: all\n  vars:\n    servers: {names}\n  tasks:\n    - debug: {{msg: '{{{{ {use_value} }}}}'}}\n      loop: '{{{{ {bound} | list }}}}'\n      loop_control: {{loop_var: {index}}}\n      when: {index} != 1\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("list-index-{i}"), &book);
        assert_eq!(status, 0, "{book}\n{report}");
        assert!(scenario.contains(&format!("each: {index}, ")), "{scenario}");
        assert!(scenario.contains(" in servers\n"), "{scenario}");
        assert!(!scenario.contains(&format!("param {index}:")), "{scenario}");
        for file in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
            assert_eq!(code, 0, "{book}\n{file}\n{scenario}\n{log}");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_compose_project_keeps_its_options_or_is_reported() {
    let task = |args: &str| {
        format!(
            "- hosts: all\n  gather_facts: false\n  vars: {{when_to_pull: policy, some_files: [a.yml, '~/b.yml'], no_files: [], two: 'a.yml,b.yml'}}\n  tasks:\n    - community.docker.docker_compose_v2: {{project_src: /srv/app, {args}}}\n      register: app\n      notify: tell\n    - debug: {{msg: '{{{{ app.changed }}}}'}}\n  handlers:\n    - name: tell\n      command: tell\n"
        )
    };
    // The options, what the scenario has, and what is reported.
    let cases: [(&str, &[&str], &str); 33] = [
        (
            "state: present",
            &["compose.project \"/srv/app\"", "notify: tell"],
            "",
        ),
        (
            "files: [a.yml, b.yml], project_name: web, services: [one], profiles: [x], cli_context: far",
            &[
                "files: [\"a.yml\", \"b.yml\"]",
                "name: \"web\"",
                "services: [\"one\"]",
                "profiles: [\"x\"]",
                "context: \"far\"",
            ],
            "",
        ),
        (
            "files: 'a.yml,b.yml'",
            &["files: [\"a.yml\", \"b.yml\"]"],
            "",
        ),
        ("files: '{{ two }}'", &["files: split(two, \",\")"], ""),
        (
            "services: '{{ when_to_pull }}'",
            &["services: split(when_to_pull, \",\")"],
            "",
        ),
        (
            "pull: always, remove_orphans: true",
            &["pull: \"always\"", "removeOrphans: true"],
            "",
        ),
        ("pull: policy, recreate: auto, build: policy", &[], ""),
        ("pull: '{{ when_to_pull }}'", &["== \"policy\" else"], ""),
        (
            "state: absent, remove_orphans: true, pull: always, recreate: always",
            &["state: \"absent\"", "removeOrphans: true"],
            "",
        ),
        // Ansible does not read the files with a name, so orphans go too.
        (
            "state: absent, project_name: web",
            &["name: \"web\"", "removeOrphans: true"],
            "",
        ),
        (
            "state: absent, project_name: web, files: [a.yml], remove_orphans: false",
            &["removeOrphans: false"],
            "",
        ),
        (
            "state: restarted, services: [one], remove_orphans: true",
            &["compose.restart \"/srv/app\"", "services: [\"one\"]"],
            "",
        ),
        ("state: stopped", &[], "state: stopped is not converted"),
        (
            "state: '{{ when_to_pull }}'",
            &[],
            "a state that a variable decides",
        ),
        (
            "recreate: always",
            &[],
            "recreate is converted only with auto",
        ),
        ("build: always", &[], "build is converted only with policy"),
        (
            "dependencies: false, services: [one]",
            &[],
            "dependencies: false is not converted",
        ),
        (
            "state: absent, services: [one]",
            &[],
            "services with state: absent",
        ),
        (
            "state: absent, remove_volumes: true",
            &[],
            "remove_volumes of docker_compose_v2 is not",
        ),
        (
            "state: restarted, dependencies: false, services: [one]",
            &["compose.restart"],
            "",
        ),
        (
            "state: absent, project_name: web, files: []",
            &["removeOrphans: true"],
            "",
        ),
        (
            "state: absent, project_name: '{{ web_name | default(omit) }}'",
            &[],
            "a project_name that can be missing",
        ),
        (
            "project_name: '{{ web_name | default(omit) }}'",
            &["name: args.web_name"],
            "",
        ),
        (
            "check_files_existing: false",
            &[],
            "check_files_existing: false is not converted",
        ),
        (
            "check_files_existing: false, files: [a.yml], wait_timeout: 3",
            &[],
            "",
        ),
        // Ansible splits a text at its commas, also one that a run gives.
        (
            "services: '{{ one_service }}'",
            &["param one_service: list[string]", "services: one_service"],
            "",
        ),
        (
            "services: 'web,{{ one_service }}'",
            &["services: split(\"web,$one_service\", \",\")"],
            "",
        ),
        (
            "files: '{{ some_files }}'",
            &[],
            "a file of the project is not converted",
        ),
        (
            "state: absent, project_name: web, files: '{{ no_files }}'",
            &[],
            "files from a variable are not converted",
        ),
        (
            "state: absent, project_name: web, files: '{{ one_service }}.yml'",
            &["files: split(\"$one_service.yml\", \",\")"],
            "",
        ),
        ("env_files: [a.env]", &[], "env_files"),
        (
            "files: ['~/a.yml']",
            &[],
            "a file of the project is not converted",
        ),
        ("timeout: 3", &[], "timeout"),
    ];
    for (i, (args, has, why)) in cases.into_iter().enumerate() {
        let (dir, status, scenario, report) = convert_text(&format!("compose-{i}"), &task(args));
        assert_eq!(status, i32::from(!why.is_empty()), "{args}: {report}");
        assert!(report.contains(why), "{args}: {report}");
        for text in has {
            assert!(scenario.contains(text), "{args}: {text}\n{scenario}");
        }
        if why.is_empty() {
            assert!(
                scenario.contains("import \"std/compose\" as compose"),
                "{scenario}"
            );
            assert!(report.contains("needs Docker Compose 2.29"), "{report}");
        }
        if args.contains("policy,") {
            assert!(!scenario.contains("    pull:"), "{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn list_indices_do_not_guess_a_position_or_a_different_collection() {
    for (i, (vars, input, index, expr)) in [
        ("", "range(1, servers | length) | list", "i", "servers[i]"),
        (
            "",
            "range(0, servers | length, 2) | list",
            "i",
            "servers[i]",
        ),
        (
            "",
            "range(0, servers | length, -1) | list",
            "i",
            "servers[i]",
        ),
        (
            "",
            "range(0, servers | length, 0) | list",
            "i",
            "servers[i]",
        ),
        ("", "range(servers | length)", "i", "servers[i]"),
        ("", "range(servers | length + 1) | list", "i", "servers[i]"),
        ("", "range(servers | length) | list", "i", "servers[i + 1]"),
        ("", "range(servers | length) | list", "i", "other[i]"),
        (
            "",
            "range(servers | length) | list",
            "i",
            "servers[unrelated]",
        ),
        ("", "range(other | length) | list", "i", "servers[i]"),
        (
            "",
            "range(servers | length) | list",
            "servers",
            "servers[servers]",
        ),
        (
            "    range: hidden\n",
            "range(servers | length) | list",
            "i",
            "servers[i]",
        ),
        (
            "    text: abc\n",
            "range(text | length) | list",
            "i",
            "text[i]",
        ),
        (
            "    labels: {red: 0, blue: 1}\n",
            "range(labels | length) | list",
            "i",
            "labels[i]",
        ),
    ]
    .iter()
    .enumerate()
    {
        let book = format!(
            "- hosts: all\n  vars:\n    servers: [red, blue]\n    other: [left, right]\n{vars}  tasks:\n    - debug: {{msg: '{{{{ {expr} }}}}'}}\n      loop: '{{{{ {input} }}}}'\n      loop_control: {{loop_var: {index}}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("wrong-index-{i}"), &book);
        let (direct, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(status, 1, "{book}\n{report}\n{scenario}");
        assert_eq!(direct, 3, "{book}\n{log}");
        assert!(!scenario.contains("each:"), "{scenario}");
    }
}

#[test]
fn two_loop_keywords_do_not_discard_an_input() {
    let loops = [
        "loop: [a]",
        "with_list: [b]",
        "with_items: [c]",
        "with_dict: '{{ labels }}'",
    ];
    for (i, first) in loops.iter().enumerate() {
        for (j, second) in loops.iter().enumerate() {
            if i == j {
                continue;
            }
            let play = format!(
                "- hosts: all\n  tasks:\n    - debug: {{msg: hello}}\n      {first}\n      {second}\n"
            );
            let (_, status, scenario, report) = convert_text(&format!("two-loops-{i}-{j}"), &play);
            assert_eq!(status, 1, "{play}\n{report}");
            assert!(scenario.contains("fail "), "{play}\n{scenario}");
            assert!(
                report.contains("the task has two loops"),
                "{play}\n{report}"
            );
        }
    }
}

#[test]
fn deb822_entries_preserve_fields_and_report_unsafe_inputs() {
    let source = r#"- hosts: all
  tasks:
    - deb822_repository:
        name: app-stable
        types: [deb, deb-src]
        enabled: true
        uris: https://example.org/debian
        suites: [stable, testing]
        components: [main, contrib]
        architectures: [amd64, arm64]
        signed_by: /etc/apt/keyrings/vendor.gpg
"#;
    let (dir, status, scenario, report) = convert_text("sources", source);
    assert_eq!(status, 0, "{report}");
    for expected in [
        "/etc/apt/sources.list.d/app-stable.sources",
        "Types: deb deb-src",
        "Enabled: yes",
        "Suites: stable testing",
        "Components: main contrib",
        "Signed-By: /etc/apt/keyrings/vendor.gpg",
        "Architectures: amd64 arm64",
        "X-Repolib-Name: app-stable",
        "mode: 0o644",
    ] {
        assert!(scenario.contains(expected), "{expected}\n{scenario}");
    }
    for file in ["a.yml", "out/a.rcl"] {
        let (code, output) = runcil(&dir, &["check", "--os", "linux", file]);
        assert_eq!(code, 0, "{output}");
    }
    let _ = fs::remove_dir_all(&dir);
    for (from, to) in [
        ("app-stable", "../outside"),
        ("app-stable", r#""{{ name }}""#),
        ("[stable, testing]", r#""stable\nTrusted: yes""#),
        ("[stable, testing]", r#""{{ suite }}""#),
        ("[deb, deb-src]", "other"),
        ("[main, contrib]", "[]"),
        ("enabled: true", "state: absent"),
        ("enabled: true", "trusted: true"),
        ("/etc/apt/keyrings/vendor.gpg", "https://example.org/key"),
        (
            "/etc/apt/keyrings/vendor.gpg",
            r#""{{ lookup('file', '../vendor.asc') }}""#,
        ),
        (
            "/etc/apt/keyrings/vendor.gpg",
            r#""{{ lookup('file', 'missing.asc') }}""#,
        ),
        (
            "/etc/apt/keyrings/vendor.gpg",
            r#""{{ lookup('other', 'vendor.asc') }}""#,
        ),
    ] {
        let (dir, status, _, report) = convert_text("source-gap", &source.replace(from, to));
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(status, 1, "{to}\n{report}");
        assert!(report.contains("not converted:"), "{to}\n{report}");
    }
}

#[test]
fn deb822_file_lookup_never_copies_an_unrecognized_file() {
    let source = r#"- hosts: all
  tasks:
    - deb822_repository:
        name: test
        uris: https://example.org/stable
        suites: ./
        signed_by: "{{ lookup('file', 'source.asc') }}"
"#;
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("deb822-key-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("files")).unwrap();
    fs::write(dir.join("a.yml"), source).unwrap();
    for (i, body) in [
        "not_for_output",
        "-----BEGIN PGP PUBLIC KEY BLOCK-----\nnot_for_output",
        "-----BEGIN PGP PUBLIC KEY BLOCK-----\n-----BEGIN OTHER-----\nnot_for_output\n-----END OTHER-----\n-----END PGP PUBLIC KEY BLOCK-----",
    ].iter().enumerate() {
        fs::write(dir.join("files/source.asc"), body).unwrap();
        let out = format!("out{i}");
        let (status, report) = runcil(&dir, &["convert", "a.yml", "-o", &out]);
        assert_eq!(status, 1, "{report}");
        assert!(!report.contains("not_for_output"), "{report}");
        let files = dir.join(out);
        let scenario = fs::read_to_string(files.join("a.rcl")).unwrap();
        assert!(!scenario.contains("not_for_output"));
        assert!(!files.join("files/source.asc").exists());
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn literal_ranges_and_path_parts_need_no_external_functions() {
    for (i, expression) in [
        "range(4) | list | join('/')",
        "range(-3,4,2) | list | join('/')",
        "range(4,-3,-2) | list | join('/')",
        "range(4,-3) | list | length",
        "range(9223372036854775806,9223372036854775807,2) | list | length",
        "range(-9223372036854775807,-9223372036854775806,5) | list | length",
        "range(1024) | list | length",
        "path | splitext | first",
        "path | splitext | last",
        "(path | splitext)[0]",
        "(path | splitext)[-1]",
        "(path | splitext)[-2]",
        "(path | splitext)[1]",
        "path | splitext | list | join('/')",
        "1 if port in range(1,65536) else 0",
        "1 if port not in range(8,3,-1) else 0",
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: localhost\n  gather_facts: false\n  tasks:\n    - debug: {{msg: \"{{{{ {expression} }}}}\"}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("range-ext-{i}"), &play);
        assert_eq!(status, 0, "{i} {report}");
        assert!(
            !scenario.contains("param range") && !scenario.contains("fail "),
            "{i} {scenario}"
        );
        if expression.contains("65536") {
            assert!(
                scenario.len() < 500 && scenario.contains("65536"),
                "{scenario}"
            );
        }
        for file in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", file]);
            assert_eq!(code, 0, "{i} {log}\n{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_range_or_split_must_have_the_expected_arguments_and_result() {
    for (i, expression) in [
        "range() | list",
        "range(4,5,0) | list",
        "range(1, 3, 1, 2) | list",
        "range(1, 4, step=1) | list",
        "range(stop) | list",
        "range(4.0) | list",
        "range(true) | list",
        "range(9223372036854775807) | list",
        "range(1025) | list",
        "range(3)",
        "range(3) | list(1)",
        "1 if port in range(1, 10, 2) else 0",
        "path | splitext('x') | first",
        "path | splitext(foo=1) | last",
        "(path | splitext)[2]",
        "(path | splitext)[-3]",
        "(path | splitext)[index]",
        "42 | splitext | last",
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: localhost\n  gather_facts: false\n  tasks:\n    - debug: {{msg: \"{{{{ {expression} }}}}\"}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("range-ext-bad-{i}"), &play);
        assert_eq!(status, 1, "{i} {report}\n{scenario}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(code, 3, "{i} {log}");
        assert!(scenario.contains("fail "), "{i} {scenario}");
        fs::remove_dir_all(dir).unwrap();
    }
    let play = "- hosts: localhost\n  vars: { range: 2 }\n  tasks:\n    - debug: {msg: '{{ range(3) | list | length }}'}\n";
    let (dir, status, _, report) = convert_text("range-shadowed", play);
    assert_eq!(status, 1, "{report}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn path_parts_honor_inventory_shadowing_of_range() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("convert-sequence-shadow-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("hosts.yml"),
        "all:\n  vars: { range: 2 }\n  hosts: { web: {} }\n",
    )
    .unwrap();
    fs::write(
        dir.join("a.yml"),
        r#"- hosts: all
  vars: { names: [red, blue] }
  tasks:
    - debug: {msg: "{{ item }}"}
      loop: "{{ range(2) | list }}"
"#,
    )
    .unwrap();
    let (status, report) = runcil(&dir, &["convert", "a.yml", "hosts.yml", "-o", "out"]);
    assert_eq!(status, 1, "{report}");
    assert!(
        report.contains("hides") && report.contains("range"),
        "{report}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn path_parts_check_only_the_selected_text_for_expansion_and_relative_paths() {
    for (i, (expr, why)) in [
        ("('/tmp/$USER.conf' | splitext)[0]", "variable USER"),
        ("('~/a.conf' | splitext) | first", "home directory"),
        ("('a.conf' | splitext)[-2]", "relative path"),
        ("('/tmp/dir.$ENV' | splitext)[1]", "variable ENV"),
        ("('/tmp/dir.$ENV' | splitext) | first", ""),
        ("('/tmp/.good' | splitext)[0]", ""),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  tasks:\n    - copy:\n        content: ok\n        dest: \"{{{{ {expr} }}}}\"\n"
        );
        let (dir, status, _, report) = convert_text(&format!("part-path-{i}"), &play);
        assert_eq!(status, i32::from(!why.is_empty()), "{i} {report}");
        assert!(report.contains(why), "{i} {report}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(code, if why.is_empty() { 0 } else { 3 }, "{i} {log}");
        fs::remove_dir_all(dir).unwrap();
    }
    for (i, (dest, items)) in [
        ("(item | splitext)[0]", "['/tmp/a.txt', '/tmp/$ZIP.txt']"),
        (
            "'/tmp/' ~ item",
            "\"{{ ('name.$ZIP' | splitext) | list }}\"",
        ),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  tasks:\n    - copy:\n        content: ok\n        dest: \"{{{{ {dest} }}}}\"\n      loop: {items}\n"
        );
        let (dir, status, _, report) = convert_text(&format!("part-loop-{i}"), &play);
        assert_eq!(status, 1, "{i} {report}");
        assert!(report.contains("variable ZIP"), "{i} {report}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn expressions_have_the_forms_of_the_documentation() {
    let mut play = PLAY.to_owned();
    for (from, _) in TEXTS {
        play.push_str(&format!(
            "    - debug:\n        msg: \"{{{{ {from} }}}}\"\n"
        ));
    }
    for (i, (from, _)) in CONDITIONS.iter().enumerate() {
        play.push_str(&format!(
            "    - debug:\n        msg: condition {i}\n      when: {}\n",
            yaml_string(from)
        ));
    }
    let (dir, status, scenario, report) = convert_text("tables", &play);
    let mut wrong = Vec::new();
    if status != 0 {
        wrong.push(format!("status {status}:\n{report}"));
    }
    let steps: Vec<&str> = scenario
        .split("\n\n")
        .filter(|s| s.starts_with("message "))
        .collect();
    let (texts, conditions) = steps.split_at(TEXTS.len().min(steps.len()));
    for (i, (from, want)) in TEXTS.iter().enumerate() {
        let got = texts.get(i).copied().unwrap_or("nothing");
        if got.trim_end() != format!("message {want}") {
            wrong.push(format!("{from}\n  want message {want}\n  got  {got}"));
        }
    }
    for (i, (from, want)) in CONDITIONS.iter().enumerate() {
        let want = match *want {
            "true" => format!("message \"condition {i}\""),
            want => format!("message \"condition {i}\":\n    when: {want}"),
        };
        let got = conditions.get(i).copied().unwrap_or("nothing");
        if got.trim_end() != want {
            wrong.push(format!("{from}\n  want {want}\n  got  {got}"));
        }
    }
    let (status, text) = runcil(&dir.join("out"), &["check", "--os", "linux", "a.rcl"]);
    if status != 0 {
        wrong.push(format!("check {status}:\n{text}\n{scenario}"));
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A string of YAML in double quotes.
fn yaml_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

#[test]
fn setting_only_the_python_interpreter_writes_no_empty_block() {
    let source = r#"- hosts: all
  tasks:
    - name: Choose an interpreter
      set_fact:
        ansible_python_interpreter: /usr/bin/python3
"#;
    let more = format!("{source}    - command: echo ready\n");
    let mixed = format!("{source}        label: blue\n    - command: echo {{{{ label }}}}\n");
    let unsupported = format!("{source}    - unknown_module: x\n");
    for (i, (play, blocks, expected)) in [
        (source, 0, 0),
        (more.as_str(), 0, 0),
        (mixed.as_str(), 1, 0),
        (unsupported.as_str(), 0, 1),
    ]
    .iter()
    .enumerate()
    {
        let (dir, status, scenario, report) = convert_text(&format!("interpreter-{i}"), play);
        assert_eq!(status, *expected, "{report}");
        assert_eq!(scenario.matches("values:\n").count(), *blocks, "{scenario}");
        assert!(!scenario.contains("/usr/bin/python3"), "{scenario}");
        if *blocks != 0 {
            assert!(
                scenario.contains("blue") && scenario.contains("label"),
                "{scenario}"
            );
        }
        if *expected == 1 {
            assert!(report.contains("unknown_module"), "{report}");
        }
        let (status, report) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
        assert_eq!(status, 0, "{report}\n{scenario}");
        let (status, report) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(status, if *expected == 0 { 0 } else { 3 }, "{report}");
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn other_expressions_are_reported() {
    let mut play = PLAY.to_owned();
    let first = play.lines().count() + 1;
    for (from, _) in REPORTED {
        let text = if from.starts_with("{%") {
            (*from).to_owned()
        } else {
            format!("{{{{ {from} }}}}")
        };
        play.push_str(&format!(
            "    - debug:\n        msg: {}\n",
            yaml_string(&text)
        ));
    }
    play.push_str("    - debug:\n        msg: x\n      when: override is defined\n");
    let (dir, status, scenario, report) = convert_text("reported", &play);
    let mut wrong = Vec::new();
    if status != 1 {
        wrong.push(format!("status {status}"));
    }
    for (i, (from, want)) in REPORTED.iter().enumerate() {
        let start = format!("a.yml:{}: not converted: ", first + 2 * i);
        match report.lines().find(|l| l.starts_with(&start)) {
            Some(line) if line.contains(want) => {}
            other => wrong.push(format!("{from}\n  want {want}\n  got  {other:?}")),
        }
    }
    let (status, text) = runcil(&dir.join("out"), &["check", "--os", "linux", "a.rcl"]);
    if status != 0 {
        wrong.push(format!("check {status}:\n{text}\n{scenario}"));
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(wrong.is_empty(), "{}\n{report}", wrong.join("\n"));
}

fn converted_inventory(name: &str, text: &str) -> (i32, String, String) {
    let (dir, status, _, report) = convert_text(name, text);
    let output = fs::read_to_string(dir.join("out/a.yaml")).expect("inventory");
    fs::remove_dir_all(dir).expect("cleanup");
    (status, output, report)
}

#[cfg(unix)]
#[test]
fn inventory_names_reject_unproven_targets_before_export_or_run() {
    let play = "- hosts: all\n  gather_facts: false\n  tasks:\n    - debug: {msg: unreachable}\n";
    let quote = "put the name in quotes";
    let range = "the range of";
    let mapping = "a mapping";
    let child = "as a child group";
    let cycle = "a cycle";
    let missing = "undefined group";
    let mut failures = Vec::new();
    for (i, (file, hosts, reason)) in [
        ("hosts.ini", "x1\nx2\n[db]\nd1\n[top:children]\ndb\nungrouped\n", child),
        ("hosts.yml", "ungrouped: {hosts: {x1: {}, x2: {}}}\ntop: {children: {db: {hosts: {d1: {}}}, ungrouped: {}}}\n", child),
        ("hosts.ini", "[db]\nd1\n[top:children]\nall\n", child),
        ("hosts.yml", "top: {children: {all: {}}}\ndb: {hosts: {d1: {}}}\n", child),
        ("hosts.ini", "[db]\nd1\n[ungrouped:children]\ndb\n", "ungrouped cannot have children"),
        ("hosts.yml", "ungrouped: {children: {db: {hosts: {d1: {}}}}}\n", "ungrouped cannot have children"),
        ("hosts.ini", "[top]\nt1\n[top:children]\ntop\n", cycle),
        ("hosts.yml", "top: {hosts: {t1: {}}, children: {top: {}}}\n", cycle),
        ("hosts.ini", "[top]\nt1\n[top:children]\nbranch\n[branch:children]\ndb\n[db:children]\ntop\n", cycle),
        ("hosts.yml", "top: {hosts: {t1: {}}, children: {branch: {}}}\nbranch: {children: {top: {}}}\n", cycle),
        ("hosts.ini", "[db]\nd1\n[top:children]\nmissing\ndb\n", missing),
        ("hosts.ini", "[db]\nd1\n[top:children]\ndb#suffix\n", missing),
        ("hosts.ini", "[db]\nd1\n[top:children]\ndb ; text\n", "expected one child group"),
        ("hosts.ini", "[db]\nd1\n[top:vars]\nkey=value\n", missing),
        ("hosts.ini", "[top:children]\ndb\n[db:vars]\nkey=value\n[web]\nw1\n", missing),
        ("hosts.ini", "[web]\nzulu\nnode[01:3]\nbeta\n", range),
        ("hosts.ini", "[web]\nzulu\nnode[A:b:5]\nbeta\n", range),
        (
            "hosts.yml",
            "web:\n  hosts: {zulu: {}, 'node[00:001]': {}, beta: {}}\n",
            range,
        ),
        (
            "hosts.yml",
            "web:\n  hosts: {zulu: {}, no: {}, beta: {}}\n",
            quote,
        ),
        (
            "hosts.yml",
            "web:\n  hosts: {zulu: {}, ! no: {}, beta: {}}\n",
            quote,
        ),
        (
            "hosts.yml",
            "web:\n  hosts: {zulu: {}, !unsafe off: {}, beta: {}}\n",
            quote,
        ),
        (
            "hosts.yml",
            "web:\n  hosts: {zulu: {}, !!int 123: {}, beta: {}}\n",
            quote,
        ),
        ("hosts.yml", "web:\n  hosts: 3\n", quote),
        ("hosts.yml", "web:\n  hosts: {2026-03-01: {}}\n", quote),
        (
            "hosts.yml",
            "web:\n  hosts: {zulu: {}, ! '2026-03-01': {}}\n",
            quote,
        ),
        (
            "hosts.yml",
            "web:\n  children: {no: {hosts: {alpha: {}}}}\n",
            quote,
        ),
        ("hosts.yml", "no:\n  hosts: {alpha: {}}\n", quote),
        (
            "hosts.yml",
            "web:\n  hosts: {zulu: {}, alpha: wrong, beta: {}}\n",
            mapping,
        ),
        ("hosts.yml", "web:\n  hosts: [alpha, beta]\n", mapping),
        (
            "hosts.yml",
            "web:\n  vars: yes\n  hosts: {alpha: {}}\n",
            mapping,
        ),
        (
            "hosts.yml",
            "web:\n  vars: label\n  hosts: {alpha: {}}\n",
            mapping,
        ),
        ("hosts.yml", "web:\n  children: {group: [alpha]}\n", mapping),
        (
            "hosts.yml",
            "web:\n  hosts: {alpha: 'false', beta: {}}\n",
            mapping,
        ),
        (
            "hosts.yml",
            "web:\n  hosts: {alpha: [x], beta: {}}\n",
            mapping,
        ),
        (
            "hosts.yml",
            "web:\n  hosts: {alpha: true, beta: {}}\n",
            mapping,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = layout(
            &format!("inventory-name-{i}"),
            &[(file, hosts), ("site.yml", play)],
        );
        for args in [
            &["convert", file, "-o", "out"][..],
            &["run", "--inventory", file, "site.yml", "--limit", "absent"],
        ] {
            let (code, log) = runcil(&dir, args);
            if code != 2
                || !log.contains(file)
                || !log.contains(reason)
                || dir.join("out/hosts.yaml").exists()
            {
                failures.push(format!("{i} {args:?}: {code}: {log}"));
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[cfg(unix)]
#[test]
fn inventory_names_keep_explicit_strings_ini_names_and_valid_ranges() {
    for (file, hosts) in [
        (
            "hosts.ini",
            "[web]\nno\n123\n2026-03-01\nnode[z:A][01:03:2]\n",
        ),
        (
            "hosts.yml",
            "web:\n  hosts: {'no': false, !!str 123: 0, \"2026-03-01\": [], 'node[z:A][01:03:2]': ''}\n",
        ),
    ] {
        let dir = layout(&format!("inventory-ok-{file}"), &[(file, hosts)]);
        let (code, log) = runcil(&dir, &["convert", file, "-o", "out"]);
        assert_eq!(code, 0, "{log}");
        let text = fs::read_to_string(dir.join("out/hosts.yaml")).unwrap();
        let names = text
            .lines()
            .filter_map(|s| s.strip_prefix("  ")?.split_once(':'))
            .map(|(key, _)| key.trim_matches('"'))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "123",
                "2026-03-01",
                "no",
                "nodeA01",
                "nodeA03",
                "nodez01",
                "nodez03"
            ],
            "{text}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn inventory_names_keep_empty_groups_and_the_builtin_ungrouped_child() {
    let mut failures = Vec::new();
    for (i, (file, hosts)) in [
        ("hosts.ini", "alpha\n[all:children]\nungrouped\nweb\n[web]\nbeta\n"),
        ("hosts.yml", "all:\n  children:\n    ungrouped: {hosts: {alpha: {}}}\n    web: {hosts: {beta: {}}}\n"),
        ("hosts.yml", "empty: !!null null\nweb: {hosts: {alpha: {}, beta: {}}}\n"),
        ("hosts.yml", "empty: {hosts: !!null null}\nweb: {vars: !!null null, children: !!null null, hosts: {alpha: {}, beta: {}}}\n"),
    ]
    .into_iter().enumerate() {
        let dir = layout(&format!("builtin-child-{i}"), &[(file, hosts)]);
        let (code, log) = runcil(&dir, &["convert", file, "-o", "out"]);
        let text = fs::read_to_string(dir.join("out/hosts.yaml")).unwrap_or_default();
        if code != 0 || !text.contains("alpha") || !text.contains("beta") || text.contains("null") {
            failures.push(format!("{i}: {log}\n{text}"));
        }
        fs::remove_dir_all(dir).unwrap();
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[cfg(unix)]
#[test]
fn inventory_login_keeps_the_selected_hosts_value() {
    let play = r#"- hosts: web
  gather_facts: false
  roles: [profile]
  tasks:
    - debug: {msg: "{{ ansible_ssh_user | default('unset') }}"}
    - debug: {msg: "{{ ansible_user }}"}
      when: ansible_user is defined
"#;
    let task = r#"- copy:
    dest: "/home/{{ ansible_user }}/.profile"
    content: profile
  become: true
"#;
    let hosts = r#"web:
  vars: {ansible_user: deploy}
  hosts:
    first:
    second: {ansible_user: builder}
    third: {ansible_ssh_user: deploy}
"#;
    let dir = layout(
        "login-host",
        &[
            ("site.yml", play),
            ("roles/profile/tasks/main.yml", task),
            ("hosts.yml", hosts),
        ],
    );
    let (code, log) = runcil(&dir, &["convert", "site.yml", "hosts.yml", "-o", "out"]);
    assert_eq!(code, 0, "{log}");
    let out = dir.join("out");
    let inv = fs::read_to_string(out.join("hosts.yaml")).unwrap();
    assert!(
        inv.contains("first: {user: deploy")
            && inv.contains("second: {user: builder")
            && inv.contains("third: {user: deploy"),
        "{inv}"
    );
    let source = fs::read_to_string(out.join("site.rcl")).unwrap();
    assert!(
        source.contains(".user ?? \"unset\"") && source.contains(".user is present"),
        "{source}"
    );
    let role = fs::read_to_string(out.join("roles/profile/profile.rcl")).unwrap();
    assert!(
        role.contains(".user is missing") && role.contains("/home/") && role.contains("/.profile"),
        "{role}"
    );
    for code in [&source, &role] {
        assert!(
            !code.contains("param ansible_") && !code.contains("localUser"),
            "{code}"
        );
    }
    for (root, path) in [(&dir, "site.yml"), (&out, "site.rcl")] {
        let (code, log) = runcil(root, &["check", "--os", "linux", path]);
        assert_eq!(code, 0, "{path}: {log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn inventory_login_rejects_conflicting_effective_aliases_before_export() {
    let hosts = "web:\n  vars: {ansible_ssh_user: old_login}\n  hosts: {server: {}}\n";
    for (slot, files) in [
        (
            "ini",
            vec![(
                "hosts",
                "[web]\nserver ansible_ssh_user=old_login ansible_user=new_login\n",
            )],
        ),
        (
            "group",
            vec![
                ("hosts", hosts),
                ("host_vars/server.yml", "ansible_user: new_login\n"),
            ],
        ),
        (
            "local",
            vec![
                ("hosts", hosts),
                (
                    "host_vars/server.yml",
                    "ansible_connection: local\nansible_user: new_login\n",
                ),
            ],
        ),
    ] {
        let dir = layout(&format!("login-conflict-{slot}"), &files);
        let (code, log) = runcil(&dir, &["convert", "hosts", "-o", "out"]);
        assert_ne!(code, 0, "{slot}: {log}");
        assert!(
            log.contains("ansible_user")
                && log.contains("ansible_ssh_user")
                && log.contains("server"),
            "{slot}: {log}"
        );
        assert!(
            !log.contains("old_login") && !log.contains("new_login"),
            "{log}"
        );
        assert!(
            !dir.join("out/hosts.yaml").exists() && !dir.join("out/hosts.args.yaml").exists(),
            "{slot}: {log}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn inventory_login_keeps_a_chain_of_optional_play_values() {
    let play = r#"- hosts: web
  gather_facts: false
  vars:
    profile: "{{ home }}/.profile"
    login: "{{ ansible_user }}"
    home: "/home/{{ login }}"
  tasks:
    - debug: {msg: "{{ home | default('/tmp') }}"}
    - debug: {msg: "{{ profile }}"}
      when: profile is defined
    - debug: {msg: "{{ home }}"}
"#;
    let dir = layout("login-alias", &[("site.yml", play)]);
    let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
    assert_eq!(code, 0, "{log}");
    let text = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
    assert!(
        text.lines()
            .filter(|l| l.starts_with("param "))
            .eq(["param host: Host"])
            && text.contains("/home/")
            && text.contains(".profile")
            && text.contains("/tmp")
            && text.contains("The variable home has no value"),
        "{text}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn inventory_login_rejects_unusable_values_without_printing_them() {
    for (i, value) in [
        "null",
        "true",
        "''",
        "'  '",
        "[bad_login]",
        "'{{ bad_login }}'",
        "'ENC[AES256_GCM,data:bad_login]'",
    ]
    .into_iter()
    .enumerate()
    {
        let hosts = format!("all:\n  hosts:\n    server:\n      ansible_user: {value}\n");
        let dir = layout(&format!("login-invalid-{i}"), &[("hosts.yml", &hosts)]);
        let (code, log) = runcil(&dir, &["convert", "hosts.yml", "-o", "out"]);
        assert_ne!(code, 0, "{value}: {log}");
        assert!(
            log.contains("ansible_user") && !log.contains("bad_login"),
            "{log}"
        );
        assert!(!dir.join("out/hosts.yaml").exists(), "{log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn inventory_login_compares_the_winning_values_and_keeps_a_common_default() {
    let hosts = r#"web:
  vars: {ansible_user: deploy, ansible_ssh_user: deploy}
  hosts:
    first: {ansible_user: old_login}
    second:
"#;
    let dir = layout(
        "login-common",
        &[
            ("hosts.yml", hosts),
            ("host_vars/first.yml", "ansible_user: deploy\n"),
        ],
    );
    let (code, log) = runcil(&dir, &["convert", "hosts.yml", "-o", "out"]);
    assert_eq!(code, 0, "{log}");
    let inv = fs::read_to_string(dir.join("out/hosts.yaml")).unwrap();
    assert!(
        inv.contains("defaults:")
            && inv.matches("user: deploy").count() == 1
            && !inv.contains("old_login"),
        "{inv}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn inventory_login_supplies_only_a_declared_local_user() {
    let play = "- hosts: all\n  gather_facts: false\n  tasks:\n    - debug: {msg: \"{{ ansible_user | default('unset') }}\"}\n";
    for (i, (field, login)) in [
        ("", None),
        ("\n      ansible_ssh_user: app", Some("app")),
        ("\n      ansible_user: builder", Some("builder")),
    ]
    .into_iter()
    .enumerate()
    {
        let hosts =
            format!("all:\n  hosts:\n    localbox:\n      ansible_connection: local{field}\n");
        let dir = layout(
            &format!("login-local-{i}"),
            &[("hosts.yml", &hosts), ("site.yml", play)],
        );
        let (code, log) = runcil(&dir, &["convert", "hosts.yml", "site.yml", "-o", "out"]);
        assert_eq!(code, 0, "{log}");
        let args = fs::read_to_string(dir.join("out/hosts.args.yaml")).unwrap();
        assert!(
            args.contains("localbox") && !args.contains("ansible_"),
            "{args}"
        );
        assert_eq!(args.contains("user:"), login.is_some(), "{args}");
        if let Some(value) = login {
            assert!(args.contains(value), "{args}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn inventory_references_use_each_hosts_final_values() {
    let (status, output, report) = converted_inventory(
        "references",
        r#"all:
  vars:
    port: 8080
    base: "{{ domain }}:{{ port }}"
    url: "http://{{ base }}/"
    settings: {ports: ["{{ port }}"], active: "{{ enabled }}"}
    enabled: true
    alias: "{{ settings }}"
  children:
    web:
      vars:
        domain: web.example.test
      hosts:
        first:
        second:
          port: 9090
          enabled: false
          domain: second.example.test
          welcome: "At {{ url }}"
"#,
    );
    assert_eq!(status, 0, "{report}");
    assert!(!output.contains("{{"), "{output}");
    let (first, rest) = output.split_once("  second:").expect("second");
    let second = rest.split_once("\ngroups:").expect("groups").0;
    for (host, address, port, enabled) in [
        (first, "web.example.test", 8080, true),
        (second, "second.example.test", 9090, false),
    ] {
        let url = format!("http://{address}:{port}/");
        assert!(host.contains(&format!("url: \"{url}\"")), "{output}");
        for key in ["settings", "alias"] {
            let map = format!("{key}: {{ports: [{port}], active: {enabled}}}");
            assert!(host.contains(&map), "{output}");
        }
    }
    assert!(
        second.contains("welcome: \"At http://second.example.test:9090/\""),
        "{output}"
    );
}

#[test]
fn download_fields_are_checked_for_the_entire_loop() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/effects/release-files/roles/release");
    let values = fs::read_to_string(source.join("vars/main.yml")).unwrap();
    let tasks = fs::read_to_string(source.join("tasks/main.yml")).unwrap();
    let no_digest = tasks
        .lines()
        .filter(|s| !s.contains("checksum:"))
        .collect::<Vec<_>>()
        .join("\n");
    let digest = values
        .lines()
        .last()
        .unwrap()
        .trim()
        .strip_prefix("digest: ")
        .unwrap();
    let no_mode = tasks
        .lines()
        .filter(|s| !s.contains("mode:"))
        .collect::<Vec<_>>()
        .join("\n");
    for (i, (defaults, fields, actions, ok)) in [
        (
            false,
            values.replace(digest, &digest.to_ascii_uppercase()),
            tasks.clone(),
            true,
        ),
        (
            false,
            values.replace("0755", "0640"),
            no_digest.clone(),
            true,
        ),
        (false, values.clone(), no_mode.clone(), true),
        (false, values.replace("0755", "0789"), tasks.clone(), false),
        (false, values.replace("0755", "4755"), tasks.clone(), false),
        (
            false,
            values.replace("    mode: \"0755\"", ""),
            tasks.clone(),
            false,
        ),
        (
            false,
            values.replace("0755", "{{ chosen }}"),
            no_digest.clone(),
            false,
        ),
        (
            false,
            values.replace(digest, &"x".repeat(64)),
            tasks.clone(),
            false,
        ),
        (
            false,
            values.replace(digest, &digest[1..]),
            tasks.clone(),
            false,
        ),
        (
            false,
            values.replace(digest, "'{{ chosen }}'"),
            no_mode.clone(),
            false,
        ),
        (
            false,
            values.clone(),
            tasks.replace("sha256:", "sha1:"),
            false,
        ),
        (
            false,
            values.clone(),
            tasks.replace("artifact.digest", "artifact.digest | upper"),
            false,
        ),
        (true, values.clone(), no_digest, false),
        (true, values.clone(), no_mode, false),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("download-{i}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let vars = dir.join(if defaults {
            "download/defaults"
        } else {
            "download/vars"
        });
        fs::create_dir_all(&vars).unwrap();
        fs::create_dir_all(dir.join("download/tasks")).unwrap();
        fs::write(vars.join("main.yml"), fields).unwrap();
        fs::write(dir.join("download/tasks/main.yml"), &actions).unwrap();
        let (code, report) = runcil(&dir, &["convert", "download", "-o", "out"]);
        assert_eq!(code, if ok { 0 } else { 1 }, "case {i}: {report}");
        let result = fs::read_to_string(dir.join("out/download.rcl")).unwrap();
        if ok {
            assert_eq!(
                result.contains("[artifact.mode]"),
                actions.contains("mode:"),
                "{result}"
            );
            assert_eq!(
                result.contains("sha256: lower(artifact.digest)"),
                actions.contains("checksum:"),
                "{result}"
            );
            let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/download.rcl"]);
            assert_eq!(code, 0, "case {i}: {log}\n{result}");
        } else {
            assert!(report.contains("not converted:"), "case {i}: {report}");
            assert!(!result.contains("net.download "), "case {i}: {result}");
        }
    }
}

#[test]
fn inventory_references_do_not_expand_unknown_or_secret_values() {
    let (status, output, report) = converted_inventory(
        "unresolved",
        r#"all:
  vars:
    missing: "{{ undefined_value }}"
    a: "{{ b }}"
    b: "prefix {{ a }}"
    password: !vault encrypted_payload
    hidden: "value={{ password }}"
    nested: {data: "{{ hidden }}"}
    env: "{{ lookup('env', 'USER') }}"
    alias: "{{ ansible_password }}"
    override: "{{ inventory_hostname }}"
    ok: "safe"
    path: "{{ ok }}/leaf"
  hosts:
    foo:
      ansible_password: do_not_copy
      ansible_host: "{{ unknown_address }}"
      inventory_hostname: ignored
"#,
    );
    assert_eq!(status, 1, "{report}");
    for name in [
        "missing",
        "a",
        "b",
        "hidden",
        "nested",
        "env",
        "alias",
        "override",
        "ansible_host",
    ] {
        assert!(
            report.contains(&format!("the value of {name} is not converted")),
            "{report}"
        );
        assert!(!output.contains(&format!("{name}: ")), "{output}");
    }
    assert!(output.contains("path: safe/leaf"), "{output}");
    for bad in ["do_not_copy", "encrypted_payload", "address:"] {
        assert!(
            !output.contains(bad) && !report.contains(bad),
            "{output}\n{report}"
        );
    }
}

#[test]
fn local_tls_tasks_require_safe_paths_modes_and_lifetimes() {
    for (i,(task,want)) in [
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0600'}", "tls.privateKey \"/etc/server.key\":"),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0600', type: RSA, size: 4096}", "mode: 0o600"),
        ("community.crypto.openssl_csr: {path: /etc/req, mode: '0640', privatekey_path: /etc/server.key, common_name: 'node.example'}", "commonName: \"node.example\""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '+90d'}", "tls.selfSigned \"/etc/cert\":"),
        ("x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '+3650d'}", "days: 3650"),
        ("other.openssl_privatekey: {path: /etc/server.key, mode: '0600'}", ""),
        ("ansible.builtin.openssl_privatekey: {path: /etc/server.key, mode: '0600'}", ""),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key}", ""),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0644'}", ""),
        ("community.crypto.openssl_privatekey: {path: relative.pem, mode: '0600'}", ""),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0600', force: true}", ""),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0600', state: absent}", ""),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0600', type: ECC}", ""),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0600', size: 2048}", ""),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0600', regenerate: always}", ""),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0600', passphrase: DO_NOT_COPY}", ""),
        ("community.crypto.openssl_privatekey: {path: /etc/server.key, mode: '0600', return_content: true}", ""),
        ("community.crypto.openssl_csr: {path: /etc/req, mode: '0640', privatekey_path: /etc/server.key, common_name: 'node.example', subject_alt_name: ['DNS:node.invalid']}", ""),
        ("community.crypto.openssl_csr: {path: /etc/server.key, mode: '0640', privatekey_path: /etc/server.key, common_name: 'node.example'}", ""),
        ("community.crypto.openssl_csr: {path: /etc/req, mode: '0640', privatekey_content: DO_NOT_COPY, common_name: 'node.example'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: ownca, mode: '0644', selfsigned_not_after: '+90d'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/cert, provider: selfsigned, mode: '0644', selfsigned_not_after: '+90d'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/server.key, provider: selfsigned, mode: '0644', selfsigned_not_after: '+90d'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '+90d', privatekey_passphrase: DO_NOT_COPY}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '+90d', ignore_timestamps: false}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '+0d'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '-1d'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '+1h'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '++7d'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '+36501d'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '20300101000000Z'}", ""),
        ("community.crypto.x509_certificate: {path: /etc/cert, privatekey_path: /etc/server.key, csr_path: /etc/req, provider: selfsigned, mode: '0644', selfsigned_not_after: '{{ period }}'}", ""),
    ].iter().enumerate() {
        let play=format!("- hosts: all\n  gather_facts: false\n  tasks:\n    - {task}\n");
        let (dir,code,scenario,report)=convert_text(&format!("tls-files-{i}"),&play);
        assert_eq!(code,i32::from(want.is_empty()),"{task}: {report}\n{scenario}");
        assert!(!scenario.contains("DO_NOT_COPY") && !report.contains("DO_NOT_COPY"));
        if want.is_empty() {
            assert!(report.contains("not converted:"),"{report}");
            assert!(!scenario.contains("\ntls."),"{scenario}");
        } else {
            assert!(scenario.contains(want),"{task}: {scenario}");
            for entry in ["a.yml","out/a.rcl"] {
                let (code,log)=runcil(&dir,&["check","--os","linux",entry]);
                assert_eq!(code,0,"{entry}: {log}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn literal_words_do_not_defer_role_variables() {
    for (i, (vars, tasks, expected)) in [
        (
            "chosen: \"{{ 'probe.txt' }}\"\n",
            "- copy: {src: '{{ chosen }}', dest: /srv/sample}\n",
            r#"content: @embed("./files/probe.txt")"#,
        ),
        (
            "suffix: ok\nlabel: 'probe={{ suffix }}'\n",
            "- include_vars: site.yml\n- debug: {msg: '{{ copied }}'}\n",
            "copied: label",
        ),
        (
            "files: {probe: probe.txt}\nchosen: '{{ files.probe }}'\n",
            "- copy: {src: '{{ chosen }}', dest: /srv/sample}\n",
            r#"content: @embed("./files/probe.txt")"#,
        ),
    ]
    .iter()
    .enumerate()
    {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("role-words-{i}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for kind in ["tasks", "vars", "files"] {
            fs::create_dir_all(dir.join("show").join(kind)).unwrap();
        }
        fs::write(dir.join("show/files/probe.txt"), "sample literal\n").unwrap();
        fs::write(dir.join("show/vars/main.yml"), vars).unwrap();
        fs::write(dir.join("show/vars/site.yml"), "copied: '{{ label }}'\n").unwrap();
        let prep = "- command: printf blue\n  register: probe\n  changed_when: false\n";
        fs::write(dir.join("show/tasks/main.yml"), format!("{prep}{tasks}")).unwrap();
        let (status, report) = runcil(&dir, &["convert", "show", "-o", "out"]);
        assert_eq!(status, 0, "{i}: {report}");
        let result = fs::read_to_string(dir.join("out/show.rcl")).unwrap();
        assert!(result.contains(expected), "{result}");
        if i != 1 {
            assert_eq!(
                fs::read_to_string(dir.join("out/files/probe.txt")).unwrap(),
                "sample literal\n"
            );
        }
        assert!(!result.contains("param copied:"), "{result}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/show.rcl"]);
        assert_eq!(code, 0, "{log}\n{result}");
    }
}

#[test]
fn flushed_role_actions_stay_in_their_play_and_session() {
    let both = "- hosts: all\n  roles: [base, extra]\n";
    let action = "- name: reload\n  service: {name: worker, state: restarted}\n";
    let first = "- command: write-base\n  notify: reload\n- meta: flush_handlers\n";
    let second = "- command: write-extra\n  notify: reload\n- meta: flush_handlers\n";
    let pending = "- command: write\n  notify: reload\n";
    let config = "- copy: {content: v1, dest: /srv/config}\n  notify: reload\n";
    let data = "- copy: {content: v1, dest: /srv/data}\n  notify: reload\n";
    for (n, (play, handler, owner, next, ok)) in [
        (both, action, config, data, true),
        ("- hosts: all\n  roles: [extra, base]\n", action, config, data, true),
        (both, "- name: reload\n  command: apply\n", config, data, true),
        (both, "- name: reload\n  command: apply\n  listen: worker\n", config, data, false),
        (both, "- name: reload\n  command: apply {{ arg }}\n", config, data, false),
        (both, "- name: reload\n  command: apply\n  when: ready\n", config, data, false),
        ("- hosts: all\n  roles: [base, {role: extra, become: true}]\n", action, config, data, false),
        (both, action, config, "- copy: {content: v1, dest: /srv/data}\n  notify: other\n", false),
        (both, action, first, second, true),
        (both, action, first, "- block:\n    - command: write-extra\n      notify: reload\n  when: enabled\n- meta: flush_handlers\n", true),
        ("- hosts: all\n  become: true\n  roles: [{role: base}, {role: extra}]\n", action, first, second, true),
        (both, "- name: reload\n  ansible.builtin.service: {name: worker, state: reloaded}\n", first, second, true),
        (both, action, pending, second, false),
        (both, action, first, pending, false),
        (both, action, first, "- meta: flush_handlers\n- command: write-extra\n  notify: reload\n", false),
        (both, "- name: reload\n  service: {name: '{{ app }}', state: restarted}\n", first, second, false),
        (both, "- name: reload\n  command: echo {{ message }}\n", first, second, false),
        (both, "- name: reload\n  command: echo ok\n  when: enabled\n", first, second, false),
        (both, "- name: reload\n  command: echo ok\n  listen: news\n", first, second, false),
        (both, "- name: reload\n  command: first\n- name: reload\n  command: second\n", first, second, false),
        ("- hosts: all\n  roles: [extra, base]\n", action, first, second, false),
        ("- hosts: all\n  roles: [base, {role: extra, become: true}]\n", action, first, second, false),
        ("- hosts: all\n  roles: [{role: base, when: enabled}, extra]\n", action, first, second, false),
        ("- hosts: all\n  roles: [base, extra]\n- hosts: all\n  roles: [extra]\n", action, first, second, false),
        ("- hosts: all\n  roles: [base, extra]\n  handlers:\n    - name: also\n      listen: reload\n      command: listener\n", action, first, second, false),
    ].iter().enumerate() {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("queues-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in [
            ("play.yml", *play),
            ("roles/base/handlers/main.yml", *handler),
            ("roles/base/tasks/main.yml", *owner),
            ("roles/extra/tasks/main.yml", *next),
        ] {
            let path=dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let (code, report)=runcil(&dir, &["convert","play.yml","-o","out"]);
        assert_eq!(code, i32::from(!ok), "row {n}: {report}");
        if *ok {
            for entry in ["play.yml", "out/play.rcl"] {
                let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
                assert_eq!(code, 0, "row {n}: {entry}: {log}");
            }
        } else {
            assert!(report.contains("not converted:"), "row {n}: {report}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_selected_role_uses_its_actual_playbook_scope() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-in-play-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let play = "- hosts: all\n  roles: [base, extra]\n";
    let action = "- name: reload\n  command: apply\n";
    let notify = "- command: write\n  notify: reload\n- meta: flush_handlers\n";
    for (name, text) in [
        ("site.yml", play),
        ("other.yml", "- hosts: all\n  roles: [base]\n"),
        (
            "second.yml",
            "- hosts: all\n  roles: [base, extra]\n- hosts: all\n  roles: [extra]\n",
        ),
        ("roles/base/handlers/main.yml", action),
        ("roles/base/tasks/main.yml", notify),
        ("roles/extra/tasks/main.yml", notify),
        ("outside/extra/tasks/main.yml", notify),
    ] {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let (status, log) = runcil(&dir, &["convert", "site.yml", "-o", "whole"]);
    assert_eq!(status, 0, "{log}");
    for (n, (a, b, ok)) in [
        ("site.yml", "roles/extra", true),
        ("roles/extra", "site.yml", true),
        ("site.yml", "roles/./extra", true),
        ("other.yml", "roles/extra", false),
        ("site.yml", "outside/extra", false),
        ("second.yml", "roles/extra", false),
    ]
    .iter()
    .enumerate()
    {
        let out = format!("paired-{n}");
        let (status, log) = runcil(&dir, &["convert", a, b, "-o", &out]);
        assert_eq!(status, i32::from(!ok), "row {n}: {log}");
        if *ok {
            for file in ["site.rcl", "roles/base/base.rcl", "roles/extra/extra.rcl"] {
                assert_eq!(
                    fs::read(dir.join("whole").join(file)).unwrap(),
                    fs::read(dir.join(&out).join(file)).unwrap(),
                    "row {n}: {file}"
                );
            }
            assert_eq!(
                fs::read_dir(dir.join(&out).join("roles/extra"))
                    .unwrap()
                    .count(),
                1
            );
            let (code, why) = runcil(
                &dir,
                &["check", "--os", "linux", &format!("{out}/site.rcl")],
            );
            assert_eq!(code, 0, "row {n}: {why}");
        } else {
            assert!(
                log.contains("not converted:") && log.contains("reload"),
                "row {n}: {log}"
            );
        }
    }
    let (status, log) = runcil(&dir, &["convert", "roles/extra", "-o", "alone"]);
    assert_eq!(status, 1, "{log}");
    assert!(
        log.contains("no handler") && log.contains("reload"),
        "{log}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_role_reads_registered_values_in_task_order() {
    for (i, (before, order)) in [
        (
            false,
            "label: 'value={{ text }}'\ntext: '{{ reading.stdout }}'\n",
        ),
        (
            false,
            "text: '{{ reading.stdout }}'\nlabel: 'value={{ text }}'\n",
        ),
        (
            true,
            "text: '{{ reading.stdout }}'\nlabel: 'value={{ text }}'\n",
        ),
    ]
    .iter()
    .enumerate()
    {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("later-{i}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("show/tasks")).unwrap();
        fs::create_dir_all(dir.join("show/vars")).unwrap();
        fs::write(dir.join("show/vars/main.yml"), order).unwrap();
        let initial = if *before {
            "- debug: {msg: '{{ label }}'}\n"
        } else {
            ""
        };
        let tasks = r#"- command: printf amber
  register: reading
  changed_when: false
- debug: {msg: '{{ label }}:{{ suffix }}'}
- command: printf green
  register: reading
  changed_when: false
- debug: {msg: '{{ label }}:{{ suffix }}'}
"#;
        fs::write(dir.join("show/tasks/main.yml"), format!("{initial}{tasks}")).unwrap();
        let (status, report) = runcil(&dir, &["convert", "show", "-o", "out"]);
        assert_eq!(status, 0, "{report}");
        let result = fs::read_to_string(dir.join("out/show.rcl")).unwrap();
        assert_eq!(result.contains("param reading:"), *before, "{result}");
        assert_eq!(result.matches("param suffix:").count(), 1, "{result}");
        let messages: Vec<_> = result
            .lines()
            .filter(|line| line.starts_with("message "))
            .collect();
        let expected = if *before {
            vec![
                r#"message "value=$(reading.stdout)""#,
                r#"message "value=$((reading_2.text ?? "")):$suffix""#,
                r#"message "value=$((reading_3.text ?? "")):$suffix""#,
            ]
        } else {
            vec![
                r#"message "value=$((reading.text ?? "")):$suffix""#,
                r#"message "value=$((reading_2.text ?? "")):$suffix""#,
            ]
        };
        assert_eq!(messages, expected, "{result}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/show.rcl"]);
        assert_eq!(code, 0, "{log}\n{result}");
    }
}

#[test]
fn inventory_references_in_an_address_never_guess_a_destination() {
    let (status, output, report) = converted_inventory(
        "addresses",
        r#"all:
  vars:
    suffix: example.test
    ansible_host: "api.{{ suffix }}"
  hosts:
    blue:
    green:
      suffix: internal.example.test
    v6:
      ip: "2001:db8::1"
      ansible_host: "{{ ip }}"
    blank:
      dest: ""
      ansible_host: "{{ dest }}"
    bad:
      dest: "two words"
      ansible_host: "{{ dest }}"
    missing:
      ansible_host: "{{ does_not_exist }}"
    secret:
      key: !vault encrypted_payload
      ansible_host: "{{ key }}"
"#,
    );
    assert_eq!(status, 1, "{report}");
    assert!(report.contains("not converted"), "{report}");
    assert_eq!(output.matches("address:").count(), 3, "{output}");
    for (name, address) in [
        ("blue", "api.example.test"),
        ("green", "api.internal.example.test"),
        ("v6", "\"2001:db8::1\""),
    ] {
        let start = output.split_once(&format!("  {name}:")).expect("host").1;
        let end = start
            .lines()
            .skip(1)
            .take_while(|line| line.starts_with("    "))
            .collect::<String>();
        let host = format!("{}{end}", start.lines().next().unwrap_or_default());
        assert!(host.contains(&format!("address: {address}")), "{output}");
    }
    assert!(!output.contains("encrypted_payload"), "{output}");
}

#[test]
fn a_dnf_metadata_refresh_needs_no_package() {
    for (i, (task, argv)) in [
        (
            "dnf: {update_cache: true}",
            Some(r#"exec ["dnf", "--quiet", "--refresh", "makecache"]"#),
        ),
        (
            "yum: {update_cache: yes, state: latest}",
            Some(r#"exec ["dnf", "--quiet", "--refresh", "makecache"]"#),
        ),
        (
            "dnf: {update_cache: true, enablerepo: 'crb,extras'}",
            Some(r#"exec ["dnf", "--quiet", "--refresh", "--enablerepo=crb", "--enablerepo=extras", "makecache"]"#),
        ),
        (
            "ansible.builtin.dnf: {update_cache: true, enablerepo: [crb]}",
            Some(r#"exec ["dnf", "--quiet", "--refresh", "--enablerepo=crb", "makecache"]"#),
        ),
        ("dnf: {update_cache: true, enablerepo: '{{ repos }}'}", None),
        ("dnf: {update_cache: '{{ refresh }}'}", None),
        ("dnf: {update_cache: false}", None),
        ("dnf: {update_cache: true, disablerepo: crb}", None),
        ("dnf: {update_cache: true, use_backend: dnf5}", None),
        ("dnf: {update_cache: true, state: nonsense}", None),
        ("dnf: {update_cache: true}\n      changed_when: true", None),
        ("dnf: {update_cache: true, name: ''}", None),
        ("package: {update_cache: true}", None),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - {task}\n      register: refreshed\n    - debug: {{msg: '{{{{ refreshed.changed }}}}'}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("dnf-metadata-{i}"), &play);
        assert_eq!(status, i32::from(argv.is_none()), "{task}: {report}\n{scenario}");
        let (direct, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        if let Some(argv) = argv {
            for text in [*argv, "when: not run.dryRun", "changedWhen: false"] {
                assert!(scenario.contains(text), "{task}: {text}\n{scenario}");
            }
            assert!(report.contains("a preview leaves the refresh"), "{report}");
            assert_eq!(direct, 0, "{task}: {log}");
            let (exported, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
            assert_eq!(exported, 0, "{task}: {log}\n{scenario}");
        } else {
            assert!(!scenario.contains("\nexec "), "{task}: {scenario}");
            assert!(report.contains("not converted:"), "{task}: {report}");
            assert_eq!(direct, 3, "{task}: {log}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_metadata_refresh_never_counts_as_changed() {
    let read = "    - debug: {msg: x}\n      when: meta.changed\n";
    for (i, (task, policy, has, lacks)) in [
        (
            "dnf: {update_cache: true}",
            "ignore_errors: true",
            "meta.changed == true",
            "meta.exitCode has value",
        ),
        (
            "dnf: {update_cache: true}",
            "failed_when: meta.changed",
            "failedWhen: false",
            "failedWhen: true",
        ),
        (
            "command: ask",
            "ignore_errors: true",
            "meta.exitCode has value",
            "meta.changed == true",
        ),
        (
            "command: ask",
            "failed_when: meta.changed",
            "failedWhen: true",
            "failedWhen: false",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - {task}\n      register: meta\n      {policy}\n{read}"
        );
        let (dir, status, scenario, report) = convert_text(&format!("dnf-changed-{i}"), &play);
        assert_eq!(status, 0, "{play}: {report}");
        assert!(scenario.contains(has), "{play}: {has}\n{scenario}");
        assert!(!scenario.contains(lacks), "{play}: {lacks}\n{scenario}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_preview_of_a_metadata_refresh_keeps_the_tasks_that_read_it() {
    let play = "- hosts: localhost\n  gather_facts: false\n  vars: {fresh: true}\n  tasks:\n    - dnf: {update_cache: true}\n      register: meta\n    - debug: {msg: by-code}\n      when: meta.rc == 0\n    - debug: {msg: by-test}\n      when: meta is not skipped\n    - debug: {msg: by-success}\n      when: meta is succeeded\n    - debug: {msg: wrongly-skipped}\n      when: meta is skipped\n    - dnf: {update_cache: true}\n      register: never\n      when: not fresh\n    - debug: {msg: by-guard}\n      when: never is skipped\n";
    let (dir, status, scenario, report) = convert_text("dnf-metadata-preview", play);
    assert_eq!(status, 0, "{report}\n{scenario}");
    for text in [
        "when: (meta.exitCode ?? 0) == 0",
        "when: not meta.skipped or run.dryRun",
        "when: not meta.failed",
        "when: meta.skipped and not run.dryRun",
        "when: never.skipped and not (run.dryRun and not fresh)",
    ] {
        assert!(scenario.contains(text), "{text}\n{scenario}");
    }
    for entry in ["a.yml", "out/a.rcl"] {
        let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
        assert_eq!(code, 0, "{entry}: {log}\n{scenario}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_shared_role_is_converted_once_for_all_its_callers() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-layers-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let put = |path: String, text: String| {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    };
    // Each role depends on both roles of the next layer, so 256 paths lead
    // to the last one.
    for layer in 0..8 {
        for side in ["a", "b"] {
            let role = format!("roles/{side}{layer}");
            let next = layer + 1;
            if next < 8 {
                put(
                    format!("{role}/meta/main.yml"),
                    format!("dependencies: [a{next}, b{next}]\n"),
                );
            }
            put(
                format!("{role}/tasks/main.yml"),
                "- debug: {msg: x}\n".into(),
            );
        }
    }
    put("a.yml".into(), "- hosts: all\n  roles: [a0, b0]\n".into());
    let (code, report) = runcil(
        &dir,
        &[
            "convert",
            "--project-root",
            ".",
            "--role-dir",
            "roles",
            "a.yml",
            "-o",
            "out",
        ],
    );
    assert_eq!(code, 0, "{report}");
    let files = tree(&dir.join("out"));
    let scenarios = files.keys().filter(|name| name.ends_with(".rcl"));
    assert_eq!(scenarios.count(), 17, "{:?}", files.keys());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_file_or_a_name_with_two_meanings_is_reported() {
    type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, i32, &'a str);
    let play = |body: &str| format!("- hosts: all\n  gather_facts: false\n{body}");
    let copies = "- copy: {src: x.txt, dest: /srv/x, mode: '0644'}\n";
    let nested = play("  roles: [q]\n");
    let both = play("  roles: [r, q]\n");
    let defaults = play("  roles: [r, s, q]\n");
    let account = play(
        "  vars: {user: root}\n  tasks:\n    - getent: {database: passwd, key: '{{ user }}'}\n    - template: {src: a.j2, dest: /srv/a, mode: '0644'}\n",
    );
    let imports = format!(
        "{}- import_playbook: sub/p.yml\n",
        play("  tasks:\n    - command: a\n")
    );
    let below = play("  tasks:\n    - command: 'cat {{ playbook_dir }}/f'\n");
    let shared = format!("{}- import_playbook: sub/p.yml\n", play("  roles: [r]\n"));
    let shared_below = play("  roles: [../roles/r]\n");
    let caller = "stands beside the tasks and in a role that calls this one";
    let cases: Vec<Case<'_>> = vec![
        (
            "caller",
            vec![
                ("a.yml", &nested),
                ("roles/q/tasks/main.yml", "- include_role: {name: r}\n"),
                ("roles/q/files/x.txt", "caller\n"),
                ("roles/r/tasks/main.yml", copies),
                ("roles/r/tasks/x.txt", "beside\n"),
            ],
            1,
            caller,
        ),
        // The first call has no calling role, and the second one has.
        (
            "second-caller",
            vec![
                ("a.yml", &both),
                ("roles/q/tasks/main.yml", "- include_role: {name: r}\n"),
                ("roles/q/files/x.txt", "caller\n"),
                ("roles/r/tasks/main.yml", copies),
                ("roles/r/tasks/x.txt", "beside\n"),
            ],
            1,
            caller,
        ),
        (
            "defaults",
            vec![
                ("a.yml", &defaults),
                ("roles/r/defaults/main.yml", "bar: one\n"),
                ("roles/r/tasks/main.yml", "- debug: {msg: '{{ bar }}'}\n"),
                ("roles/s/defaults/main.yml", "bar: two\n"),
                ("roles/s/tasks/main.yml", "- debug: {msg: '{{ bar }}'}\n"),
                (
                    "roles/q/tasks/main.yml",
                    "- template: {src: '{{ playbook_dir }}/templates/x.j2', dest: /srv/q, mode: '0644'}\n",
                ),
                ("templates/x.j2", "{{ bar | default('none') }}\n"),
            ],
            1,
            "the roles r and s have different defaults for bar",
        ),
        (
            "account",
            vec![
                ("a.yml", &account),
                (
                    "templates/a.j2",
                    "{% for user in ['root', 'daemon'] %}\n{{ ansible_facts.getent_passwd[user][4] }}\n{% endfor %}\n",
                ),
            ],
            1,
            "here a name of the template has it",
        ),
        // A loop item gives a part of the name of the template.
        (
            "looped-template",
            vec![
                ("a.yml", &defaults),
                ("roles/r/defaults/main.yml", "bar: one\n"),
                ("roles/r/tasks/main.yml", "- debug: {msg: '{{ bar }}'}\n"),
                ("roles/s/defaults/main.yml", "bar: two\n"),
                ("roles/s/tasks/main.yml", "- debug: {msg: '{{ bar }}'}\n"),
                (
                    "roles/q/tasks/main.yml",
                    "- template: {src: '{{ playbook_dir }}/templates/{{ item }}.j2', dest: '/srv/{{ item }}', mode: '0644'}\n  loop: [x, y]\n",
                ),
                ("templates/x.j2", "{{ bar | default('none') }}\n"),
                ("templates/y.j2", "y\n"),
            ],
            1,
            "the roles r and s have different defaults for bar",
        ),
        // The same beside the playbook itself.
        (
            "looped-beside",
            vec![
                ("a.yml", &defaults),
                ("roles/r/defaults/main.yml", "bar: one\n"),
                ("roles/r/tasks/main.yml", "- debug: {msg: '{{ bar }}'}\n"),
                ("roles/s/defaults/main.yml", "bar: two\n"),
                ("roles/s/tasks/main.yml", "- debug: {msg: '{{ bar }}'}\n"),
                (
                    "roles/q/tasks/main.yml",
                    "- template: {src: '{{ playbook_dir }}/t-{{ item }}.j2', dest: '/srv/{{ item }}', mode: '0644'}\n  loop: [x, y]\n",
                ),
                ("t-x.j2", "{{ bar | default('none') }}\n"),
                ("t-y.j2", "y\n"),
            ],
            1,
            "the roles r and s have different defaults for bar",
        ),
        // A role of both plays has the directory of each of them.
        (
            "shared-role",
            vec![
                ("a.yml", &shared),
                ("sub/p.yml", &shared_below),
                (
                    "roles/r/tasks/main.yml",
                    "- debug: {msg: '{{ playbook_dir }}'}\n",
                ),
            ],
            0,
            "the absolute directory of the playbook, sub here, on the controller",
        ),
        // Each scenario of the export has its own parameter.
        (
            "imported",
            vec![("a.yml", &imports), ("sub/p.yml", &below)],
            0,
            "the absolute directory of the playbook, sub here, on the controller",
        ),
    ];
    for (name, files, status, why) in cases {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("two-meanings-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        }
        let root = ["--project-root", "."];
        let (code, report) = runcil(&dir, &["convert", root[0], root[1], "a.yml", "-o", "out"]);
        assert_eq!(code, status, "{name}: {report}");
        assert!(report.contains(why), "{name}: {report}");
        // A direct run has one value of playbook_dir for all plays.
        let args = ["check", "--os", "linux", root[0], root[1], "a.yml"];
        let (code, log) = runcil(&dir, &args);
        assert_eq!(code, 3, "{name}: {log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn file_item_destinations_keep_expressions_on_the_target() {
    for (index, (module, keyword, var, folder)) in [
        ("ansible.builtin.copy", "loop", "item", "files"),
        ("template", "with_items", "entry", "templates"),
        ("ansible.legacy.template", "with_list", "item", "templates"),
    ]
    .into_iter()
    .enumerate()
    {
        let play = r#"- hosts: all
  gather_facts: false
  tasks:
    - MODULE:
        src: "{{ VAR.source }}"
        dest: "{{ VAR.target }}"
        mode: "0600"
      KEYWORD:
        - source: blue
          target: "{{ out }}/one"
        - source: green
          target: "{{ out }}/two"
      loop_control: {loop_var: VAR}
      register: result
    - debug: {msg: installed}
      when: result is changed
"#
        .replace("MODULE", module)
        .replace("KEYWORD", keyword)
        .replace("VAR", var);
        let dir = layout(
            &format!("item-dest-{index}"),
            &[
                ("site.yml", &play),
                (&format!("{folder}/blue"), "blue\n"),
                (&format!("{folder}/green"), "green\n"),
            ],
        );
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "exported"]);
        assert_eq!(code, 0, "{log}");
        let text = fs::read_to_string(dir.join("exported/site.rcl")).unwrap();
        assert!(
            text.contains("param out: string")
                && text.contains("/one")
                && text.contains("/two")
                && !text.contains("param item:")
                && !text.contains("param entry:")
                && text.matches("mode: 0o600").count() == 2,
            "{text}"
        );
        let (status, report) = runcil(&dir, &["check", "exported/site.rcl"]);
        assert_eq!(status, 0, "{report}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn file_item_destinations_do_not_expand_unknown_controller_files() {
    for (i, entry) in [
        "source: '{{ asset }}', target: '{{ out }}/one'",
        "source: '{{ item.target }}', target: '{{ out }}/two'",
        "source: blue, target: '{{ item.source }}'",
        "source: blue, target: '{{ out }}/one', extra: '{{ missing }}'",
        "source: ../blue, target: '{{ out }}/one'",
    ]
    .into_iter()
    .enumerate()
    {
        let play = r#"- hosts: all
  tasks:
    - copy:
        src: "{{ item.source }}"
        dest: "{{ item.target }}"
      loop:
        - {PAIR}
"#
        .replace("PAIR", entry);
        let dir = layout(
            &format!("item-dest-refuse-{i}"),
            &[("site.yml", &play), ("files/blue", "blue\n")],
        );
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "exported"]);
        assert_eq!(code, 1, "{entry}: {log}");
        assert!(log.contains("not converted:"), "{log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn file_item_destinations_keep_expressions_out_of_other_options() {
    for (i, options) in [
        "dest: '{{ item.target }}', mode: '{{ item.target }}'",
        "dest: '/srv/{{ item.target }}'",
        "dest: '{{ item.source }}'",
        "dest: !unsafe '{{ item.target }}'",
    ]
    .into_iter()
    .enumerate()
    {
        let play = r#"- hosts: all
  tasks:
    - copy: {src: "{{ item.source }}", OPTIONS}
      loop:
        - source: blue
          target: "{{ out }}/one"
"#
        .replace("OPTIONS", options);
        let dir = layout(
            &format!("item-dest-use-{i}"),
            &[("site.yml", &play), ("files/blue", "blue\n")],
        );
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "exported"]);
        assert_eq!(code, 1, "{options}: {log}");
        assert!(log.contains("not converted:"), "{log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn loops_keep_their_failures_handlers_and_protected_lists() {
    let handler = "  handlers:\n    - name: h\n      debug: {msg: h}\n";
    let secret =
        "    - command: ask\n      register: r\n      no_log: true\n      changed_when: false\n";
    // The tasks, the exit code, and texts of the scenario and of the report.
    type Case<'a> = (&'a str, String, i32, &'a [&'a str], &'a [&'a str]);
    let cases: [Case<'_>; 20] = [
        (
            "tolerated",
            "    - copy: {content: x, dest: '/srv/{{ item }}', mode: '0600', force: false}\n      loop: [a, b/c]\n      ignore_errors: true\n      register: r\n    - debug: {msg: x}\n      when: r is succeeded\n".into(),
            0,
            &["when: len([i for i in r.iterations when i.failed]) == 0"],
            &["r.succeeded"],
        ),
        (
            "protected",
            format!("{secret}    - copy: {{content: '{{{{ item }}}}', dest: /srv/a, mode: '0600'}}\n      loop: '{{{{ r.stdout_lines }}}}'\n      no_log: true\n"),
            0,
            &["maxFailures: 1000000000"],
            &["maxFailures: len("],
        ),
        (
            "omitted",
            format!("    - copy: {{content: x, dest: '/srv/{{{{ item }}}}', mode: '{{{{ m | default(omit) }}}}'}}\n      loop: [a, b]\n      notify: h\n{handler}"),
            0,
            &["    param m: int = 0", "        m: args.m", "mode: args.m"],
            &[],
        ),
        (
            "two-steps",
            "    - mysql_user: {name: '{{ item.name }}', password: '{{ item.password }}', priv: 'app.*:ALL'}\n      loop: [{name: a, password: b}, {name: c, password: d}]\n      no_log: true\n".into(),
            0,
            &["maxFailures: 3", "sensitive: true"],
            &[],
        ),
        (
            "files",
            format!("    - template: {{src: '{{{{ item }}}}.j2', dest: '/srv/{{{{ item }}}}', mode: '0600'}}\n      loop: [one, two]\n      ignore_errors: true\n      notify: h\n{handler}"),
            1,
            &["a file loop that notifies and whose failure does not end the play"],
            &[],
        ),
        (
            "files-rescue",
            format!("    - block:\n        - template: {{src: '{{{{ item }}}}.j2', dest: '/srv/{{{{ item }}}}', mode: '0600'}}\n          loop: [one, two]\n          notify: h\n      rescue:\n        - debug: {{msg: x}}\n{handler}"),
            1,
            &["a file loop that notifies and whose failure does not end the play"],
            &[],
        ),
        // Without either, a failure ends the play, and no handler runs.
        (
            "files-plain",
            format!("    - template: {{src: '{{{{ item }}}}.j2', dest: '/srv/{{{{ item }}}}', mode: '0600'}}\n      loop: [one, two]\n      notify: h\n{handler}"),
            0,
            &["notify: h"],
            &[],
        ),
        (
            "rescued-role",
            "    - block:\n        - include_role: {name: web}\n      rescue:\n        - debug: {msg: x}\n".into(),
            0,
            &["the end of the run lists them as pending"],
            &[],
        ),
        // The block can fail after this role, and then its handler still runs.
        (
            "rescued-last",
            "    - block:\n        - include_role: {name: last}\n        - command: b\n      rescue:\n        - debug: {msg: x}\n".into(),
            0,
            &["deferHandlers: true"],
            &["lists them as pending"],
        ),
        (
            "rescued-flush",
            format!("    - block:\n        - command: a\n          notify: h\n        - command: b\n        - meta: flush_handlers\n      rescue:\n        - debug: {{msg: x}}\n{handler}"),
            0,
            &["the end of the run lists them as pending"],
            &[],
        ),
        (
            "rescued-task",
            format!("    - block:\n        - command: a\n          notify: h\n      rescue:\n        - debug: {{msg: x}}\n{handler}"),
            0,
            &["notify: h"],
            &["lists them as pending"],
        ),
        // Names that an expression binds itself are no inputs.
        (
            "pairs",
            format!("    - copy: {{content: '{{{{ item.1 }}}}', dest: '/srv/{{{{ item.0.n }}}}-{{{{ item.1 }}}}', mode: '0600'}}\n      with_subelements: ['{{{{ people }}}}', keys]\n      notify: h\n{handler}"),
            0,
            &["operation runItems:", "for "],
            &[],
        ),
        (
            "inline",
            format!("    - copy: {{content: 'o:{{% for n in letters %}} -{{{{ n }}}}{{% endfor %}}', dest: '/srv/{{{{ item }}}}', mode: '0600'}}\n      loop: [a, b]\n      notify: h\n{handler}"),
            0,
            &["operation runItems:", "for n in letters"],
            &[],
        ),
        (
            "title",
            "    - name: 'seed {{ item.pw }}'\n      copy: {content: '{{ item.pw }}', dest: '/srv/{{ item.n }}', mode: '0600', force: false}\n      loop: [{n: a, pw: b}, {n: c, pw: d}]\n      no_log: true\n    - name: 'one {{ item }}'\n      copy: {content: '{{ item }}', dest: /srv/one, mode: '0600'}\n      loop: [a, b]\n      no_log: true\n    - name: 'word {{ word }}'\n      copy: {content: '{{ item }}', dest: /srv/two, mode: '0600'}\n      loop: [a, b]\n      no_log: true\n".into(),
            0,
            &["group \"Loop at a.yml:5\"", "title: \"word $word\""],
            &["seed ", "one "],
        ),
        (
            "defined",
            "    - copy: {content: x, dest: /srv/a, mode: '{{ m | default(omit) }}'}\n    - copy: {content: x, dest: /srv/b, mode: '0600'}\n      when: m is defined\n    - copy: {content: x, dest: /srv/c, mode: '0600'}\n      when: m is undefined\n".into(),
            0,
            &["when: args.m is present", "when: args.m is missing"],
            &[],
        ),
        // The value of a parameter for omit is no value where nobody gives it.
        (
            "given",
            "    - file: {path: /srv/d, state: directory, owner: '{{ own | default(omit) }}'}\n    - copy: {content: \"{{ own | default('usual') }}\", dest: /srv/e, mode: '0600'}\n    - template: {src: given.j2, dest: /srv/f, mode: '0600'}\n".into(),
            0,
            &["content: args.own ?? \"usual\"", "args.own ?? null"],
            &[],
        ),
        (
            "file-title",
            "    - name: 'write {{ item.pw }}'\n      template: {src: '{{ item.s }}.j2', dest: '/srv/{{ item.s }}', mode: '0600'}\n      loop: [{s: one, pw: zebra1}, {s: two, pw: zebra2}]\n      no_log: true\n    - name: Fixed\n      template: {src: '{{ item }}.j2', dest: '/srv/{{ item }}', mode: '0600'}\n      loop: [one, two]\n      no_log: true\n".into(),
            0,
            &["title: \"Fixed\""],
            &["zebra"],
        ),
        // The scope of the flush runs what the role gives to it.
        (
            "rescued-given",
            "    - block:\n        - include_role: {name: last}\n        - command: b\n        - meta: flush_handlers\n      rescue:\n        - debug: {msg: x}\n".into(),
            0,
            &["the end of the run lists them as pending"],
            &[],
        ),
        (
            "rescued-inner",
            "    - block:\n        - include_role: {name: outer}\n      rescue:\n        - debug: {msg: x}\n".into(),
            0,
            &["the end of the run lists them as pending"],
            &[],
        ),
        (
            "text-around",
            "    - template: {src: part.j2, dest: /srv/t, mode: '0600'}\n      vars: {vv: 'a-{{ word }}'}\n".into(),
            0,
            &["a-$word"],
            &[],
        ),
    ];
    for (name, tasks, status, has, lacks) in cases {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("loop-review-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  vars: {{word: wd, letters: [a, b], people: [{{n: x, keys: [k, l]}}]}}\n  tasks:\n{tasks}"
        );
        for (path, text) in [
            ("a.yml", play.as_str()),
            ("templates/one.j2", "one\n"),
            ("templates/two.j2", "two\n"),
            ("templates/part.j2", "{{ vv }}\n"),
            (
                "templates/given.j2",
                "{% if own is defined %}{{ own }}{% endif %} {{ own | default('none') }}\n",
            ),
            (
                "roles/outer/tasks/main.yml",
                "- include_role: {name: last}\n- command: b\n- meta: flush_handlers\n",
            ),
            (
                "roles/web/tasks/main.yml",
                "- command: a\n  notify: own\n- command: b\n",
            ),
            ("roles/last/tasks/main.yml", "- command: a\n  notify: own\n"),
            (
                "roles/last/handlers/main.yml",
                "- name: own\n  debug: {msg: x}\n",
            ),
            (
                "roles/web/handlers/main.yml",
                "- name: own\n  debug: {msg: x}\n",
            ),
        ] {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        }
        let (code, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
        assert_eq!(code, status, "{name}: {report}");
        let scenario = fs::read_to_string(dir.join("out/a.rcl")).expect("the scenario");
        let all = format!("{scenario}\n{report}");
        for text in has {
            assert!(all.contains(text), "{name}: {text}\n{all}");
        }
        for text in lacks {
            assert!(!all.contains(text), "{name}: {text}\n{all}");
        }
        for entry in ["a.yml", "out/a.rcl"] {
            let (code, log) = runcil(&dir, &["check", "--os", "linux", entry]);
            let expected = if status == 1 && entry == "a.yml" {
                3
            } else {
                0
            };
            assert_eq!(code, expected, "{name} {entry}: {log}\n{scenario}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn apt_removal_keeps_its_literal_selectors() {
    for (i,(task,want)) in [
        ("apt: {name: 'atlas-*', state: absent}", "apt.remove [\"atlas-*\"]"),
        ("ansible.builtin.apt: {pkg: ['abc-*-lib', 'abc-tool'], state: absent, purge: true, autoremove: true}", "apt.remove [\"abc-*-lib\", \"abc-tool\"]:\n    purge: true\n    autoremove: true"),
        ("apt: {package: 'lib.a, atlas+', state: absent, purge: yes}", "apt.remove [\"lib.a\", \"atlas+\"]:\n    purge: true"),
        ("apt: {name: 'atlas-tool', state: absent, autoremove: yes}", "autoremove: true"),
        ("apt: {name: ['atlas-*'], state: absent, autoremove: false, purge: false}", "apt.remove [\"atlas-*\"]"),
        ("apt: {name: 'atlas-*', state: present}", ""),
        ("apt: {name: 'atlas-*', state: absent, update_cache: true}", ""),
        ("apt: {name: 'atlas-*', state: absent, force: true}", ""),
        ("apt: {name: 'atlas-*', state: absent, purge: '{{ option }}'}", ""),
        ("apt: {name: 'atlas*', state: absent}", ""),
        ("apt: {name: '*', state: absent, purge: true}", ""),
        ("apt: {name: ['atlas-*', '*-lib'], state: absent}", ""),
        ("apt: {name: ['atlas-*', '{{ user_input }}'], state: absent}", ""),
        ("apt: {name: 'atlas-*-*', state: absent}", ""),
        ("apt: {name: 'atlas-?:i386', state: absent, purge: true}", ""),
        ("apt: {name: '--help', state: absent, purge: true}", ""),
        ("apt: {name: [], state: absent, autoremove: true}", ""),
        ("apt: {name: 'atlas=2', state: absent, purge: true}", ""),
        ("apt: {name: '{{ names }}', state: absent, purge: true}", ""),
        ("apt: {name: 'atlas-*', state: absent, allow_change_held_packages: true}", ""),
        ("apt: {name: 'atlas-*', state: absent, unknown: true}", ""),
        ("package: {name: 'atlas-*', state: absent}", ""),
    ].iter().enumerate() {
        let play=format!("- hosts: all\n  gather_facts: false\n  tasks:\n    - {task}\n");
        let (dir,code,scenario,report)=convert_text(&format!("remove-{i}"),&play);
        assert_eq!(code,i32::from(want.is_empty()),"{task}: {report}\n{scenario}");
        if want.is_empty() {
            assert!(report.contains("not converted:"),"{report}");
            assert!(!scenario.contains("apt.remove ")&&!scenario.contains("apt-get"),"{scenario}");
        } else {
            assert!(scenario.contains(want),"{task}: {scenario}");
            for entry in ["a.yml","out/a.rcl"] {
                let (code,log)=runcil(&dir,&["check","--os","linux",entry]);
                assert_eq!(code,0,"{entry}: {log}");
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_value_of_a_module_is_reported_where_ansible_has_another_one() {
    let sets = ("roles/a/tasks/main.yml", "- set_fact: {x: fromtask}\n");
    let shows = "- debug: {msg: '{{ x }}'}\n";
    let wins = "in Ansible the value of the task wins";
    let later = "Ansible runs the handler later";
    let again = "again: Ansible runs a role once";
    let abc = "  roles: [a, b, c]\n";
    let notifies = "- command: tool\n  notify: h\n";
    let handler = "- name: h\n  debug: {msg: '{{ x }}'}\n";
    type Files<'a> = Vec<(&'a str, &'a str)>;
    let cases: Vec<(&str, &str, Files<'_>, Option<&str>)> = vec![
        (
            "include-vars",
            "  roles: [a, b]\n",
            vec![
                sets,
                ("roles/b/vars/more.yml", "x: included\n"),
                (
                    "roles/b/tasks/main.yml",
                    "- include_vars: more.yml\n- debug: {msg: '{{ x }}'}\n",
                ),
            ],
            Some(wins),
        ),
        (
            "task-vars",
            "  roles: [a, b]\n",
            vec![
                sets,
                (
                    "roles/b/tasks/main.yml",
                    "- debug: {msg: '{{ x }}'}\n  vars: {x: own}\n",
                ),
            ],
            Some(wins),
        ),
        (
            "import-vars",
            "  roles: [a, b]\n",
            vec![
                sets,
                (
                    "roles/b/tasks/main.yml",
                    "- import_role: {name: c}\n  vars: {x: own}\n",
                ),
                ("roles/c/tasks/main.yml", shows),
            ],
            Some(wins),
        ),
        // The variables of a dynamic include win over a fact.
        (
            "include-role-vars",
            "  roles: [a, b]\n",
            vec![
                sets,
                (
                    "roles/b/tasks/main.yml",
                    "- include_role: {name: c}\n  vars: {x: own}\n",
                ),
                ("roles/c/tasks/main.yml", shows),
            ],
            None,
        ),
        (
            "play-fact",
            "  tasks:\n    - set_fact: {x: fromtask}\n    - include_role: {name: b}\n",
            vec![(
                "roles/b/tasks/main.yml",
                "- debug: {msg: '{{ x }}'}\n  vars: {x: own}\n",
            )],
            Some(wins),
        ),
        // Another name in vars does not matter.
        (
            "other-vars",
            "  roles: [a, b]\n",
            vec![
                sets,
                (
                    "roles/b/tasks/main.yml",
                    "- debug: {msg: '{{ x }} {{ y }}'}\n  vars: {y: own}\n",
                ),
            ],
            None,
        ),
        (
            "handler",
            abc,
            vec![
                sets,
                ("roles/b/tasks/main.yml", notifies),
                ("roles/b/handlers/main.yml", handler),
                ("roles/c/tasks/main.yml", "- set_fact: {x: later}\n"),
            ],
            Some(later),
        ),
        (
            "handler-register",
            abc,
            vec![
                sets,
                ("roles/b/tasks/main.yml", notifies),
                ("roles/b/handlers/main.yml", handler),
                ("roles/c/tasks/main.yml", "- command: tool\n  register: x\n"),
            ],
            Some(later),
        ),
        (
            "handler-flushed",
            abc,
            vec![
                sets,
                (
                    "roles/b/tasks/main.yml",
                    "- command: tool\n  notify: h\n- meta: flush_handlers\n",
                ),
                ("roles/b/handlers/main.yml", handler),
                ("roles/c/tasks/main.yml", "- set_fact: {x: later}\n"),
            ],
            None,
        ),
        (
            "handler-own-name",
            abc,
            vec![
                sets,
                ("roles/b/tasks/main.yml", notifies),
                (
                    "roles/b/handlers/main.yml",
                    "- name: h\n  block:\n    - command: tool\n      register: own\n      changed_when: false\n    - debug: {msg: '{{ own.stdout }}'}\n",
                ),
                ("roles/c/tasks/main.yml", "- set_fact: {other: later}\n"),
            ],
            None,
        ),
        (
            "repeated-role",
            "  roles: [b, c]\n",
            vec![
                ("roles/a/tasks/main.yml", "- set_fact: {x: base}\n"),
                ("roles/b/meta/main.yml", "dependencies: [a]\n"),
                ("roles/b/tasks/main.yml", "- set_fact: {x: custom}\n"),
                ("roles/c/meta/main.yml", "dependencies: [a]\n"),
                ("roles/c/tasks/main.yml", shows),
            ],
            Some(again),
        ),
        // A parameter of a role wins over a fact, also of a role inside it.
        (
            "nested-fact",
            "  roles: [{role: b, x: param}]\n",
            vec![
                (
                    "roles/b/tasks/main.yml",
                    "- include_role: {name: c}\n- debug: {msg: '{{ x }}'}\n",
                ),
                ("roles/c/tasks/main.yml", "- set_fact: {x: inner}\n"),
            ],
            Some("x is given to b and also set by a task inside it"),
        ),
        // The role keeps the given value, and a role inside it does not.
        (
            "nested-fact-kept",
            "  roles: [{role: b, x: param}]\n",
            vec![
                (
                    "roles/b/tasks/main.yml",
                    "- set_fact: {x: usual}\n  when: x is not defined\n- include_role: {name: c}\n- debug: {msg: '{{ x }}'}\n",
                ),
                ("roles/c/tasks/main.yml", "- set_fact: {x: inner}\n"),
            ],
            Some("x is given to b and also set by a task inside it"),
        ),
        (
            "given-kept",
            "  roles: [{role: b, x: param}]\n",
            vec![(
                "roles/b/tasks/main.yml",
                "- set_fact: {x: usual}\n  when: x is not defined\n- debug: {msg: '{{ x }}'}\n",
            )],
            None,
        ),
        // The tasks of the file stand in the play, because one notifies.
        (
            "nested-fact-placed",
            "  tasks:\n    - include_tasks: t.yml\n      vars: {x: param}\n  handlers:\n    - name: h\n      command: a\n",
            vec![
                (
                    "t.yml",
                    "- include_role: {name: c}\n- command: show {{ x }}\n  notify: h\n",
                ),
                ("roles/c/tasks/main.yml", "- set_fact: {x: inner}\n"),
            ],
            Some("x is given to the tasks of this file and also set in c"),
        ),
        (
            "nested-fact-loop",
            "  tasks:\n    - include_role: {name: b}\n      loop: [p, q]\n      loop_control: {loop_var: x}\n",
            vec![
                (
                    "roles/b/tasks/main.yml",
                    "- include_role: {name: c}\n- debug: {msg: '{{ x }}'}\n",
                ),
                ("roles/c/tasks/main.yml", "- set_fact: {x: inner}\n"),
            ],
            Some("x is given to b and also set by a task inside it"),
        ),
        // The play sets the variable before the first run and after it.
        (
            "repeated-same-file",
            "  tasks:\n    - set_fact: {x: early}\n    - import_role: {name: b}\n    - set_fact: {x: custom}\n    - import_role: {name: c}\n",
            vec![
                ("roles/a/tasks/main.yml", "- set_fact: {x: base}\n"),
                ("roles/b/meta/main.yml", "dependencies: [a]\n"),
                ("roles/b/tasks/main.yml", shows),
                ("roles/c/meta/main.yml", "dependencies: [a]\n"),
                ("roles/c/tasks/main.yml", shows),
            ],
            Some(again),
        ),
        // The second run is in a file of tasks.
        (
            "repeated-in-file",
            "  roles: [b]\n  tasks:\n    - include_tasks: t.yml\n",
            vec![
                ("t.yml", "- include_role: {name: c}\n"),
                ("roles/a/tasks/main.yml", "- set_fact: {x: base}\n"),
                ("roles/b/meta/main.yml", "dependencies: [a]\n"),
                ("roles/b/tasks/main.yml", "- set_fact: {x: custom}\n"),
                ("roles/c/meta/main.yml", "dependencies: [a]\n"),
                ("roles/c/tasks/main.yml", shows),
            ],
            Some(again),
        ),
        (
            "repeated-value",
            "  vars: {base: /p}\n  roles: [b, c]\n",
            vec![
                (
                    "roles/a/tasks/main.yml",
                    "- set_fact: {x: '{{ base }}/x'}\n",
                ),
                ("roles/b/meta/main.yml", "dependencies: [a]\n"),
                ("roles/b/tasks/main.yml", "- set_fact: {base: /new}\n"),
                ("roles/c/meta/main.yml", "dependencies: [a]\n"),
                ("roles/c/tasks/main.yml", shows),
            ],
            Some(again),
        ),
        // The second run gives the same text, and nothing else sets it since.
        (
            "repeated-text",
            "  roles: [d, b, c]\n",
            vec![
                ("roles/a/tasks/main.yml", "- set_fact: {x: base}\n"),
                (
                    "roles/d/tasks/main.yml",
                    "- set_fact: {x: early}\n- debug: {msg: '{{ x }}'}\n",
                ),
                ("roles/b/meta/main.yml", "dependencies: [a]\n"),
                ("roles/b/tasks/main.yml", shows),
                ("roles/c/meta/main.yml", "dependencies: [a]\n"),
                ("roles/c/tasks/main.yml", shows),
            ],
            None,
        ),
        (
            "handler-variable",
            "  vars: {x: play, text: 'm{{ x }}'}\n  roles: [b, c]\n",
            vec![
                ("roles/b/tasks/main.yml", notifies),
                (
                    "roles/b/handlers/main.yml",
                    "- name: h\n  debug: {msg: '{{ text }}'}\n",
                ),
                ("roles/c/tasks/main.yml", "- set_fact: {x: later}\n"),
            ],
            Some(later),
        ),
        (
            "handler-parameter",
            "  roles: [{role: b, x: given}, c]\n",
            vec![
                ("roles/b/tasks/main.yml", notifies),
                ("roles/b/handlers/main.yml", handler),
                ("roles/c/tasks/main.yml", "- set_fact: {x: later}\n"),
            ],
            None,
        ),
        (
            "handler-loop",
            "  roles: [b, c]\n",
            vec![
                ("roles/b/tasks/main.yml", notifies),
                (
                    "roles/b/handlers/main.yml",
                    "- name: h\n  debug: {msg: '{{ x }}'}\n  loop: [p, q]\n  loop_control: {loop_var: x}\n",
                ),
                ("roles/c/tasks/main.yml", "- set_fact: {x: later}\n"),
            ],
            None,
        ),
        (
            "handler-twice",
            "  roles: [{role: b, n: '1'}, {role: b, n: '2'}]\n",
            vec![
                (
                    "roles/b/tasks/main.yml",
                    "- command: 'tool {{ n }}'\n  register: x\n  notify: h\n",
                ),
                (
                    "roles/b/handlers/main.yml",
                    "- name: h\n  debug: {msg: '{{ x.stdout }}'}\n",
                ),
            ],
            None,
        ),
        // The handler belongs to a role that both roles include.
        (
            "handler-shared",
            "  roles: [b, c]\n",
            vec![
                ("roles/b/tasks/main.yml", "- include_role: {name: d}\n"),
                ("roles/c/tasks/main.yml", "- include_role: {name: d}\n"),
                (
                    "roles/d/tasks/main.yml",
                    "- command: tool\n  register: x\n  notify: h\n",
                ),
                (
                    "roles/d/handlers/main.yml",
                    "- name: h\n  debug: {msg: '{{ x.stdout }}'}\n",
                ),
            ],
            None,
        ),
        (
            "handler-shared-replaced",
            "  roles: [b, c]\n",
            vec![
                ("roles/b/tasks/main.yml", "- include_role: {name: d}\n"),
                ("roles/c/tasks/main.yml", "- set_fact: {x: later}\n"),
                (
                    "roles/d/tasks/main.yml",
                    "- set_fact: {x: early}\n- command: tool\n  notify: h\n",
                ),
                ("roles/d/handlers/main.yml", handler),
            ],
            Some(later),
        ),
        // A role that both include is no second call of the one with the handler.
        (
            "handler-helper",
            "  roles: [b, c]\n",
            vec![
                (
                    "roles/b/tasks/main.yml",
                    "- include_role: {name: e}\n- command: tool\n  notify: h\n",
                ),
                ("roles/b/handlers/main.yml", handler),
                ("roles/c/tasks/main.yml", "- include_role: {name: e}\n"),
                ("roles/e/tasks/main.yml", "- set_fact: {x: value}\n"),
            ],
            Some(later),
        ),
        (
            "loop-grows",
            "  vars: {x: s}\n  tasks:\n    - include_role: {name: b}\n      loop: [p, q]\n      loop_control: {loop_var: i}\n",
            vec![(
                "roles/b/tasks/main.yml",
                "- set_fact: {x: '{{ x }}-{{ i }}'}\n- debug: {msg: '{{ x }}'}\n",
            )],
            Some("b reads x before it sets it, and stands in a loop"),
        ),
        (
            "loop-sets",
            "  tasks:\n    - include_role: {name: b}\n      loop: [p, q]\n      loop_control: {loop_var: i}\n",
            vec![(
                "roles/b/tasks/main.yml",
                "- set_fact: {x: 'v-{{ i }}'}\n- command: 'show {{ x }}'\n  register: r\n- debug: {msg: '{{ r.stdout }}'}\n",
            )],
            None,
        ),
        // The file gives each item the value again, unless a fact wins over it.
        (
            "loop-includes",
            "  tasks:\n    - include_role: {name: b}\n      loop: [p, q]\n",
            vec![
                (
                    "roles/b/tasks/main.yml",
                    "- include_vars: more.yml\n- debug: {msg: '{{ x }}'}\n",
                ),
                ("roles/b/vars/more.yml", "x: value\n"),
            ],
            None,
        ),
        (
            "loop-includes-then-sets",
            "  tasks:\n    - include_role: {name: b}\n      loop: [p, q]\n",
            vec![
                (
                    "roles/b/tasks/main.yml",
                    "- include_vars: more.yml\n- debug: {msg: '{{ x }}'}\n- set_fact: {x: other}\n",
                ),
                ("roles/b/vars/more.yml", "x: value\n"),
            ],
            Some("b reads x before it sets it, and stands in a loop"),
        ),
        (
            "loop-lazy",
            "  vars: {x: play, y: 'y-{{ x }}'}\n  roles: [o]\n",
            vec![
                (
                    "roles/o/tasks/main.yml",
                    "- include_role: {name: b}\n  loop: [p, q]\n  loop_control: {loop_var: x}\n",
                ),
                ("roles/b/tasks/main.yml", "- debug: {msg: '{{ y }}'}\n"),
            ],
            Some("the value of y reads x, which has another value inside o"),
        ),
        // Ansible runs the dependency only for the first item.
        (
            "loop-dependency",
            "  tasks:\n    - include_role: {name: b}\n      loop: [p, q]\n      loop_control: {loop_var: n}\n",
            vec![
                ("roles/a/tasks/main.yml", "- set_fact: {x: 'v-{{ n }}'}\n"),
                ("roles/b/meta/main.yml", "dependencies: [a]\n"),
                ("roles/b/tasks/main.yml", shows),
            ],
            Some(again),
        ),
        // The name of a loop is taken when the play gives the variable.
        (
            "loop-name",
            "  vars: {x: play}\n  roles: [o]\n",
            vec![
                (
                    "roles/o/tasks/main.yml",
                    "- include_role: {name: c}\n  loop: [p, q]\n  loop_control: {loop_var: x}\n- include_role: {name: c}\n",
                ),
                ("roles/c/tasks/main.yml", shows),
            ],
            None,
        ),
        (
            "protected-merge",
            "  vars: {flag: true}\n  roles: [a, b]\n",
            vec![
                (
                    "roles/a/tasks/main.yml",
                    "- set_fact: {x: s3cret}\n  no_log: true\n- set_fact: {x: other}\n  when: not flag\n",
                ),
                (
                    "roles/b/tasks/main.yml",
                    "- command: \"true {{ x }}\"\n  no_log: true\n",
                ),
            ],
            Some("this text can name a value that no_log hides"),
        ),
        (
            "notified-loop",
            "  roles: [a]\n  tasks:\n    - copy: {dest: '/srv/{{ item }}', content: '{{ x }}', mode: '0600'}\n      loop: [p, q]\n      notify: h\n  handlers:\n    - name: h\n      debug: {msg: h}\n",
            vec![sets],
            Some("cannot be passed to a loop that notifies"),
        ),
    ];
    for (name, body, files, why) in cases {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("module-values-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let play = format!("- hosts: all\n  gather_facts: false\n{body}");
        for (path, text) in files.into_iter().chain([("a.yml", play.as_str())]) {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        }
        let (code, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
        assert_eq!(code, i32::from(why.is_some()), "{name}: {report}");
        if let Some(why) = why {
            assert!(report.contains(why), "{name}: {report}");
        }
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(code, if why.is_some() { 3 } else { 0 }, "{name}: {log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn many_values_of_modules_need_few_attempts() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("module-names-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let tasks: String = (0..300)
        .map(|i| format!("- set_fact: {{x{i}: a}}\n"))
        .collect();
    let text: String = (0..300).map(|i| format!("{{{{ x{i} }}}} ")).collect();
    for (path, text) in [
        (
            "a.yml",
            "- hosts: all\n  gather_facts: false\n  roles: [a, b]\n".to_owned(),
        ),
        ("roles/a/tasks/main.yml", tasks),
        (
            "roles/b/tasks/main.yml",
            format!("- debug: {{msg: '{text}'}}\n"),
        ),
    ] {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }
    let start = std::time::Instant::now();
    let (code, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
    assert_eq!(code, 0, "{report}");
    // This takes about a second. One attempt for each name took minutes.
    assert!(start.elapsed().as_secs() < 60, "{:?}", start.elapsed());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_module_publishes_only_what_another_file_reads() {
    // Each row: the tasks of the role, the play behind the role, whether it
    // converts, and lines that the module has to have.
    let call = "    - include_role: {name: first}\n";
    let command = "- command: tool\n  register: got\n  changed_when: false\n";
    let size = "- set_fact: {size: '{{ got.stdout }}', other: x}\n";
    let read = "    - debug: {msg: '{{ size }}'}\n";
    let decision = "- debug: {msg: x}\n      when: got.changed\n";
    let rows: [(String, String, bool, &[&str]); 16] = [
        // Two names that give one identifier.
        (
            "- set_fact: {size: a, _size: b}\n".into(),
            format!("{call}    - debug: {{msg: '{{{{ size }}}} {{{{ _size }}}}'}}\n"),
            true,
            &["    size: size_2", "    size_2: size"],
        ),
        // no_log holds for set_fact too.
        (
            "- set_fact: {size: a}\n  no_log: true\n".into(),
            format!("{call}{read}"),
            false,
            &[],
        ),
        // A default must not hide a field that stays in the module.
        (
            command.into(),
            format!(
                "{call}    {decision}    - debug: {{msg: '{{{{ got.stdout | default(1) }}}}'}}\n"
            ),
            false,
            &["    got: {changed: got.changed == true}"],
        ),
        (
            command.into(),
            format!("{call}    {decision}    - debug: {{msg: x}}\n      when: got.rc is defined\n"),
            false,
            &["    got: {changed: got.changed == true}"],
        ),
        (
            command.into(),
            format!("{call}    {decision}    - debug: {{msg: x}}\n      when: got is failed\n"),
            false,
            &["    got: {changed: got.changed == true}"],
        ),
        (
            format!("{command}{size}"),
            format!("{call}{read}"),
            true,
            &["outputs:", "    size: size"],
        ),
        (
            command.into(),
            format!("{call}    - debug: {{msg: x}}\n      when: got is changed\n"),
            true,
            &["    got: {changed: got.changed == true}"],
        ),
        (
            "- set_fact: {size: a}\n- set_fact: {size: '{{ size }}b'}\n".into(),
            format!("{call}{read}"),
            true,
            &["    size: size_2"],
        ),
        (
            "- set_fact: {size: only}\n".into(),
            format!("{call}{read}"),
            true,
            &["    size: size"],
        ),
        // Nothing outside reads a value, so there is no output.
        (format!("{command}{size}"), call.into(), true, &[]),
        // The output of a program can hold anything.
        (
            command.into(),
            format!("{call}    - debug: {{msg: '{{{{ got.stdout }}}}'}}\n"),
            false,
            &[],
        ),
        // The value is protected.
        (
            format!(
                "{}{size}",
                command.replace("  register", "  no_log: true\n  register")
            ),
            format!("{call}{read}"),
            false,
            &[],
        ),
        // The role does not always run, or not once.
        (
            format!("{command}{size}"),
            format!("{call}      when: flag | bool\n{read}"),
            false,
            &[],
        ),
        (
            format!("{command}{size}"),
            format!("{call}      loop: [1, 2]\n{read}"),
            false,
            &[],
        ),
        (
            format!("{command}{size}"),
            format!("{call}      tags: [setup]\n{read}"),
            false,
            &[],
        ),
        // The role does not always set it.
        (
            "- set_fact: {size: a}\n  when: flag | bool\n".into(),
            format!("{call}{read}"),
            false,
            &[],
        ),
    ];
    for (i, (role, play, ok, lines)) in rows.iter().enumerate() {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("published-{i}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("roles/first/tasks")).unwrap();
        fs::write(dir.join("roles/first/tasks/main.yml"), role).unwrap();
        fs::write(
            dir.join("a.yml"),
            format!("- hosts: all\n  gather_facts: false\n  tasks:\n{play}"),
        )
        .unwrap();
        let (direct, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(direct, if *ok { 0 } else { 3 }, "{i} {log}");
        let (status, log) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
        assert_eq!(status, i32::from(!ok), "{i} {log}");
        let (exported, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
        assert_eq!(exported, 0, "{i} {log}");
        let module = fs::read_to_string(dir.join("out/roles/first/first.rcl")).unwrap();
        for line in *lines {
            assert!(module.lines().any(|l| l == *line), "{i} {line}\n{module}");
        }
        assert_eq!(
            module.contains("outputs:"),
            !lines.is_empty(),
            "{i} {module}"
        );
        assert!(!module.contains("    other: other"), "{i} {module}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn checking_absent_lines_only_inspects_the_target() {
    for (i, (options, controls, field, ok)) in [
        (
            "state: absent, regexp: '^DEFAULT=[^0]'",
            "",
            "changed",
            true,
        ),
        ("state: absent, regexp: '^ready$'", "", "skipped", true),
        ("state: absent, search_string: 'a+b'", "", "failed", true),
        ("state: absent, line: 'exact'", "", "changed", true),
        ("state: present, line: 'text'", "", "changed", false),
        ("state: absent", "", "changed", false),
        (
            "state: absent, regexp: '{{ pattern }}'",
            "",
            "changed",
            false,
        ),
        ("state: absent, regexp: '(?=a)'", "", "changed", false),
        (
            "state: absent, regexp: 'x', search_string: 'y'",
            "",
            "changed",
            false,
        ),
        (
            "state: absent, regexp: 'x', line: 'other'",
            "",
            "changed",
            false,
        ),
        (
            "state: absent, line: 'y', mode: '0640'",
            "",
            "changed",
            false,
        ),
        ("state: absent, line: 'x'", "", "content", false),
        ("state: absent, line: 'x'", "", "found", false),
        (
            "state: absent, line: 'x'",
            "failed_when: false",
            "changed",
            false,
        ),
        (
            "state: absent, line: 'x'",
            "ignore_errors: true",
            "changed",
            false,
        ),
        (
            "state: absent, line: 'x'",
            "changed_when: true",
            "changed",
            false,
        ),
        (
            "state: absent, line: 'x'",
            "until: proposed.changed",
            "changed",
            false,
        ),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - check_mode: true\n      ansible.builtin.lineinfile: {{path: /srv/settings, {options}}}\n      register: proposed\n      {controls}\n    - debug: {{msg: '{{{{ proposed.{field} }}}}'}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("checked-lines-{i}"), &play);
        let (direct, text) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(status, i32::from(!ok), "{i} {report}\n{scenario}");
        assert!(!scenario.contains("file.line "), "{i} {scenario}");
        if *ok {
            assert_eq!(direct, 0, "{i} {text}");
            for expected in ["fs.stat ", "fs.read ", "sensitive: true", "changedWhen:"] {
                assert!(scenario.contains(expected), "{i} {scenario}");
            }
            let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
            assert_eq!(code, 0, "{i} {log}\n{scenario}");
        } else {
            assert_eq!(direct, 3, "{i} {text}");
            assert!(report.contains("not converted:"), "{i} {report}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn searches_preserve_flags_and_required_captures() {
    for (i, (expr, expected)) in [
        (
            "v is search('(?i)^title$', multiline=true, ignorecase=true)",
            Some("(?im)^title$"),
        ),
        (
            "v is regex('(?m)^title$', multiline=true)",
            Some("(?m)^title$"),
        ),
        ("v is search('end$', multiline=false)", Some("end$")),
        (
            r"((v | regex_search('([a-z]+)-([0-9]+)', '\2')) or ['missing'])[0]",
            Some("regex.find("),
        ),
        (r"((v | regex_search('(abc)', '\2')) or ['x'])[0]", None),
        (r"((v | regex_search('(abc)', '\0')) or ['x'])[0]", None),
        (r"((v | regex_search('(abc)?x', '\1')) or ['x'])[0]", None),
        (r"((v | regex_search('abc|(xyz)', '\1')) or ['x'])[0]", None),
        (r"((v | regex_search('(xy)', '\1')) or [true])[0]", None),
        ("v is match('^x', multiline=true)", None),
        ("v is regex('^x', multiline=choice)", None),
        ("v is search('(?=x)', multiline=true)", None),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  vars: {{v: test}}\n  tasks:\n    - debug:\n        msg: >-\n          {{{{ {expr} }}}}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("search-{i}"), &play);
        if let Some(needle) = expected {
            assert_eq!(status, 0, "{expr}\n{report}\n{scenario}");
            assert!(scenario.contains(needle), "{expr}\n{scenario}");
            if expr.contains("multiline=true") {
                assert!(!report.contains("$ in a pattern"), "{report}");
            }
            let (code, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
            assert_eq!(code, 0, "{expr}\n{log}");
        } else {
            assert_eq!(status, 1, "{expr}\n{report}\n{scenario}");
            assert!(report.contains("not converted:"), "{report}");
        }
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
        assert_eq!(code, 0, "{expr}\n{log}\n{scenario}");
    }
}

#[test]
fn inventory_references_bound_the_expansion() {
    let mut source = String::from("all:\n  hosts: {foo: {}}\n  vars:\n    n0: root\n");
    for i in 1..=24 {
        let prev = format!("{{{{ n{} }}}}", i - 1);
        source.push_str(&format!("    n{i}: \"{prev}{prev}\"\n"));
    }
    let (status, output, report) = converted_inventory("bounded", &source);
    assert_eq!(status, 1);
    assert!(
        report.contains("the value of n24 is not converted"),
        "{report}"
    );
    assert!(!output.contains("n24:") && output.len() < 100_000);
}

#[test]
fn explicit_role_directories_follow_the_project_across_entries() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-dirs-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let put = |name: &str, data: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    };
    let run = |cwd: &Path, args: &[&str], expected: i32| {
        let (status, text) = runcil(cwd, args);
        assert_eq!(status, expected, "{args:?} {text}");
        text
    };
    let entry = "project/plays/app.yml";
    put(
        entry,
        "- hosts: localhost\n  gather_facts: false\n  roles: [web]\n",
    );
    put("project/runcil.yaml", "language: 1\n");
    put(
        "project/plays/main.rcl",
        "import \"./actions.yml\"\n\nactions\n",
    );
    put("project/plays/actions.yml", "- include_role: {name: web}\n");
    put("project/roles/web/tasks/main.yml", "- does_not_exist: {}\n");
    put(
        "project/service roles/web/tasks/main.yml",
        "- debug: {msg: selected-primary}\n",
    );
    put(
        "project/other/web/tasks/main.yml",
        "- debug: {msg: selected-secondary}\n",
    );
    put("project/ansible.cfg", "[defaults]\nroles_path=other\n");
    put(
        "outside/web/tasks/main.yml",
        "- debug: {msg: outside-project}\n",
    );
    put(
        "project/.runcil/private/web/tasks/main.yml",
        "- debug: {msg: private}\n",
    );
    let abs = dir.join("project/service roles");
    let abs = abs.to_str().unwrap();
    let plays = dir.join("project/plays");
    run(&dir, &["check", "--os", "linux", entry], 3);
    for source in [entry, "project/plays/main.rcl"] {
        run(
            &dir,
            &[
                "check",
                "--os",
                "linux",
                "--role-dir",
                "service roles",
                "--role-dir=other",
                source,
            ],
            0,
        );
    }
    run(
        &plays,
        &[
            "check",
            "--project-root=..",
            "--os",
            "linux",
            "--role-dir",
            abs,
            "app.yml",
        ],
        0,
    );
    for (first, second, result, chosen, ignored) in [
        ("service roles", "other", "one", "primary", "secondary"),
        ("other", abs, "two", "secondary", "primary"),
    ] {
        run(
            &dir,
            &[
                "convert",
                "--role-dir",
                first,
                &format!("--role-dir={second}"),
                entry,
                "-o",
                result,
            ],
            0,
        );
        let all: String = tree(&dir.join(result))
            .values()
            .map(|data| String::from_utf8_lossy(data).into_owned())
            .collect();
        assert!(all.contains(&format!("selected-{chosen}")), "{all}");
        assert!(!all.contains(&format!("selected-{ignored}")), "{all}");
        run(
            &dir,
            &["check", "--os", "linux", &format!("{result}/app.rcl")],
            0,
        );
    }
    run(
        &plays,
        &[
            "convert",
            "--project-root",
            "..",
            "--role-dir",
            "other",
            "app.yml",
            "-o",
            "beside",
        ],
        0,
    );
    assert!(plays.join("beside/app.rcl").is_file());
    let outside = dir.join("outside");
    for invalid in [
        "",
        "missing",
        "../outside",
        "other/../other",
        "plays/app.yml",
        ".runcil/private",
        outside.to_str().unwrap(),
    ] {
        for command in ["check", "convert"] {
            let option = format!("--role-dir={invalid}");
            let mut args = vec![command, "--role-dir=other", &option, entry];
            if command == "convert" {
                args.extend(["-o", "invalid"]);
            }
            let msg = run(&dir, &args, 2);
            assert!(msg.contains("--role-dir"), "{msg}");
            assert!(!dir.join("invalid").exists());
        }
    }
    run(
        &dir,
        &[
            "convert",
            "--role-dir=other",
            entry,
            "outside/web",
            "-o",
            "escape",
        ],
        2,
    );
    assert!(!dir.join("escape").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("other", dir.join("project/alias")).unwrap();
        symlink("../outside", dir.join("project/elsewhere")).unwrap();
        for path in ["alias", "elsewhere", "alias/web"] {
            run(&dir, &["check", "--role-dir", path, entry], 2);
            run(
                &dir,
                &["convert", "--role-dir", path, entry, "-o", "invalid"],
                2,
            );
            assert!(!dir.join("invalid").exists());
        }
        let first = dir.join("project/early");
        fs::create_dir(&first).unwrap();
        symlink("../../outside/web", first.join("web")).unwrap();
        for command in ["check", "convert"] {
            let mut args = vec![command, "--role-dir=early", "--role-dir=other", entry];
            if command == "convert" {
                args.extend(["-o", "invalid"]);
            }
            let (code, msg) = runcil(&dir, &args);
            assert!(matches!(code, 1..=3), "{command} {code} {msg}");
            assert!(!msg.contains("outside-project"), "{msg}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_role_of_a_collection_is_never_another_one_than_in_ansible() {
    let site = "- hosts: all\n  roles: [ROLE]\n";
    let shows = "- debug: {msg: '{{ role_name }}'}\n";
    let calls = "- include_role: {name: h}\n";
    let other = "are not in the same collection";
    let without = "does not name it as one of its roles";
    // The files beside those of all cases, the entry, and what is reported.
    type Case<'a> = (&'a str, Vec<(&'a str, String)>, &'a str, Option<&'a str>);
    let cases: Vec<Case<'_>> = vec![
        // The collection of the playbook comes after that of the role.
        (
            "playbook",
            vec![
                ("own/a.yml", site.replace("ROLE", "fresh.base.x")),
                ("base/roles/x/tasks/main.yml", calls.into()),
                ("own/roles/h/tasks/main.yml", shows.into()),
                ("roles/h/tasks/main.yml", "- does_not_exist: {}\n".into()),
            ],
            "own/a.yml",
            None,
        ),
        (
            "module",
            vec![
                ("own/a.yml", site.replace("ROLE", "fresh.base.x")),
                (
                    "base/roles/x/tasks/main.yml",
                    "- stat: {path: /srv}\n".into(),
                ),
                ("own/plugins/action/stat.py", String::new()),
            ],
            "own/a.yml",
            Some("the collection fresh.own has a module stat of its own"),
        ),
        (
            "routing",
            vec![
                ("a.yml", site.replace("ROLE", "fresh.own.x")),
                (
                    "own/roles/x/tasks/main.yml",
                    "- stat: {path: /srv}\n".into(),
                ),
                (
                    "own/meta/runtime.yml",
                    "plugin_routing:\n  modules:\n    stat: {redirect: fresh.base.stat}\n".into(),
                ),
            ],
            "a.yml",
            Some("the collection fresh.own has a module stat of its own"),
        ),
        (
            "metadata",
            vec![
                ("a.yml", site.replace("ROLE", "x")),
                (
                    "roles/x/meta/main.yml",
                    "collections: [fresh.base]\n".into(),
                ),
                ("roles/x/tasks/main.yml", calls.into()),
                ("roles/h/tasks/main.yml", shows.into()),
            ],
            "a.yml",
            Some("the role x names the collection fresh.base in its metadata"),
        ),
        // These lists add no collection to the search.
        (
            "own-metadata",
            vec![
                ("a.yml", site.replace("ROLE", "fresh.own.x")),
                (
                    "own/roles/x/meta/main.yml",
                    "collections: [fresh.own, community.general, ansible.builtin]\n".into(),
                ),
                ("own/roles/x/tasks/main.yml", calls.into()),
                ("own/roles/h/tasks/main.yml", shows.into()),
            ],
            "a.yml",
            None,
        ),
        // No name of a collection can mean a directory with a dot.
        (
            "dotted",
            vec![
                ("own/a.yml", site.replace("ROLE", "author.web")),
                ("own/roles/author.web/tasks/main.yml", calls.into()),
                ("own/roles/h/tasks/main.yml", shows.into()),
            ],
            "own/a.yml",
            None,
        ),
        (
            "path-inside",
            vec![
                ("own/plays/a.yml", site.replace("ROLE", "../roles/h")),
                ("own/roles/h/tasks/main.yml", "- debug: {msg: x}\n".into()),
            ],
            "own/plays/a.yml",
            None,
        ),
        (
            "import",
            vec![
                (
                    "a.yml",
                    format!(
                        "- import_playbook: own/b.yml\n{}",
                        site.replace("ROLE", "h")
                    ),
                ),
                ("own/b.yml", site.replace("ROLE", "h")),
                ("own/roles/h/tasks/main.yml", shows.into()),
                ("roles/h/tasks/main.yml", shows.into()),
            ],
            "a.yml",
            Some(other),
        ),
        (
            "import-inside",
            vec![
                ("own/a.yml", "- import_playbook: more/b.yml\n".into()),
                ("own/more/b.yml", site.replace("ROLE", "h")),
                ("own/roles/h/tasks/main.yml", shows.into()),
            ],
            "own/a.yml",
            None,
        ),
        (
            "path",
            vec![
                ("plays/a.yml", site.replace("ROLE", "../own/roles/h")),
                ("own/roles/h/tasks/main.yml", shows.into()),
            ],
            "plays/a.yml",
            Some(without),
        ),
    ];
    for (name, files, entry, why) in cases {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("collection-names-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let own = (
            "own/galaxy.yml",
            "{namespace: fresh, name: own}\n".to_owned(),
        );
        let base = (
            "base/galaxy.yml",
            "{namespace: fresh, name: base}\n".to_owned(),
        );
        for (path, text) in files.into_iter().chain([own, base]) {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        }
        let options = [
            "--project-root",
            ".",
            "--collection",
            "own",
            "--collection",
            "base",
        ];
        let mut args = vec!["convert"];
        args.extend(options);
        args.extend([entry, "-o", "out"]);
        let (code, report) = runcil(&dir, &args);
        assert_eq!(code, i32::from(why.is_some()), "{name}: {report}");
        if let Some(why) = why {
            assert!(report.contains(why), "{name}: {report}");
        }
        let mut args = vec!["check", "--os", "linux"];
        args.extend(options);
        args.push(entry);
        let (code, log) = runcil(&dir, &args);
        assert_eq!(code, if why.is_some() { 3 } else { 0 }, "{name}: {log}");
        // YAML reads these words as other types.
        for word in ["yes", "null", "Site", "1x", "''"] {
            fs::write(
                dir.join("own/galaxy.yml"),
                format!("namespace: fresh\nname: {word}\n"),
            )
            .expect("write");
            let (code, log) = runcil(&dir, &args);
            assert_eq!(code, 2, "{word}: {log}");
            assert!(log.contains("galaxy.yml needs name"), "{word}: {log}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn an_entry_role_reports_the_collections_in_its_metadata() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("collection-entry-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in [
        ("own/galaxy.yml", "{namespace: fresh, name: own}\n"),
        ("own/roles/h/tasks/main.yml", "- debug: {msg: right}\n"),
        ("roles/h/tasks/main.yml", "- debug: {msg: wrong}\n"),
        ("roles/p/tasks/main.yml", "- include_role: {name: h}\n"),
        ("roles/p/meta/main.yml", "---\ncollections: [fresh.own]\n"),
        ("main.rcl", "import \"./roles/p\" as p\n\np\n"),
    ] {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }
    let options = ["--project-root", ".", "--collection", "own"];
    let mut args = vec!["convert"];
    args.extend(options);
    args.extend(["roles/p", "-o", "out"]);
    let (code, report) = runcil(&dir, &args);
    assert_eq!(code, 1, "{report}");
    assert!(
        report.contains("roles/p/meta/main.yml:2: not converted:"),
        "{report}"
    );
    let mut args = vec!["check", "--os", "linux"];
    args.extend(options);
    args.push("main.rcl");
    let (code, log) = runcil(&dir, &args);
    assert_eq!(code, 3, "{log}");
    assert!(log.contains("RCL2110"), "{log}");
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn the_files_that_describe_a_collection_are_inputs() {
    use std::os::unix::fs::symlink;
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("collection-inputs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let galaxy = "{namespace: fresh, name: own}\n";
    let routing = "plugin_routing: {modules: {stat: {redirect: a.b.c}}}\n";
    put("own/galaxy.yml", galaxy);
    put("own/meta/runtime.yml", routing);
    put(
        "own/a.yml",
        "- hosts: all\n  gather_facts: false\n  tasks:\n    - debug: {msg: x}\n",
    );
    let options = ["--project-root", ".", "--collection", "own"];
    // A plan never replaces them.
    for (file, text) in [
        ("own/galaxy.yml", galaxy),
        ("own/meta/runtime.yml", routing),
    ] {
        let mut args = vec!["build"];
        args.extend(options);
        args.extend(["--emit", "plan", "-o", file, "own/a.yml"]);
        let (code, log) = runcil(&dir, &args);
        assert_eq!(code, 2, "{file}: {log}");
        assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), text, "{log}");
    }
    let check = |more: &[&str]| {
        let mut args = vec!["check"];
        args.extend(options);
        args.extend(more);
        args.push("own/a.yml");
        runcil(&dir, &args)
    };
    let (code, log) = check(&[]);
    assert_eq!(code, 0, "{log}");
    // The routing keeps the limits and the root of the project.
    put("own/meta/runtime.yml", &"# long\n".repeat(200));
    let (code, log) = check(&["--max-file-size", "1KiB"]);
    assert_eq!(code, 2, "{log}");
    assert!(log.contains("runtime.yml exceeds the file"), "{log}");
    fs::rename(dir.join("own/meta"), dir.join("elsewhere")).unwrap();
    symlink("../elsewhere", dir.join("own/meta")).unwrap();
    let (code, log) = check(&[]);
    assert_eq!(code, 3, "{log}");
    assert!(log.contains("without symbolic links"), "{log}");
    fs::remove_dir_all(dir).unwrap();
}

/// A later static role can replace a pending handler even when none of
/// its tasks runs. A skipped dynamic include never loads that declaration.
#[test]
fn conditional_role_handlers_cannot_replace_an_earlier_notification() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-queue-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let put = |name: &str, data: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    };
    let play = "- hosts: all\n  gather_facts: false\n  vars: {first: true}\n";
    let import = "- import_role: {name: service}\n  when: not first\n";
    let named = "  roles: [wrapper]\n";
    let notify = "- command: configure\n  notify: restart\n";
    put(
        "roles/service/handlers/main.yml",
        "- name: restart\n  command: restart\n",
    );
    put("roles/wrapper/tasks/more.yml", import);
    put(
        "roles/wrapper/tasks/plain.yml",
        "- import_role: {name: service}\n",
    );
    put("roles/inner/tasks/main.yml", import);
    let needs = "dependencies: [{role: service, when: first}]\n";
    let twice = "  roles: [{role: service, when: first}, {role: service, when: not first}]\n";
    let cases = [
        ("import", named, needs, import, notify, true),
        (
            "builtin",
            named,
            needs,
            "- ansible.builtin.import_role: {name: service}\n  when: false\n",
            notify,
            true,
        ),
        (
            "legacy",
            named,
            needs,
            "- ansible.legacy.import_role: {name: service}\n  when: not first\n",
            notify,
            true,
        ),
        (
            "block",
            named,
            needs,
            "- block:\n    - import_role: {name: service}\n  when: not first\n",
            notify,
            true,
        ),
        (
            "file",
            named,
            needs,
            "- import_tasks: more.yml\n",
            notify,
            true,
        ),
        (
            "guarded-file",
            named,
            needs,
            "- import_tasks: plain.yml\n  when: not first\n",
            notify,
            true,
        ),
        (
            "nested",
            named,
            needs,
            "- import_role: {name: inner}\n",
            notify,
            true,
        ),
        ("roles", twice, needs, import, notify, true),
        (
            "meta",
            named,
            "dependencies: [{role: service, when: first}, {role: service, when: not first}]\n",
            "- command: finish\n",
            notify,
            true,
        ),
        (
            "include",
            named,
            needs,
            "- include_role: {name: service}\n  when: not first\n",
            notify,
            false,
        ),
        (
            "included-file",
            named,
            needs,
            "- include_tasks: plain.yml\n  when: not first\n",
            notify,
            false,
        ),
        (
            "same",
            named,
            needs,
            "- import_role: {name: service}\n  when: first\n",
            notify,
            false,
        ),
        (
            "unconditional",
            named,
            needs,
            "- import_role: {name: service}\n",
            notify,
            false,
        ),
        (
            "no-notification",
            named,
            needs,
            import,
            "- command: configure\n",
            false,
        ),
        ("one", named, "dependencies: []\n", import, notify, false),
    ];
    for (name, site, meta, tasks, service, conflict) in cases {
        put("site.yml", &format!("{play}{site}"));
        put("roles/wrapper/meta/main.yml", meta);
        put("roles/wrapper/tasks/main.yml", tasks);
        put("roles/service/tasks/main.yml", service);
        let reason = "can replace a handler notified by an earlier call";
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", name]);
        assert_eq!(code, i32::from(conflict), "{name}: {log}");
        assert_eq!(log.contains(reason), conflict, "{name}: {log}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
        assert_eq!(code, if conflict { 3 } else { 0 }, "{name}: {log}");
        assert_eq!(log.contains(reason), conflict, "{name}: {log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn roles_with_a_shared_handler_keep_the_modules_of_their_collection() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("collection-shared-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    put(
        "site.yml",
        "- hosts: all\n  gather_facts: false\n  roles: [fresh.own.a, fresh.own.b]\n",
    );
    put("own/galaxy.yml", "{namespace: fresh, name: own}\n");
    let task = "- copy: {content: x, dest: /srv/x, mode: '0600'}\n  notify: h\n";
    put("own/roles/a/tasks/main.yml", task);
    put(
        "own/roles/a/handlers/main.yml",
        "- name: h\n  command: echo ready\n",
    );
    put("own/roles/b/tasks/main.yml", task);
    let convert = |out: &str| {
        runcil(
            &dir,
            &[
                "convert",
                "--project-root",
                ".",
                "--collection",
                "own",
                "site.yml",
                "-o",
                out,
            ],
        )
    };
    let (code, log) = convert("usual");
    assert_eq!(code, 0, "{log}");
    // The module of a task, and that of the handler.
    for module in ["copy", "command"] {
        let plugin = format!("own/plugins/action/{module}.py");
        put(&plugin, "");
        let (code, log) = convert(module);
        assert_eq!(code, 1, "{module}: {log}");
        let why = format!("the collection fresh.own has a module {module} of its own");
        assert!(log.contains(&why), "{module}: {log}");
        fs::remove_file(dir.join(plugin)).unwrap();
    }
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_link_in_a_collection_never_selects_another_role() {
    use std::os::unix::fs::symlink;
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("collections-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let galaxy = "{namespace: fresh, name: site}\n";
    put("site.yml", "- hosts: all\n  roles: [fresh.site.paint]\n");
    put(
        "roles/fresh.site.paint/tasks/main.yml",
        "- debug: {msg: wrong}\n",
    );
    put("own/galaxy.yml", galaxy);
    put("own/roles/real/tasks/main.yml", "- debug: {msg: right}\n");
    put("linked/other.yml", galaxy);
    symlink("real", dir.join("own/roles/paint")).unwrap();
    symlink("other.yml", dir.join("linked/galaxy.yml")).unwrap();
    symlink("own", dir.join("alias")).unwrap();
    // The link to the role is an error at the call, and the search ends there.
    let options = ["--project-root", ".", "--collection"];
    let run = |command: &str, collection: &str| {
        let mut args = vec![command];
        args.extend(options);
        args.extend([collection, "site.yml"]);
        if command == "convert" {
            args.extend(["-o", "out"]);
        }
        runcil(&dir, &args)
    };
    let (code, log) = run("check", "own");
    assert_eq!(code, 3, "{log}");
    assert!(log.contains("without symbolic links"), "{log}");
    let (code, log) = run("convert", "own");
    assert_eq!(code, 1, "{log}");
    fs::remove_dir_all(dir.join("out")).unwrap();
    // A link to the directory or to galaxy.yml is an error of the command.
    for collection in ["alias", "linked", "missing", "../own", "roles"] {
        for command in ["check", "convert"] {
            let (code, log) = run(command, collection);
            assert_eq!(code, 2, "{command} {collection}: {log}");
            assert!(
                log.contains("--collection"),
                "{command} {collection}: {log}"
            );
            assert!(!dir.join("out").exists());
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn another_default_never_gives_a_value_to_omit() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("omit-default-{}", std::process::id()));
    let reads = "- command: 'show {{ m | default(0) }}'\n";
    let omits = "- file: {path: /srv/d, state: directory, mode: '{{ m | default(omit) }}'}\n";
    let below = |tasks: &str| format!("    {tasks}");
    let play = |tasks: &str| format!("- hosts: all\n  gather_facts: false\n  tasks:\n{tasks}");
    let files = play("    - include_tasks: a.yml\n    - include_tasks: b.yml\n");
    let roles = "- hosts: all\n  gather_facts: false\n  roles: [a, b]\n".to_owned();
    // The files, what the scenario has, and what is reported.
    type Case<'a> = (&'a str, Vec<(&'a str, String)>, &'a str, Option<&'a str>);
    let cases: Vec<Case<'_>> = vec![
        (
            "before",
            vec![("site.yml", play(&format!("{}{}", below(reads), below(omits))))],
            "fullMode: args.m",
            None,
        ),
        (
            "after",
            vec![("site.yml", play(&format!("{}{}", below(omits), below(reads))))],
            "fullMode: args.m",
            None,
        ),
        (
            "files",
            vec![("site.yml", files.clone()), ("a.yml", reads.into()), ("b.yml", omits.into())],
            "m: args.m",
            None,
        ),
        (
            "files-back",
            vec![("site.yml", files.clone()), ("a.yml", omits.into()), ("b.yml", reads.into())],
            "m: args.m",
            None,
        ),
        (
            "roles",
            vec![
                ("site.yml", roles),
                ("roles/a/tasks/main.yml", reads.into()),
                ("roles/b/tasks/main.yml", omits.into()),
            ],
            "",
            None,
        ),
        // The play takes the parameter of the role over, and has its own default.
        (
            "role-first",
            vec![
                (
                    "site.yml",
                    play(&below("- file: {path: /srv/d, state: directory, mode: '{{ m | default(448) }}'}\n"))
                        .replace("  tasks:", "  roles: [a]\n  tasks:"),
                ),
                ("roles/a/tasks/main.yml", reads.into()),
            ],
            "fullMode: args.m ?? 448",
            None,
        ),
        (
            "role-loop",
            vec![
                (
                    "site.yml",
                    play(&below("- command: 'item {{ item }} {{ m | default(0) }}'\n      loop: [1, 2]\n      notify: h\n"))
                        .replace("  tasks:", "  roles: [a]\n  tasks:")
                        + "  handlers:\n    - name: h\n      command: tell\n",
                ),
                ("roles/a/tasks/main.yml", reads.into()),
            ],
            "param m: int = 0",
            None,
        ),
        // The file reads the value only where there is one, and it knows the
        // type from its caller.
        (
            "tested",
            vec![
                ("site.yml", files.clone()),
                ("a.yml", omits.into()),
                (
                    "b.yml",
                    "- file: {path: /srv/e, state: directory, mode: '{{ m }}'}\n  when: m is defined\n".into(),
                ),
            ],
            "m: args.m",
            None,
        ),
        (
            "needed",
            vec![
                ("site.yml", files),
                ("a.yml", omits.into()),
                ("b.yml", "- file: {path: /srv/e, state: directory, mode: '{{ m }}'}\n".into()),
            ],
            "",
            Some("m can be undefined there, and the module b needs it"),
        ),
    ];
    for (name, files, has, why) in cases {
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, i32::from(why.is_some()), "{name}: {report}");
        assert!(report.contains(why.unwrap_or_default()), "{name}: {report}");
        let out = tree(&dir.join("out"));
        let text: Vec<u8> = out.into_values().flatten().collect();
        let text = String::from_utf8_lossy(&text);
        assert!(text.contains(has), "{name}: {text}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
        assert_eq!(code, if why.is_some() { 3 } else { 0 }, "{name}: {log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_last_value_of_a_repeated_key_counts_with_a_note() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("repeated-keys-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    put(
        "site.yml",
        "- hosts: all\n  gather_facts: false\n  gather_facts: false\n  vars: {a: first, a: second}\n  roles: [r, r2]\n  tasks:\n    - command: 'show {{ a }}'\n",
    );
    let task =
        "- command: one\n  tags:\n  tags: [t]\n  changed_when: true\n  changed_when: false\n";
    put("roles/r/tasks/main.yml", task);
    put("roles/r/defaults/main.yml", "b: 1\nb: 2\n");
    put("roles/r2/tasks/main.yml", "- import_role: {name: r}\n");
    let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
    assert_eq!(code, 0, "{report}");
    for (place, key) in [
        ("site.yml:3", "gather_facts"),
        ("site.yml:4", "a"),
        ("roles/r/tasks/main.yml:3", "tags"),
        ("roles/r/tasks/main.yml:5", "changed_when"),
        ("roles/r/defaults/main.yml:2", "b"),
    ] {
        let note = format!("{place}: note: the key {key:?} occurs twice in this mapping");
        assert_eq!(report.matches(&note).count(), 1, "{note}\n{report}");
    }
    let site = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
    assert!(site.contains("second") && !site.contains("first"), "{site}");
    let role = fs::read_to_string(dir.join("out/roles/r/r.rcl")).unwrap();
    assert!(
        role.contains("changedWhen: false") && role.contains("@tags(t)"),
        "{role}"
    );
    let (code, log) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
    assert_eq!(code, 0, "{log}");
    // An inventory has no such keys, and the error has the line.
    put(
        "hosts.yml",
        "all:\n  hosts:\n    a:\n  vars: {x: 1}\n  vars: {x: 2}\n",
    );
    let (code, log) = runcil(&dir, &["convert", "site.yml", "hosts.yml", "-o", "two"]);
    assert_eq!(code, 2, "{log}");
    assert!(
        log.contains("hosts.yml:5: the key \"vars\" occurs twice"),
        "{log}"
    );
    fs::remove_dir_all(dir).unwrap();
}

/// Writes `files` below a new directory. A text that starts with `-> ` is the
/// target of a link.
#[cfg(unix)]
fn layout(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        match text.strip_prefix("-> ") {
            Some(target) => std::os::unix::fs::symlink(target, path).unwrap(),
            None => fs::write(path, text).unwrap(),
        }
    }
    dir
}

#[test]
fn a_file_at_a_role_name_never_selects_later_tasks() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-file-{}", std::process::id()));
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    for (call, first, later) in [
        ("play", "plays/roles/leaf", "plays/leaf"),
        ("include_role", "plays/roles/leaf", "plays/leaf"),
        ("import_role", "plays/roles/leaf", "plays/leaf"),
        ("meta", "plays/more/leaf", "plays/leaf"),
        ("play", "plays/leaf", "roles/leaf"),
    ] {
        let _ = fs::remove_dir_all(&dir);
        put(first, "occupied\n");
        put(
            &format!("{later}/tasks/main.yml"),
            "- command: unexpected\n",
        );
        let role = if call == "play" {
            "leaf"
        } else {
            "more/wrapper"
        };
        put(
            "plays/site.yml",
            &format!("- hosts: localhost\n  gather_facts: false\n  roles: [{role}]\n"),
        );
        if call == "meta" {
            put("plays/more/wrapper/meta/main.yml", "dependencies: [leaf]\n");
            put("plays/more/wrapper/tasks/main.yml", "[]\n");
        } else if call != "play" {
            put(
                "plays/more/wrapper/tasks/main.yml",
                &format!("- {call}: {{name: leaf}}\n"),
            );
        }
        let (code, log) = runcil(
            &dir,
            &[
                "check",
                "--project-root",
                ".",
                "--os",
                "linux",
                "plays/site.yml",
            ],
        );
        assert_eq!(code, 3, "{call} {first}: {log}");
        assert!(
            log.contains("RCL2110") && log.contains("role leaf") && log.contains(first),
            "{log}"
        );
        let (code, log) = runcil(
            &dir,
            &[
                "convert",
                "--project-root",
                ".",
                "plays/site.yml",
                "-o",
                "out",
            ],
        );
        assert_eq!(code, 1, "{call} {first}: {log}");
        assert!(
            log.contains("role leaf")
                && log.contains("expected a directory")
                && log.contains(first),
            "{log}"
        );
        for data in tree(&dir.join("out")).values() {
            assert!(
                !String::from_utf8_lossy(data).contains("unexpected"),
                "{log}"
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Ansible 2.22 treats an existing file as the first match. It runs
/// no task from that path or from the directory of a later candidate.
#[cfg(unix)]
#[test]
fn an_outside_file_cannot_select_a_later_dependency() {
    let dir = layout(
        "file-before-role",
        &[
            (
                "book/site.yml",
                "- hosts: all\n  gather_facts: false\n  roles: [a/b/o]\n",
            ),
            ("book/roles/a/b/o/tasks/main.yml", "- command: own\n"),
            (
                "book/roles/a/b/o/meta/main.yml",
                "dependencies: [../../x/r]\n",
            ),
            ("book/roles/x/r/tasks/main.yml", "- command: wrong\n"),
            ("x/r", "ordinary file\n"),
        ],
    );
    let (code, log) = runcil(
        &dir.join("book"),
        &["convert", "--project-root", ".", "site.yml", "-o", "out"],
    );
    assert_eq!(code, 1, "{log}");
    assert!(
        log.contains("expected a relative role inside the project"),
        "{log}"
    );
    for data in tree(&dir.join("book/out")).values() {
        assert!(!String::from_utf8_lossy(data).contains("exec \"wrong\""));
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Only the first play has a conflicting handler. The last must give
/// the same notification as it does when converted alone, even if the
/// shared role is an older variant under another playbook directory.
#[cfg(unix)]
#[test]
fn a_role_does_not_keep_a_handler_conflict_from_another_play() {
    let clean = "- hosts: all\n  gather_facts: false\n  roles: [../shared/u]\n";
    let conflict = format!("{clean}  handlers:\n    - name: restart\n      command: play\n");
    for (case, order) in [
        ("alone", "- import_playbook: a/three.yml\n"),
        (
            "last",
            "- import_playbook: a/one.yml\n- import_playbook: a/three.yml\n",
        ),
        (
            "older",
            "- import_playbook: a/one.yml\n- import_playbook: b/two.yml\n- import_playbook: a/three.yml\n",
        ),
    ] {
        let dir = layout(
            &format!("role-conflict-{case}"),
            &[
                ("site.yml", order),
                ("a/one.yml", &conflict),
                ("b/two.yml", clean),
                ("a/three.yml", clean),
                ("a/roles/web/tasks/main.yml", "- command: first\n"),
                ("b/roles/web/tasks/main.yml", "- command: second\n"),
                (
                    "shared/u/tasks/main.yml",
                    "- include_role: {name: web}\n- command: configure\n  notify: restart\n",
                ),
                (
                    "shared/u/handlers/main.yml",
                    "- name: restart\n  command: local\n",
                ),
            ],
        );
        let (code, log) = runcil(
            &dir,
            &["convert", "--project-root", ".", "site.yml", "-o", "out"],
        );
        assert_eq!(code, i32::from(case != "alone"), "{case}: {log}");
        assert_eq!(
            log.contains("another meaning"),
            case != "alone",
            "{case}: {log}"
        );
        let out = dir.join("out");
        let third = fs::read_to_string(out.join("three.rcl")).unwrap();
        let module = third
            .lines()
            .find(|line| line.starts_with("import \"./roles/shared_u/"))
            .and_then(|line| line.split('"').nth(1))
            .unwrap_or_else(|| panic!("{case}: {third}"));
        let text = fs::read_to_string(out.join(module)).unwrap();
        assert!(
            text.contains("notify: restart") && !text.contains("fail \""),
            "{case}: {text}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}

/// Ansible 2.22 runs the role with the text `want` in each of these layouts.
#[cfg(unix)]
#[test]
fn a_path_with_parents_and_a_link_find_the_role_of_ansible() {
    const OWN: &str = "- command: own\n";
    const WANT: &str = "- command: want\n";
    const OTHER: &str = "- command: other\n";
    let play = |role: &str| format!("- hosts: all\n  gather_facts: false\n  roles: [{role}]\n");
    let needs = |role: &str| format!("dependencies: [{role}]\n");
    // The name, the playbook, the options and the files.
    type Layout<'a> = (&'a str, &'a str, &'a [&'a str], Vec<(&'a str, String)>);
    let cases: [Layout<'_>; 9] = [
        (
            "linked roles",
            "playbooks/site.yml",
            &[],
            vec![
                ("playbooks/site.yml", play("g/o")),
                ("playbooks/roles", "-> ../roles".into()),
                ("roles/g/o/tasks/main.yml", OWN.into()),
                ("roles/g/o/meta/main.yml", needs("../r")),
                ("roles/r/tasks/main.yml", WANT.into()),
            ],
        ),
        (
            "linked roles, further up",
            "playbooks/site.yml",
            &[],
            vec![
                ("playbooks/site.yml", play("app/web")),
                ("playbooks/roles", "-> ../roles".into()),
                ("roles/app/web/tasks/main.yml", OWN.into()),
                ("roles/app/web/meta/main.yml", needs("../../common/base")),
                ("common/base/tasks/main.yml", WANT.into()),
            ],
        ),
        (
            "configured",
            "playbooks/sub/site.yml",
            &["--role-dir", "roles"],
            vec![
                ("playbooks/sub/site.yml", play("../../shared/r")),
                ("shared/r/tasks/main.yml", WANT.into()),
                ("roles/o/tasks/main.yml", OWN.into()),
            ],
        ),
        (
            "above the root first",
            "site.yml",
            &[],
            vec![
                ("site.yml", play("a/b/o")),
                ("roles/a/b/o/tasks/main.yml", OWN.into()),
                ("roles/a/b/o/meta/main.yml", needs("../../x/r")),
                ("roles/x/r/tasks/main.yml", WANT.into()),
            ],
        ),
        (
            "linked role",
            "site.yml",
            &[],
            vec![
                ("site.yml", play("o")),
                ("roles/o", "-> ../vendor/o".into()),
                ("vendor/o/tasks/main.yml", OWN.into()),
                ("vendor/o/meta/main.yml", needs("r")),
                ("vendor/r/tasks/main.yml", WANT.into()),
                ("r/tasks/main.yml", OTHER.into()),
            ],
        ),
        (
            "linked role, top level",
            "playbooks/site.yml",
            &[],
            vec![
                ("playbooks/site.yml", play("o")),
                ("playbooks/roles/o", "-> ../../vendor/o".into()),
                ("vendor/o/tasks/main.yml", OWN.into()),
                ("vendor/o/meta/main.yml", needs("r")),
                ("vendor/r/tasks/main.yml", WANT.into()),
                ("roles/r/tasks/main.yml", OTHER.into()),
            ],
        ),
        (
            "implicit top level",
            "playbooks/site.yml",
            &[],
            vec![
                ("playbooks/site.yml", play("web")),
                ("roles/web/tasks/main.yml", OTHER.into()),
                ("web/tasks/main.yml", OTHER.into()),
            ],
        ),
        (
            "explicit top level",
            "playbooks/site.yml",
            &["--role-dir", "roles"],
            vec![
                ("playbooks/site.yml", play("web")),
                ("roles/web/tasks/main.yml", WANT.into()),
                ("web/tasks/main.yml", OTHER.into()),
            ],
        ),
        // Ansible finds no role there.
        (
            "top level, configured",
            "playbooks/site.yml",
            &["--role-dir", "services"],
            vec![
                ("playbooks/site.yml", play("web")),
                ("roles/web/tasks/main.yml", OTHER.into()),
                ("services/o/tasks/main.yml", OTHER.into()),
            ],
        ),
    ];
    for (i, (name, entry, options, files)) in cases.into_iter().enumerate() {
        let files: Vec<_> = files
            .iter()
            .map(|(path, text)| (*path, text.as_str()))
            .collect();
        let dir = layout(&format!("role-layout-{i}"), &files);
        let mut args = vec!["convert", "--project-root", ".", entry, "-o", "out"];
        args.extend(options);
        let (code, report) = runcil(&dir, &args);
        let found = files.iter().any(|(_, text)| *text == WANT);
        assert_eq!(code, i32::from(!found), "{name}: {report}");
        let out = tree(&dir.join("out"));
        let has = |word: &str| {
            let word = format!("exec \"{word}\"");
            out.values()
                .any(|b| String::from_utf8_lossy(b).contains(&word))
        };
        assert_eq!(has("want"), found, "{name}");
        assert!(!has("other"), "{name}");
        fs::remove_dir_all(dir).unwrap();
    }
}

/// The plays `one` and `three` of the directory `a` find another role `web`
/// than the play `two` of `b`, and `u` calls it.
#[cfg(unix)]
#[test]
fn a_call_takes_an_earlier_module_only_for_the_same_values() {
    let play = |vars: &str, roles: &str| {
        format!("- hosts: all\n  gather_facts: false\n  vars: {{{vars}}}\n  roles: [{roles}]\n")
    };
    let guarded = "- include_role: {name: web}\n- debug: {msg: \"{{ v | default('none') }}\"}\n";
    let show = "- debug: {msg: \"{{ v | default('none') }}\"}\n";
    // The plays, u, a/web and b/web, whether all is converted, and the
    // modules of u.
    type Case<'a> = (&'a str, [String; 3], &'a str, [&'a str; 2], &'a str, usize);
    let cases: [Case<'_>; 7] = [
        (
            "the same",
            [
                play("v: 1", "../r/u"),
                play("v: 1", "../r/u"),
                play("v: 1", "../r/u"),
            ],
            guarded,
            ["- command: a\n", "- command: b\n"],
            "",
            2,
        ),
        (
            "another type",
            [
                play("v: 1", "../r/u"),
                play("v: s", "../r/u"),
                play("v: s", "../r/u"),
            ],
            guarded,
            ["- command: a\n", "- command: b\n"],
            "",
            3,
        ),
        (
            "no value",
            [
                play("v: 1", "../r/u"),
                play("", "../r/u"),
                play("", "../r/u"),
            ],
            guarded,
            ["- command: a\n", "- command: b\n"],
            "",
            3,
        ),
        (
            "a value for a role inside",
            [
                play("", "../r/u"),
                play("w: x", "../r/u"),
                play("w: x", "../r/u"),
            ],
            guarded,
            ["- command: a\n", "- command: b\n"],
            "",
            3,
        ),
        (
            "a default of a later role",
            [
                play("", "../r/u"),
                play("", "../r/u"),
                play("", "../r/u, ../r/gives"),
            ],
            guarded,
            ["- command: a\n", "- command: b\n"],
            "which Ansible gives to the whole play",
            3,
        ),
        (
            "the second run",
            [
                play("", "../r/x"),
                play("", "../r/x, ../r/y"),
                play("", "../r/x, ../r/y"),
            ],
            "- include_role: {name: web}\n",
            ["- set_fact: {v: from-web}\n", "- command: b\n"],
            "runs u again, which sets v again",
            2,
        ),
        (
            "the second run of the other one",
            [
                play("", "../r/x"),
                play("", "../r/x, ../r/y"),
                play("", "../r/x"),
            ],
            "- include_role: {name: web}\n",
            ["- set_fact: {v: from-web}\n", "- command: b\n"],
            "",
            2,
        ),
    ];
    for (i, (name, [one, two, three], u, [a, b], why, count)) in cases.iter().enumerate() {
        let dir = layout(
            &format!("earlier-module-{i}"),
            &[
                (
                    "site.yml",
                    "- import_playbook: a/one.yml\n- import_playbook: b/two.yml\n- import_playbook: a/three.yml\n",
                ),
                ("a/one.yml", one),
                ("b/two.yml", two),
                ("a/three.yml", three),
                ("r/u/tasks/main.yml", u),
                ("r/x/meta/main.yml", "dependencies: [u]\n"),
                ("r/x/tasks/main.yml", "- command: x\n"),
                ("r/x2/tasks/main.yml", "- set_fact: {v: changed}\n"),
                ("r/y/meta/main.yml", "dependencies: [x2, u]\n"),
                ("r/y/tasks/main.yml", show),
                ("r/gives/defaults/main.yml", "v: t\n"),
                ("r/gives/tasks/main.yml", "- command: gives\n"),
                ("a/roles/web/tasks/main.yml", a),
                ("a/roles/web/defaults/main.yml", "w: d\n"),
                ("b/roles/web/tasks/main.yml", b),
                ("b/roles/web/defaults/main.yml", "w: d\n"),
            ],
        );
        let (code, report) = runcil(
            &dir,
            &["convert", "--project-root", ".", "site.yml", "-o", "out"],
        );
        assert_eq!(code, i32::from(!why.is_empty()), "{name}: {report}");
        assert!(report.contains(why), "{name}: {report}");
        let out = tree(&dir.join("out"));
        let modules = out.keys().filter(|path| path.contains("/u/u"));
        let modules = modules
            .chain(out.keys().filter(|path| path.contains("_u/")))
            .count();
        assert_eq!(modules, *count, "{name}: {:?}", out.keys());
        let (code, log) = runcil(&dir.join("out"), &["check", "--os", "linux", "."]);
        assert_eq!(code, 0, "{name}: {log}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn each_declared_role_name_keeps_its_own_calls_and_values() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("declared-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    put("roles/x/meta/main.yml", "dependencies: [u]\n");
    put("roles/x/tasks/main.yml", "- debug: {msg: owner}\n");
    put(
        "roles/u/tasks/main.yml",
        "- debug: {msg: 'read {{ role_name }} {{ ansible_role_name }}'}\n",
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink("u", dir.join("roles/link")).unwrap();
    for (calls, expected) in [
        ("x, ../roles/u", &["u", "../roles/u"][..]),
        ("../roles/u, x", &["../roles/u", "u"]),
        (
            "u, ./u, u, {role: u}, roles/u, u/",
            &["u", "./u", "roles/u", "u/"],
        ),
        ("../roles/u, ../roles/u", &["../roles/u"]),
        #[cfg(unix)]
        ("u, link, link", &["u", "link"]),
    ] {
        put(
            "site.yml",
            &format!("- hosts: localhost\n  gather_facts: false\n  roles: [{calls}]\n"),
        );
        let (code, log) = runcil(
            &dir,
            &["check", "--project-root", ".", "--os", "linux", "site.yml"],
        );
        assert_eq!(code, 0, "{calls}: {log}");
        let (code, log) = runcil(
            &dir,
            &["convert", "--project-root", ".", "site.yml", "-o", "out"],
        );
        assert_eq!(code, 0, "{calls}: {log}");
        let files = tree(&dir.join("out"));
        let text = files
            .iter()
            .filter(|(path, _)| path.ends_with(".rcl"))
            .map(|(_, bytes)| std::str::from_utf8(bytes).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        for name in expected {
            let message = format!("message \"read {name} {name}\"");
            assert!(text.contains(&message), "{calls}: {text}");
        }
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/site.rcl"]);
        assert_eq!(code, 0, "{calls}: {log}");
        fs::remove_dir_all(dir.join("out")).unwrap();
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_a_declared_collection_qualifies_the_role_name() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("qualify-{}", std::process::id()));
    let project = dir.join("ansible_collections/fresh/site");
    let _ = fs::remove_dir_all(&dir);
    for role in ["web", "web/a", "author.nginx"] {
        let tasks = project.join("roles").join(role).join("tasks");
        fs::create_dir_all(&tasks).unwrap();
        fs::write(
            tasks.join("main.yml"),
            "- debug: {msg: 'read {{ role_name }} {{ ansible_role_name }}'}\n",
        )
        .unwrap();
    }
    fs::write(
        project.join("galaxy.yml"),
        "namespace: fresh\nname: site\nversion: 1.0.0\n",
    )
    .unwrap();
    fs::write(
        project.join("site.yml"),
        "- hosts: localhost\n  gather_facts: false\n  roles: [web, web/a, author.nginx]\n",
    )
    .unwrap();
    for (out, options, prefix) in [
        ("named", &["--collection", "."][..], "fresh.site."),
        ("plain", &[][..], ""),
    ] {
        let mut args = vec!["convert", "--project-root", "."];
        args.extend_from_slice(options);
        args.extend(["site.yml", "-o", out]);
        let (code, log) = runcil(&project, &args);
        assert_eq!(code, 0, "{out}: {log}");
        let text = tree(&project.join(out))
            .into_values()
            .map(|bytes| String::from_utf8(bytes).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        for role in ["web", "web/a", "author.nginx"] {
            let prefix = if role.contains('.') { "" } else { prefix };
            let expected = format!("message \"read {role} {prefix}{role}\"");
            assert!(text.contains(&expected), "{out}: {expected}: {text}");
        }
        let (code, log) = runcil(&project.join(out), &["check", "--os", "linux", "site.rcl"]);
        assert_eq!(code, 0, "{out}: {log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_loop_variable_can_shadow_the_role_name_in_a_source_path() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-src-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let role = dir.join("roles/writer");
    fs::create_dir_all(role.join("tasks")).unwrap();
    fs::write(
        dir.join("site.yml"),
        "- hosts: localhost\n  gather_facts: false\n  roles: [writer]\n",
    )
    .unwrap();
    for word in ["x", "y", "writer"] {
        let files = role.join("files").join(word);
        fs::create_dir_all(&files).unwrap();
        fs::write(files.join("static"), format!("data-{word}")).unwrap();
    }
    for (out, items, want) in [("fixed", "[x, y]", 0), ("computed", "\"{{ names }}\"", 1)] {
        let task = r#"- copy:
    src: "{{ role_name }}/static"
    dest: "{{ out }}/{{ role_name }}"
    mode: '0600'
  loop: ITEMS
  loop_control: {loop_var: role_name}
"#;
        fs::write(role.join("tasks/main.yml"), task.replace("ITEMS", items)).unwrap();
        let (status, log) = runcil(&dir, &["convert", "site.yml", "-o", out]);
        assert_eq!(status, want, "{log}");
        let files = tree(&dir.join(out));
        assert!(!files.values().any(|v| v == b"data-writer"), "{log}");
        if want == 0 {
            for word in ["data-x", "data-y"] {
                assert!(
                    files.values().any(|v| v == word.as_bytes()),
                    "{word}: {log}"
                );
            }
        } else {
            assert!(log.contains("a local variable hides role_name"), "{log}");
        }
        let (status, log) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
        assert_eq!(status, if want == 0 { 0 } else { 3 }, "{log}");
        let (status, log) = runcil(
            &dir,
            &["check", "--os", "linux", &format!("{out}/site.rcl")],
        );
        assert_eq!(status, 0, "{log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_role_argument_cannot_replace_the_declared_role_name() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-magic-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let role = dir.join("roles/u");
    fs::create_dir_all(role.join("tasks")).unwrap();
    for name in ["u", "other"] {
        fs::create_dir_all(role.join("files").join(name)).unwrap();
        fs::write(role.join("files").join(name).join("f"), name).unwrap();
    }
    for (call, name, task) in [
        (
            "{role: u, vars: {role_name: other}}",
            "role_name",
            "copy: {src: '{{ role_name }}/f', dest: /srv/f}",
        ),
        (
            "{role: u, role_name: other}",
            "role_name",
            "debug: {msg: '{{ role_name }}'}",
        ),
        (
            "{role: u, vars: {ansible_role_name: other}}",
            "ansible_role_name",
            "debug: {msg: '{{ ansible_role_name }}'}",
        ),
    ] {
        fs::write(
            dir.join("site.yml"),
            format!("- hosts: localhost\n  gather_facts: false\n  roles: [{call}]\n"),
        )
        .unwrap();
        fs::write(role.join("tasks/main.yml"), format!("- {task}\n")).unwrap();
        for (command, code) in [
            (&["convert", "site.yml", "-o", "out"][..], 1),
            (&["check", "--os", "linux", "site.yml"], 3),
        ] {
            let (got, log) = runcil(&dir, command);
            assert_eq!(got, code, "{call}: {log}");
            assert!(
                log.contains(&format!("Ansible supplies {name}")),
                "{call}: {log}"
            );
        }
        let _ = fs::remove_dir_all(dir.join("out"));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn roles_with_one_name_keep_their_files_apart() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("same-names-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    for (side, books) in [("a", ["one", "three"]), ("b", ["two", "four"])] {
        for book in books {
            put(
                &format!("{side}/{book}.yml"),
                "- hosts: all\n  gather_facts: false\n  roles: [../shared/u]\n",
            );
        }
        put(
            &format!("{side}/roles/web/tasks/main.yml"),
            "- copy: {src: f.txt, dest: /srv/f}\n",
        );
        put(&format!("{side}/roles/web/files/f.txt"), side);
    }
    put("shared/u/tasks/main.yml", "- include_role: {name: web}\n");
    put(
        "site.yml",
        "- import_playbook: a/one.yml\n- import_playbook: b/two.yml\n- import_playbook: a/three.yml\n- import_playbook: b/four.yml\n",
    );
    let (code, report) = runcil(
        &dir,
        &["convert", "--project-root", ".", "site.yml", "-o", "out"],
    );
    assert_eq!(code, 0, "{report}");
    let out = tree(&dir.join("out"));
    let files = [("web", "a"), ("web_2", "b")];
    for (role, text) in files {
        assert_eq!(out[&format!("roles/{role}/files/f.txt")], text.as_bytes());
        assert!(
            out.contains_key(&format!("roles/{role}/web.rcl")),
            "{out:?}"
        );
    }
    // The role between them has one module for each meaning of the name, and
    // not one for each playbook.
    let shared = out
        .keys()
        .filter(|name| name.starts_with("roles/shared_u/"));
    assert_eq!(shared.count(), 2, "{:?}", out.keys());
    for name in ["one", "two", "three", "four"] {
        let (code, log) = runcil(&dir.join("out"), &["check", &format!("{name}.rcl")]);
        assert_eq!(code, 0, "{log}");
    }
    // As inputs of the command line, too.
    let (code, report) = runcil(
        &dir,
        &["convert", "a/roles/web", "b/roles/web", "-o", "roles"],
    );
    assert_eq!(code, 0, "{report}");
    let out = tree(&dir.join("roles"));
    for (role, text) in files {
        assert_eq!(out[&format!("roles/{role}/files/f.txt")], text.as_bytes());
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_playbook_must_name_a_sibling_role_directory_for_calls_but_not_dependencies() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("role-sibling-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let put = |name: &str, data: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    };
    put(
        "site.yml",
        "- hosts: all\n  gather_facts: false\n  roles: [more/wrapper]\n",
    );
    put("more/leaf/tasks/main.yml", "- debug: {msg: sibling-only}\n");
    fs::create_dir(dir.join("other")).unwrap();
    let verify = |directories: &[&str], accepted: bool| {
        let _ = fs::remove_dir_all(dir.join("out"));
        for (mut args, failure) in [
            (vec!["convert", "site.yml", "-o", "out"], 1),
            (vec!["check", "--os", "linux", "site.yml"], 3),
        ] {
            for name in directories {
                args.extend(["--role-dir", *name]);
            }
            let (code, report) = runcil(&dir, &args);
            assert_eq!(
                code,
                if accepted { 0 } else { failure },
                "{args:?}: {report}"
            );
            if !accepted {
                assert!(
                    report.contains("leaf") && report.contains("--role-dir"),
                    "{report}"
                );
            }
        }
        let exported = dir.join("out");
        let selected = exported.is_dir()
            && tree(&exported)
                .values()
                .any(|b| String::from_utf8_lossy(b).contains("sibling-only"));
        assert_eq!(selected, accepted, "{directories:?}");
    };
    for action in ["include_role", "import_role"] {
        for prefix in ["", "ansible.builtin.", "ansible.legacy."] {
            put(
                "more/wrapper/tasks/main.yml",
                &format!("- {prefix}{action}: {{name: leaf}}\n"),
            );
            verify(&[], false);
            verify(&["other"], false);
            verify(&["other", "more"], true);
        }
    }
    put("more/wrapper/tasks/main.yml", "- debug: {msg: wrapper}\n");
    put("more/wrapper/meta/main.yml", "dependencies: [leaf]\n");
    verify(&[], true);
    verify(&["other"], true);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_role_does_not_find_a_role_inside_itself() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("inner-role-{}", std::process::id()));
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let _ = fs::remove_dir_all(&dir);
    put(
        "site.yml",
        "- hosts: all\n  gather_facts: false\n  roles: [o]\n",
    );
    put("roles/o/roles/r/tasks/main.yml", "- command: inner\n");
    for (name, tasks, meta) in [
        (
            "include",
            "- include_role: {name: r}\n",
            "dependencies: []\n",
        ),
        ("import", "- import_role: {name: r}\n", "dependencies: []\n"),
        ("dependency", "- command: own\n", "dependencies: [r]\n"),
    ] {
        put("roles/o/tasks/main.yml", tasks);
        put("roles/o/meta/main.yml", meta);
        let _ = fs::remove_dir_all(dir.join("roles/r"));
        let _ = fs::remove_dir_all(dir.join("out"));
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 1, "{name}: {report}");
        assert!(report.contains("the role r is not"), "{name}: {report}");
        put("roles/r/tasks/main.yml", "- command: outer\n");
        let _ = fs::remove_dir_all(dir.join("out"));
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 0, "{name}: {report}");
        let role = fs::read_to_string(dir.join("out/roles/r/r.rcl")).unwrap();
        assert!(role.contains("outer"), "{name}: {role}");
    }
    // The roles of the playbook win over those next to a role elsewhere.
    put(
        "site.yml",
        "- hosts: all\n  gather_facts: false\n  roles: [more/o]\n",
    );
    put("more/o/meta/main.yml", "dependencies: [r]\n");
    put("more/r/tasks/main.yml", "- command: beside\n");
    let _ = fs::remove_dir_all(dir.join("out"));
    let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
    assert_eq!(code, 0, "{report}");
    let out = tree(&dir.join("out"));
    let has = |text: &[u8]| {
        out.values()
            .any(|b| b.windows(text.len()).any(|w| w == text))
    };
    assert!(has(b"outer") && !has(b"beside"), "{:?}", out.keys());
    // The same name means another role for a playbook in another directory,
    // also below a role between them.
    put(
        "site.yml",
        "- hosts: all\n  gather_facts: false\n  roles: [more/m]\n",
    );
    put(
        "sub/p.yml",
        "- hosts: all\n  gather_facts: false\n  roles: [../more/m]\n",
    );
    put("more/m/meta/main.yml", "dependencies: [o]\n");
    let _ = fs::remove_dir_all(dir.join("out"));
    let (code, report) = runcil(
        &dir,
        &[
            "convert",
            "--project-root",
            ".",
            "site.yml",
            "sub/p.yml",
            "-o",
            "out",
        ],
    );
    assert_eq!(code, 0, "{report}");
    let out = tree(&dir.join("out"));
    let has = |text: &[u8]| {
        out.values()
            .any(|b| b.windows(text.len()).any(|w| w == text))
    };
    assert!(has(b"outer") && has(b"beside"), "{:?}", out.keys());
    // Ansible looks beside the playbook itself before it gives up. Only a
    // dependency is found next to the calling role before that.
    put("sub/r/tasks/main.yml", "- command: book\n");
    put("more/o/tasks/main.yml", "- command: own\n");
    for (name, tasks, meta, want) in [
        ("include", "- include_role: {name: r}\n", "", "book"),
        ("import", "- import_role: {name: r}\n", "", "book"),
        ("up", "- include_role: {name: ../sub/r}\n", "", "book"),
        ("dependency", "- command: own\n", "[r]", "beside"),
        ("dependency up", "- command: own\n", "[../r]", "book"),
    ] {
        put("more/o/tasks/main.yml", tasks);
        put("more/o/meta/main.yml", &format!("dependencies: {meta}\n"));
        let _ = fs::remove_dir_all(dir.join("out"));
        let args = ["convert", "--project-root", ".", "sub/p.yml", "-o", "out"];
        let (code, report) = runcil(&dir, &args);
        assert_eq!(code, 0, "{name}: {report}");
        let out = tree(&dir.join("out"));
        for text in ["beside", "book", "outer"] {
            let has = out
                .values()
                .any(|b| String::from_utf8_lossy(b).contains(&format!("exec \"{text}\"")));
            assert_eq!(has, text == want, "{name}: {text}");
        }
    }
    // Without a playbook, the directory inside the role is not searched either.
    put("roles/o/tasks/main.yml", "- include_role: {name: r}\n");
    put("roles/o/meta/main.yml", "dependencies: []\n");
    let _ = fs::remove_dir_all(dir.join("out"));
    let (code, report) = runcil(
        &dir,
        &[
            "convert",
            "--project-root",
            ".",
            "--role-dir",
            "more",
            "roles/o",
            "-o",
            "out",
        ],
    );
    assert_eq!(code, 0, "{report}");
    let out = tree(&dir.join("out"));
    let has = |text: &[u8]| {
        out.values()
            .any(|b| b.windows(text.len()).any(|w| w == text))
    };
    assert!(has(b"outer") && !has(b"inner"), "{:?}", out.keys());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_role_reads_defaults_in_shared_task_files() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("shared-task-default-{}", std::process::id()));
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    for (name, task) in [
        ("included", "- include_tasks: ../../../shared/t.yml\n"),
        (
            "imported",
            "- import_tasks: {file: ../../../shared/t.yml}\n",
        ),
        (
            "nested",
            "- ansible.builtin.include_tasks: ../../../shared/sub/more.yml\n",
        ),
        (
            "block",
            "- block:\n    - ansible.legacy.import_tasks: ../../../shared/t.yml\n",
        ),
        ("local", "- include_tasks: t.yml\n"),
        ("required", "- include_tasks: ../../../shared/t.yml\n"),
        ("named", "- include_tasks: ../../../shared/extra.inc\n"),
        (
            "twice",
            "- import_tasks: ../../../shared/t.yml\n- include_tasks: ../../../shared/sub/../t.yml\n",
        ),
        ("other-role", "- include_tasks: ../../../shared/t.yml\n"),
    ] {
        let _ = fs::remove_dir_all(&dir);
        put(
            "site.yml",
            "- hosts: localhost\n  gather_facts: false\n  roles: [C]\n",
        );
        put("roles/C/tasks/main.yml", task);
        put("shared/sub/more.yml", "- import_tasks: ../t.yml\n");
        let local = "- command: \"echo {{ k | default('local') }}\"\n";
        let shared = "- command: \"echo {{ k | default('no') }}\"\n";
        put("shared/extra.inc", shared);
        if name == "local" {
            put("roles/C/tasks/t.yml", local);
        }
        let required = name == "required";
        let value = if required {
            "- command: 'echo {{ k }}'\n"
        } else {
            shared
        };
        put("shared/t.yml", value);
        put("shared/other.yml", local);
        if name == "other-role" {
            // Ansible uses what the later role gives the whole play.
            put(
                "site.yml",
                "- hosts: localhost\n  gather_facts: false\n  roles: [C, provider]\n",
            );
            put("roles/provider/defaults/main.yml", "k: provider\n");
            for (args, expected) in [
                (vec!["check", "--os", "linux", "site.yml"], 3),
                (vec!["convert", "site.yml", "-o", "out"], 1),
            ] {
                let (code, log) = runcil(&dir, &args);
                assert_eq!(code, expected, "{log}");
                assert!(log.contains("k is a default of the role provider"), "{log}");
            }
            continue;
        }
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
        assert_eq!(code, 0, "{name}: {log}");
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 0, "{name}: {log}");
        assert_eq!(log.contains("no default for k"), required, "{name}: {log}");
        let role = fs::read_to_string(dir.join("out/roles/C/C.rcl")).unwrap();
        let expected = match name {
            "required" => "param k: string",
            "local" => "param k: string = \"local\"",
            _ => "param k: string = \"no\"",
        };
        assert!(role.lines().any(|line| line == expected), "{name}: {role}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/site.rcl"]);
        assert_eq!(code, 0, "{name}: {log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn each_source_contributes_its_setters_once_regardless_of_extension() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("one-setter-{}", std::process::id()));
    let tasks = dir.join("roles/C/tasks");
    let main = tasks.join("main.yml");
    for (name, source) in [
        ("extra.inc", "extra.inc"),
        ("extra.yml", "extra.yml"),
        ("extra.inc", "sub/../extra.inc"),
        ("extra.yml", "sub/../extra.yml"),
    ] {
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(tasks.join("sub")).unwrap();
        fs::write(
            dir.join("site.yml"),
            "- hosts: localhost\n  gather_facts: false\n  roles: [{role: C, k: keep}]\n",
        )
        .unwrap();
        fs::write(
            &main,
            format!("- include_tasks: {source}\n- command: 'echo {{{{ k }}}}'\n"),
        )
        .unwrap();
        fs::write(
            tasks.join(name),
            "- set_fact: {k: ignored}\n  when: false\n",
        )
        .unwrap();
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
        assert_eq!(code, 0, "{source}: {log}");
        let (code, log) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 0, "{source}: {log}");
        let play = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
        assert!(play.contains("\"keep\""), "{source}: {play}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/site.rcl"]);
        assert_eq!(code, 0, "{source}: {log}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_role_behind_a_file_of_tasks_has_its_own_default() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("role-defaults-{}", std::process::id()));
    let put = |name: &str, text: &str| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    let head = "- hosts: all\n  gather_facts: false\n";
    let both = "- include_role: {name: a}\n- include_role: {name: b}\n";
    let reads = "- command: 'show {{ m | default(0) }}'\n- file: {path: /srv/d, state: directory, mode: '{{ m | default(omit) }}'}\n";
    // The play, the file of tasks, and what the play gives to it.
    for (name, play, file, has) in [
        (
            "both",
            "  tasks:\n    - include_tasks: i.yml\n",
            both,
            "pre: args.pre",
        ),
        (
            "after",
            "  roles: [a]\n  tasks:\n    - include_tasks: i.yml\n",
            "- include_role: {name: b}\n",
            "pre: args.pre",
        ),
        // The value of the play is no default.
        (
            "value",
            "  vars: {pre: play}\n  tasks:\n    - include_tasks: i.yml\n",
            both,
            "pre: pre",
        ),
        (
            "omit",
            "  tasks:\n    - include_tasks: i.yml\n",
            reads,
            "m: args.m",
        ),
    ] {
        let _ = fs::remove_dir_all(&dir);
        for role in ["a", "b"] {
            put(
                &format!("roles/{role}/defaults/main.yml"),
                &format!("pre: {role}\n"),
            );
            put(
                &format!("roles/{role}/tasks/main.yml"),
                "- command: 'use {{ pre }}'\n",
            );
        }
        put("site.yml", &format!("{head}{play}"));
        put("i.yml", file);
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 0, "{name}: {report}");
        let site = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
        assert!(site.contains(has), "{name}: {site}");
        let (code, log) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
        assert_eq!(code, 0, "{name}: {log}");
    }
    // The tasks of the file read the default of the first role, and the second
    // role has its own.
    let read = "- command: 'show {{ pre }}'\n";
    for (name, file) in [
        (
            "read-after",
            format!("{}{read}", "- include_role: {name: b}\n"),
        ),
        (
            "read-before",
            format!("{read}{}", "- include_role: {name: b}\n"),
        ),
        (
            "read-nested",
            "- include_tasks: more.yml\n- include_role: {name: b}\n".to_owned(),
        ),
    ] {
        put(
            "site.yml",
            &format!("{head}  roles: [a]\n  tasks:\n    - include_tasks: i.yml\n"),
        );
        put("i.yml", &file);
        put("more.yml", read);
        let _ = fs::remove_dir_all(dir.join("out"));
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 1, "{name}: {report}");
        let why = "the tasks of i read pre, and a role in it has a default for it";
        assert!(report.contains(why), "{name}: {report}");
        // With a value of the play both get the same one.
        put(
            "site.yml",
            &format!("{head}  vars: {{pre: play}}\n  tasks:\n    - include_tasks: i.yml\n"),
        );
        let _ = fs::remove_dir_all(dir.join("out"));
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 0, "{name}: {report}");
    }
    // The same role again, and a play that has only a filter for the variable:
    // both sides get the right value.
    let play = |tasks: &str| format!("{head}{tasks}");
    let usual = "- command: \"see {{ pre | default('x') }}\"\n";
    for (name, site, file, status) in [
        (
            "same-role",
            play("  roles: [a]\n  tasks:\n    - include_tasks: i.yml\n"),
            format!("{read}- include_role: {{name: a}}\n"),
            0,
        ),
        (
            "filter",
            play("  tasks:\n    - include_tasks: i.yml\n    - include_tasks: i.yml\n"),
            format!("{usual}- include_role: {{name: b}}\n"),
            0,
        ),
        // The role c has no default. Its task reads that of the role a, and the
        // role b in it has its own.
        ("role", play("  roles: [a, c]\n"), String::new(), 1),
    ] {
        put("site.yml", &site);
        put("i.yml", &file);
        put(
            "roles/c/tasks/main.yml",
            &format!("- include_role: {{name: b}}\n{read}"),
        );
        let _ = fs::remove_dir_all(dir.join("out"));
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, status, "{name}: {report}");
    }
    // The default of an included role is its own, and that of an imported one
    // belongs to the play.
    let include = "    - include_role: {name: a}\n";
    let import = "    - import_role: {name: a}\n";
    let public = "    - include_role: {name: a, public: true}\n";
    let after = "    - command: \"see {{ pre | default('x') }}\"\n";
    for (name, tasks, has) in [
        ("private", format!("{include}{after}"), "args.pre ?? \"x\""),
        ("public", format!("{public}{after}"), "see $pre"),
        ("imported", format!("{import}{after}"), "see $pre"),
        ("both", format!("{include}{import}{after}"), "see $pre"),
    ] {
        put("site.yml", &play(&format!("  tasks:\n{tasks}")));
        let _ = fs::remove_dir_all(dir.join("out"));
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 0, "{name}: {report}");
        let site = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
        assert!(site.contains(has), "{name}: {site}");
    }
    // An import in another file gives the default of the same role to the play,
    // wherever it stands. An include counts only when it runs, and another
    // play does not count.
    let shows = "- debug: {msg: x}\n";
    let imports = "    - import_tasks: i.yml\n";
    let exposes = "- import_role: {name: a}\n";
    let deeper = "    - include_role: {name: c}\n";
    let includes = "    - include_tasks: i.yml\n";
    let second = format!("{head}  roles: [a]\n");
    let include_a = "- include_role: {name: a}\n";
    for (name, tasks, file, more, last, open) in [
        (
            "imported",
            format!("{include}{imports}{after}"),
            exposes,
            shows,
            "",
            true,
        ),
        (
            "imported-later",
            format!("{include}{after}{imports}"),
            exposes,
            shows,
            "",
            true,
        ),
        (
            "deeper",
            format!("{deeper}{imports}{after}"),
            exposes,
            include_a,
            "",
            true,
        ),
        (
            "included",
            format!("{include}{after}{includes}"),
            exposes,
            shows,
            "",
            false,
        ),
        (
            "other-role",
            format!("{include}{imports}{after}"),
            shows,
            shows,
            "",
            false,
        ),
        (
            "hidden",
            format!("{include}{after}{imports}"),
            "- import_role: {name: a, public: false}\n",
            shows,
            "",
            false,
        ),
        // The play has the right default already.
        (
            "other-later",
            format!("    - import_role: {{name: a}}\n    - include_role: {{name: b}}\n{after}"),
            shows,
            shows,
            "",
            true,
        ),
        (
            "other-play",
            format!("{include}{after}"),
            shows,
            shows,
            second.as_str(),
            false,
        ),
    ] {
        put(
            "site.yml",
            &format!("{}{last}", play(&format!("  tasks:\n{tasks}"))),
        );
        put("i.yml", file);
        put("roles/c/tasks/main.yml", more);
        let _ = fs::remove_dir_all(dir.join("out"));
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 0, "{name}: {report}");
        let site = if last.is_empty() {
            "out/site.rcl"
        } else {
            "out/site-1.rcl"
        };
        let site = fs::read_to_string(dir.join(site)).unwrap();
        let has = if open {
            "see $pre"
        } else {
            "args.pre ?? \"x\""
        };
        assert!(site.contains(has), "{name}: {site}");
    }
    // The playbook itself can run too, and a nested import still counts below
    // one that hides its own defaults.
    put("c.yml", "- import_role: {name: a}\n");
    put("roles/c/tasks/main.yml", "- import_role: {name: a}\n");
    let hidden = "    - import_role: {name: c, public: false}\n";
    let other = "    - include_role: {name: b}\n    - import_role: {name: a}\n";
    for (name, tasks, code) in [
        ("two-roles", other.to_owned(), 0),
        ("below-hidden", format!("{include}{hidden}{after}"), 0),
        (
            "read-first",
            format!("{after}    - import_tasks: c.yml\n"),
            3,
        ),
        (
            "name-of-a-variable",
            format!("{include}    - import_tasks: v.yml\n{after}"),
            0,
        ),
    ] {
        put(
            "v.yml",
            "- import_role: {name: a}\n  vars: {public: false}\n",
        );
        put("site.yml", &play(&format!("  tasks:\n{tasks}")));
        let (status, report) = runcil(&dir, &["check", "--os", "linux", "site.yml"]);
        assert_eq!(status, code, "{name}: {report}");
        assert!(!report.contains("outside the project"), "{name}: {report}");
        let _ = fs::remove_dir_all(dir.join("out"));
        runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        let site = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
        let read = name == "below-hidden" || name == "name-of-a-variable";
        assert_eq!(site.contains("see $pre"), read, "{name}: {site}");
    }
    // The value of a variable is no task, and a file is found next to the one
    // that names it.
    put("roles/d/tasks/main.yml", "- import_tasks: sub/a.yml\n");
    put("roles/d/tasks/sub/a.yml", "- import_tasks: b.yml\n");
    put("roles/d/tasks/sub/b.yml", "- import_role: {name: a}\n");
    put("roles/d/tasks/b.yml", "- debug: {msg: x}\n");
    let data = "  vars: {payload: {import_role: {name: a}}}\n";
    let nested = "    - import_role: {name: d}\n";
    for (name, body, open) in [
        ("data", format!("{data}  tasks:\n{include}{after}"), false),
        (
            "nested",
            format!("  tasks:\n{include}{after}{nested}"),
            true,
        ),
    ] {
        put("site.yml", &play(&body));
        let _ = fs::remove_dir_all(dir.join("out"));
        let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
        assert_eq!(code, 0, "{name}: {report}");
        let site = fs::read_to_string(dir.join("out/site.rcl")).unwrap();
        assert_eq!(site.contains("see $pre"), open, "{name}: {site}");
    }
    // The play has the default of another role than the parameter.
    put("i.yml", "- include_role: {name: a}\n");
    put("j.yml", "- import_role: {name: b}\n");
    let two = format!("  tasks:\n    - include_tasks: i.yml\n    - import_tasks: j.yml\n{after}");
    put("site.yml", &play(&two));
    let _ = fs::remove_dir_all(dir.join("out"));
    let (code, report) = runcil(&dir, &["convert", "site.yml", "-o", "out"]);
    let why = "pre is a default of the role b, which Ansible gives to the whole play";
    assert_eq!(code, 1, "{report}");
    assert!(report.contains(why), "{report}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn list_indices_honor_inventory_shadowing_of_range() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("convert-indices-shadow-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("hosts.yml"),
        "all:\n  vars: { range: 2 }\n  hosts: { web: {} }\n",
    )
    .unwrap();
    fs::write(
        dir.join("a.yml"),
        r#"- hosts: all
  vars: { names: [red, blue] }
  tasks:
    - debug: {msg: "{{ names[item] }}"}
      loop: "{{ range(0, names | length) | list }}"
"#,
    )
    .unwrap();
    let (status, report) = runcil(&dir, &["convert", "a.yml", "hosts.yml", "-o", "out"]);
    assert_eq!(status, 1, "{report}");
    assert!(
        report.contains("hides") && report.contains("range"),
        "{report}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn list_indices_pass_the_selected_value_to_a_file_template() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("convert-indices-template-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("templates")).unwrap();
    fs::write(
        dir.join("a.yml"),
        r#"- hosts: all
  gather_facts: false
  vars: {servers: [red, blue]}
  tasks:
    - template: {src: row.j2, dest: "/tmp/row-{{ pos }}"}
      loop: "{{ range(servers | length) | list }}"
      loop_control: {loop_var: pos}
"#,
    )
    .unwrap();
    let row = dir.join("templates/row.j2");
    fs::write(&row, "{{ servers[pos] }} {{ servers[pos] }}\n").unwrap();
    let (status, report) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
    assert_eq!(status, 0, "{report}");
    for file in ["a.yml", "out/a.rcl"] {
        let (status, report) = runcil(&dir, &["check", "--os", "linux", file]);
        assert_eq!(status, 0, "{file}\n{report}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn discovered_paths_preserve_order_without_inventing_metadata() {
    for (i, (options, controls, next, ok)) in [
        ("paths: /srv/files, patterns: ['*.ini', '*.conf']", "", "debug: {msg: \"{{ found.files | map(attribute='path') | list | to_json }}\"}", true),
        ("path: /home/, file_type: directory, depth: 1", "", "debug: {msg: \"{{ found['files'] | map(attribute='path') | map('basename') | list | to_json }}\"}", true),
        ("paths: ['/srv/data'], recurse: false", "", "debug: {msg: '{{ item.path }}'}\n      loop: '{{ found.files }}'\n      when: found.files | length > 0", true),
        ("paths: '{{ root }}/config/', patterns: '*.conf'", "", "debug: {msg: \"{{ entry['path'] }}\"}\n      loop: \"{{ found['files'] }}\"\n      loop_control: {loop_var: entry}", true),
        ("paths: /srv/files", "", "debug: {msg: 'count={{ found.matched }}'}", true),
        ("paths: /srv/files", "", "debug: {msg: '{{ item }}'}\n      loop: '{{ found.files }}'", false),
        ("paths: /srv/files", "", "debug: {msg: '{{ item.mode }}'}\n      loop: '{{ found.files }}'", false),
        ("paths: /srv/files", "", "debug: {msg: '{{ found.files | to_json }}'}", false),
        ("paths: /srv/files", "", "debug: {msg: '{{ found.files | first | to_json }}'}", false),
        ("paths: /srv/files", "", "debug: {msg: '{{ found.stdout }}'}", false),
        ("paths: /srv/files", "", "debug: {msg: \"{{ found.files | map(attribute='mode') | list | to_json }}\"}", false),
        ("paths: /srv/files", "when: false", "debug: {msg: '{{ found.files | length }}'}", false),
        ("paths: /srv/files", "ignore_errors: true", "debug: {msg: '{{ found.matched }}'}", false),
        ("paths: /srv/files", "no_log: true", "debug: {msg: \"{{ found.files | map(attribute='path') | list | to_json }}\"}", false),
        ("paths: /srv/files", "failed_when: false", "debug: {msg: done}", false),
        ("paths: /srv/files", "changed_when: true", "debug: {msg: done}", false),
        ("paths: /srv/files, age: 2d", "", "debug: {msg: done}", false),
        ("paths: /srv/files, use_regex: true", "", "debug: {msg: done}", false),
        ("paths: /srv/files, file_type: any", "", "debug: {msg: done}", false),
        ("paths: /srv/files, patterns: '{{ pat }}'", "", "debug: {msg: done}", false),
        ("paths: /srv/files, patterns: '[!a]*'", "", "debug: {msg: done}", false),
        ("paths: /srv/files, recurse: true", "", "debug: {msg: done}", false),
        ("paths: /srv/files, follow: true", "", "debug: {msg: done}", false),
        ("paths: /srv/files, get_checksum: true", "", "debug: {msg: done}", false),
        ("paths: [/one, /two]", "", "debug: {msg: done}", false),
        ("paths: /srv/files", "", "debug: {msg: '{{ found | to_json }}'}", false),
        ("paths: /srv/files", "", "debug: {msg: '{{ found.files[0].size }}'}", false),
        ("paths: /srv/files", "", "debug: {msg: '{{ found.examined }}'}", false),
        ("paths: /srv/files", "", "debug: {msg: '{{ found.files | length }}'}", true),
        ("paths: /srv/files", "", "debug: {msg: '{{ found.changed }}'}", true),
        ("paths: /srv/files", "", "debug: {msg: 'done'}\n      when: found.failed", true),
        ("paths: /srv/files, hidden: true, pattern: '*.cfg', exclude: '*.old.cfg'", "", "debug: {msg: '{{ found.matched }}'}", true),
        ("paths: /srv/files, patterns: '*.cfg,*.conf'", "", "debug: {msg: done}", false),
        ("paths: /srv//files", "", "debug: {msg: done}", false),
        ("paths: /srv/../files", "", "debug: {msg: done}", false),
        ("paths: /srv/data, depth: 2", "", "debug: {msg: done}", false),
        ("paths: /srv/data, contains: alpha", "", "debug: {msg: done}", false),
        ("paths: ./data", "", "debug: {msg: done}", false),
    ]
    .iter()
    .enumerate()
    {
        let play = format!(
            "- hosts: all\n  gather_facts: false\n  tasks:\n    - ansible.builtin.find: {{{options}}}\n      register: found\n      {controls}\n    - {next}\n"
        );
        let (dir, status, scenario, report) = convert_text(&format!("discovery-{i}"), &play);
        let (direct, text) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(status, i32::from(!ok), "{i} {report}\n{scenario}");
        if *ok {
            assert_eq!(direct, 0, "{i} {text}");
            assert!(scenario.contains("exec.read"), "{i} {scenario}");
            assert!(!scenario.contains("sort("), "{i} {scenario}");
            let (code, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
            assert_eq!(code, 0, "{i} {log}\n{scenario}");
        } else {
            assert_eq!(direct, 3, "{i} {text}");
            assert!(report.contains("not converted:"), "{i} {report}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_template_gets_the_values_of_a_search_as_parameters() {
    for (i, (template, params)) in [
        ("{{ found.matched }}\n", 1),
        ("{{ found['matched'] }} of {{ found.matched }}\n", 1),
        ("{{ found.files | length }}\n", 1),
        (
            "{% for p in found.files | map(attribute='path') | list %}\n{{ p }}\n{% endfor %}\n",
            1,
        ),
        (
            "{{ found['files'] | map(attribute='path') | join(' ') }} {{ found.changed }}\n",
            2,
        ),
        ("{{ item.path }} {{ item['path'] | basename }}\n", 1),
        ("{% if found.matched > 0 %}\nsome\n{% endif %}\n", 1),
    ]
    .iter()
    .enumerate()
    {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("search-template-{i}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("templates")).unwrap();
        fs::write(dir.join("templates/list.j2"), template).unwrap();
        fs::write(
            dir.join("a.yml"),
            r#"- hosts: all
  gather_facts: false
  tasks:
    - find: {paths: /srv/files}
      register: found
    - template: {src: list.j2, dest: "/srv/out/{{ item.path | basename }}"}
      loop: "{{ found.files }}"
"#,
        )
        .unwrap();
        let (status, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(status, 0, "{template}: {log}");
        let (status, log) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
        assert_eq!(status, 0, "{template}: {log}");
        let scenario = fs::read_to_string(dir.join("out/a.rcl")).unwrap();
        let (status, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
        assert_eq!(status, 0, "{template}: {log}\n{scenario}");
        let declared = scenario.matches("\n    param ").count();
        assert_eq!(declared, *params, "{scenario}");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn a_template_gets_the_home_directory_of_a_lookup_as_a_parameter() {
    for (i, (template, ok)) in [
        (
            "{{ ansible_facts.getent_passwd[account][4] }}/.config\n",
            true,
        ),
        (
            "home={{ ansible_getent_passwd[account][4] | upper }}\n",
            true,
        ),
        (
            "{% if ansible_getent_passwd[account][4] != '/root' %}\nplain\n{% endif %}\n",
            true,
        ),
        ("{{ ansible_getent_passwd['other'][4] }}\n", false),
        (
            "{% for user in ['worker'] %}\n{{ ansible_getent_passwd[user][4] }}\n{% endfor %}\n",
            false,
        ),
    ]
    .iter()
    .enumerate()
    {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("home-template-{i}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("templates")).unwrap();
        fs::write(dir.join("templates/home.j2"), template).unwrap();
        fs::write(
            dir.join("a.yml"),
            r#"- hosts: all
  gather_facts: false
  vars: {account: worker}
  tasks:
    - getent: {database: passwd, key: "{{ account }}"}
    - template: {src: home.j2, dest: /srv/home}
"#,
        )
        .unwrap();
        let (direct, log) = runcil(&dir, &["check", "--os", "linux", "a.yml"]);
        assert_eq!(direct, if *ok { 0 } else { 3 }, "{template}: {log}");
        let (status, log) = runcil(&dir, &["convert", "a.yml", "-o", "out"]);
        assert_eq!(status, i32::from(!ok), "{template}: {log}");
        let (status, log) = runcil(&dir, &["check", "--os", "linux", "out/a.rcl"]);
        let scenario = fs::read_to_string(dir.join("out/a.rcl")).unwrap();
        assert_eq!(status, 0, "{template}: {log}\n{scenario}");
        assert_eq!(scenario.contains("\n    param "), *ok, "{scenario}");
        fs::remove_dir_all(dir).unwrap();
    }
}
