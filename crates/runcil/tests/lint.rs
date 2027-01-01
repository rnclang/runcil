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

const MODE_PROJECT: &str = "language: 1\nlint:\n  missing-title: off\n";

#[test]
fn fix_writes_only_the_named_sources() {
    use std::os::unix::fs::PermissionsExt;

    let first =
        "import \"./lib.rcl\"\r\n\r\nlib\r\nfile \"/café\", mode: 493  # 493 stays here\r\n";
    let second = "directory \"/data\", args.fullMode: 0\nfile \"/other\", mode: 511\n";
    let other = "file \"/keep\", mode: 420\n";
    let dir = Temp::new(
        "selected",
        &[
            ("runcil.yaml", MODE_PROJECT),
            ("a.rcl", first),
            ("b.rcl", second),
            ("lib.rcl", other),
            ("sibling.rcl", other),
            ("sub/c.rcl", other),
        ],
    );
    let a = dir.0.join("a.rcl");
    fs::set_permissions(&a, fs::Permissions::from_mode(0o640)).unwrap();
    let (status, err) = runcil(&dir.0, &["lint", "--deny", "a.rcl"]);
    assert_eq!(status, 1, "{err}");
    assert!(err.contains("RCL7024") && err.contains("0o755"), "{err}");
    assert_eq!(fs::read_to_string(&a).unwrap(), first);

    let args = ["lint", "--fix", "--deny", "a.rcl", "b.rcl"];
    let (status, err) = runcil(&dir.0, &args);
    assert_eq!(status, 0, "{err}");
    assert!(heads(&err).is_empty(), "{err}");
    assert_eq!(
        fs::read_to_string(&a).unwrap(),
        first.replacen("493", "0o755", 1)
    );
    assert_eq!(
        fs::metadata(&a).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(
        fs::read_to_string(dir.0.join("b.rcl")).unwrap(),
        second
            .replace("fullMode: 0", "fullMode: 0o000")
            .replace("511", "0o777")
    );
    assert_eq!(runcil(&dir.0, &args), (0, String::new()));
    for name in ["sibling.rcl", "lib.rcl", "sub/c.rcl"] {
        assert_eq!(fs::read_to_string(dir.0.join(name)).unwrap(), other);
    }
}

#[test]
fn fix_takes_directories_and_defaults_to_the_current_one() {
    let source = "file \"/a\", mode: 420\n";
    let changed = "file \"/a\", mode: 0o644\n";
    let dir = Temp::new(
        "directories",
        &[
            ("runcil.yaml", MODE_PROJECT),
            ("main.rcl", source),
            ("src/a.rcl", source),
            ("src/sub/b.rcl", source),
            ("src/other.txt", source),
            (".runcil/dependency.rcl", source),
        ],
    );
    let read = |p: &str| fs::read_to_string(dir.0.join(p)).unwrap();
    for (args, expected) in [
        (vec!["lint", "--fix", "src"], source),
        (vec!["lint", "--fix"], changed),
    ] {
        let (status, err) = runcil(&dir.0, &args);
        assert_eq!(status, 0, "{err}");
        assert_eq!(read("src/a.rcl"), changed);
        assert_eq!(read("src/sub/b.rcl"), changed);
        assert_eq!(read("main.rcl"), expected);
        assert_eq!(read("src/other.txt"), source);
        assert_eq!(read(".runcil/dependency.rcl"), source);
    }
}

#[test]
fn fix_respects_levels_suppression_and_special_bits() {
    let source = "file \"/a\", mode: 384\n@nolint(octal-file-mode)[mode]: \"Protocol value\"\nfile \"/b\", mode: 256\nfile \"/c\", mode: 755\ndirectory \"/d\", fullMode: 644\n";
    let dir = Temp::new(
        "special",
        &[
            (
                "runcil.yaml",
                &format!("{MODE_PROJECT}  octal-file-mode: off\n"),
            ),
            ("a.rcl", source),
        ],
    );
    let file = dir.0.join("a.rcl");
    let args = ["lint", "--fix", "a.rcl"];
    assert_eq!(runcil(&dir.0, &args), (0, String::new()));
    assert_eq!(fs::read_to_string(&file).unwrap(), source);
    fs::write(
        dir.0.join("runcil.yaml"),
        format!("{MODE_PROJECT}  octal-file-mode: error\n"),
    )
    .unwrap();
    let (status, err) = runcil(&dir.0, &args);
    assert_eq!(status, 1, "{err}");
    assert_eq!(
        heads(&err),
        ["a.rcl:4:18: error RCL7024", "a.rcl:5:27: error RCL7024"]
    );
    assert!(
        err.contains("0o1363") && err.contains("0o1204") && err.contains("special"),
        "{err}"
    );
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        source.replace("384", "0o600")
    );
}

