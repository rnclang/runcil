//! The sources of secrets of `runcil run` (secrets.md, section 8), from
//! `runcil.yaml` and the command line to the machine that a scenario works on.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;

use super::tool::Runner;
use super::trace::{all_output, detach, trace};

/// Writes every secret into a file, and ends with a process that shows one
/// and fails.
const MAIN: &str = r#"param to: string

secret variable: string
secret path: string
secret descriptor: bytes
secret person: string

file "$to/variable", content: variable
file "$to/path", content: path
file "$to/descriptor", content: descriptor
file "$to/person", content: person

exec ["sh", "-c", "cat; cat >&2; exit 3"], stdin: person
"#;

/// The descriptor of `--secret-fd`.
const DESCRIPTOR: RawFd = 7;

#[test]
fn run_takes_a_secret_from_every_option_and_from_the_terminal() {
    let cli = Runner::new("sources");
    let root = cli.write_project(
        "project",
        &[
            ("main.rcl".into(), MAIN.into()),
            // One line feed at the end is not part of the value.
            ("kept".into(), "zq7Walk9Path\n\n".into()),
        ],
    );
    let records = root.join("records");
    let mut command = cli.command(&root);
    command
        .args(["run", "--link", "objects", "main.rcl", "--verbose"])
        .arg(format!("--to={}", root.display()))
        .args(["--secret-env", "variable=SOME_VARIABLE"])
        .args(["--secret-file", "path=kept"])
        .args(["--secret-fd", &format!("descriptor={DESCRIPTOR}")])
        .env("SOME_VARIABLE", "zq7Walk9Variable")
        .env("RUNCIL_HISTORY", &records);
    let (output, screen) = on_terminal(command, b"zq7Walk9\0Descriptor\n", "zq7Walk9Person");
    let text = all_output(&output);
    assert_eq!(output.status.code(), Some(1), "{text}\n{screen}");
    for (name, value) in [
        ("variable", "zq7Walk9Variable"),
        ("path", "zq7Walk9Path\n"),
        ("descriptor", "zq7Walk9\0Descriptor\n"),
        ("person", "zq7Walk9Person"),
    ] {
        let got = fs::read(root.join(name)).unwrap_or_else(|e| panic!("{name}: {e}\n{text}"));
        assert_eq!(String::from_utf8_lossy(&got), value, "{name}");
    }
    assert_eq!(trace(&text), None);
    assert!(screen.contains("person"), "{screen}");
    assert_eq!(trace(&screen), None);
    no_record_shows_a_secret(&records);
}

/// Reads each secret of a manifest into a file, and shows the arguments and
/// the environment of the program itself.
const KEPT: &str = r#"param to: string

secret variable: string
secret path: string
secret program: string
secret raw: bytes

file "$to/variable", content: variable
file "$to/path", content: path
file "$to/program", content: program
file "$to/raw", content: raw

exec ["sh", "-c", "ps -ww -o args= -p $$PPID >\"$$0/arguments\"; env >\"$$0/environment\"", to]
"#;

/// The manifest for [`KEPT`]. A command that must not start leaves a file.
const MANIFEST: &str = r#"language: 1

secrets:
  variable:
    env: SOME_VARIABLE
  path:
    file: keys/deploy
  program:
    command: [./keys/show, "a b"]
  raw:
    command: ["sh", "-c", "echo zq7Walk9Error >&2; cat; printf 'zq7Walk9\\000Raw\\n'"]
  undeclared:
    command: ["sh", "-c", "touch started"]
"#;

/// A program that gives a secret of one line, made of its argument and its
/// working directory.
const SHOW: &str = "#!/bin/sh\necho \"zq7Walk9Program $1 $(cat keys/deploy)\"\n";

