//! Tests of `runcil history` (`spec/tool.md`, sections "history" and "The
//! record of a run") with records that are written by hand. Every line of a
//! record follows its schema in `spec/history/`.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A working directory, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str, files: &[(&str, &str)]) -> Temp {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("history-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        for (path, text) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write a file");
        }
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Variables with their values.
type Env<'a> = &'a [(&'a str, &'a str)];

/// The status, standard output and standard error of `runcil history` in
/// `dir` with only the variables `env` for its directory.
fn history(dir: &Path, args: &[&str], env: Env) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_runcil"))
        .arg("history")
        .args(args)
        .current_dir(dir)
        .env_remove("RUNCIL_HISTORY")
        .env_remove("XDG_STATE_HOME")
        .env_remove("HOME")
        .envs(env.iter().copied())
        .output()
        .expect("start runcil");
    (
        out.status.code().expect("an exit status"),
        String::from_utf8(out.stdout).expect("UTF-8"),
        String::from_utf8(out.stderr).expect("UTF-8"),
    )
}

const DIGEST: &str = "1ff419a7c424917975fa7661c652fe31f4310492aca877684a1719adeca5309b";

/// The first line of a record.
fn start(id: &str, started: &str) -> String {
    format!(
        "{{\"record\":\"start\",\"version\":1,\"id\":\"{id}\",\"started\":\"{started}\",\
         \"program\":{{\"entry\":\"app.rcl\",\"files\":{{\"app.rcl\":\"{DIGEST}\"}}}},\
         \"args\":{{}},\"user\":\"deploy\",\"machine\":\"build01\"}}\n"
    )
}

/// The line of a step that changed something.
const STEP: &str = "{\"record\":\"step\",\"time\":\"2026-12-22T09:14:03.402117Z\",\"at\":\"app.rcl:1:1\",\"depth\":0,\"operation\":\"exec\",\"machine\":\"local\",\"status\":\"success\",\"changed\":true}\n";

/// The last line of a run that succeeded.
fn end(ended: &str, changed: u32) -> String {
    format!(
        "{{\"record\":\"end\",\"ended\":\"{ended}\",\"status\":\"success\",\"exitStatus\":0,\
         \"steps\":{{\"ok\":2,\"changed\":{changed},\"failed\":0,\"skipped\":0}}}}\n"
    )
}

/// The example of `spec/tool.md`, with an argument that is not public and a
/// field that no schema names.
const FAILED: &str = r#"{"record":"start","version":1,"id":"63602871-b334-45a5-8984-62b452e2f92a","started":"2026-12-22T09:14:03.218044Z","program":{"entry":"app.rcl","files":{"app.rcl":"1ff419a7c424917975fa7661c652fe31f4310492aca877684a1719adeca5309b"}},"args":{"release":"2.4.1","token":{"$redacted":true}},"user":"deploy","machine":"build01","later":1}
{"record":"step","time":"2026-12-22T09:14:03.402117Z","at":"app.rcl:6:1","depth":0,"operation":"file","title":"Writing the configuration","machine":"local","status":"success","changed":true}
{"record":"step","time":"2026-12-22T09:14:05.911630Z","at":"app.rcl:11:1","depth":0,"operation":"exec","title":"Migrating the database","machine":"local","status":"failed","changed":null,"error":{"code":"RCL5101","message":"app migrate ended with the exit code 1"}}
{"record":"handler","time":"2026-12-22T09:14:05.911702Z","at":"app.rcl:3:9","name":"restart","machine":"local"}
{"record":"end","ended":"2026-12-22T09:14:05.912390Z","status":"failed","exitStatus":1,"error":{"code":"RCL5101","message":"app migrate ended with the exit code 1","at":"app.rcl:11:1","frames":["app.rcl:2:1"]},"steps":{"ok":0,"changed":1,"failed":1,"skipped":0}}
"#;

