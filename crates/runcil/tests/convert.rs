//! Golden tests of `runcil convert`. Each directory below `tests/convert/`
//! holds playbooks (`*.yml`), the files they copy, and `expected/`: the
//! files that the command writes, `report.txt` with its standard error and
//! `status` with its exit status. The test converts the playbooks into a
//! temporary directory, compares the result with `expected/`, and checks
//! every scenario with `runcil fmt --check` and `runcil check --os linux`.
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
            .filter(|n| n.ends_with(".yml") || n.ends_with(".yaml"))
            .collect();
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
    let rows: [(&[&str], &str); 6] = [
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
        has: &["when: true"],
        lacks: &[],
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
            "- hosts: all\n  tasks:\n    - copy:\n        dest: /tmp/x\n        content: x\n        force: \"{{ overwrite }}\"\n      vars:\n        overwrite: false\n",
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
        name: "a word null in a command",
        files: &[(
            "a.yml",
            "- hosts: all\n  vars:\n    x: value\n  tasks:\n    - command: /usr/bin/printf null {{ x }}\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["\"null\""],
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
            "- hosts: all\n  pre_tasks:\n    - command: /bin/true\n      notify: done\n  tasks:\n    - command: /bin/true\n  handlers:\n    - name: done\n      command: /bin/true\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &[
            "a.yml:2: not converted: Ansible runs the notified handlers at the end of pre_tasks",
        ],
        lacks: &[],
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
        has: &["v$(x)"],
        lacks: &["{{"],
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
        status: 2,
        has: &["two inputs copy different files as files/conf"],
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
            "message \"http://$(host_2)/\"",
        ],
        lacks: &["not converted"],
    },
    Row {
        name: "a fact and a variable of a task with one name",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - set_fact:\n        port: 2\n    - debug:\n        msg: \"port {{ port }}\"\n      vars:\n        port: 1\n",
        )],
        paths: &["a.yml"],
        status: 0,
        has: &["message \"port $(port)\""],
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
        status: 1,
        has: &[
            "exec [\"/bin/echo\", \"say\", \"{{other}}\", x]",
            "exec [\"/bin/echo\", \"{{x}}\"]",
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
        has: &["a.yml:3: not converted: the condition reads enabled, which is the text \"no\""],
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
            "content: \"$(name)\\n\"",
            "content: motd\n",
            "content: \" $(name)\"",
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
        has: &["exec [\"run\", \"--host\", db, \"--port\", \"5432\", \"--\"]"],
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
            "a.yml:10: not converted: create_home: no",
            "groups: []",
        ],
        lacks: &["a.yml:6: note"],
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
        has: &["package \"one\":\n    refresh: true", "package \"two\"\n"],
        lacks: &["not converted"],
    },
    Row {
        name: "a handler for the newest version",
        files: &[(
            "a.yml",
            "- hosts: all\n  tasks:\n    - apt:\n        name: openssl\n        state: latest\n      notify: restart\n  handlers:\n    - name: restart\n      command: /bin/true\n",
        )],
        paths: &["a.yml"],
        status: 1,
        has: &["a.yml:3: not converted: state: latest with notify"],
        lacks: &["sudo.package"],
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
];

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
            .into_iter()
            .filter(|(p, _)| p.ends_with(".rcl"))
            .map(|(_, b)| String::from_utf8(b).expect("UTF-8"))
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
