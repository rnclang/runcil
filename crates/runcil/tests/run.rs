//! Tests of `runcil run`, of `runcil cache` and of the build cache that
//! `run` and `build` share.
//!
//! A kit of shell scripts stands in for `llvm-as` and `lld`, so the tests
//! need no LLVM. Each script writes its name into a file, so a test can
//! count the builds. `lld` writes a shell script as the program: it prints
//! each argument on standard output and its process id on standard error,
//! ends with the status that `--status` gives, and with `--wait` waits
//! until `SIGINT` makes it end with 1.

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A directory with a counting kit, a pack, sources and a cache, removed
/// at the end.
struct World {
    dir: PathBuf,
}

/// The program that the counting `lld` writes. `MODE` is replaced by the
/// link mode, so the two modes give different programs.
const PROGRAM: &str = r#"#!/bin/sh
# MODE
trap 'echo canceled >&2; kill $child 2> /dev/null; exit 1' INT
echo "pid $$" >&2
for arg in "$@"; do echo "arg $arg"; done
case "$1" in
--status) exit "$2" ;;
--wait)
    /bin/sleep 60 &
    child=$!
    echo ready >&2
    wait $child
    ;;
esac
"#;

/// The target of this machine as a pack names it, and the host of its kit.
fn host() -> (&'static str, &'static str) {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => ("aarch64-apple-darwin", "aarch64-apple-darwin"),
        ("macos", "x86_64") => ("x86_64-apple-darwin", "x86_64-apple-darwin"),
        ("linux", "aarch64") => ("aarch64-unknown-linux-musl", "aarch64-unknown-linux-gnu"),
        ("linux", "x86_64") => ("x86_64-unknown-linux-musl", "x86_64-unknown-linux-gnu"),
        other => panic!("no toolchain for {other:?}"),
    }
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).expect("write a script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

impl World {
    fn new(name: &str) -> World {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("run-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (target, kit_host) = host();

        let pack = dir.join("packs/host");
        fs::create_dir_all(&pack).expect("mkdir");
        fs::write(
            pack.join("pack.json"),
            format!(
                r#"{{
  "target": "{target}",
  "llvm": "test",
  "files": {{}},
  "abi": 1,
  "triple": "test",
  "datalayout": "test",
  "spec": {{"commit": "test"}},
  "link": {{
    "flavor": "gnu",
    "merged": ["{{input}}", "{{pack}}/rt.bc", "-o", "{{output}}"],
    "objects": ["{{input}}", "{{pack}}/rt.a", "-o", "{{output}}"]
  }}
}}
"#
            ),
        )
        .expect("write pack.json");
        let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../rcl-llvm/tests/pack");
        for file in ["abi.json", "abi.ll"] {
            fs::copy(tests.join(file), pack.join(file)).expect("copy the interface");
        }

        let kit = dir.join("kits/host");
        fs::create_dir_all(kit.join("bin")).expect("mkdir");
        fs::write(
            kit.join("kit.json"),
            format!(
                r#"{{"host": "{kit_host}", "llvm": "test", "files": {{}},
"programs": {{"llvm-as": "bin/llvm-as", "lld": "bin/lld"}}}}
"#
            ),
        )
        .expect("write kit.json");
        // The tools run with an empty environment, so the scripts name
        // every program by its path.
        let calls = dir.join("calls");
        executable(
            &kit.join("bin/llvm-as"),
            &format!(
                "#!/bin/sh\necho llvm-as >> '{}'\n/bin/cp \"$1\" \"$3\"\n",
                calls.display()
            ),
        );
        fs::write(dir.join("program.sh"), PROGRAM).expect("write");
        executable(
            &kit.join("bin/lld"),
            &format!(
                r##"#!/bin/sh
mode=unknown
for arg in "$@"; do
    case "$arg" in
    *rt.a) mode=objects ;;
    *rt.bc) mode=merged ;;
    esac
