//! Tests of `runcil run --remote`, `runcil attach` and `runcil cancel`.
//!
//! A shell script stands in for `ssh`. It runs the commands on this machine
//! with a home directory of its own, and loses a connection where the test
//! says. The program of the scenario is a shell script too, as in the tests of
//! `run`.

use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

mod world;

use world::{World, executable, text};

/// Longer than anything here takes: only a hang reaches it.
const HANG: Duration = Duration::from_secs(60);

/// Each call takes the next line of the file `plan`:
///
/// - `pass`, also for a call without a line.
/// - `refuse`: there is no connection.
/// - `cut N`: the connection is lost after N bytes of the output.
/// - `freeze N`: the same, but the machine does not notice it.
/// - `drop N`: the connection is lost after N bytes of the input behind the
///   script.
/// - `deaf`: nothing comes from this side, and nobody notices.
/// - `late`: as `pass`, but the reports on the machine are gone by now.
const SSH: &str = r#"#!/bin/sh
echo "$*" >>"$FAR/calls"
while :; do
    case "$1" in
    -o) shift 2 ;;
    -T | -C) shift ;;
    --) break ;;
    *) echo "unexpected $1" >&2; exit 99 ;;
    esac
done
shift 2
plan=pass count=
if IFS=' ' read -r plan count <"$FAR/plan"; then
    tail -n +2 "$FAR/plan" >"$FAR/plan.new"
    mv "$FAR/plan.new" "$FAR/plan"