/// Writes a project whose scenario stands below the root of the manifest.
fn project(cli: &Runner, dir: &str, main: &str, manifest: &str) -> PathBuf {
    let files = [
        ("runcil.yaml", manifest),
        ("scenarios/main.rcl", main),
        ("keys/deploy", "zq7Walk9Path\r\n"),
        ("keys/show", SHOW),
    ];
    let files = files.map(|(name, text)| (name.to_owned(), text.to_owned()));
    let root = cli.write_project(dir, &files);
    let mode = fs::Permissions::from_mode(0o755);
    fs::set_permissions(root.join("keys/show"), mode).unwrap();
    root
}

/// `runcil run main.rcl` in the directory of the scenario, without a
/// terminal.
fn run(cli: &Runner, root: &Path, args: &[&str], variables: &[(&str, &str)]) -> Output {
    let mut command = cli.command(&root.join("scenarios"));
    command
        .args(["run", "--link", "objects", "main.rcl"])
        .args(args)
        .envs(variables.iter().copied())
        .stdin(Stdio::null());
    detach(&mut command);
    command.output().expect("runcil run")
}

/// The errors of `runcil`, without its warnings about `RUNCIL_TOOLCHAIN`.
fn errors(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter(|line| !line.starts_with("runcil: warning: "))
        .map(str::to_owned)
        .collect()
}

#[test]
fn run_takes_a_secret_from_every_source_of_the_manifest() {
    let cli = Runner::new("manifest");
    let root = project(&cli, "sources", KEPT, MANIFEST);
    let to = format!("--to={}", root.display());
    let variables = [("SOME_VARIABLE", "zq7Walk9Variable")];
    let output = run(&cli, &root, &["--events=json", &to], &variables);
    let text = all_output(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert_eq!(trace(&text), None);
    let read = |name: &str| {
        let bytes = fs::read(root.join(name)).unwrap_or_else(|e| panic!("{name}: {e}\n{text}"));
        String::from_utf8(bytes).unwrap()
    };
    assert_eq!(read("variable"), "zq7Walk9Variable");
    assert_eq!(read("path"), "zq7Walk9Path");
    // The command runs in the root and gets its argument as one word.
    assert_eq!(read("program"), "zq7Walk9Program a b zq7Walk9Path");
    assert_eq!(read("raw"), "zq7Walk9\0Raw\n");
    assert!(!root.join("started").exists());

    let arguments = read("arguments");
    assert!(arguments.contains("--secret-fd program="), "{arguments}");
    assert!(arguments.contains("--secret-env variable=SOME_VARIABLE"));
    assert_eq!(trace(&arguments), None);
    // Only the variable that the person set holds a value.
    let environment = read("environment");
    assert!(environment.contains("PATH="), "{environment}");
    let rest: Vec<_> = environment
        .lines()
        .filter(|line| !line.starts_with("SOME_VARIABLE="))
        .collect();
    assert_eq!(trace(&rest.join("\n")), None);
}

#[test]
fn an_option_wins_over_the_manifest_and_the_manifest_over_a_variable() {
    let main = r#"param to: string

secret option: string
secret entry: string
secret variable: string

file "$to/option", content: option
file "$to/entry", content: entry
file "$to/variable", content: variable
"#;
    let manifest = r#"language: 1

secrets:
  option:
    command: ["sh", "-c", "touch started; echo manifest"]
  entry:
    command: [echo, manifest]
"#;
    let cli = Runner::new("order");
    let root = project(&cli, "order", main, manifest);
    let to = format!("--to={}", root.display());
    let variables = [
        ("GIVEN", "option"),
        ("RUNCIL_SECRET_option", "variable"),
        ("RUNCIL_SECRET_entry", "variable"),
        ("RUNCIL_SECRET_variable", "variable"),
    ];
    let args = [to.as_str(), "--secret-env=option=GIVEN"];
    let output = run(&cli, &root, &args, &variables);
    assert_eq!(output.status.code(), Some(0), "{}", all_output(&output));
    for (name, value) in [
        ("option", "option"),
        ("entry", "manifest"),
        ("variable", "variable"),
    ] {
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), value);
    }
    assert!(!root.join("started").exists());

    // The help needs no secret. The value of an option is no option.
    let output = run(&cli, &root, &["--help"], &variables);
    assert_eq!(output.status.code(), Some(0), "{}", all_output(&output));
    assert!(!root.join("started").exists());
    let output = run(&cli, &root, &["--to", "--help"], &variables);
    assert_ne!(output.status.code(), Some(0));
    assert!(root.join("started").exists(), "{}", all_output(&output));
}