done
echo "lld $mode" >> '{calls}'
/bin/sleep 0.3
while IFS= read -r line; do
    case "$line" in
    "# MODE") echo "# $mode" ;;
    *) printf '%s\n' "$line" ;;
    esac
done < '{program}' > program
while IFS= read -r line; do printf '# %s\n' "$line"; done < scenario.bc >> program
/bin/chmod 755 program
"##,
                calls = calls.display(),
                program = dir.join("program.sh").display(),
            ),
        );

        fs::write(dir.join("hello.rcl"), "message \"Hello\"\n").expect("write");
        fs::write(dir.join("syntax.rcl"), "message \"x\n").expect("write");
        World { dir }
    }

    /// `RUNCIL_TOOLCHAIN` with the pack and the kit.
    fn toolchain(&self) -> String {
        format!(
            "{}:{}",
            self.dir.join("packs").display(),
            self.dir.join("kits").display()
        )
    }

    /// `runcil` with `args` in the directory of the world, with its kit,
    /// its pack and its cache, and the variables `env`.
    fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_runcil"));
        cmd.args(args)
            .current_dir(&self.dir)
            .env("RUNCIL_TOOLCHAIN", self.toolchain())
            .env("RUNCIL_CACHE", self.dir.join("cache"))
            .env("RUNCIL_HISTORY", "off")
            .env_remove("RUNCIL_LINK")
            .env_remove("RUNCIL_OFFLINE")
            .env_remove("RUNCIL_CACHE_SIZE")
            .envs(env.iter().copied())
            .stdin(Stdio::null());
        cmd
    }

    fn runcil(&self, args: &[&str]) -> Output {
        self.runcil_with(args, &[])
    }

    fn runcil_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.command(args, env).output().expect("start runcil")
    }

    /// The calls of the tools so far, one on each line.
    fn calls(&self) -> String {
        fs::read_to_string(self.dir.join("calls")).unwrap_or_default()
    }

    /// The programs in the cache.
    fn entries(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let Ok(shards) = fs::read_dir(self.dir.join("cache/build")) else {
            return found;
        };
        for shard in shards {
            let shard = shard.expect("an entry").path();
            if shard.file_name().is_some_and(|n| n.len() == 2) {
                for entry in fs::read_dir(&shard).expect("read") {
                    found.push(entry.expect("an entry").path().join("program"));
                }
            }
        }
        found.sort();
        found
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The warnings that every build with the parts of the world prints.
fn warnings(world: &World) -> String {
    format!(
        "runcil: warning: the kit {} comes from RUNCIL_TOOLCHAIN and is not verified\n\
         runcil: warning: the pack {} comes from RUNCIL_TOOLCHAIN and is not verified\n",
        world.dir.join("kits/host").display(),
        world.dir.join("packs/host").display()
    )
}

#[test]
fn run_passes_the_arguments_and_ends_with_the_status_of_the_program() {
    let world = World::new("args");
    fs::write(world.dir.join("f.yaml"), "{}\n").expect("write");
    // Each row: the arguments of runcil, the status, and standard output.
    // The options of a program before the path come first.
    let rows: [(&[&str], i32, &str); 5] = [
        (
            &["run", "hello.rcl", "--name", "World"],
            0,
            "arg --name\narg World\n",
        ),
        (&["run", "hello.rcl"], 0, ""),
        (
            &[
                "run",
                "--verbose",
                "--events",
                "json",
                "--args-file=f.yaml",
                "--link",
                "objects",
                "--no-history",
                "--reconnect-timeout",
                "15m",
                "hello.rcl",
                "x",
            ],
            0,
            "arg --verbose\narg --events\narg json\narg --args-file=f.yaml\narg --no-history\n\
             arg --reconnect-timeout\narg 15m\narg x\n",
        ),
        (
            &["run", "hello.rcl", "--status", "7"],
            7,
            "arg --status\narg 7\n",
        ),
        (
            &["run", "hello.rcl", "--", "--offline"],
            0,
            "arg --\narg --offline\n",
        ),
    ];
    for (args, status, stdout) in rows {
        let child = world
            .command(args, &[])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start runcil");
        let pid = child.id();
        let out = child.wait_with_output().expect("wait");
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(status), "{args:?}: {stderr}");
        assert_eq!(text(&out.stdout), stdout, "{args:?}");
        // The program has the process id that runcil was started with.
        assert_eq!(
            stderr,
            format!("{}pid {pid}\n", warnings(&world)),
            "{args:?}"
        );
    }
    assert_eq!(world.calls(), "llvm-as\nlld objects\n", "one build");
    assert_eq!(world.entries().len(), 1);
}

