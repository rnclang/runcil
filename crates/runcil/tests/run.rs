//! Tests of `runcil run`, of `runcil cache` and of the build cache that
//! `run` and `build` share.
//!
//! The program of a scenario is the shell script of `world::PROGRAM`: it
//! prints each argument on standard output and its process id on standard
//! error, ends with the status that `--status` gives, and with `--wait` waits
//! until `SIGINT` makes it end with 1.

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

mod world;

use world::{World, executable, text};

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
fn a_scenario_does_not_inherit_vault_login_variables() {
    let world = World::new("vault-env");
    let script = r#"#!/bin/sh
test -z "${VAULT_TOKEN+x}${VAULT_SECRET_ID+x}" || exit 11
test "$VAULT_NAMESPACE" = test-space || exit 12
echo ready
"#;
    fs::write(world.dir.join("program.sh"), script).unwrap();
    let env = [
        ("VAULT_TOKEN", "test-token"),
        ("VAULT_SECRET_ID", "test-id"),
        ("VAULT_NAMESPACE", "test-space"),
    ];
    for args in [
        &["run", "hello.rcl"][..],
        &["run", "hello.rcl"],
        &["run", "--no-cache", "hello.rcl"],
    ] {
        let out = world.runcil_with(args, &env);
        assert_eq!(out.status.code(), Some(0), "{args:?}");
        assert_eq!(text(&out.stdout), "ready\n");
    }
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
                "--otlp",
                "--reconnect-timeout",
                "15m",
                "--run-handlers",
                "restart",
                "--run-label=commit=abc",
                "hello.rcl",
                "x",
            ],
            0,
            "arg --verbose\narg --events\narg json\narg --args-file=f.yaml\narg --no-history\narg --otlp\n\
             arg --reconnect-timeout\narg 15m\narg --run-handlers\narg restart\n\
             arg --run-label=commit=abc\narg x\n",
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
fn a_library_stands_next_to_its_header() {
    let world = World::new("library");
    let linux = cfg!(target_os = "linux");
    // The pack of the world is the one for programs.
    let library = |args: &[&'static str]| {
        let mut all = vec!["build", "--emit", "library"];
        if linux {
            all.push("--libc=musl");
        }
        all.extend(args);
        let out = world.runcil(&all);
        (out.status.code().expect("a status"), text(&out.stderr))
    };
    let read = |name: &str| fs::read_to_string(world.dir.join(name)).expect("read");

    assert_eq!(library(&["hello.rcl"]).0, 0);
    let file = if linux {
        "libhello.so"
    } else {
        "libhello.dylib"
    };
    assert!(world.dir.join(file).exists());
    assert!(read("hello.h").contains("\nconst runcil_library *hello_library(void);\n"));
    assert_eq!(library(&["-o", "one.so", "hello.rcl"]).0, 0);
    // A header of runcil can be replaced.
    assert_eq!(library(&["-o", "one.so", "hello.rcl"]).0, 0);
    assert!(read("one.h").contains("*one_library(void)"));
    let one = "llvm-as\nlld library one_library:one.so\n";
    assert_eq!(
        world.calls(),
        format!("llvm-as\nlld library hello_library:{file}\n{one}{one}")
    );
    assert_eq!(world.entries().len(), 0, "the cache holds programs");

    // Each row: the arguments and the message. Nothing is built.
    fs::write(world.dir.join("mine.h"), "int mine;\n").expect("write");
    fs::write(world.dir.join("my-site.rcl"), "message \"x\"\n").expect("write");
    let rows: [(&[&str], &str); 6] = [
        (
            &["-o", "libmine.so", "hello.rcl"],
            "mine.h: the header of the library would replace this file, which runcil did not write",
        ),
        (
            &["my-site.rcl"],
            "the library has the name \"my-site\", which is no identifier of C",
        ),
        (
            &["-o", "runcil.so", "hello.rcl"],
            "\"runcil\", which the header uses itself",
        ),
        (
            &["-o", "x.h", "hello.rcl"],
            "x.h: the library and its header are the same file",
        ),
        (
            &["--link=merged", "hello.rcl"],
            "--link is for a program: a library has one link mode",
        ),
        (
            &["--manifest=m", "hello.rcl"],
            "--manifest describes a program, so it needs --emit bin",
        ),
    ];
    for (args, message) in rows {
        let (status, error) = library(args);
        assert_eq!(status, 2, "{args:?}: {error}");
        assert!(error.contains(message), "{args:?}: {error}");
    }
    assert_eq!(read("mine.h"), "int mine;\n");
    assert_eq!(world.calls().matches("lld").count(), 3);

    let rows: [(&[&str], &str); 4] = [
        (
            &["build", "--libc=musl", "hello.rcl"],
            "so it needs --emit library",
        ),
        (
            &["build", "--emit=library", "--libc=uclibc", "hello.rcl"],
            "--libc uclibc: the C library is glibc or musl",
        ),
        (
            &[
                "toolchain",
                "fetch",
                "--target",
                "darwin/arm64",
                "--libc",
                "musl",
            ],
            "--libc is for Linux, and the target is darwin/arm64",
        ),
        (
            &["toolchain", "fetch", "--all", "--libc", "glibc"],
            "toolchain fetch takes --all, or --target and --libc, not both",
        ),
    ];
    for (args, message) in rows {
        let out = world.runcil(args);
        let error = text(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {error}");
        assert!(error.contains(message), "{args:?}: {error}");
    }
}

#[test]
fn a_manifest_of_a_build_describes_its_program() {
    use sha2::{Digest, Sha256};
    let world = World::new("manifest");
    let digest = |path: &Path| {
        Sha256::digest(fs::read(path).expect("read"))
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let build = |output: &str, more: &[&str]| {
        let manifest = format!("{output}.json");
        let mut args = vec!["build", "-o", output, "--manifest", &manifest];
        args.extend(more);
        args.push("hello.rcl");
        let out = world.runcil(&args);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        fs::read_to_string(world.dir.join(manifest)).expect("read the manifest")
    };
    let first = build("one", &[]);
    let program = world.dir.join("one");
    let value: serde_json::Value = serde_json::from_str(&first).expect("JSON");
    let want = serde_json::json!({
        "version": 1,
        "program": {
            "sha256": digest(&program),
            "size": fs::metadata(&program).expect("metadata").len(),
        },
        "target": rcl_toolchain::Target::host().expect("a host").name(),
        "link": "merged",
        "tool": format!("runcil {}", env!("CARGO_PKG_VERSION")),
        "language": 1,
        "pack": digest(&world.dir.join("packs/host/pack.json")),
        "verified": false,
        "entry": "hello.rcl",
        "files": {"hello.rcl": digest(&world.dir.join("hello.rcl"))},
    });
    assert_eq!(value, want);

    // A program of the cache is not taken: nobody knows whether it is from
    // the files that the manifest vouches for.
    let out = world.runcil(&["build", "-o", "cached", "hello.rcl"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let [cached] = &world.entries()[..] else {
        panic!("{:?}", world.entries());
    };
    let old = fs::read_to_string(cached).expect("read");
    let other = old.replace("arg", "gra");
    assert_ne!(other, old);
    fs::remove_file(cached).expect("remove");
    executable(cached, &other);
    assert_eq!(build("two", &[]), first);
    assert_eq!(build("three", &["--no-cache"]), first);
    assert_ne!(build("objects", &["--link=objects"]), first);
    let pack = world.dir.join("packs/host/pack.json");
    let old = fs::read_to_string(&pack).expect("read");
    fs::write(&pack, old + "\n").expect("write");
    let packed = build("pack", &[]);
    assert_ne!(packed, first);
    let source = world.dir.join("hello.rcl");
    let old = fs::read_to_string(&source).expect("read");
    fs::write(&source, old + "\n").expect("write");
    assert_ne!(build("source", &[]), packed);

    // Each row: the arguments, the status and the message.
    for (args, status, message) in [
        (
            &["build", "-o", "same", "--manifest=./same", "hello.rcl"][..],
            2,
            "runcil: ./same: the program and its manifest are the same file",
        ),
        (
            &["build", "-o", "x", "--manifest", "hello.rcl", "hello.rcl"],
            2,
            "runcil: hello.rcl: input and output are the same file",
        ),
        (
            &["build", "-o", "x", "--manifest", "RUNCIL.yaml", "hello.rcl"],
            2,
            "runcil: RUNCIL.yaml: runcil.yaml is a file of the project",
        ),
        (
            &["build", "--emit=llvm-ir", "--manifest=m", "hello.rcl"],
            2,
            "runcil: --manifest describes a program, so it needs --emit bin",
        ),
    ] {
        let out = world.runcil(args);
        let error = text(&out.stderr);
        assert_eq!(out.status.code(), Some(status), "{error}");
        assert!(error.contains(message), "{error}");
    }
    assert!(!world.dir.join("same").exists());

    // A pack whose file differs from its digest gives no manifest.
    let old = fs::read_to_string(&pack).expect("read");
    let files = format!(r#""files": {{"rt.bc": "{}"}}"#, "0".repeat(64));
    fs::write(&pack, old.replace(r#""files": {}"#, &files)).expect("write");
    fs::write(world.dir.join("packs/host/rt.bc"), "x").expect("write");
    let out = world.runcil(&["build", "-o", "damaged", "--manifest=m", "hello.rcl"]);
    let error = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{error}");
    assert!(error.contains("the toolchain is damaged"), "{error}");
    assert!(!world.dir.join("damaged").exists());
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

// An exec closes the entry lock before the macOS loader finishes with the
// path. Keep the process alive while a cleanup and a rebuild take place.
#[cfg(target_os = "macos")]
#[test]
fn the_launch_path_stays_until_the_process_exits() {
    let world = World::new("launch-path");
    let script = world.dir.join("program.sh");
    fs::write(&script, "#!/bin/sh\necho \"$0\"\nread -r line || :\n").unwrap();
    let mut child = world
        .command(&["run", "hello.rcl"], &[])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut path = String::new();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    assert!(reader.read_line(&mut path).unwrap() > 0);
    let path = Path::new(path.trim_end());
    let first = fs::read(path).unwrap();
    let entries = world.entries();
    assert_eq!(entries.len(), 1);
    assert_ne!(path.file_name(), entries[0].file_name());
    assert_eq!(fs::read(&entries[0]).unwrap(), first);
    let clean = || assert!(world.runcil(&["cache", "clean"]).status.success());
    clean();
    assert!(world.entries().is_empty());
    let after_clean = fs::read(path);
    // Even a trim that thinks the directory is old must keep this path.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
    let work =
        fs::File::open(path.parent().unwrap()).expect("cleanup removed the launch directory");
    work.set_modified(old).unwrap();
    drop(work);
    assert!(world.runcil(&["cache", "trim"]).status.success());
    fs::write(script, "#!/bin/sh\necho replacement\n").unwrap();
    let run = world.runcil(&["run", "hello.rcl"]);
    assert_eq!(text(&run.stdout), "replacement\n");
    let after_rebuild = fs::read(path);
    assert!(child.wait().unwrap().success());
    assert_eq!(after_clean.expect("cleanup removed the launch path"), first);
    assert_eq!(
        after_rebuild.expect("rebuild removed the launch path"),
        first
    );
    clean();
    assert!(!path.exists());
    assert!(world.entries().is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn another_run_and_a_trim_reap_only_finished_launches() {
    let world = World::new("reap");
    fs::write(world.dir.join("program.sh"), "#!/bin/sh\necho \"$0\"\n").unwrap();
    let run = |args: &[&str]| {
        let out = world.runcil(args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        std::path::PathBuf::from(text(&out.stdout).trim_end())
    };
    let work = run(&["run", "--no-cache", "hello.rcl"]);
    let first = run(&["run", "hello.rcl"]);
    assert!(first.is_file());
    let second = run(&["run", "hello.rcl"]);
    assert!(!first.exists());
    assert!(second.is_file());
    assert!(world.runcil(&["cache", "trim"]).status.success());
    assert!(!second.exists());
    assert!(work.is_file());
    assert_eq!(world.entries().len(), 1);
    assert!(world.entries()[0].is_file());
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
    fs::write(world.dir.join("program"), "\x7fELF").expect("write");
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
            &["run", "./program"],
            vec![],
            2,
            "runcil: ./program cannot be started: Permission denied".to_owned(),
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