#[test]
fn fix_preserves_every_permission_value_and_leaves_special_bits_for_review() {
    use std::fmt::Write as _;

    let mut source = String::new();
    let mut expected = String::new();
    for mode in 0..=0o7777 {
        writeln!(source, "file \"/dir/{mode}\", mode: {mode}  # {mode}").unwrap();
        let literal = if mode <= 0o777 {
            format!("0o{mode:03o}")
        } else {
            mode.to_string()
        };
        writeln!(expected, "file \"/dir/{mode}\", mode: {literal}  # {mode}").unwrap();
    }
    let dir = Temp::new(
        "all-modes",
        &[("main.rcl", &source), ("runcil.yaml", MODE_PROJECT)],
    );
    let (status, err) = runcil(&dir.0, &["lint", "--fix", "--deny", "main.rcl"]);
    assert_eq!(status, 1);
    assert_eq!(err.matches("advice RCL7024").count(), 0o7000);
    let actual = fs::read_to_string(dir.0.join("main.rcl")).unwrap();
    assert_eq!(actual.lines().count(), expected.lines().count());
    for (line, wanted) in actual.lines().zip(expected.lines()) {
        assert_eq!(line, wanted);
    }
}

#[test]
fn fix_leaves_unchecked_and_converted_inputs_alone() {
    let invalid = "file \"/tmp/a\", mode: 420\nmessage missing\n";
    let play = "- hosts: all\n  gather_facts: false\n  tasks:\n    - file: {path: /tmp/a, mode: 384, state: touch}\n";
    let dir = Temp::new("untouched", &[("bad.rcl", invalid), ("site.yml", play)]);
    let (status, err) = runcil(&dir.0, &["lint", "--fix", "bad.rcl"]);
    assert_eq!(status, 3, "{err}");
    assert_eq!(fs::read_to_string(dir.0.join("bad.rcl")).unwrap(), invalid);
    let (status, err) = runcil(&dir.0, &["lint", "--fix", "--os", "linux", "site.yml"]);
    assert_eq!(status, 0, "{err}");
    assert_eq!(fs::read_to_string(dir.0.join("site.yml")).unwrap(), play);
}

#[test]
fn fix_never_changes_an_unselected_file_through_a_link() {
    let source = "file \"/a\", mode: 420\n";
    let dir = Temp::new(
        "links",
        &[("other.rcl", source), ("runcil.yaml", MODE_PROJECT)],
    );
    let other = dir.0.join("other.rcl");
    std::os::unix::fs::symlink(&other, dir.0.join("link.rcl")).unwrap();
    fs::hard_link(&other, dir.0.join("hard.rcl")).unwrap();
    for file in ["link.rcl", "hard.rcl"] {
        let (status, err) = runcil(&dir.0, &["lint", "--fix", file]);
        assert_eq!(status, 2, "{err}");
        assert!(err.contains("regular file without links"), "{err}");
        assert_eq!(fs::read_to_string(&other).unwrap(), source);
    }
}

#[test]
fn fix_preserves_parentheses_and_ignores_excluded_source() {
    let source = "@build(os): \"darwin\"\nfile \"/mac\", mode: 420\nfile \"/dir\", args: {mode: ((493))}\nfile \"/computed\", mode: (493 + 1)\n";
    let skipped = "@unit.build(os): \"darwin\"\n\nfile \"/mac\", mode: 420\n";
    let dir = Temp::new(
        "target",
        &[
            ("main.rcl", source),
            ("skipped.rcl", skipped),
            ("runcil.yaml", MODE_PROJECT),
        ],
    );
    let (status, err) = runcil(&dir.0, &["lint", "--fix", "--target", "linux/amd64", "."]);
    assert_eq!(status, 0, "{err}");
    assert_eq!(
        fs::read_to_string(dir.0.join("main.rcl")).unwrap(),
        source.replace("((493))", "((0o755))")
    );
    assert_eq!(
        fs::read_to_string(dir.0.join("skipped.rcl")).unwrap(),
        skipped
    );
}