#[test]
fn every_secret_that_cannot_be_obtained_is_reported() {
    let main = r#"param to: string

secret fails: string
secret absent: string
secret large: string
secret variable: string
secret file: string
secret option: string
secret none: string
secret fine: string

file "$to/ran", content: "$fails$absent$large$variable$file$option$none$fine"
"#;
    let manifest = r#"language: 1

secrets:
  fails:
    command: ["sh", "-c", "echo zq7Walk9; echo zq7Walk9 >&2; exit 3", zq7Walk9]
  absent:
    command: [no-such-program-zq]
  large:
    command: ["sh", "-c", "yes zq7Walk9"]
  variable:
    env: NO_SUCH_VARIABLE
  file:
    file: no-such-file
  fine:
    command: [echo, zq7Walk9]
"#;
    let cli = Runner::new("unobtained");
    let root = project(&cli, "unobtained", main, manifest);
    let to = format!("--to={}", root.display());
    let args = [to.as_str(), "--secret-env", "option=NO_SUCH_OPTION"];
    let output = run(&cli, &root, &args, &[]);
    let text = all_output(&output);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert_eq!(trace(&text), None);
    let lines = errors(&output);
    let want = [
        ("fails", "the command sh failed: exit status: 3"),
        ("absent", "the command no-such-program-zq did not start"),
        ("large", "larger than 16 KiB"),
        ("variable", "the variable NO_SUCH_VARIABLE is not set"),
        ("file", "no-such-file cannot be read"),
        ("option", "the variable NO_SUCH_OPTION is not set"),
        ("none", "no source gives it"),
    ];
    assert_eq!(lines.len(), want.len(), "{lines:#?}");
    for (line, (name, why)) in lines.iter().zip(want) {
        assert!(
            line.starts_with(&format!("runcil: the secret {name}: ")),
            "{line}"
        );
        assert!(line.contains(why), "{line}");
    }
    assert!(!root.join("ran").exists());
}

#[test]
fn a_run_over_an_inventory_takes_the_secrets_of_the_scenario() {
    // The names of the wrapper are free for the scenario, and `password` is
    // one of them.
    let main = r#"param quick = false

secret password: string
secret token: string
secret fails: string

message "Not $quick", when: password + token + fails == ""
"#;
    let manifest = r#"language: 1

secrets:
  password:
    command: ["sh", "-c", "touch password; echo zq7Walk9"]
  token:
    command: ["sh", "-c", "touch token; echo zq7Walk9"]
  fails:
    command: ["sh", "-c", "exit 3"]
"#;
    let cli = Runner::new("hosts");
    let root = project(&cli, "hosts", main, manifest);
    fs::write(root.join("scenarios/hosts.yaml"), "hosts: {web01: {}}\n").unwrap();
    // The value of the option after a flag belongs to the option, and no
    // host is contacted when a secret is missing.
    let output = cli
        .command(&root.join("scenarios"))
        .args(["run", "--link", "objects", "--inventory=hosts.yaml"])
        .args(["--ask-password", "main.rcl", "--quick"])
        .args(["--secret-env", "token=GIVEN"])
        .env("GIVEN", "zq7Walk9")
        .stdin(Stdio::null())
        .output()
        .expect("runcil run");
    let text = all_output(&output);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert_eq!(trace(&text), None);
    assert_eq!(
        errors(&output),
        ["runcil: the secret fails: the command sh failed: exit status: 3"]
    );
    assert!(root.join("password").exists());
    assert!(!root.join("token").exists());
}

