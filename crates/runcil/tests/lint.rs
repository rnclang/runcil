//! Tests of `runcil lint`: the advice on standard error, the levels of
//! `runcil.yaml`, `--deny`, and the exit status.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A directory with sources, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str, files: &[(&str, &str)]) -> Temp {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("lint-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write a source");
        }
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The status and standard error of `runcil` with `args` in `dir`.
/// Standard output stays empty.
fn runcil(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_runcil"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .expect("start runcil");
    assert!(out.stdout.is_empty(), "{:?}", out.stdout);
    (
        out.status.code().expect("an exit status"),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The first line of each diagnostic: the position, the word and the
/// code.
fn heads(err: &str) -> Vec<String> {
    err.lines()
        .filter(|l| l.contains(": error RCL") || l.contains(": advice RCL"))
        .map(|l| l.split(": ").take(2).collect::<Vec<_>>().join(": "))
        .collect()
}

const MAIN: &str = "param release_tag: string = \"v1\"\n\nexec [\"sh\", \"-c\", \"make\"], readOnly: true\n\n@nolint(needless-shell): \"The script grows\"\nsh \"make install\", readOnly: true\nmessage \"Done\" when true\n";

#[test]
fn advice_goes_to_standard_error_and_deny_fails() {
    let dir = Temp::new("advice", &[("main.rcl", MAIN)]);
    let (status, err) = runcil(&dir.0, &["lint", "main.rcl"]);
    assert_eq!(status, 0, "{err}");
    assert_eq!(
        heads(&err),
        [
            "main.rcl:1:7: advice RCL7013",
            "main.rcl:3:1: advice RCL7002",
            "main.rcl:7:21: advice RCL7010",
        ]
    );
    assert!(err.contains("(camel-case)"), "{err}");
    assert_eq!(runcil(&dir.0, &["lint", "--deny", "main.rcl"]).0, 1);
    // --os gives the profile of the target, as for check.
    assert_eq!(
        runcil(&dir.0, &["lint", "--os", "linux", "main.rcl"]),
        (status, err.clone())
    );
    assert_eq!(runcil(&dir.0, &["lint", "--os=plan9", "main.rcl"]).0, 2);
    // The default path is the working directory.
    let (all, below) = runcil(&dir.0, &["lint"]);
    assert_eq!(all, status);
    assert_eq!(below.replace("./main.rcl", "main.rcl"), err);
}

#[test]
fn levels_of_runcil_yaml() {
    let manifest =
        "language: 1\nlint:\n  camel-case: error\n  shell-in-exec: off\n  unused-nolint: error\n";
    let dir = Temp::new("levels", &[("main.rcl", MAIN), ("runcil.yaml", manifest)]);
    let (status, err) = runcil(&dir.0, &["lint", "main.rcl"]);
    assert_eq!(status, 1, "{err}");
    assert_eq!(
        heads(&err),
        [
            "main.rcl:1:7: error RCL7013",
            "main.rcl:7:21: advice RCL7010"
        ]
    );

    // The rule is off, so its entry is not reported as unused.
    let manifest = "language: 1\nlint:\n  needless-shell: off\n  unused-nolint: error\n";
    fs::write(dir.0.join("runcil.yaml"), manifest).unwrap();
    let (status, err) = runcil(&dir.0, &["lint", "main.rcl"]);
    assert_eq!(status, 0, "{err}");
    assert_eq!(heads(&err).len(), 3, "{err}");

    let manifest = "language: 1\nlint:\n  camel_case: error\n  shell-in-exec: loud\n";
    fs::write(dir.0.join("runcil.yaml"), manifest).unwrap();
    let (status, err) = runcil(&dir.0, &["lint", "main.rcl"]);
    assert_eq!(status, 2, "{err}");
    let lines: Vec<_> = err.lines().collect();
    assert_eq!(lines.len(), 2, "{err}");
    assert!(lines[0].starts_with("runcil.yaml:3:3: error: "), "{err}");
    assert!(lines[1].starts_with("runcil.yaml:4:18: error: "), "{err}");
}

#[test]
fn a_failed_check_reports_its_errors_and_the_advice_of_the_syntax() {
    // missing-title needs the check, so it reports nothing here.
    let source = "param release_tag: string\n\nexec \"make install\"\n\noutput: notDeclared\n";
    let dir = Temp::new("check", &[("main.rcl", source)]);
    let (status, err) = runcil(&dir.0, &["lint", "main.rcl"]);
    assert_eq!(status, 3, "{err}");
    assert_eq!(
        heads(&err),
        [
            "main.rcl:5:9: error RCL2001",
            "main.rcl:1:7: advice RCL7013"
        ]
    );

    fs::write(dir.0.join("main.rcl"), "message \"x\n").unwrap();
    let (status, err) = runcil(&dir.0, &["lint", "main.rcl"]);
    assert_eq!(status, 3, "{err}");
    assert!(!err.contains("advice"), "{err}");
}

#[test]
fn a_comment_suppresses_nothing() {
    let source =
        "# lint: allow RCL7003\n#@no-lint needless-shell -- Stub.\nsh \"make\", readOnly: true\n";
    let dir = Temp::new("comment", &[("main.rcl", source)]);
    let (status, err) = runcil(&dir.0, &["lint", "main.rcl"]);
    assert_eq!(status, 0, "{err}");
    assert_eq!(heads(&err), ["main.rcl:3:1: advice RCL7003"]);
}

#[test]
fn suspicious_read_only_at_every_level() {
    let source = "exec.read \"git commit\"\n";
    let dir = Temp::new("read-only", &[("main.rcl", source)]);
    let (status, err) = runcil(&dir.0, &["lint", "main.rcl"]);
    assert_eq!(status, 0, "{err}");
    assert_eq!(heads(&err), ["main.rcl:1:6: advice RCL7017"]);
    assert!(err.contains("git commit changes a machine"), "{err}");
    assert_eq!(runcil(&dir.0, &["lint", "--deny", "main.rcl"]).0, 1);

    fs::write(
        dir.0.join("runcil.yaml"),
        "language: 1\nlint:\n  suspicious-read-only: error\n",
    )
    .unwrap();
    let (status, err) = runcil(&dir.0, &["lint", "main.rcl"]);
    assert_eq!(status, 1, "{err}");
    assert_eq!(heads(&err), ["main.rcl:1:6: error RCL7017"]);

    fs::write(
        dir.0.join("runcil.yaml"),
        "language: 1\nlint:\n  suspicious-read-only: off\n",
    )
    .unwrap();
    let (status, err) = runcil(&dir.0, &["lint", "--deny", "main.rcl"]);
    assert_eq!(status, 0, "{err}");
    assert!(heads(&err).is_empty(), "{err}");
}