const FAILED_SHOWN: &str = "id       63602871-b334-45a5-8984-62b452e2f92a
started  2026-12-22T09:14:03.218044Z
user     deploy
machine  build01
entry    app.rcl
file     app.rcl sha256:1ff419a7c424917975fa7661c652fe31f4310492aca877684a1719adeca5309b
arg      release = \"2.4.1\"
arg      token = {\"$redacted\":true}
step     2026-12-22T09:14:03.402117Z  changed  file at app.rcl:6:1 on local: Writing the configuration
step     2026-12-22T09:14:05.911630Z  failed  exec at app.rcl:11:1 on local: Migrating the database: RCL5101: app migrate ended with the exit code 1
handler  2026-12-22T09:14:05.911702Z  pending  restart at app.rcl:3:9 on local
ended    2026-12-22T09:14:05.912390Z
status   failed, exit status 1
steps    0 ok, 1 changed, 1 failed, 0 skipped
error    RCL5101 at app.rcl:11:1: app migrate ended with the exit code 1
frame    app.rcl:2:1
";

/// A run over an inventory that still goes on. It has the other forms of a
/// step, a message with control characters, and a line that is cut.
const RUNNING: &str = r#"{"record":"start","version":1,"id":"run-wed","started":"2026-12-23T08:00:00Z","program":{"entry":"site.rcl","files":{"setup.rcl":"1ff419a7c424917975fa7661c652fe31f4310492aca877684a1719adeca5309b","site.rcl":"1ff419a7c424917975fa7661c652fe31f4310492aca877684a1719adeca5309b"}},"args":{},"user":"1000","machine":"build01"}
{"record":"step","time":"2026-12-23T08:00:01.1Z","at":"site.rcl:4:5","depth":1,"operation":"exec","index":2,"key":"web","machine":"web01","status":"success","changed":null}
{"record":"step","time":"2026-12-23T08:00:01.2Z","at":"site.rcl:3:1","depth":0,"operation":"setup","module":"setup.rcl","index":0,"status":"failed","changed":true,"error":{"code":"RCL5101","message":"two\nlines \u001b[31mred"}}
{"record":"host","time":"2026-12-23T08:00:02.1Z","name":"db01","outcome":"notReached","error":{"code":"RCL5301"}}
{"record":"host","time":"2026-12-23T08:00:02.2Z","name":"web01","outcome":"changed"}
{"record":"end","ended":"2026-12-23T08:"#;

const RUNNING_SHOWN: &str = "id       run-wed
started  2026-12-23T08:00:00Z
user     1000
machine  build01
entry    site.rcl
file     setup.rcl sha256:1ff419a7c424917975fa7661c652fe31f4310492aca877684a1719adeca5309b
file     site.rcl sha256:1ff419a7c424917975fa7661c652fe31f4310492aca877684a1719adeca5309b
step     2026-12-23T08:00:01.1Z  changed?  exec[\"web\"] at site.rcl:4:5 on web01
step     2026-12-23T08:00:01.2Z  failed, changed  setup[0] setup.rcl at site.rcl:3:1: RCL5101: two\\nlines \\u{1b}[31mred
host     2026-12-23T08:00:02.1Z  notReached  db01: RCL5301
host     2026-12-23T08:00:02.2Z  changed  web01
status   running
";

#[test]
fn a_directory_of_records_is_listed_and_one_record_is_shown() {
    let failed = "records/20261222T091403Z-63602871-b334-45a5-8984-62b452e2f92a.jsonl";
    // Two runs of one second: the fraction of the start time gives their
    // order, and not the names of their files.
    let first = start("zz", "2026-12-21T08:00:00.1Z") + &end("2026-12-21T08:00:01.0Z", 3);
    let second = start("aa", "2026-12-21T08:00:00.120Z") + STEP + STEP;
    let temp = Temp::new(
        "records",
        &[
            ("records/20261223T080000Z-run-wed.jsonl", RUNNING),
            (failed, FAILED),
            ("records/20261221T080000Z-zz.jsonl", &first),
            ("records/20261221T080000Z-aa.jsonl", &second),
        ],
    );
    let list = "\
ID                                    STARTED                      USER    MACHINE  ENTRY     STATUS   CHANGED
zz                                    2026-12-21T08:00:00.1Z       deploy  build01  app.rcl   success  3
aa                                    2026-12-21T08:00:00.120Z     deploy  build01  app.rcl   running  2
63602871-b334-45a5-8984-62b452e2f92a  2026-12-22T09:14:03.218044Z  deploy  build01  app.rcl   failed   1
run-wed                               2026-12-23T08:00:00Z         1000    build01  site.rcl  running  1
";
    let id = "63602871-b334-45a5-8984-62b452e2f92a";
    let rows: [(&[&str], &str); 7] = [
        (&["--history=records"], list),
        (&["--history", "records"], list),
        (&["--history=records", id], FAILED_SHOWN),
        (&[id, "--history", "records"], FAILED_SHOWN),
        (&["--history=records", "run-wed"], RUNNING_SHOWN),
        (&["--history=records", "--last"], RUNNING_SHOWN),
        (&["--last", "--history", "records"], RUNNING_SHOWN),
    ];
    for (args, want) in rows {
        let (status, stdout, stderr) = history(&temp.0, args, &[]);
        assert_eq!(
            (status, stdout.as_str(), stderr.as_str()),
            (0, want, ""),
            "{args:?}"
        );
    }
}

#[test]
fn the_record_of_a_partial_run_shows_its_selection() {
    let rows = [
        ("", ""),
        (r#""tags":["config"],"#, "tags     --tags=config\n"),
        (r#""skipTags":["reboot"],"#, "tags     --skip-tags=reboot\n"),
        (
            r#""tags":["patch","security"],"skipTags":["reboot"],"#,
            "tags     --tags=patch,security --skip-tags=reboot\n",
        ),
    ];
    for (fields, want) in rows {
        let first = start("run-tue", "2026-12-22T08:00:00.1Z")
            .replace("\"user\"", &format!("{fields}\"user\""));
        let record = first + STEP + &end("2026-12-22T08:00:01.0Z", 1);
        let path = "records/20261222T080000Z-run-tue.jsonl";
        let temp = Temp::new("selection", &[(path, &record)]);
        let (status, stdout, stderr) = history(&temp.0, &["--history=records", "run-tue"], &[]);
        assert_eq!((status, stderr.as_str()), (0, ""), "{fields}");
        let (_, shown) = stdout.split_once(DIGEST).expect("the digest of the entry");
        let (shown, _) = shown.split_once("step ").expect("the line of the step");
        assert_eq!(shown, format!("\n{want}"), "{fields}");
    }
}

#[test]
fn a_failure_inside_an_operation_shows_its_place() {
    let error = r#""error":{"code":"RCL5101","message":"install failed","inside":"std/fixture/install.rcl:5:1""#;
    let step = STEP
        .replace("\"exec\"", "\"fixture.install\"")
        .replace(
            "\"success\",\"changed\":true",
            "\"failed\",\"changed\":null",
        )
        .replace("}\n", &format!(",{error}}}}}\n"));
    let end = end("2026-12-21T08:00:01Z", 0)
        .replace(
            "\"success\",\"exitStatus\":0",
            "\"failed\",\"exitStatus\":1",
        )
        .replace("}}\n", &format!("}},{error},\"at\":\"app.rcl:1:1\"}}}}\n"));
    let run = start("run-mon", "2026-12-21T08:00:00Z") + &step + &end;
    let temp = Temp::new("inside", &[("d/20261221T080000Z-run-mon.jsonl", &run)]);
    let (status, stdout, stderr) = history(&temp.0, &["--history=d", "--last"], &[]);
    assert_eq!((status, stderr.as_str()), (0, ""));
    let shown: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("step ") || line.starts_with("error "))
        .collect();
    assert_eq!(
        shown,
        [
            "step     2026-12-22T09:14:03.402117Z  failed  fixture.install at app.rcl:1:1 on local: \
             RCL5101 inside std/fixture/install.rcl:5:1: install failed",
            "error    RCL5101 at app.rcl:1:1 inside std/fixture/install.rcl:5:1: install failed",
        ],
        "{stdout}"
    );
}

#[test]
fn files_that_are_no_records_are_passed_over() {
    let run = start("run-mon", "2026-12-21T08:00:00Z") + &end("2026-12-21T08:00:01Z", 0);
    let version = start("v2", "2026-12-22T08:00:00Z").replace("\"version\":1", "\"version\":2");
    let cut = start("cut", "2026-12-22T08:00:00Z");
    let middle = start("mid", "2026-12-20T08:00:00Z") + "no JSON\n" + STEP;
    let time = start("time", "yesterday") + &end("2026-12-22T08:00:01Z", 0);
    let long = format!("d/20261222T080000Z-{}.jsonl", "x".repeat(65));
    let temp = Temp::new(
        "passed-over",
        &[
            ("d/20261221T080000Z-run-mon.jsonl", &run),
            ("d/20261220T080000Z-mid.jsonl", &middle),
            // No form of a record.
            ("d/notes.txt", "notes"),
            ("d/run-tue.jsonl", &run),
            ("d/20261222-080000Z-a.jsonl", &run),
            ("d/20261222T080000Z--a.jsonl", &run),
            ("d/20261222T080000Z-A.jsonl", &run),
            ("d/20261222T080000Z-a.json", &run),
            ("d/20261222T080000Z-.jsonl", &run),
            (&long, &run),
            // A first line that cannot be read.
            ("d/20261222T080000Z-text.jsonl", "text\n"),
            ("d/20261222T080000Z-empty.jsonl", ""),
            ("d/20261222T080000Z-cut.jsonl", cut.trim_end()),
            ("d/20261222T080000Z-step.jsonl", STEP),
            ("d/20261222T080000Z-v2.jsonl", &version),
            ("d/20261222T080000Z-time.jsonl", &time),
            ("d/20261222T080000Z-dir.jsonl/file", ""),
        ],
    );
    // A pipe without a writer would block its reader.
    let pipe = Command::new("mkfifo")
        .arg(temp.0.join("d/20261222T080000Z-pipe.jsonl"))
        .status()
        .expect("start mkfifo");
    assert!(pipe.success());
    let (status, stdout, stderr) = history(&temp.0, &["--history=d"], &[]);
    assert_eq!(status, 0, "{stderr}");
    let ids: Vec<_> = stdout
        .lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    assert_eq!(ids, ["mid", "run-mon"], "{stdout}");
    let mut warned: Vec<_> = stderr
        .lines()
        .map(|line| {
            let rest = line.strip_prefix("runcil: warning: ").expect(line);
            rest.split(": ").next().expect("a file")
        })
        .collect();
    warned.sort_unstable();
    let over = |id: &str| format!("d/20261222T080000Z-{id}.jsonl is passed over");
    let mut want = ["cut", "dir", "empty", "pipe", "step", "text", "time", "v2"]
        .map(over)
        .to_vec();
    want.push("line 2 of d/20261220T080000Z-mid.jsonl is left out".to_owned());
    assert_eq!(warned, want, "{stderr}");

    // A record that is passed over is no record with an id.
    let (status, stdout, stderr) = history(&temp.0, &["--history=d", "text"], &[]);
    assert_eq!((status, stdout.as_str()), (2, ""), "{stderr}");
}

#[test]
fn a_command_line_that_is_not_valid_ends_with_2() {
    let run = start("run-mon", "2026-12-21T08:00:00Z") + &end("2026-12-21T08:00:01Z", 0);
    let temp = Temp::new(
        "errors",
        &[
            ("records/20261221T080000Z-run-mon.jsonl", &run),
            ("other/20261221T080000Z-run-tue.jsonl", &run),
        ],
    );
    // Each row: the arguments, and a part of the message.
    let rows: [(&[&str], &str); 16] = [
        // A positional argument is an id, also if it names a directory.
        (&["other"], "has the id \"other\""),
        (&["run-sun"], "has the id \"run-sun\""),
        (&["run-tue"], "has the id \"run-tue\""),
        (&[""], "has the id \"\""),
        (&["--last", "run-mon"], "not both"),
        (&["run-mon", "--last"], "not both"),
        (&["run-mon", "run-mon"], "one id"),
        (&["--history"], "needs a directory"),
        (&["--history="], "needs a directory"),
        (&["--history", ""], "needs a directory"),
        (&["--history=records", "--history=records"], "given twice"),
        (&["--last", "--last"], "given twice"),
        (&["--last=true"], "takes no value"),
        (&["--no-history"], "unknown option"),
        (&["--history=missing"], "missing: "),
        (
            &["--history=records/20261221T080000Z-run-mon.jsonl"],
            ".jsonl: ",
        ),
    ];
    for (args, want) in rows {
        let (status, stdout, stderr) = history(&temp.0, args, &[("RUNCIL_HISTORY", "records")]);
        assert_eq!((status, stdout.as_str()), (2, ""), "{args:?}: {stderr}");
        assert!(stderr.contains(want), "{args:?}: {stderr}");
    }
}

#[test]
fn without_the_option_the_variables_name_the_directory() {
    let run = |id: &str| start(id, "2026-12-21T08:00:00Z") + &end("2026-12-21T08:00:01Z", 0);
    let temp = Temp::new(
        "directory",
        &[
            ("option/20261221T080000Z-option.jsonl", &run("option")),
            ("var/20261221T080000Z-var.jsonl", &run("var")),
            (
                "state/runcil/history/20261221T080000Z-state.jsonl",
                &run("state"),
            ),
            (
                "home/.local/state/runcil/history/20261221T080000Z-home.jsonl",
                &run("home"),
            ),
        ],
    );
    let state = temp.0.join("state");
    let state = state.to_str().expect("UTF-8");
    let all = [("XDG_STATE_HOME", state), ("HOME", "home")];
    let var = |value| [("RUNCIL_HISTORY", value), all[0], all[1]];
    let (set, off, empty) = (var("var"), var("off"), var(""));
    let relative = [("XDG_STATE_HOME", "state"), ("HOME", "home")];
    let mut rows: Vec<(&[&str], Env, &str)> = vec![
        (&["--history=option"], &set, "option"),
        (&["--history=option"], &off, "option"),
        (&[], &set, "var"),
        (&[], &off, "state"),
        (&[], &empty, "state"),
        (&[], &all, "state"),
    ];
    // Root has a directory of its own, which a test does not write.
    if fs::metadata(&temp.0).expect("metadata").uid() != 0 {
        rows.push((&[], &relative, "home"));
        let (status, stdout, stderr) = history(&temp.0, &[], &[]);
        assert_eq!((status, stdout.as_str()), (2, ""), "{stderr}");
        assert!(stderr.contains("HOME is not set"), "{stderr}");
    }
    for (args, env, want) in rows {
        let (status, stdout, stderr) = history(&temp.0, args, env);
        assert_eq!((status, stderr.as_str()), (0, ""), "{args:?} {env:?}");
        let id = stdout.lines().nth(1).and_then(|l| l.split(' ').next());
        assert_eq!(id, Some(want), "{args:?} {env:?}");
    }
}

#[test]
fn a_directory_without_a_record_is_no_error() {
    let temp = Temp::new("empty", &[("records/notes.txt", "notes")]);
    for args in [&["--history=records"][..], &["--history=records", "--last"]] {
        let (status, stdout, stderr) = history(&temp.0, args, &[]);
        assert_eq!(
            (status, stdout.as_str(), stderr.as_str()),
            (0, "", "runcil: records holds no record\n"),
            "{args:?}"
        );
    }
}

/// The first run creates the default directory. A directory that the option
/// names has to exist, and a record that the user asks for too.
#[test]
fn only_the_default_directory_can_be_missing() {
    let temp = Temp::new("missing", &[]);
    let env: Env = &[("RUNCIL_HISTORY", "records")];
    for (args, status, stderr) in [
        (&[][..], 0, "runcil: records holds no record\n"),
        (&["--last"], 0, "runcil: records holds no record\n"),
        (
            &["run-mon"],
            2,
            "runcil: no record in records has the id \"run-mon\"\n",
        ),
        (&["--history=records"], 2, "runcil: records: "),
    ] {
        let (got, stdout, message) = history(&temp.0, args, env);
        assert_eq!((got, stdout.as_str()), (status, ""), "{args:?}");
        assert!(message.starts_with(stderr), "{args:?}: {message}");
    }
}
