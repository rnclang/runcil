//! Tests of `runcil toolchain`: they start the binary and compare its
//! output and exit status.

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
    let temp = Temp::new("list");
    let (target, rust, kit_host) = host();
    let pack = temp.0.join("packs/pack-of-host");
    let kit = temp.0.join("kits/kit-of-host");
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
    let dirs = format!(
        "{}:{}",
        temp.0.join("packs").display(),
        temp.0.join("kits").display()
    );
    let vars = [("RUNCIL_TOOLCHAIN", dirs.as_str())];

    let out = runcil(&["toolchain", "list"], &temp.0.join("cache"), &vars);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    let lines: Vec<Vec<&str>> = stdout
        .lines()
        .map(|l| l.split_whitespace().collect())
        .collect();
    let pack_dir = pack.display().to_string();
    let kit_dir = kit.display().to_string();
    assert_eq!(
        lines,
        [
            vec!["pack", target, "RUNCIL_TOOLCHAIN", pack_dir.as_str()],
            vec!["kit", kit_host, "RUNCIL_TOOLCHAIN", kit_dir.as_str()],
        ]
    );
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
    let rows: [(&[&str], i32, &str); 6] = [
        (
            &["toolchain", "fetch", "--offline"],
            1,
            "has no released toolchain",
        ),
        (&["toolchain", "list"], 0, "names none"),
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
    let file = temp.0.join("pack-linux-amd64.tar.zst");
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
