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