/// A command can ask for a touch of a key, and it can fail. So no command
/// runs for a program that only prints (#502).
#[test]
fn a_program_that_only_prints_starts_no_command_of_a_secret() {
    let main = "param to = \"x\"\n\nsecret token: string\n\n\
                @tags(deploy)\nmessage to, when: token == \"\"\n";
    let manifest = r#"language: 1

secrets:
  token:
    command: ["sh", "-c", "touch started; exit 7"]
"#;
    let cli = Runner::new("prints");
    let root = project(&cli, "prints", main, manifest);
    fs::write(root.join("scenarios/hosts.yaml"), "hosts: {web01: {}}\n").unwrap();
    let started = root.join("started");
    for hosts in [&[][..], &["--inventory", "hosts.yaml"]] {
        // Each row: the arguments, and what standard output holds.
        for (args, text) in [
            (&["--help"][..], "--to"),
            (&["-h"], "--to"),
            (&["--version"], "\n"),
            (&["--list-tags"], "deploy\n"),
            (&["--to", "a", "--list-tags"], "deploy\n"),
            (&["--list-tags", "--tags=deploy", "--dry-run"], "deploy\n"),
        ] {
            let output = run(&cli, &root, &[hosts, args].concat(), &[]);
            let shown = all_output(&output);
            assert_eq!(output.status.code(), Some(0), "{args:?}: {shown}");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains(text),
                "{shown}"
            );
            assert!(!started.exists(), "{hosts:?} {args:?}");
        }
        // The value of an option and an argument are no options.
        for args in [
            &["--to", "--list-tags"][..],
            &["--", "--list-tags"],
            &["--list-tags=1"],
        ] {
            let output = run(&cli, &root, &[hosts, args].concat(), &[]);
            assert_eq!(
                output.status.code(),
                Some(2),
                "{args:?}: {}",
                all_output(&output)
            );
            assert_eq!(output.stdout, b"", "{args:?}");
            let _ = fs::remove_file(&started);
        }
    }
}

