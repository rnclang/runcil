//! Run the built CLI on scenario arguments, test projects, documentation and
//! the records of runs.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::{env, fs};

use rcl_conformance::{
    ConvertAct, ConvertCase, DocCase, HistoryCase, TestCase, ToolCase, ToolResult, yaml::Node,
};
use serde_json::Value;

pub struct Runner {
    executable: &'static Path,
    work: PathBuf,
}

/// The stages run concurrently. A second Cargo build can replace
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
        for (name, content) in case.args_file.iter().chain(&case.inventory) {
            fs::write(path.join(name), content).unwrap();
        }
        let output = self
            .command(&path)
            .args(["run", "--link", "objects", "main.rcl"])
            .args(&case.argv)
            .output()
            .expect("runcil run");
        fs::remove_dir_all(path).unwrap();
        compare(&case.result, &output).or_else(|| compare_texts(case, &output))
    }

    pub fn project(&self, case: &TestCase) -> Option<String> {
        let root = self.write_project("project", &case.files);
        let output = self
            .command(&root)
            .arg("test")
            .args(&case.paths)
            .output()
            .expect("runcil test");
        fs::remove_dir_all(root).unwrap();
        compare_project(case, &output)
    }

    /// Writes the files of a project into a new directory.
    pub fn write_project(&self, dir: &str, files: &[(String, String)]) -> PathBuf {
        let root = self.work.join(dir);
        fs::create_dir(&root).expect("a new project directory");
        for (name, content) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        root
    }

    pub fn documentation(&self, case: &DocCase) -> Option<String> {
        let mut previous = None;
        for dir in ["one", "another checkout"] {
            let root = self.write_project(dir, &case.files);
            let mut command = self.command(&root);
            command
                .env_remove("RUNCIL_TOOLCHAIN")
                .env("RUNCIL_OFFLINE", "1")
                .args(["doc", "--format", "json", "--project-root", "."]);
            if case.show_defaults {
                command.arg("--show-defaults");
            }
            if previous.is_some() && case.status == 0 {
                command.args(case.paths.iter().rev());
            } else {
                command.args(&case.paths);
            }
            let output = command.output().expect("runcil doc");
            let changed = !same_project(&root, &case.files);
            fs::remove_dir_all(&root).unwrap();
            if changed {
                return Some("doc changed files in the project".into());
            }
            if let Some(problem) = compare_doc(case, &output) {
                return Some(problem);
            }
            if previous
                .as_ref()
                .is_some_and(|bytes| bytes != &output.stdout)
            {
                return Some(
                    "documentation differs between checkout directories or path orders".into(),
                );
            }
            previous = Some(output.stdout);
        }
        None
    }

    pub fn history(&self, case: &HistoryCase) -> Option<String> {
        let root = self.write_project("records", &case.files);
        let output = self
            .command(&root)
            .env("RUNCIL_HISTORY", "records")
            .arg("history")
            .args(&case.argv)
            .output()
            .expect("runcil history");
        fs::remove_dir_all(root).unwrap();
        compare_history(case, &output)
    }

    /// Converts the input of a case, compares the status and the places that
    /// are reported, and checks what the command wrote with `check
    /// --os=linux`. An error of the command line writes nothing. A case of an
    /// import checks its scenario and compares the errors.
    pub fn convert(&self, case: &ConvertCase) -> Option<String> {
        let root = self.write_project("convert", &case.files);
        let mut command = self.command(&root);
        // A leading dash is part of the name, never another CLI option.
        let path = |name: &str| {
            if name.starts_with('-') {
                format!("./{name}")
            } else {
                name.to_owned()
            }
        };
        let mut options = Vec::new();
        if !(case.role_dirs.is_empty() && case.collections.is_empty()) {
            options.extend(["--project-root".to_owned(), ".".to_owned()]);
        }
        for dir in &case.role_dirs {
            options.extend(["--role-dir".to_owned(), path(dir)]);
        }
        for dir in &case.collections {
            options.extend(["--collection".to_owned(), path(dir)]);
        }
        let mismatch = match &case.act {
            ConvertAct::Convert { paths, reported } => {
                command
                    .arg("convert")
                    .args(options)
                    .args(paths.iter().map(|name| path(name)))
                    .args(["-o", "out"]);
                let output = command.output().expect("runcil convert");
                self.compare_convert(case.status, reported.as_deref(), &root, &output)
            }
            ConvertAct::Check { entry, errors } => {
                command
                    .args(["check", "--os=linux"])
                    .args(options)
                    .arg(path(entry));
                let output = command.output().expect("runcil check");
                compare_errors(case.status, errors, &output)
            }
        };
        fs::remove_dir_all(root).unwrap();
        mismatch
    }

    fn compare_convert(
        &self,
        want: i32,
        reported: Option<&[String]>,
        root: &Path,
        output: &std::process::Output,
    ) -> Option<String> {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let status = output.status.code();
        if status != Some(want) {
            return Some(format!(
                "expected the status {want}, got {status:?}: {stderr}"
            ));
        }
        let out = root.join("out");
        let Some(want) = reported else {
            return out
                .exists()
                .then(|| "an error of the command line wrote files".into());
        };
        let got: Vec<&str> = stderr
            .lines()
            .filter_map(|line| line.split_once(": not converted: ").map(|(at, _)| at))
            .collect();
        if got != *want {
            return Some(format!("expected the reports {want:?}, got {got:?}"));
        }
        // convert creates the directory, also when it writes no file.
        if !out.is_dir() {
            return Some("convert did not create the directory of the result".into());
        }
        let mut scenarios = Vec::new();
        let mut pending = vec![out];
        while let Some(dir) = pending.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(e) => return Some(format!("{}: {e}", dir.display())),
            };
            for entry in entries {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|e| e == "rcl") {
                    scenarios.push(path);
                }
            }
        }
        if scenarios.is_empty() {
            return None;
        }
        let check = self
            .command(root)
            .args(["check", "--os", "linux"])
            .args(&scenarios)
            .output()
            .expect("runcil check");
        (!check.status.success()).then(|| {
            format!(
                "the check of the result failed: {}",
                String::from_utf8_lossy(&check.stderr)
            )
        })
    }

    /// `runcil` with its working directory.
    pub fn command(&self, path: &Path) -> Command {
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
            .env("RUNCIL_CACHE", self.work.join("cache"))
            .env("RUNCIL_HISTORY", "off");
        command
    }
}

