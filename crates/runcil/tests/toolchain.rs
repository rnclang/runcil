//! Tests of `runcil toolchain`: they start the binary and compare its
//! output and exit status.
//!
//! The binary has the lock that it was built with, which `cargo xtask lock
//! --from` can change. The expected output follows that lock: what a lock
//! without archives gives is checked when the lock has none, and the
//! library tests of `rcl-toolchain` check it with a lock of their own.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A directory for one test, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("runcil-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create the directory of the test");
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs `runcil` with a cache in `cache` and the variables `vars`.
fn runcil(args: &[&str], cache: &Path, vars: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_runcil"));
    cmd.args(args)
        .env("RUNCIL_CACHE", cache)
        .env_remove("RUNCIL_TOOLCHAIN")
        .env_remove("RUNCIL_OFFLINE");
    for (k, v) in vars {
        cmd.env(k, v);
    }
    cmd.output().expect("start runcil")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The columns of a line of `toolchain list`: the kind, the target or
/// host and the source, which hold no space, then the place, which can.
fn columns(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = line;
    for _ in 0..3 {
        rest = rest.trim_start();
        let end = rest.find(' ').unwrap_or(rest.len());
        out.push(&rest[..end]);
        rest = &rest[end..];
    }
    out.push(rest.trim_start());
    out
}

/// The lock that the binary was built with.
fn lock() -> rcl_toolchain::Lock {
    rcl_toolchain::Lock::parse(rcl_toolchain::LOCK).expect("the lock of this runcil")
}

/// The target of this machine, as `runcil` names it, and the Rust target
/// of its pack and the host of its kit.
fn host() -> (&'static str, &'static str, &'static str) {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => (
            "darwin/arm64",
            "aarch64-apple-darwin",
            "aarch64-apple-darwin",
        ),
        ("macos", "x86_64") => ("darwin/amd64", "x86_64-apple-darwin", "x86_64-apple-darwin"),
        ("linux", "aarch64") => (
            "linux/arm64",
            "aarch64-unknown-linux-musl",
            "aarch64-unknown-linux-gnu",
        ),
        ("linux", "x86_64") => (
            "linux/amd64",
            "x86_64-unknown-linux-musl",
            "x86_64-unknown-linux-gnu",
        ),
        other => panic!("no toolchain for {other:?}"),
    }
}

