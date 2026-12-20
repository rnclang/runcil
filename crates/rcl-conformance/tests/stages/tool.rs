//! Run the built CLI on scenario arguments and template test projects.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::{env, fs};

use rcl_conformance::{TestCase, ToolCase, ToolResult, yaml::Node};
use serde_json::Value;

pub struct Runner {
    executable: &'static Path,
    work: PathBuf,
}

/// The two stages run concurrently. A second Cargo build can replace
/// the executable while the other stage is about to start a case.
fn shared_build(
    cli: &OnceLock<Result<PathBuf, String>>,
    build: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<&Path, &String> {
    cli.get_or_init(build).as_deref()
}

fn build() -> Result<PathBuf, String> {
    // Cargo supplies CARGO_BIN_EXE only to tests of the binary's own
    // package. Ask it for the actual path, including any target override.
    let build = Command::new(env!("CARGO"))
        .args([
            "build",
            "--locked",
            "--bin",
            "runcil",
            "--message-format=json-render-diagnostics",
        ])
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output()
        .map_err(|e| format!("could not start Cargo: {e}"))?;
    if !build.status.success() {
        return Err(format!(
            "{}: {}",
            build.status,
            String::from_utf8_lossy(&build.stderr)
        ));
    }
    build
        .stdout
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find_map(|msg| {
            (msg["target"]["name"] == "runcil").then_some(())?;
            msg["executable"].as_str().map(PathBuf::from)
        })
        .ok_or_else(|| "Cargo did not report the runcil executable".to_owned())
}

impl Runner {
    pub fn new(stage: &str) -> Self {
        static CLI: OnceLock<Result<PathBuf, String>> = OnceLock::new();
        let executable = shared_build(&CLI, build).unwrap_or_else(|e| panic!("build runcil: {e}"));
        let work =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{stage}-{}", std::process::id()));
        fs::create_dir(&work).expect("a new directory for the tool cases");
        Self { executable, work }
    }

    pub fn check(&self, case: &ToolCase) -> Option<String> {
        let path = self.work.join("case");
        fs::create_dir(&path).expect("a new scenario directory");
        let main = format!("{}\noutput: args\n", case.source);
        fs::write(path.join("main.rcl"), main).unwrap();
        if let Some((name, content)) = &case.args_file {
            fs::write(path.join(name), content).unwrap();
        }
        let output = self
            .command(&path)
            .args(["run", "--link", "objects", "main.rcl"])
            .args(&case.argv)
            .output()
            .expect("runcil run");
        fs::remove_dir_all(path).unwrap();
        compare(&case.result, &output)
    }

    pub fn project(&self, case: &TestCase) -> Option<String> {
        let root = self.work.join("project");
        fs::create_dir(&root).expect("a new project directory");
        for (name, content) in &case.files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let output = self
            .command(&root)
            .arg("test")
            .args(&case.paths)
            .output()
            .expect("runcil test");
        fs::remove_dir_all(root).unwrap();
        compare_project(case, &output)
    }

    fn command(&self, path: &Path) -> Command {
        let mut command = Command::new(self.executable);
        if let Some(paths) = env::var_os("RUNCIL_TOOLCHAIN") {
            let from = env::current_dir().unwrap();
            command.env(
                "RUNCIL_TOOLCHAIN",
                env::join_paths(env::split_paths(&paths).map(|p| from.join(p))).unwrap(),
            );
        }
        command
            .current_dir(path)
            .env("RUNCIL_CACHE", self.work.join("cache"));
        command
    }
}

fn compare_project(case: &TestCase, output: &std::process::Output) -> Option<String> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr
        .lines()
        .any(|line| line.starts_with("runcil: unknown command"))
    {
        return Some("runcil has no test command".into());
    }
    let status = output.status;
    if status.code() != Some(case.status) || !output.stdout.is_empty() {
        return Some(format!(
            "expected status {} and empty stdout, got {status}, stdout {:?}, stderr {stderr:?}",
            case.status,
            String::from_utf8_lossy(&output.stdout)
        ));
    }
    // A missing command and an invalid path both return status 2.
    if case.status == 2 && !case.paths.iter().any(|path| stderr.contains(path)) {
        return Some(format!("expected a path diagnostic, got {stderr:?}"));
    }
    if let Some(error) = &case.error {
        let want = format!(
            "{}:{}:{}: error {}:",
            error.file, error.line, error.column, error.code
        );
        let line = stderr
            .lines()
            .find(|line| line.contains(": error RCL"))
            .unwrap_or_default();
        if !line.starts_with(&want) {
            return Some(format!("expected {want}, got {stderr:?}"));
        }
    }
    let mut want: Vec<_> = case
        .failed
        .iter()
        .map(|test| {
            format!(
                "{}:{}:{}: test {:?} failed",
                test.file, test.line, test.column, test.name
            )
        })
        .collect();
    let mut got: Vec<_> = stderr
        .lines()
        .filter(|l| l.contains(": test ") && l.ends_with(" failed"))
        .collect();
    want.sort_unstable();
    got.sort_unstable();
    (got != want).then(|| format!("expected failures {want:?}, got {got:?}, stderr {stderr:?}"))
}