/// The status and the errors of a check, in any order.
fn compare_errors(status: i32, errors: &[String], output: &std::process::Output) -> Option<String> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() != Some(status) {
        return Some(format!("expected the status {status}, got {output:?}"));
    }
    let mut got: Vec<String> = stderr
        .lines()
        .filter_map(|line| {
            let (at, rest) = line.split_once(": error ")?;
            // A line of the source below an error can hold these words too.
            let mut numbers = at.rsplit(':').take(2);
            let place = numbers.all(|n| n.parse::<u32>().is_ok());
            place.then_some(())?;
            Some(format!("{} {at}", rest.split_once(':')?.0))
        })
        .collect();
    let mut want = errors.to_vec();
    got.sort();
    want.sort();
    // A status 2 has the error of the project, and no case gives its text.
    (status == 3 && got != want).then(|| format!("expected the errors {want:?}, got {got:?}"))
}

/// Compare the complete project, including newly created files.
fn same_project(root: &Path, files: &[(String, String)]) -> bool {
    let mut pending = vec![root.to_owned()];
    let mut found = 0;
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                found += 1;
            } else {
                return false;
            }
        }
    }
    found == files.len()
        && files.iter().all(|(name, contents)| {
            fs::read(root.join(name)).is_ok_and(|bytes| bytes == contents.as_bytes())
        })
}

fn compare_doc(case: &DocCase, output: &std::process::Output) -> Option<String> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() != Some(case.status) || stderr.contains("unknown command") {
        return Some(format!(
            "expected status {}, got {}, stderr {stderr:?}",
            case.status, output.status
        ));
    }
    if let Some(error) = &case.error {
        let want = format!(
            "{}:{}:{}: error {}:",
            error.file, error.line, error.column, error.code
        );
        if !stderr
            .lines()
            .find(|line| line.contains(": error RCL"))
            .is_some_and(|line| line.starts_with(&want))
        {
            return Some(format!("expected {want}, got {stderr:?}"));
        }
    }
    let Some(want) = &case.document else {
        return (!output.stdout.is_empty() || stderr.is_empty())
            .then(|| "expected diagnostics and no document".to_owned());
    };
    if !stderr.is_empty()
        || !output.stdout.ends_with(b"\n")
        || output.stdout.ends_with(b"\n\n")
        || output.stdout.contains(&b'\r')
    {
        return Some(format!(
            "expected LF-terminated JSON and empty stderr, got {stderr:?}"
        ));
    }
    let mut actual: Value = match serde_json::from_slice(&output.stdout) {
        Ok(v) => v,
        Err(e) => return Some(format!("invalid JSON output: {e}")),
    };
    let Some(entries) = actual.get_mut("entries").and_then(Value::as_array_mut) else {
        return Some("expected an entries array".to_owned());
    };
    for entry in entries {
        if let Some(usage) = entry.get_mut("usage") {
            if usage.as_str().is_none_or(str::is_empty) {
                return Some("expected nonempty usage".into());
            }
            *usage = Value::Bool(true);
        }
    }
    let want = expected(want);
    (actual != want).then(|| format!("expected {want}, got {actual}"))
}