#[test]
fn list_finds_a_pack_and_a_kit_in_two_directories_and_warns() {
    // Cover a plain path and a path with a space in the place column.
    let temp = Temp::new("list");
    let spaced = Temp::new("list dir");
    let (target, rust, kit_host) = host();
    let packs = spaced.0.join("packs");
    let kits = temp.0.join("kits");
    let pack = packs.join("pack-of-host");
    let kit = kits.join("kit-of-host");
    fs::create_dir_all(&pack).expect("mkdir");
    fs::create_dir_all(&kit).expect("mkdir");
    fs::write(
        pack.join("pack.json"),
        format!(r#"{{"target": "{rust}", "llvm": "23.1.5", "files": {{}}}}"#),
    )
    .expect("write");
    fs::write(
        kit.join("kit.json"),
        format!(r#"{{"host": "{kit_host}", "llvm": "23.1.5", "programs": {{}}, "files": {{}}}}"#),
    )
    .expect("write");
    let dirs = format!("{}:{}", packs.display(), kits.display());
    let vars = [("RUNCIL_TOOLCHAIN", dirs.as_str())];

    let out = runcil(&["toolchain", "list"], &temp.0.join("cache"), &vars);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    let lines: Vec<Vec<&str>> = stdout.lines().map(columns).collect();
    let pack_dir = pack.display().to_string();
    let kit_dir = kit.display().to_string();
    assert_eq!(
        lines[..2],
        [
            vec!["pack", target, "RUNCIL_TOOLCHAIN", pack_dir.as_str()],
            vec!["kit", kit_host, "RUNCIL_TOOLCHAIN", kit_dir.as_str()],
        ]
    );
    // Then each archive of the lock, which the new cache does not have.
    let lock = lock();
    let missing: Vec<(&str, &str, String)> = lines[2..]
        .iter()
        .map(|l| (l[0], l[2], l[3].to_owned()))
        .collect();
    let expected: Vec<(&str, &str, String)> = lock
        .archives
        .iter()
        .map(|a| (a.kind.as_str(), "missing", lock.url(a)))
        .collect();
    assert_eq!(missing, expected);
    let stderr = text(&out.stderr);
    assert_eq!(
        stderr,
        format!(
            "runcil: warning: the pack {pack_dir} comes from RUNCIL_TOOLCHAIN and is not verified\n\
             runcil: warning: the kit {kit_dir} comes from RUNCIL_TOOLCHAIN and is not verified\n"
        )
    );

    let out = runcil(&["toolchain", "verify"], &temp.0.join("cache"), &vars);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(
        text(&out.stdout),
        format!("ok pack {target} {pack_dir}\nok kit {kit_host} {kit_dir}\n")
    );
}

#[test]
fn commands_without_a_released_toolchain() {
    let temp = Temp::new("empty");
    let cache = temp.0.join("cache");
    // Each row: the arguments, the exit status, and a part of standard
    // error.
    let mut rows: Vec<(&[&str], i32, &str)> = vec![
        (&["toolchain", "verify"], 0, "no part is present"),
        (
            &["toolchain", "fetch", "--target", "plan9/arm"],
            2,
            "unknown target",
        ),
        (
            &["toolchain", "fetch", "--all", "--target", "linux/amd64"],
            2,
            "not both",
        ),
        (&["toolchain", "install"], 2, "needs one archive or more"),
    ];
    if lock().archives.is_empty() {
        rows.extend([
            (
                &["toolchain", "fetch", "--offline"][..],
                1,
                "has no released toolchain",
            ),
            (&["toolchain", "list"][..], 0, "names none"),
        ]);
    }
    for (args, status, message) in rows {
        let out = runcil(args, &cache, &[]);
        let stderr = text(&out.stderr);
        assert_eq!(out.status.code(), Some(status), "{args:?}: {stderr}");
        assert!(stderr.contains(message), "{args:?}: {stderr}");
        assert_eq!(text(&out.stdout), "", "{args:?}");
    }
}

#[test]
fn install_refuses_an_archive_that_the_lock_does_not_name() {
    let temp = Temp::new("install");
    // No lock names an archive of this name.
    let file = temp.0.join("pack-of-no-target.tar.zst");
    fs::write(&file, b"not an archive of the lock").expect("write");
    let out = runcil(
        &["toolchain", "install", &file.display().to_string()],
        &temp.0.join("cache"),
        &[],
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("toolchain.lock of this runcil does not name it"),
        "{stderr}"
    );
    assert!(
        !temp
            .0
            .join("cache/toolchain")
            .read_dir()
            .is_ok_and(|mut d| { d.any(|e| e.is_ok_and(|e| e.file_name() != "tmp")) })
    );
}

#[test]
fn licenses_prints_the_license_files_of_the_pack() {
    let temp = Temp::new("licenses");
    let packs = temp.0.join("packs");
    let (target, rust, _) = host();
    // The names of the files in pack.json, the status, standard output and
    // the end of standard error.
    let rows: [(&[&str], i32, &str, &str); 2] = [
        (
            &["licenses/crates/ring/LICENSE", "licenses/LICENSE", "rt.bc"],
            0,
            "==> LICENSE <==\n\ntext of licenses/LICENSE\n\n\
             ==> crates/ring/LICENSE <==\n\ntext of licenses/crates/ring/LICENSE\n\n",
            " is not verified\n",
        ),
        (&["rt.bc"], 1, "", " has no license files\n"),
    ];
    for (files, status, stdout, stderr) in rows {
        let pack = packs.join("pack-of-host");
        let mut entries = Vec::new();
        for file in files {
            let path = pack.join(file);
            fs::create_dir_all(path.parent().expect("a directory")).expect("mkdir");
            fs::write(&path, format!("text of {file}")).expect("write");
            entries.push(format!(r#""{file}": """#));
        }
        fs::write(
            pack.join("pack.json"),
            format!(
                r#"{{"target": "{rust}", "llvm": "23.1.5", "files": {{{}}}}}"#,
                entries.join(", ")
            ),
        )
        .expect("write");
        let dir = packs.display().to_string();
        let vars = [("RUNCIL_TOOLCHAIN", dir.as_str())];
        let option = format!("--target={target}");
        for args in [
            &["licenses"][..],
            &["licenses", "--target", target],
            &["licenses", &option],
        ] {
            let out = runcil(args, &temp.0.join("cache"), &vars);
            let err = text(&out.stderr);
            assert_eq!(out.status.code(), Some(status), "{args:?}: {err}");
            assert_eq!(text(&out.stdout), stdout, "{args:?}");
            assert!(err.ends_with(stderr), "{args:?}: {err}");
        }
    }
}

#[test]
fn verify_goes_on_after_a_part_that_it_cannot_read() {
    let temp = Temp::new("each");
    let parts = temp.0.join("parts");
    let write = |file: &str, text: &str| {
        let file = parts.join(file);
        fs::create_dir_all(file.parent().expect("a directory")).expect("mkdir");
        fs::write(file, text).expect("write");
    };
    let kit = r#"{"host": "x86_64-unknown-linux-gnu", "llvm": "23.1.5",
        "programs": {"lld": "lld"}, "files": {}}"#;
    write("a/pack.json", "damaged");
    write("b/kit.json", kit);
    write("b/lld", "#!/bin/sh\n");
    write(
        "c/pack.json",
        r#"{"target": "aarch64-unknown-linux-musl", "llvm": "23.1.5", "files": {}}"#,
    );
    let vars = [("RUNCIL_TOOLCHAIN", parts.to_str().expect("UTF-8"))];
    let out = runcil(&["toolchain", "verify"], &temp.0.join("cache"), &vars);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    let dir = parts.display();
    assert_eq!(
        text(&out.stdout),
        format!(
            "failed pack unknown {dir}/a\n  \
             {dir}/a/pack.json: expected value at line 1 column 1\n\
             failed kit x86_64-unknown-linux-gnu {dir}/b\n  \
             {dir}/b/lld: the program lld cannot be executed: \
             Permission denied (os error 13)\n\
             ok pack linux/arm64 {dir}/c\n"
        )
    );
    assert_eq!(
        text(&out.stderr),
        "runcil: Build the part of RUNCIL_TOOLCHAIN again\n"
    );
}

#[test]
fn verify_names_the_way_out_and_clean_removes_an_old_part() {
    let temp = Temp::new("clean");
    let cache = temp.0.join("cache");
    let part = cache.join("toolchain").join("0".repeat(64));
    fs::create_dir_all(&part).expect("mkdir");
    fs::write(
        part.join("pack.json"),
        r#"{"target": "aarch64-unknown-linux-musl", "llvm": "23.1.5", "files": {"rt.a": "00"}}"#,
    )
    .expect("write");
    fs::write(part.join("rt.a"), "damaged").expect("write");

    let out = runcil(&["toolchain", "verify"], &cache, &[]);
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(text(&out.stdout).starts_with("failed pack linux/arm64 "));
    assert_eq!(
        text(&out.stderr),
        "runcil: This runcil does not use the part; `runcil toolchain clean` removes it\n"
    );

    // The parts are no part of the build cache.
    let out = runcil(&["cache", "clean"], &cache, &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(part.is_dir());

    let out = runcil(&["toolchain", "clean"], &cache, &[]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), format!("removed {}\n", part.display()));
    assert!(!part.exists());
    let out = runcil(&["toolchain", "clean", "--all"], &cache, &[]);
    assert_eq!(
        (out.status.code(), text(&out.stdout)),
        (Some(0), String::new())
    );
}