fn compare(want: &ToolResult, output: &std::process::Output) -> Option<String> {
    let status = output.status.code();
    let got = || {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let exit = status.map_or_else(
            || output.status.to_string(),
            |code| format!("status {code}"),
        );
        format!(
            "{exit} ({:?})",
            stderr
                .lines()
                .find(|line| !(line.starts_with("runcil: warning:")
                    && line.contains("RUNCIL_TOOLCHAIN")))
                .unwrap_or_default()
        )
    };
    match want {
        ToolResult::Status(want) => {
            (Some(*want) != status).then(|| format!("expected status {want}, got {}", got()))
        }
        ToolResult::Arguments(node) => {
            let want = expected(node);
            if status != Some(0) {
                return Some(format!("expected {want}, got {}", got()));
            }
            let actual = serde_json::from_slice::<Value>(&output.stdout);
            match actual {
                Ok(value) if value == want => None,
                Ok(value) => Some(format!("expected {want}, got {value}")),
                Err(e) => Some(format!("expected {want}, got invalid JSON ({e})")),
            }
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.work);
    }
}

// The case notation distinguishes a map from a record, but JSON output
// writes both as objects. Quoted digits and Booleans must stay strings.
fn expected(node: &Node) -> Value {
    match node {
        Node::Text(s) => Value::String(s.clone()),
        Node::Scalar(s) => match serde_json::from_str(s) {
            Ok(v @ (Value::Number(_) | Value::Bool(_) | Value::Null)) => v,
            _ => Value::String(s.clone()),
        },
        Node::Seq(items) => Value::Array(items.iter().map(expected).collect()),
        Node::Map(items) => match items.as_slice() {
            [(tag, payload)] if tag == "$map" => {
                let Node::Map(entries) = payload else {
                    panic!("$map needs entries")
                };
                object(entries)
            }
            [(tag, payload)] if tag == "$int" => Value::from(
                payload
                    .as_str()
                    .unwrap()
                    .parse::<i64>()
                    .expect("a signed integer"),
            ),
            [(tag, payload)] if tag == "$float" => {
                Value::from(payload.as_str().unwrap().parse::<f64>().expect("a float"))
            }
            [(tag, payload)] if matches!(tag.as_str(), "$duration" | "$bytes" | "$datetime") => {
                Value::String(payload.as_str().expect("text of a tagged value").to_owned())
            }
            _ => object(items),
        },
    }
}

fn object(entries: &[(String, Node)]) -> Value {
    Value::Object(
        entries
            .iter()
            .map(|(key, n)| (key.clone(), expected(n)))
            .collect(),
    )
}