/// The standard output names the runs of the case in their order, no other
/// run of its files, and the texts of `shows`. Everything else is the choice
/// of the tool.
fn compare_history(case: &HistoryCase, output: &std::process::Output) -> Option<String> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let want = if case.runs.is_some() { 0 } else { 2 };
    if output.status.code() != Some(want) || stderr.starts_with("runcil: unknown command") {
        return Some(format!(
            "expected status {want}, got {}, stderr {stderr:?}",
            output.status
        ));
    }
    let runs = case.runs.as_ref()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut shown: Vec<(usize, String)> = case
        .files
        .iter()
        .filter_map(|(path, text)| {
            let start = text.lines().next().unwrap_or_default();
            let start: Value = serde_json::from_str(start).unwrap_or_default();
            // The name of a file that holds no record has the id as well.
            let id = start["id"].as_str().or_else(|| {
                let name = path.rsplit('/').next()?.strip_suffix(".jsonl")?;
                Some(name.split_once("Z-").map_or(name, |(_, id)| id))
            })?;
            Some((stdout.find(id)?, id.to_owned()))
        })
        .collect();
    shown.sort_unstable();
    shown.dedup();
    let shown: Vec<_> = shown.into_iter().map(|(_, id)| id).collect();
    if shown != *runs {
        return Some(format!(
            "expected the runs {runs:?}, got {shown:?} in {stdout:?}"
        ));
    }
    let hidden = case.shows.iter().find(|text| !stdout.contains(*text))?;
    Some(format!("expected {hidden:?} in {stdout:?}"))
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

/// The text on standard output, and the code and the positions of an error
/// on standard error, if the case gives them.
fn compare_texts(case: &ToolCase, output: &std::process::Output) -> Option<String> {
    if let Some(want) = &case.stdout
        && output.stdout != want.as_bytes()
    {
        let got = String::from_utf8_lossy(&output.stdout);
        return Some(format!("expected the output {want:?}, got {got:?}"));
    }
    if let Some(want) = &case.description {
        return compare_description(want, &output.stdout);
    }
    let error = case.error.as_ref()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let positions = error.at.iter().map(|at| format!("main.rcl:{at}"));
    let missing = std::iter::once(error.code.clone())
        .chain(positions)
        .find(|text| !stderr.contains(text.as_str()))?;
    Some(format!("expected {missing}, got {stderr:?}"))
}

/// Compares the properties that a case names with the object of `--describe`,
/// which has every property of its format.
fn compare_description(want: &Node, stdout: &[u8]) -> Option<String> {
    let line = stdout.strip_suffix(b"\n").unwrap_or_default();
    let got = match serde_json::from_slice(line) {
        Ok(Value::Object(got)) => got,
        other => return Some(format!("expected a line with one object, got {other:?}")),
    };
    let all = [
        "version", "program", "language", "target", "params", "secrets", "tags", "options",
    ];
    if let Some(missing) = all.iter().find(|key| !got.contains_key(**key)) {
        return Some(format!("the description has no property {missing}"));
    }
    let Value::Object(want) = expected(want) else {
        return Some("the description of the case is no mapping".to_owned());
    };
    want.iter()
        .find(|(key, value)| got.get(*key) != Some(*value))
        .map(|(key, value)| format!("expected {key} {value}, got {:?}", got.get(key)))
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

#[cfg(unix)]
#[test]
fn history_shows_the_runs_of_a_case_and_no_other_file() {
    use std::process::{ExitStatus, Output};
    let case = HistoryCase {
        name: "a file without a record".into(),
        files: vec![
            (
                "records/20261221T080000Z-run-mon.jsonl".into(),
                "{\"record\":\"start\",\"id\":\"run-mon\"}\n".into(),
            ),
            (
                "records/20261222T080000Z-run-tue.jsonl".into(),
                "not a record\n".into(),
            ),
        ],
        argv: vec![],
        runs: Some(vec!["run-mon".into()]),
        shows: vec!["patch".into(), "reboot".into()],
    };
    for (stdout, matches) in [
        ("run-mon success patch reboot\n", true),
        ("run-mon success patch\n", false),
        ("run-mon success patch reboot\nrun-tue unknown\n", false),
        ("", false),
    ] {
        let output = Output {
            status: ExitStatus::default(),
            stdout: stdout.into(),
            stderr: vec![],
        };
        assert_eq!(compare_history(&case, &output).is_none(), matches);
    }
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