fi
export HOME="$FAR/home"
cd "$HOME" || exit 98
unset XDG_STATE_HOME RUNCIL_SECRET_token
size=${1#*count=}
size=${size%% *}
case "$plan" in
deaf) exec sleep 60 ;;
late) rm -rf .local/state/runcil/remote/runs/*; exec sh -c "$1" ;;
refuse) echo "ssh: connect to host $FAR: Connection refused" >&2; exit 255 ;;
cut | freeze)
    rm -f "$FAR/pipe"
    mkfifo "$FAR/pipe"
    exec 3<&0
    (echo "Welcome"; exec sh -c "$1") <&3 >"$FAR/pipe" 2>>"$FAR/errors" &
    exec 4<"$FAR/pipe"
    dd bs=1 count=$((count + 8)) <&4 2>/dev/null
    if [ $plan = freeze ]; then exec cat <&4 >/dev/null 2>&1 & fi
    echo "Connection reset by peer" >&2
    exit 255 ;;
drop)
    dd bs=1 count=$((count + size)) 2>/dev/null | sh -c "$1"
    exit 255 ;;
*) echo "Welcome"; exec sh -c "$1" ;;
esac
"#;

/// The program: it notes its start, prints its arguments on standard output
/// and its steps on standard error, and ends with a status.
const PROGRAM: &str = r#"#!/bin/sh
if [ "$1" = --runcil:check ]; then
    for arg; do
        case "$arg" in
        --bad) echo "scenario: unknown option --bad" >&2; exit 2 ;;
        --args-file=*)
            read -r line <"${arg#*=}"
            [ "$line" = good ] || { echo "scenario: ${arg#*=}: no" >&2; exit 2; } ;;
        esac
    done
    exit 0
fi
echo start >>"$HOME/starts"
env >"$HOME/env"
trap 'echo canceled >&2; exit 1' TERM
steps=5 status=0
for arg; do
    case "$arg" in
    --secrets-fd=3) cat <&3 >"$HOME/secrets" ;;
    --steps=*) steps=${arg#*=} ;;
    --status=*) status=${arg#*=} ;;
    --kill) kill -KILL $$ ;;
    esac
    echo "arg $arg"
done
(umask; pwd -P; cat) >"$HOME/world"
i=0
while [ $i -lt $steps ]; do
    i=$((i + 1))
    echo "step $i" >&2
    sleep 0.1
done
exit $status
"#;

/// A world with a machine that is far away.
struct Far {
    world: World,
    dir: PathBuf,
}

impl Far {
    fn new(name: &str, plan: &[&str]) -> Far {
        let world = World::new(&format!("remote-{name}"));
        let dir = world.dir.join("far");
        fs::create_dir_all(dir.join("home")).unwrap();
        fs::create_dir_all(dir.join("bin")).unwrap();
        executable(&dir.join("bin/ssh"), SSH);
        fs::write(world.dir.join("program.sh"), PROGRAM).unwrap();
        let far = Far { world, dir };
        far.plan(plan);
        far
    }

    fn plan(&self, plan: &[&str]) {
        let text: String = plan.iter().map(|line| format!("{line}\n")).collect();
        fs::write(self.dir.join("plan"), text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap_or_default();
        let path = format!("{}:{path}", self.dir.join("bin").display());
        let mut command = self.world.command(args, &[("PATH", &path)]);
        command.env("FAR", &self.dir).env_remove("NO_COLOR");
        command
    }

    fn runcil(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// The content of a file in the home directory there.
    fn home(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join("home").join(name)).unwrap_or_default()
    }

    /// The number of bytes that the call which starts a program gives to the
    /// end of the line `ready`.
    fn ready(&self) -> usize {
        let home = self.dir.join("home").canonicalize().unwrap();
        let run = home.join(".local/state/runcil/remote/runs");
        let id = "0b8f3c52-6a51-4a0e-9d1b-2f6f0c9f1a77";
        let mark = 32;
        format!("\n\ndir {}/{id}\nready\n", run.display()).len() + mark
    }

    /// The directories of the runs there.
    fn runs(&self) -> Vec<PathBuf> {
        let dir = self.dir.join("home/.local/state/runcil/remote/runs");
        let entries = fs::read_dir(dir).into_iter().flatten();
        entries.map(|e| e.unwrap().path()).collect()
    }
}

/// Standard error without the warnings about the kit and the pack.
fn report(output: &Output) -> String {
    let text = text(&output.stderr);
    let lines = text.lines().filter(|l| !l.ends_with("is not verified"));
    lines.flat_map(|line| [line, "\n"]).collect()
}

fn steps(count: usize) -> String {
    (1..=count).map(|i| format!("step {i}\n")).collect()
}

fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < HANG, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_run_on_another_machine_looks_like_one_here() {
    let far = Far::new("plain", &[]);
    for (index, status) in [0, 1, 4, 5, 6].into_iter().enumerate() {
        let option = format!("--status={status}");
        let args = [
            "run",
            "--verbose",
            "--remote",
            "me@far",
            "hello.rcl",
            "it's",
            &option,
            "a  b",
        ];
        let output = far.runcil(&args);
        assert_eq!(report(&output), steps(5));
        assert_eq!(output.status.code(), Some(status));
        let runs = far.runs();
        assert_eq!(runs.len(), index + 1);
        let out = text(&output.stdout);
        let (first, rest) = out.split_once('\n').unwrap();
        let id = first.strip_prefix("arg --runcil:run=").unwrap();
        assert!(runs.iter().any(|run| run.ends_with(id)), "{id} {runs:?}");
        let want =
            format!("arg --progress=lines\narg --verbose\narg it's\narg {option}\narg a  b\n");
        assert_eq!(rest, want);
        for run in runs {
            for (path, mode) in [("", 0o700), ("report", 0o600), ("output", 0o600)] {
                let meta = fs::metadata(run.join(path)).unwrap();
                assert_eq!(meta.permissions().mode() & 0o777, mode, "{path}");
            }
        }
    }
    assert_eq!(far.home("starts"), "start\n".repeat(5));
    // The program works in the home directory, with the umask of the login and
    // an empty input.
    let umask = Command::new("sh").args(["-c", "umask"]).output().unwrap();
    let umask = text(&umask.stdout);
    let home = far.dir.join("home").canonicalize().unwrap();
    assert_eq!(far.home("world"), format!("{umask}{}\n", home.display()));
    // The program goes over once.
    let programs = fs::read_dir(home.join(".local/state/runcil/remote/programs")).unwrap();
    assert_eq!(programs.count(), 2, "the program and the time of its use");
    let calls = fs::read_to_string(far.dir.join("calls")).unwrap();
    assert!(
        calls.lines().all(|l| l.contains("-- me@far sh -c")),
        "{calls}"
    );
}

/// Wherever the connection is lost, the program starts once and its report has
/// no gap and nothing twice.
#[test]
fn a_lost_connection_leaves_no_gap() {
    // Around the first answers of the start, and in the report.
    let ready = Far::new("ready", &[]).ready();
    let ends = [0, 30, ready - 20]
        .into_iter()
        .chain((ready - 8..ready + 40).step_by(4))
        .chain([60, 90, 120, 150, 180].map(|n| ready + n));
    let (starts, losses) = (Mutex::new(0), Mutex::new(0));
    std::thread::scope(|scope| {
        for (end, how) in ends.flat_map(|end| [(end, "cut"), (end, "freeze")]) {
            let (starts, losses) = (&starts, &losses);
            scope.spawn(move || {
                let cut = format!("{how} {end}");
                let plan = ["pass", "pass", &cut, "refuse", "cut 160", "pass"];
                let far = Far::new(&format!("{how}-{end}"), &plan);
                let output = far.runcil(&["run", "--remote=far", "hello.rcl", "--steps=20"]);
                let (all, name) = (report(&output), format!("{how} after {end}"));
                let early = all.contains("the connection failed");
                if early {
                    *starts.lock().unwrap() += 1;
                    // Before the start, a loss ends the command.
                    assert_eq!(output.status.code(), Some(2), "{name}: {all}");
                    assert_eq!(far.home("starts"), "", "{name}");
                    return;
                }
                let own = |line: &&str| line.starts_with("runcil: ");
                let (said, seen): (Vec<&str>, Vec<&str>) = all.lines().partition(own);
                assert_eq!(output.status.code(), Some(0), "{name}: {all}");
                assert_eq!(seen.join("\n") + "\n", steps(20), "{name}: {all}");
                assert_eq!(far.home("starts"), "start\n", "{name}");
                let out = text(&output.stdout);
                assert!(out.ends_with("arg --steps=20\n"), "{name}: {out}");
                assert_eq!(out.lines().count(), 3, "{name}: {out}");
                assert!(
                    said[0].contains("Connection reset by peer"),
                    "{name}: {all}"
                );
                assert!(said[1].contains("Connection refused"), "{name}: {all}");
                let last = said.last().unwrap();
                assert!(last.contains("connected to far again"), "{name}: {all}");
                *losses.lock().unwrap() += 1;
            });
        }
    });
    let (starts, losses) = (*starts.lock().unwrap(), *losses.lock().unwrap());
    assert!(
        starts > 6 && losses > 16,
        "{starts} before the start, {losses} after it"
    );
}

#[test]
fn a_copy_that_was_cut_off_goes_on() {
    let far = Far::new("copy", &["pass", "drop 100", "drop 100", "pass"]);
    let output = far.runcil(&["run", "--remote=far", "hello.rcl"]);
    assert_eq!(report(&output), steps(5));
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(far.home("starts"), "start\n");

    // The first connection worked, so there is something to go on with.
    let far = Far::new("copy-late", &["pass", "drop 100", "refuse", "pass"]);
    let output = far.runcil(&["run", "--remote=far", "hello.rcl"]);
    assert_eq!(report(&output), steps(5));
    assert_eq!(output.status.code(), Some(0));
}

/// A stream of events has no place for a line of the tool, also if the
/// connection is lost before its first byte.
#[test]
fn nothing_stands_between_events() {
    let far = Far::new("events", &[]);
    let cut = format!("cut {}", far.ready() + "started\n".len());
    for (more, lines) in [(&["--events=json"][..], 0), (&[], 3)] {
        far.plan(&["pass", "pass", &cut, "refuse"]);
        let output = far.runcil(&[&["run", "--remote=far", "hello.rcl"], more].concat());
        let all = report(&output);
        assert_eq!(all.matches("runcil: ").count(), lines, "{all}");
        assert!(all.ends_with(&steps(5)), "{all}");
        assert_eq!(output.status.code(), Some(0), "{all}");
    }
}

/// ksh93 closes a descriptor that an earlier `exec` opened. POSIX lets a shell
/// do so.
#[test]
fn a_shell_that_keeps_no_descriptor_gives_the_secrets() {
    let ksh = Path::new("/bin/ksh");
    if !ksh.exists() {
        return;
    }
    let far = Far::new("ksh", &[]);
    let shell = "#!/bin/ksh\nexec /bin/ksh \"$@\"\n";
    executable(&far.dir.join("bin/sh"), shell);
    fs::write(far.world.dir.join("login.rcl"), "secret token: string\n").unwrap();
    let mut command = far.command(&["run", "--remote=far", "login.rcl", "--secret-env=token=T"]);
    let output = command.env("T", "x").output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", report(&output));
    assert_eq!(far.home("secrets"), "{\"token\":\"x\"}\n");
}

#[test]
fn an_error_before_the_start_ends_the_command() {
    let far = Far::new("errors", &[]);
    fs::write(far.world.dir.join("args.yaml"), "wrong\n").unwrap();
    fs::write(far.world.dir.join("good.yaml"), "good\n").unwrap();
    let rows: [(&[&str], &[&str], i32, &str); 9] = [
        (
            &["refuse"],
            &["--remote=far", "hello.rcl"],
            2,
            "far: the connection failed: ssh: connect",
        ),
        (
            &["pass", "refuse", "refuse"],
            &["--remote=far", "hello.rcl"],
            2,
            "Connection refused",
        ),
        (
            &["pass", "pass", "refuse"],
            &["--remote=far", "hello.rcl"],
            2,
            "Connection refused",
        ),
        (
            &[],
            &["--remote=far", "hello.rcl", "--bad"],
            2,
            "scenario: unknown option --bad\n",
        ),
        (
            &[],
            &["--remote=far", "hello.rcl", "--args-file", "args.yaml"],
            2,
            "scenario: args.yaml: no\n",
        ),
        (
            &[],
            &["--remote=far", "hello.rcl", "--args-file", "none.yaml"],
            2,
            "none.yaml cannot be read",
        ),
        (
            &[],
            &["--remote=-oProxyCommand=x", "hello.rcl"],
            2,
            "names no machine",
        ),
        (
            &[],
            &["--remote-dir=x", "hello.rcl"],
            2,
            "--remote-dir needs --remote",
        ),
        (&[], &["--remote=far", "syntax.rcl"], 3, "RCL"),
    ];
    for (plan, args, status, want) in rows {
        far.plan(plan);
        let args: Vec<&str> = ["run"].iter().chain(args).copied().collect();
        let output = far.runcil(&args);
        let all = report(&output);
        assert_eq!(output.status.code(), Some(status), "{args:?}: {all}");
        assert!(all.contains(want), "{args:?}: {all}");
        assert_eq!(far.home("starts"), "", "{args:?}");
        assert!(far.runs().is_empty(), "{args:?}: {:?}", far.runs());
    }
    far.plan(&[]);
    let output = far.runcil(&["run", "--remote=far", "hello.rcl", "--args-file=good.yaml"]);
    let out = text(&output.stdout);
    assert!(out.contains("/files/0/good.yaml\n"), "{out}");

    // The directory of the runs cannot be written. The tool does not try again
    // and again.
    let runs = far.dir.join("home/.local/state/runcil/remote/runs");
    let mode = |mode| fs::set_permissions(&runs, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    let output = far.runcil(&["run", "--remote=far", "hello.rcl"]);
    mode(0o700);
    // SAFETY: geteuid(2) cannot fail.
    if unsafe { libc::geteuid() } != 0 {
        let all = report(&output);
        assert!(all.contains("Permission denied"), "{all}");
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(far.home("starts"), "start\n");
    }

    // There is no program `ssh`.
    let mut command = far.command(&["run", "--remote=far", "hello.rcl"]);
    let output = command.env("PATH", far.dir.join("home")).output().unwrap();
    let all = report(&output);
    assert!(all.contains("the program ssh did not start"), "{all}");
    assert_eq!(output.status.code(), Some(2), "{all}");

    // Others can enter the directory, or it only has the bits that let nobody
    // in, as in a home directory of Alpine.
    let dir = far.dir.join("home/open");
    fs::create_dir(&dir).unwrap();
    for (mode, status) in [(0o750, 2), (0o701, 2), (0o2710, 2), (0o3700, 0)] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
        let output = far.runcil(&["run", "--remote=far", "--remote-dir=open", "hello.rcl"]);
        let all = report(&output);
        assert_eq!(output.status.code(), Some(status), "{mode:o}: {all}");
        assert_eq!(all.contains("its mode must be 0700"), status == 2, "{all}");
    }
}

/// A start removes what nobody needs any more, and nothing else.
#[test]
fn old_files_go() {
    let far = Far::new("old", &[]);
    let dir = far.dir.join("home/.local/state/runcil/remote");
    let make = |path: &str, days: u64| {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "0\n").unwrap();
        let time = std::time::SystemTime::now() - Duration::from_secs(days * 86_400 + 600);
        let open = |path: &std::path::Path| fs::File::open(path).unwrap();
        open(&path).set_modified(time).unwrap();
        open(path.parent().unwrap()).set_modified(time).unwrap();
    };
    make("runs/ended/status", 31);
    make("runs/ended/report", 31);
    make("runs/gone/report", 31);
    make("runs/young/report", 29);
    // A program that wrote its last line long before its end.
    make("runs/quiet/report", 40);
    make("runs/quiet/status", 1);
    make("runs/cut/x", 1);
    make("runs/started/x", 0);
    // A file of the arguments with the name of a report.
    make("runs/lives/files/0/report", 40);
    make("runs/lives/report", 0);
    make("programs/old", 8);
    make("programs/old.used", 8);
    make("programs/used", 8);
    make("programs/used.used", 6);
    make("programs/young", 6);
    let mode = fs::Permissions::from_mode(0o700);
    fs::set_permissions(&dir, mode).unwrap();
    let output = far.runcil(&["run", "--remote=far", "hello.rcl", "--steps=1"]);
    assert_eq!(output.status.code(), Some(0), "{}", report(&output));
    for (path, stays) in [
        ("runs/ended", false),
        ("runs/gone", false),
        ("runs/young", true),
        ("runs/quiet", true),
        ("runs/cut", false),
        ("runs/started", true),
        ("runs/lives/files/0/report", true),
        ("programs/old", false),
        ("programs/old.used", false),
        ("programs/used", true),
        ("programs/young", true),
    ] {
        assert_eq!(dir.join(path).exists(), stays, "{path}");
    }
}

/// The values come from this computer, and they are in no file and in no
/// argument there. A connection that is lost asks for them again.
#[test]
fn the_secrets_come_from_here() {
    let far = Far::new("secrets", &[]);
    let cut = format!("cut {}", far.ready() + 4);
    far.plan(&["pass", "pass", &cut]);
    let source = "secret token: string\nsecret key: bytes\n\nexec [\"login\"]:\n    stdin: token\n";
    fs::write(far.world.dir.join("login.rcl"), source).unwrap();
    let manifest = r#"language: 1
secrets:
  key:
    command: [sh, -c, 'test -z "${VAULT_TOKEN+x}${VAULT_SECRET_ID+x}" && printf "a\n"']
"#;
    fs::write(far.world.dir.join("runcil.yaml"), manifest).unwrap();
    let mut command = far.command(&["run", "--remote=far", "login.rcl", "--secret-env=token=T"]);
    let output = command
        .env("T", "it's \"x\"")
        .env("VAULT_TOKEN", "test-token")
        .env("VAULT_SECRET_ID", "test-id")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", report(&output));
    let want = r#"{"key":{"$bytes":"YQo="},"token":"it's \"x\""}"#;
    assert_eq!(far.home("secrets"), format!("{want}\n"));
    let out = text(&output.stdout);
    assert!(!out.contains("token"), "{out}");
    let found = Command::new("grep")
        .args(["-r", "-l", "it's", ".local"])
        .current_dir(far.dir.join("home"))
        .output()
        .unwrap();
    assert_eq!(found.status.code(), Some(1), "{}", report(&found));

    // The object of --secrets-fd comes before the command of the manifest, and
    // an option for one secret before both. The descriptor stays here.
    let values = |text: &str, args: &[&str]| {
        fs::write(far.world.dir.join("values.json"), text).unwrap();
        let command = far.command(&["run"]);
        let mut shell = Command::new("/bin/sh");
        shell
            .args(["-c", "exec \"$@\" 5<values.json", "sh"])
            .arg(command.get_program())
            .arg("run")
            .args(args)
            .current_dir(&far.world.dir)
            .stdin(Stdio::null());
        for (name, value) in command.get_envs() {
            match value {
                Some(value) => shell.env(name, value),
                None => shell.env_remove(name),
            };
        }
        shell.env("T", "one").output().unwrap()
    };
    let object = r#"{"token": "of the object", "key": {"$bytes": "AP8="}}"#;
    let rows: [(&[&str], &str); 2] = [(&[], "of the object"), (&["--secret-env=token=T"], "one")];
    for (more, token) in rows {
        let args = ["--remote=far", "login.rcl", "--secrets-fd", "5"];
        let output = values(object, &[&args, more].concat());
        assert_eq!(output.status.code(), Some(0), "{}", report(&output));
        let want = format!("{{\"key\":{{\"$bytes\":\"AP8=\"}},\"token\":\"{token}\"}}\n");
        assert_eq!(far.home("secrets"), want);
        let out = text(&output.stdout);
        assert_eq!(out.matches("secrets-fd").count(), 1, "{out}");
    }
    let output = values(
        r#"{"other": "x"}"#,
        &["--remote=far", "login.rcl", "--secrets-fd=5"],
    );
    let all = report(&output);
    assert!(
        all.contains("--secrets-fd: the scenario has no secret \"other\""),
        "{all}"
    );
    assert_eq!(output.status.code(), Some(2));

    // A number that is none is an error here too, although the program there
    // gets a descriptor of its own.
    for (args, want) in [
        (&["login.rcl", "--secrets-fd=x"][..], "needs the number"),
        (&["hello.rcl", "--secrets-fd", "-1"], "needs the number"),
        (
            &["login.rcl", "--secrets-fd=5", "--secrets-fd=5"],
            "is given twice",
        ),
    ] {
        let output = values("{}", &[&["--remote=far"], args].concat());
        let all = report(&output);
        assert!(all.contains(want), "{args:?}: {all}");
        assert_eq!(output.status.code(), Some(2), "{args:?}: {all}");
    }

    let missing = far.runcil(&[
        "run",
        "--remote=far",
        "login.rcl",
        "--secret-env=token=NONE",
    ]);
    let all = report(&missing);
    assert!(
        all.contains("the secret token: the variable NONE is not set"),
        "{all}"
    );
    assert_eq!(missing.status.code(), Some(2));
    assert_eq!(far.home("starts"), "start\n".repeat(3));

    // A program on this computer reads the object once more.
    let program = "#!/bin/sh\n[ \"$1\" = --runcil:check ] || { echo \"$*\"; cat <&5; }\n";
    fs::write(far.world.dir.join("program.sh"), program).unwrap();
    let output = values(object, &["--no-cache", "login.rcl", "--secrets-fd=5"]);
    let want = format!("--secrets-fd=5\n{object}");
    assert_eq!(text(&output.stdout), want, "{}", report(&output));
}

/// The key of the login to the hosts of an inventory is a file of this
/// computer, and a secret of the program.
#[test]
fn the_key_for_the_hosts_comes_from_here() {
    let far = Far::new("key", &[]);
    let write = |name: &str, text: &str| fs::write(far.world.dir.join(name), text).unwrap();
    write("hosts.yaml", "hosts:\n  web1: {address: 10.0.0.11}\n");
    write("key", "not a real key\n");
    write("site.rcl", "file \"/etc/motd\", content: \"hi\\n\"\n");
    let output = far.runcil(&[
        "run",
        "--remote=far",
        "--inventory=hosts.yaml",
        "--identity-file=key",
        "site.rcl",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", report(&output));
    assert_eq!(far.home("secrets"), "{\"identity\":\"not a real key\"}\n");
    let out = text(&output.stdout);
    assert!(!out.contains("secret-file"), "{out}");

    // The tool asks for a password on this computer, and only there.
    let mut asks = far.command(&[
        "run",
        "--remote=far",
        "--inventory=hosts.yaml",
        "--ask-password",
        "site.rcl",
    ]);
    asks.env("RUNCIL_SECRET_password", "from a variable");
    // SAFETY: setsid(2) is async-signal-safe. The process has no terminal
    // then, whatever started the test.
    unsafe {
        asks.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let asks = asks.output().unwrap();
    let all = report(&asks);
    let want = "Password for the login on the hosts: there is no terminal to ask on";
    assert!(all.contains(want), "{all}");
    assert_eq!(asks.status.code(), Some(2), "{all}");
    assert_eq!(far.home("starts"), "start\n");
}

/// A computer that slept for a month connects again. The machine has removed
/// the report meanwhile, and the scenario does not run twice.
#[test]
fn a_report_that_is_gone_starts_nothing() {
    let ready = Far::new("late-ready", &[]).ready();
    let cut = format!("cut {}", ready + 60);
    let far = Far::new("late", &["pass", "pass", &cut, "late"]);
    let output = far.runcil(&["run", "--remote=far", "hello.rcl"]);
    let all = report(&output);
    assert!(all.contains("the machine has no run"), "{all}");
    assert_eq!(output.status.code(), Some(2), "{all}");
    assert_eq!(far.home("starts"), "start\n");
}

/// The id that a message of `run` names.
fn id_in(text: &str) -> String {
    let (_, rest) = text.split_once("runcil attach ").expect(text);
    let (_, rest) = rest.split_once(' ').expect(text);
    rest.lines().next().unwrap().to_owned()
}

/// Ctrl+C ends the tool and not the run. `attach` shows the run from its
/// beginning, and `cancel` ends it.
#[test]
fn a_run_outlives_the_tool() {
    let far = Far::new("attach", &[]);
    let start = || {
        let mut child = far
            .command(&["run", "--remote=far", "hello.rcl", "--steps=600"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let runs = far.runs().len();
        until("the run does not start", || {
            far.runs()
                .iter()
                .any(|r| r.join("process").exists() && !r.join("status").exists())
                && far.runs().len() >= runs
        });
        let mut shown = BufReader::new(child.stderr.take().unwrap());
        let mut all = String::new();
        while !all.ends_with("step 1\n") && shown.read_line(&mut all).unwrap() > 0 {}
        // SAFETY: kill(2) touches no memory, and the child is not reaped.
        unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
        shown.read_to_string(&mut all).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(1), "{all}");
        assert!(all.contains("The run goes on at far"), "{all}");
        assert!(all.contains("step 1\n"), "{all}");
        id_in(&all)
    };
    let id = start();
    let canceled = far.runcil(&["cancel", "far", &id]);
    assert_eq!(canceled.status.code(), Some(0), "{}", report(&canceled));
    // With the id, and the newest one. A program that only prints a text is
    // no run.
    let version = far.runcil(&["run", "--remote=far", "hello.rcl", "--version"]);
    assert!(text(&version.stdout).contains("arg --version\n"));
    for args in [&["attach", "far", &id][..], &["attach", "far"]] {
        let shown = far.runcil(args);
        let all = report(&shown);
        // The cancellation can come before the second step.
        assert!(all.starts_with("step 1\n"), "{all}");
        assert!(all.ends_with("\ncanceled\n"), "{all}");
        assert_eq!(shown.status.code(), Some(1), "{all}");
        assert!(text(&shown.stdout).contains(&id));
    }
    let again = far.runcil(&["cancel", "far", &id]);
    assert!(report(&again).contains("has ended already"));
    assert_eq!(again.status.code(), Some(0));

    // A run that has only its report is starting, or its start was cut off.
    let starting = "0b8f3c52-6a51-4a0e-9d1b-2f6f0c9f1a78";
    let run = far.dir.join("home/.local/state/runcil/remote/runs");
    let run = run.join(starting);
    fs::create_dir(&run).unwrap();
    fs::write(run.join("report"), "").unwrap();
    let early = far.runcil(&["cancel", "far", starting]);
    assert!(report(&early).contains("still starting"));
    assert_eq!(early.status.code(), Some(2));
    let time = std::time::SystemTime::now() - Duration::from_secs(300);
    let file = fs::File::open(run.join("report")).unwrap();
    file.set_modified(time).unwrap();
    let late = far.runcil(&["cancel", "far", starting]);
    assert!(report(&late).contains("has ended already"));
    fs::remove_dir_all(&run).unwrap();

    // The machine lost the program and everything that knew about it.
    let id = start();
    let run = far.runs().into_iter().find(|r| r.ends_with(&id)).unwrap();
    let process = fs::read_to_string(run.join("process")).unwrap();
    let pid = process.lines().next().unwrap();
    fs::write(run.join("process"), format!("{pid}\nanother start\n")).unwrap();
    let gone = far.runcil(&["attach", "far"]);
    assert!(
        report(&gone).contains("the run at far is gone"),
        "{}",
        report(&gone)
    );
    assert_eq!(gone.status.code(), Some(1));
    // SAFETY: as above, for the program of this test.
    unsafe { libc::kill(pid.parse().unwrap(), libc::SIGKILL) };

    let none = "0b8f3c52-6a51-4a0e-9d1b-2f6f0c9f1a77";
    for (args, want) in [
        (&["attach", "far", none][..], "has no run"),
        (&["cancel", "far", none], "has no run"),
        (&["attach", "far", "../x"], "is not the id of a run"),
        (&["attach", "--remote-dir=none", "far"], "has no run"),
        (&["cancel", "far"], "needs the id"),
        (&["attach"], "needs a machine"),
    ] {
        let output = far.runcil(args);
        let all = report(&output);
        assert!(all.contains(want), "{args:?}: {all}");
        assert_eq!(output.status.code(), Some(2), "{args:?}: {all}");
    }
}

/// A run on the machine of the tool needs no `ssh`. It has the directory and
/// the environment of the tool, and outlives the processes of its terminal.
#[test]
fn a_run_on_this_machine_outlives_its_terminal() {
    let far = Far::new("local", &[]);
    // The unit of systemd that runs this test is not its subject.
    let stub = |name: &str, says: &str| {
        let text = format!("#!/bin/sh\necho {says}\n");
        executable(&far.dir.join("bin").join(name), &text);
    };
    stub("systemctl", "KillMode=process");
    stub("loginctl", "Linger=yes");
    let command = |args: &[&str]| {
        let mut command = far.command(args);
        command
            .env("HOME", far.dir.join("home"))
            .env_remove("XDG_STATE_HOME");
        command
    };
    let args = ["run", "--remote=local", "hello.rcl", "--steps=600"];
    let mut child = command(&args)
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    until("the run does not start", || {
        far.runs().iter().any(|run| run.join("process").exists())
    });
    std::thread::sleep(Duration::from_millis(1500));
    // SAFETY: kill(2) touches no memory, and the child is not reaped. The
    // signal goes to its group, as from a terminal that closes.
    unsafe { libc::kill(-(child.id() as i32), libc::SIGHUP) };
    let mut all = String::new();
    let mut err = child.stderr.take().unwrap();
    err.read_to_string(&mut all).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1), "{all}");
    assert!(all.contains("The run goes on here.\n"), "{all}");
    let id = id_in(&all);
    assert!(all.contains(&format!("runcil attach local {id}")), "{all}");
    let run = far.runs().remove(0);
    let size = || fs::metadata(run.join("report")).unwrap().len();
    let before = size();
    until("the run has ended with the tool", || size() > before);

    let canceled = command(&["cancel", "local", &id]).output().unwrap();
    assert_eq!(canceled.status.code(), Some(0), "{}", report(&canceled));
    let shown = command(&["attach", "local"]).output().unwrap();
    let all = report(&shown);
    // On a slow machine, the cancellation comes before the second step.
    assert!(all.starts_with("step 1\n"), "{all}");
    assert!(all.ends_with("\ncanceled\n"), "{all}");
    assert_eq!(shown.status.code(), Some(1), "{all}");
    assert_eq!(far.home("starts"), "start\n");
    let world = far.home("world");
    let dir = far.world.dir.canonicalize().unwrap();
    assert!(
        world.ends_with(&format!("\n{}\n", dir.display())),
        "{world}"
    );
    assert!(!far.dir.join("calls").exists(), "ssh was called");

    // The program does not know the names of the variables that held secrets,
    // so it cannot take them out of the environment of its processes.
    let source = "secret token: string\nsecret key: string\nsecret other: string\n";
    fs::write(far.world.dir.join("login.rcl"), source).unwrap();
    let manifest = "language: 1\nsecrets:\n  key: {env: KEY}\n";
    fs::write(far.world.dir.join("runcil.yaml"), manifest).unwrap();
    let output = command(&[
        "run",
        "--remote=local",
        "login.rcl",
        "--secret-env=token=TOKEN",
    ])
    .envs([
        ("TOKEN", "hidden 1"),
        ("KEY", "hidden 2"),
        ("VAULT_TOKEN", "hidden 4"),
        ("VAULT_SECRET_ID", "hidden 5"),
        ("VAULT_NAMESPACE", "test-space"),
        ("PLAIN", "seen"),
    ])
    .env("RUNCIL_SECRET_other", "hidden 3")
    .output()
    .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", report(&output));
    let want = r#"{"key":"hidden 2","other":"hidden 3","token":"hidden 1"}"#;
    assert_eq!(far.home("secrets"), format!("{want}\n"));
    let env = far.home("env");
    assert!(env.contains("PLAIN=seen\n"), "{env}");
    assert!(env.contains("VAULT_NAMESPACE=test-space\n"));
    assert!(!env.contains("hidden"));
}

/// A connection that takes nothing holds the tool no longer than until a
/// signal, also if the tool has more to say than a pipe takes.
#[test]
fn a_signal_ends_a_call_that_takes_nothing() {
    let ready = Far::new("deaf-ready", &[]).ready();
    let cut = format!("cut {}", ready + 40);
    let far = Far::new("deaf", &["pass", "pass", &cut, "deaf"]);
    let large = "good\n".to_owned() + &"x".repeat(300_000);
    fs::write(far.world.dir.join("large.yaml"), large).unwrap();
    let args = ["run", "--remote=far", "hello.rcl", "--args-file=large.yaml"];
    let mut command = far.command(&args);
    let mut child = command.stderr(Stdio::piped()).spawn().unwrap();
    until("the tool does not call again", || {
        let calls = fs::read_to_string(far.dir.join("calls"));
        calls.is_ok_and(|calls| calls.lines().count() == 4)
    });
    std::thread::sleep(Duration::from_millis(500));
    let start = Instant::now();
    // SAFETY: kill(2) touches no memory, and the child is not reaped.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert!(start.elapsed() < Duration::from_secs(20));

    // The run has ended, and nobody reads its output.
    let far = Far::new("full", &[]);
    // Linux takes 128 KiB in one argument.
    let long = "x".repeat(100_000);
    let args = ["run", "--remote=far", "hello.rcl", "--", &long, &long];
    let mut command = far.command(&args);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    // The tool writes the output when it knows the end of the run, and it
    // waits there, because the pipe takes less than the output has.
    let out = child.stdout.as_ref().unwrap().as_raw_fd();
    until("the tool does not write the output", || {
        let mut waiting: libc::c_int = 0;
        // SAFETY: the descriptor is open, and the call writes one int.
        let rc = unsafe { libc::ioctl(out, libc::FIONREAD, &raw mut waiting) };
        rc == 0 && waiting > 0
    });
    // SAFETY: as above.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert_eq!(child.wait().unwrap().code(), Some(1));
    let mut all = String::new();
    let mut err = child.stderr.take().unwrap();
    err.read_to_string(&mut all).unwrap();
    assert!(all.contains("its output is not complete here"), "{all}");
}

#[test]
fn a_signal_that_ends_the_program_is_no_status() {
    let far = Far::new("kill", &[]);
    let output = far.runcil(&["run", "--remote=far", "hello.rcl", "--kill"]);
    let all = report(&output);
    assert!(all.contains("the signal 9 ended the run at far"), "{all}");
    assert_eq!(output.status.code(), Some(1));
}