#[test]
fn a_map_entry_can_have_the_name_of_a_marker() {
    let node =
        rcl_conformance::yaml::parse(r#"{$map: {$int: {$int: "9007199254740993"}}}"#).unwrap();
    assert_eq!(
        expected(&node),
        serde_json::json!({"$int":9007199254740993_i64})
    );
}

#[test]
fn the_case_notation_preserves_scalar_types() {
    let node = rcl_conformance::yaml::parse(
        r#"{a: ["false", false, "42", 42, null, "null"], b: {$map: {name: x}}}"#,
    )
    .unwrap();
    assert_eq!(
        expected(&node),
        serde_json::json!({"a":["false",false,"42",42,null,"null"],"b":{"name":"x"}})
    );
}

#[cfg(unix)]
#[test]
fn an_unexpected_exit_or_signal_is_a_case_mismatch() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};
    for (raw, reason) in [(1 << 8, "status 1"), (15, "signal")] {
        let output = Output {
            status: ExitStatus::from_raw(raw),
            stderr: b"runcil: warning: pack from RUNCIL_TOOLCHAIN\nruncil: scenario failed with RUNCIL_TOOLCHAIN\n".to_vec(),
            stdout: vec![],
        };
        for result in [
            ToolResult::Status(0),
            ToolResult::Arguments(Node::Map(vec![])),
        ] {
            let mismatch = compare(&result, &output).expect("a failed case");
            assert!(
                mismatch.contains(reason)
                    && mismatch.contains("scenario failed with RUNCIL_TOOLCHAIN")
                    && !mismatch.contains("warning:"),
                "{mismatch}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn the_test_command_must_report_exactly_the_expected_failures() {
    use rcl_conformance::FailedTest;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};
    let case = TestCase {
        name: "two failures".into(),
        files: Vec::new(),
        paths: vec!["main.rcl".into()],
        status: 1,
        failed: ["one", "two"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| FailedTest {
                file: "main.rcl".into(),
                line: 4 * (i as u32 + 1),
                column: 1,
                name: name.into(),
            })
            .collect(),
        error: None,
    };
    let output = |code: i32, stderr: &str| Output {
        status: ExitStatus::from_raw(code << 8),
        stdout: vec![],
        stderr: stderr.as_bytes().to_vec(),
    };
    let one = "main.rcl:4:1: test \"one\" failed\n";
    let two = "main.rcl:8:1: test \"two\" failed\n";
    assert_eq!(
        compare_project(&case, &output(1, &format!("{two}{one}"))),
        None
    );
    for report in [
        one.into(),
        format!("{one}{one}"),
        format!("{one}{two}{two}"),
    ] {
        assert!(compare_project(&case, &output(1, &report)).is_some());
    }
    let missing = TestCase {
        status: 2,
        failed: vec![],
        ..case
    };
    assert!(
        compare_project(
            &missing,
            &output(2, "runcil: unknown command \"test\"\nusage: main.rcl")
        )
        .is_some()
    );
    assert_eq!(
        compare_project(&missing, &output(2, "runcil: main.rcl does not exist")),
        None
    );
}

#[test]
fn the_stages_share_one_build_and_keep_their_own_work_directories() {
    let a = std::thread::spawn(|| Runner::new("one"));
    let b = Runner::new("two");
    let a = a.join().expect("a concurrent runner");
    assert!(std::ptr::eq(a.executable, b.executable));
    assert!(a.executable.is_file());
    assert_ne!(a.work, b.work);
    assert!(a.work.is_dir() && b.work.is_dir());
}

#[test]
fn a_failed_build_is_shared_too() {
    let cli = OnceLock::new();
    let first = shared_build(&cli, || Err("failed to build".to_owned())).unwrap_err();
    let next = shared_build(&cli, || panic!("retried a failed build")).unwrap_err();
    assert_eq!(first, "failed to build");
    assert!(std::ptr::eq(first, next));
}