/// A command can ask for a touch of a key. So the program looks at its
/// command line first (#514).
#[test]
fn a_wrong_command_line_starts_no_command_of_a_secret() {
    let main = "param host: string\nparam port: int = 22\n\nsecret token: string\n\n\
                @tags(deploy)\nmessage \"deploy to $host\", when: token != \"\"\n";
    let manifest = r#"language: 1

secrets:
  token:
    command: ["sh", "-c", "echo ran >>started; echo zq7Walk9"]
"#;
    let cli = Runner::new("wrong");
    let root = project(&cli, "wrong", main, manifest);
    fs::write(root.join("scenarios/hosts.yaml"), "hosts: {web01: {}}\n").unwrap();
    let started = root.join("started");
    // Each row: the arguments, and the first error.
    for (args, error) in [
        (&["--hots=web01"][..], "unknown option --hots"),
        (&[], "the parameter host is required: give it with --host"),
        (
            &["--host=web01", "--port=ssh"],
            "--port: \"ssh\" is not a value of the type int",
        ),
        (
            &["--host=web01", "--tags=deplyo"],
            "the option --tags names the tag deplyo, and the program has the tags deploy",
        ),
        (
            &["--host=web01", "--args-file=none.yaml"],
            "the argument file none.yaml cannot be read: No such file or directory (os error 2)",
        ),
    ] {
        let output = run(&cli, &root, args, &[]);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let first = errors(&output).into_iter().next();
        let want = format!("runcil run main.rcl: {error}");
        assert_eq!(first, Some(want), "{args:?}");
        assert_eq!(output.stdout, b"", "{args:?}");
        assert!(!started.exists(), "{args:?}");
    }
    let hosts = ["--inventory=hosts.yaml", "--limit=db01", "--host=web01"];
    let output = run(&cli, &root, &hosts, &[]);
    assert_eq!(output.status.code(), Some(2), "{}", all_output(&output));
    assert!(!started.exists());
    let output = cli
        .command(&root.join("scenarios"))
        .args(["run", "--no-cache", "--link", "objects", "main.rcl"])
        .output()
        .expect("runcil run");
    assert_eq!(output.status.code(), Some(2), "{}", all_output(&output));
    assert!(!started.exists());

    // The program runs once, and so does the command.
    let output = run(&cli, &root, &["--host=web01"], &[]);
    let text = all_output(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert_eq!(text.matches("deploy to web01").count(), 1, "{text}");
    assert_eq!(fs::read_to_string(&started).unwrap(), "ran\n");
}

/// A check of the command line would take the arguments of a pipe away from
/// the run.
#[test]
fn an_argument_file_that_is_no_file_reaches_the_run() {
    let main = "param host: string\n\nsecret token: string\n\n\
                message \"deploy to $host\", when: token != \"\"\n";
    let manifest = "language: 1\n\nsecrets:\n  token:\n    command: [echo, zq7Walk9]\n";
    let cli = Runner::new("once");
    let root = project(&cli, "once", main, manifest);
    let file = root.join("arguments.yaml");
    fs::write(&file, "host: web01\n").unwrap();
    let from_pipe = || {
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(b"host: web01\n").unwrap();
        Stdio::from(reader)
    };
    let from_file = || Stdio::from(File::open(&file).unwrap());
    for (input, name) in [(from_pipe(), "a pipe"), (from_file(), "a file")] {
        let mut command = cli.command(&root.join("scenarios"));
        command
            .args(["run", "--link", "objects", "main.rcl"])
            .arg("--args-file=/dev/stdin")
            .stdin(input);
        detach(&mut command);
        let output = command.output().expect("runcil run");
        let text = all_output(&output);
        assert_eq!(output.status.code(), Some(0), "{name}: {text}");
        assert!(text.contains("deploy to web01"), "{name}: {text}");
    }
}

/// The start code of `runcil` opens `/dev/null` for a closed descriptor. The
/// program must not take that for the secret (#524).
#[test]
fn a_closed_standard_input_gives_no_secret() {
    let main = "param to: string\n\nsecret token: string\n\nfile \"$to/ran\", content: token\n";
    let cli = Runner::new("closed");
    let root = project(&cli, "closed", main, "language: 1\n");
    let runcil = cli.command(&root);
    let run = |redirection: &str| {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(format!("exec \"$0\" \"$@\" {redirection}"))
            .arg(runcil.get_program())
            .args(["run", "--link", "objects", "scenarios/main.rcl"])
            .arg(format!("--to={}", root.display()))
            .arg("--secret-fd=token=0")
            .current_dir(&root)
            .envs(runcil.get_envs().filter_map(|(k, v)| Some((k, v?))));
        detach(&mut command);
        command.output().expect("runcil run")
    };
    let output = run("<&-");
    let text = all_output(&output);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(
        text.contains("token") && text.contains("os error 9"),
        "{text}"
    );
    assert!(!root.join("ran").exists());

    // Something empty that the caller gives is an empty secret.
    let output = run("</dev/null");
    assert_eq!(output.status.code(), Some(0), "{}", all_output(&output));
    assert_eq!(fs::read(root.join("ran")).unwrap(), b"");
}

/// The wrapper of a run over an inventory is no file of the project, so the
/// record names the scenario (#510).
#[test]
fn the_record_of_a_run_over_an_inventory_names_the_scenario() {
    let cli = Runner::new("record");
    let root = project(&cli, "record", "message \"hello\"\n", "language: 1\n");
    // Nothing listens there, so the host fails at once.
    let hosts = "hosts: {web01: {address: 127.0.0.1, port: 1}}\n";
    fs::write(root.join("scenarios/hosts.yaml"), hosts).unwrap();
    let records = root.join("records");
    let place = records.to_str().unwrap();
    let args = ["--inventory=hosts.yaml", "--history", place];
    let output = run(&cli, &root, &args, &[]);
    assert_eq!(output.status.code(), Some(1), "{}", all_output(&output));
    let history = |more: &[&str]| {
        let mut command = cli.command(&root);
        command.args(["history", "--history", place]).args(more);
        String::from_utf8(command.output().expect("runcil history").stdout).unwrap()
    };
    let list = history(&[]);
    assert!(list.contains("  scenarios/main.rcl  "), "{list}");
    let id = list.lines().nth(1).and_then(|line| line.split(' ').next());
    let shown = history(&[id.expect("a run")]);
    assert!(shown.contains("scenarios/main.rcl"), "{shown}");
    assert!(!(list + &shown).contains("<inventory>"), "{shown}");
}

/// Looks for a secret in the record of the one run in `records`.
fn no_record_shows_a_secret(records: &Path) {
    let files: Vec<_> = fs::read_dir(records)
        .expect("the directory of the records")
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let record = String::from_utf8(fs::read(&files[0]).unwrap()).unwrap();
    assert!(record.contains("\"RCL5101\""), "{record}");
    assert_eq!(trace(&record), None);
}

/// Runs `command` on a new terminal, where a person types `line` after the
/// question, with `bytes` to read from [`DESCRIPTOR`]. Gives what the command
/// wrote and what the terminal showed.
fn on_terminal(mut command: Command, bytes: &[u8], line: &str) -> (Output, String) {
    let (mut terminal, line_end) = open_terminal();
    let (reader, mut writer) = io::pipe().expect("a pipe");
    let (tty, read) = (line_end.as_raw_fd(), reader.as_raw_fd());
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: the closure runs in the child between fork and exec and calls
    // only setsid(2), ioctl(2), fcntl(2) and dup2(2), which are
    // async-signal-safe. Both descriptors stay open until the child has
    // started. The copy above 9 is for a reader that has the number
    // DESCRIPTOR already: dup2 would leave it to close at exec.
    unsafe {
        command.pre_exec(move || {
            let read = libc::fcntl(read, libc::F_DUPFD_CLOEXEC, 10);
            if read < 0
                || libc::setsid() < 0
                || libc::ioctl(tty, libc::TIOCSCTTY as _, 0) < 0
                || libc::dup2(read, DESCRIPTOR) < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn().expect("the command starts");
    drop(reader);
    writer.write_all(bytes).unwrap();
    drop(writer);
    let line = format!("{line}\n");
    let person = thread::spawn(move || {
        let mut shown = Vec::new();
        let mut buffer = [0; 256];
        // The read ends with an error on Linux and with nothing on macOS
        // when the last program closed the terminal.
        while let Ok(count @ 1..) = terminal.read(&mut buffer) {
            if shown.is_empty() {
                terminal.write_all(line.as_bytes()).unwrap();
            }
            shown.extend_from_slice(&buffer[..count]);
        }
        String::from_utf8_lossy(&shown).into_owned()
    });
    let output = child.wait_with_output().expect("the command ends");
    drop(line_end);
    (output, person.join().expect("the terminal ends"))
}

/// A new terminal: the end of the person and the end of the programs.
fn open_terminal() -> (File, File) {
    let (mut person, mut programs) = (0, 0);
    // SAFETY: openpty(3) writes two descriptors. The name, the settings and
    // the size are null, so it reads and writes nothing else.
    let status = unsafe {
        libc::openpty(
            &raw mut person,
            &raw mut programs,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(status, 0, "openpty: {}", io::Error::last_os_error());
    for end in [person, programs] {
        // A program that another test starts must not keep the terminal open.
        // SAFETY: fcntl(2) changes only a flag of the descriptor.
        let status = unsafe { libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC) };
        assert_eq!(status, 0, "fcntl: {}", io::Error::last_os_error());
    }
    // SAFETY: openpty gave both descriptors, and nothing else owns them.
    unsafe { (File::from_raw_fd(person), File::from_raw_fd(programs)) }
}