/// A program names its source files with their digests in the record of a run
/// (tool.md, section "The lines"), so every other text is another program.
#[test]
fn the_key_changes_with_each_byte_of_a_source() {
    let world = World::new("key");
    let path = world.dir.join("key.rcl");
    // Each row: the source, and the number of builds after its run. The
    // comment of the second row has the length of the first, so no
    // position moves.
    let rows = [
        ("# first\nmessage \"Hello\"\n", 1),
        ("# other\nmessage \"Hello\"\n", 2),
        ("# other\nmessage \"Hellp\"\n", 3),
        ("# first\nmessage \"Hello\"\n", 3),
    ];
    for (source, builds) in rows {
        fs::write(&path, source).expect("write");
        let out = world.runcil(&["run", "key.rcl"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert_eq!(world.calls().matches("lld").count(), builds, "{source:?}");
    }
    assert_eq!(world.entries().len(), 3);
}

#[test]
fn twenty_runs_at_the_same_time_build_once() {
    let world = World::new("twenty");
    let children: Vec<_> = (0..20)
        .map(|i| {
            world
                .command(&["run", "hello.rcl", &i.to_string()], &[])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("start runcil")
        })
        .collect();
    for (i, child) in children.into_iter().enumerate() {
        let out = child.wait_with_output().expect("wait");
        assert_eq!(out.status.code(), Some(0), "{i}: {}", text(&out.stderr));
        assert_eq!(text(&out.stdout), format!("arg {i}\n"));
    }
    assert_eq!(world.entries().len(), 1);
    assert_eq!(world.calls(), "llvm-as\nlld objects\n");
}

#[test]
fn sigint_to_the_process_of_run_cancels_the_program() {
    let world = World::new("sigint");
    let mut child = world
        .command(&["run", "hello.rcl", "--wait"], &[])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start runcil");
    let pid = child.id();
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr"));
    let mut seen = String::new();
    loop {
        let mut line = String::new();
        if stderr.read_line(&mut line).expect("read") == 0 {
            panic!("the program did not start: {seen}");
        }
        seen.push_str(&line);
        if line == "ready\n" {
            break;
        }
    }
    assert!(seen.contains(&format!("pid {pid}\n")), "{seen}");
    let kill = Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .expect("start kill");
    assert!(kill.success());
    let status = child.wait().expect("wait");
    let mut rest = String::new();
    std::io::Read::read_to_string(&mut stderr, &mut rest).expect("read");
    assert_eq!(status.code(), Some(1), "{seen}{rest}");
    assert_eq!(rest, "canceled\n");
}

#[test]
fn build_takes_the_program_of_run_from_the_cache() {
    let world = World::new("build");
    let input = world.dir.join("hello.rcl");
    let out = world.runcil(&["run", input.to_str().expect("path")]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let cached = world.entries();
    assert_eq!(cached.len(), 1);

    let out = world.runcil(&["build", "--link", "objects", "-o", "objects", "hello.rcl"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(world.calls(), "llvm-as\nlld objects\n", "linked nothing");
    let read = |p: &Path| fs::read(p).expect("read a program");
    assert_eq!(read(&world.dir.join("objects")), read(&cached[0]));
    let mode = fs::metadata(world.dir.join("objects"))
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o755);

    let out = world.runcil(&["build", "-o", "merged", "hello.rcl"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(world.calls(), "llvm-as\nlld objects\nllvm-as\nlld merged\n");
    assert_eq!(world.entries().len(), 2);
    assert_ne!(read(&world.dir.join("merged")), read(&cached[0]));

    let out = world.runcil(&["build", "--no-cache", "-o", "again", "hello.rcl"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(world.calls().matches("lld merged").count(), 2);
    assert_eq!(
        read(&world.dir.join("again")),
        read(&world.dir.join("merged"))
    );
    assert_eq!(world.entries().len(), 2);
}

#[test]
fn no_cache_builds_into_a_work_directory_every_time() {
    let world = World::new("no-cache");
    for _ in 0..2 {
        let out = world.runcil(&["run", "--no-cache", "hello.rcl", "a"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert_eq!(text(&out.stdout), "arg a\n");
    }
    assert_eq!(
        world.calls(),
        "llvm-as\nlld objects\nllvm-as\nlld objects\n"
    );
    assert_eq!(world.entries().len(), 0);
    let work = fs::read_dir(world.dir.join("cache/build/work")).expect("read");
    assert_eq!(work.count(), 2, "the next trim removes the programs");
}

#[test]
fn an_interrupted_build_leaves_its_work_directory_only_to_the_trim() {
    let world = World::new("interrupted");
    let temp = world.dir.join("tmp");
    fs::create_dir(&temp).expect("mkdir");
    let started = world.dir.join("started");
    executable(
        &world.dir.join("kits/host/bin/llvm-as"),
        &format!(
            "#!/bin/sh\n: > '{}'\nexec /bin/sleep 60\n",
            started.display()
        ),
    );
    for args in [
        &["build", "--no-cache", "hello.rcl"][..],
        &["build", "--emit=llvm-bc", "hello.rcl"],
    ] {
        let _ = fs::remove_file(&started);
        let mut child = world
            .command(args, &[("TMPDIR", temp.to_str().expect("a path"))])
            .process_group(0)
            .spawn()
            .expect("start runcil");
        while !started.exists() {
            assert!(child.try_wait().expect("wait").is_none(), "no build");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let kill = |signal, process: &str| {
            let status = Command::new("kill").args([signal, "--", process]).status();
            assert!(status.expect("start kill").success());
        };
        // Ctrl-C goes to the whole group. If the tool ended first here,
        // runcil could still say that the build failed.
        kill("-INT", &child.id().to_string());
        assert_eq!(child.wait().expect("wait").code(), None);
        kill("-TERM", &format!("-{}", child.id()));
        assert_eq!(fs::read_dir(&temp).expect("read").count(), 0, "{args:?}");
    }

    let work = world.dir.join("cache/build/work");
    assert_eq!(fs::read_dir(&work).expect("read").count(), 2);
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
    for entry in fs::read_dir(&work).expect("read") {
        let dir = fs::File::open(entry.expect("an entry").path()).expect("open");
        dir.set_modified(old).expect("set the time");
    }
    assert_eq!(world.runcil(&["cache", "trim"]).status.code(), Some(0));
    assert_eq!(fs::read_dir(&work).expect("read").count(), 0);
}

#[test]
fn a_failed_tool_is_the_reason_before_a_bug_of_runcil() {
    let world = World::new("tool");
    executable(
        &world.dir.join("kits/host/bin/lld"),
        "#!/bin/sh\necho 'rust-lld: error: failed to open program: No space left on device' >&2\nexit 1\n",
    );
    for args in [&["run", "hello.rcl"][..], &["build", "hello.rcl"]] {
        let out = world.runcil(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        let err = text(&out.stderr);
        let mut lines = err[warnings(&world).len()..].lines();
        assert_eq!(
            lines.next(),
            Some("runcil: the build failed: lld failed (exit status: 1):"),
            "{err}"
        );
        assert_eq!(
            lines.next(),
            Some("rust-lld: error: failed to open program: No space left on device"),
            "{err}"
        );
        assert!(lines.next().is_some_and(|l| l.contains("bug")), "{err}");
    }
}

#[test]
fn a_program_that_lost_its_content_is_built_again() {
    let world = World::new("lost");
    let run = || world.runcil(&["run", "hello.rcl", "a"]);
    assert_eq!(text(&run().stdout), "arg a\n");
    let program = world.entries().remove(0);
    let whole = fs::read(&program).expect("read");
    // The program of an entry is read-only.
    let damage = |content: &[u8]| {
        fs::remove_file(&program).expect("remove");
        executable(&program, &text(content));
    };
    for damaged in [&b""[..], &whole[..whole.len() / 2]] {
        damage(damaged);
        let out = run();
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert_eq!(text(&out.stdout), "arg a\n");

        damage(damaged);
        let out = world.runcil(&["build", "--link=objects", "-o", "copy", "hello.rcl"]);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        assert_eq!(fs::read(world.dir.join("copy")).expect("read"), whole);
    }
}

#[test]
fn a_clean_of_the_cache_disturbs_no_run_and_no_build() {
    let world = World::new("clean");
    // macOS kills a program, or never starts it, if its file goes away
    // while it starts for the first time. A script would not show it, so the
    // program is a copy of runcil.
    executable(
        &world.dir.join("kits/host/bin/lld"),
        &format!(
            "#!/bin/sh\n/bin/cp '{}' program\n",
            env!("CARGO_BIN_EXE_runcil")
        ),
    );
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let cleaner = scope.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let out = world.runcil(&["cache", "clean"]);
                assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
            }
        });
        let runs: Vec<_> = (0..4)
            .map(|_| {
                let build = world.runcil(&["build", "--link=objects", "-o", "copy", "hello.rcl"]);
                (build, world.runcil(&["run", "hello.rcl", "version"]))
            })
            .collect();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        cleaner.join().expect("clean");
        for (build, run) in runs {
            assert_eq!(build.status.code(), Some(0), "{}", text(&build.stderr));
            assert_eq!(run.status.code(), Some(0), "{:?}", run.status);
            assert!(text(&run.stdout).starts_with("runcil "));
        }
    });
}

#[test]
fn a_cache_directory_that_others_can_write_is_used_by_no_command() {
    let world = World::new("shared-cache");
    for shared in ["cache", "cache/build", "cache/toolchain"] {
        let dir = world.dir.join(shared);
        fs::create_dir_all(&dir).expect("mkdir");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).expect("chmod");
        for args in [
            &["run", "hello.rcl"][..],
            &["run", "--no-cache", "hello.rcl"],
            &["build", "hello.rcl"],
            &["build", "--no-cache", "hello.rcl"],
            &["build", "--emit=llvm-bc", "hello.rcl"],
            &["build", "--emit=llvm-ir", "hello.rcl"],
            &["licenses"],
            &["toolchain", "list"],
            &["toolchain", "verify"],
            &["cache", "trim"],
        ] {
            let out = world.runcil(args);
            let err = text(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{args:?}: {err}");
            let start = format!("runcil: {}: other users can write", dir.display());
            assert!(err.starts_with(&start), "{args:?}: {err}");
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).expect("chmod");
    }
    assert_eq!(world.calls(), "");
}

#[test]
fn a_manifest_that_others_can_write_is_refused_before_its_commands_run() {
    let world = World::new("shared-manifest");
    let shared = world.dir.join("shared");
    fs::create_dir_all(shared.join("me")).expect("mkdir");
    fs::write(
        shared.join("me/app.rcl"),
        "secret token: string\n\nexec \"true\":\n    env:\n        TOKEN: token\n",
    )
    .expect("write");
    let manifest = shared.join("runcil.yaml");
    let ran = world.dir.join("ran");
    let chmod = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    };
    let text_of = format!(
        "language: 1\nsecrets:\n  token:\n    command: [\"touch\", \"{}\"]\n",
        ran.display()
    );
    let refused = |reason: &str| {
        for args in [
            &["run", "shared/me/app.rcl"][..],
            &["run", "--project-root=shared", "shared/me/app.rcl"],
            &["build", "--emit=plan", "shared/me/app.rcl"],
            &["test", "shared/me/app.rcl"],
        ] {
            let out = world.runcil(args);
            let err = text(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
            let start = format!("runcil: shared/runcil.yaml: {reason}, and a manifest");
            assert!(err.starts_with(&start), "{args:?}: {err}");
            assert_eq!(err.lines().count(), 1, "{err}");
        }
        // These run nothing, so they read every project.
        for command in ["check", "lint"] {
            let out = world.runcil(&[command, "shared/me/app.rcl"]);
            assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        }
        assert!(!ran.exists() && world.calls().is_empty());
    };

    fs::write(&manifest, &text_of).expect("write");
    chmod(&manifest, 0o644);
    chmod(&shared, 0o777);
    refused("other users can write its directory");
    chmod(&shared, 0o755);
    chmod(&manifest, 0o646);
    refused("other users can write it");

    // A link hides nothing.
    let elsewhere = world.dir.join("elsewhere");
    fs::create_dir(&elsewhere).expect("mkdir");
    fs::write(elsewhere.join("m.yaml"), &text_of).expect("write");
    chmod(&elsewhere.join("m.yaml"), 0o644);
    chmod(&elsewhere, 0o777);
    fs::remove_file(&manifest).expect("remove");
    std::os::unix::fs::symlink("../elsewhere/m.yaml", &manifest).expect("link");
    refused("other users can write its directory");

    // On many Linux systems each user has a group of the same name, and
    // that group can write every new file.
    chmod(&elsewhere, 0o755);
    chmod(&elsewhere.join("m.yaml"), 0o664);
    let id = |option: &str| {
        let out = Command::new("id")
            .args([option])
            .output()
            .expect("start id");
        (text(&out.stdout), text(&out.stderr))
    };
    if id("-gn") != id("-un") {
        refused("other users can write it");
    }

    chmod(&elsewhere.join("m.yaml"), 0o644);
    let out = world.runcil(&["run", "shared/me/app.rcl"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(ran.exists());
}

#[test]
fn cache_commands() {
    let world = World::new("commands");
    let out = world.runcil(&["run", "hello.rcl"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let dir = format!("{}\n", world.dir.join("cache").display());
    // Each row: the arguments, the status, standard output, the number of
    // entries afterwards, and the start of standard error.
    let rows: [(&[&str], i32, &str, usize, &str); 6] = [
        (&["cache", "dir"], 0, &dir, 1, ""),
        (&["cache", "trim"], 0, "", 1, ""),
        (&["cache"], 2, "", 1, "runcil: cache needs a command\n"),
        (
            &["cache", "drop"],
            2,
            "",
            1,
            "runcil: unknown command cache drop\n",
        ),
        (
            &["cache", "clean", "now"],
            2,
            "",
            1,
            "runcil: unknown argument \"now\" of cache clean\n",
        ),
        (&["cache", "clean"], 0, "", 0, ""),
    ];
    for (args, status, stdout, entries, stderr) in rows {
        let out = world.runcil(args);
        assert_eq!(out.status.code(), Some(status), "{args:?}");
        assert_eq!(text(&out.stdout), stdout, "{args:?}");
        assert!(text(&out.stderr).starts_with(stderr), "{args:?}");
        assert_eq!(world.entries().len(), entries, "{args:?}");
    }
}

/// A row of [`run_fails_before_the_program_starts`]: the arguments, the
/// variables, the status and the start of standard error.
type FailRow<'a> = (&'a [&'a str], Vec<(&'a str, &'a str)>, i32, String);

#[test]
fn run_fails_before_the_program_starts() {
    let world = World::new("fails");
    let open = world.dir.join("open");
    fs::create_dir_all(&open).expect("mkdir");
    fs::set_permissions(&open, fs::Permissions::from_mode(0o777)).expect("chmod");
    let open = open.display().to_string();
    let packs = world.dir.join("packs").display().to_string();
    // The kit is missing. What runcil says then depends on the lock that it
    // was built with, which `cargo xtask lock --from` can change: a lock
    // with archives names the archives to install, a lock without archives
    // names RUNCIL_TOOLCHAIN. The library gives the expected message.
    let no_kit = rcl_toolchain::Toolchain {
        lock: rcl_toolchain::Lock::parse(rcl_toolchain::LOCK).expect("the lock of this runcil"),
        development: vec![world.dir.join("packs")],
        release: None,
        cache: world.dir.join("cache/toolchain"),
        offline: true,
        network: rcl_toolchain::Network::default(),
    }
    .resolve(rcl_toolchain::Target::host().expect("the host"))
    .expect_err("no kit");
    // Each row: the arguments, the variables, the status and the start of
    // standard error. Standard output stays empty, and nothing is built.
    let rows: Vec<FailRow> = vec![
        (
            &["run"],
            vec![],
            2,
            "runcil: run needs the path of a scenario\n".to_owned(),
        ),
        (
            &["run", "--fast", "hello.rcl"],
            vec![],
            2,
            "runcil: unknown option \"--fast\" of run\n".to_owned(),
        ),
        (
            &["run", "--link=fast", "hello.rcl"],
            vec![],
            2,
            "runcil: --link fast: the mode is merged or objects\n".to_owned(),
        ),
        (
            &["run", "--events"],
            vec![],
            2,
            "runcil: --events needs a value\n".to_owned(),
        ),
        (
            &["run", "hello.rcl"],
            vec![("RUNCIL_LINK", "fast")],
            2,
            "runcil: RUNCIL_LINK=fast: the mode is merged or objects\n".to_owned(),
        ),
        (
            &["run", "hello.rcl"],
            vec![("RUNCIL_CACHE_SIZE", "1 GiB")],
            2,
            "runcil: RUNCIL_CACHE_SIZE=1 GiB: a size is digits".to_owned(),
        ),
        (
            &["run", "missing.rcl"],
            vec![],
            2,
            "runcil: missing.rcl: No such file or directory".to_owned(),
        ),
        (
            &["run", "syntax.rcl"],
            vec![],
            3,
            "syntax.rcl:1:9: error RCL1004:".to_owned(),
        ),
        (
            &["run", "hello.rcl"],
            vec![("RUNCIL_CACHE", &open)],
            1,
            format!("runcil: {open}: other users can write the cache directory"),
        ),
        (
            &["run", "--offline", "hello.rcl"],
            vec![("RUNCIL_TOOLCHAIN", &packs)],
            1,
            format!("runcil: {}", no_kit.0.lines().next().unwrap_or_default()),
        ),
    ];
    for (args, env, status, stderr) in rows {
        let out = world.runcil_with(args, &env);
        let got = text(&out.stderr);
        assert_eq!(out.status.code(), Some(status), "{args:?}: {got}");
        assert_eq!(text(&out.stdout), "", "{args:?}");
        assert!(got.starts_with(&stderr), "{args:?}: {got}");
    }
    assert_eq!(world.calls(), "");
}

#[test]
fn help_and_version_before_the_path_belong_to_runcil() {
    let world = World::new("help");
    for (args, start) in [
        (&["run", "--help"][..], "usage: runcil run"),
        (
            &["run", "--no-cache", "-h", "hello.rcl"],
            "usage: runcil run",
        ),
        (&["run", "--version", "hello.rcl"], "runcil "),
    ] {
        let out = world.runcil(args);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert!(text(&out.stdout).starts_with(start), "{args:?}");
        assert_eq!(text(&out.stderr), "", "{args:?}");
    }
    assert_eq!(world.calls(), "");
}
