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
//! cannot accept yet, with the issue that they wait for. For such a case the
//! test requires that the check still fails, so that the line is removed
//! when the checker accepts it.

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
        got.insert("report.txt".into(), report.into_bytes());
        got.insert("status".into(), format!("{status}\n").into_bytes());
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
        let scenarios: Vec<String> = got
            .keys()
            .filter(|p| p.ends_with(".rcl"))
            .map(|p| out.join(p).to_string_lossy().into_owned())
            .collect();
        for path in &scenarios {
            let (status, text) = runcil(&case, &["fmt", "--check", path]);
            if status != 0 {
                failures.push(format!("{name}: fmt --check {path}: {status}\n{text}"));
            }
        }
        let mut check = vec!["check", "--os", "linux"];
        check.extend(scenarios.iter().map(String::as_str));
        let (status, text) = if scenarios.is_empty() {
            (0, String::new())
        } else {
            runcil(&case, &check)
        };
        match (waiting.get(name), status) {
            (None, 0) | (Some(_), 3) => {}
            (None, _) => failures.push(format!("{name}: check: {status}\n{text}")),
            (Some(why), _) => failures.push(format!(
                "{name}: the check passes now: remove the line of waiting.txt ({why})"
            )),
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

const ROWS: [Row; 21] = [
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
