//! A world for tests of commands that build and run programs.
//!
//! A kit of shell scripts stands in for `llvm-as` and `lld`, so the tests
//! need no LLVM. Each script writes its name into a file, so a test can
//! count the builds. `lld` writes a shell script as the program: that of the
//! file `program.sh`.
#![allow(dead_code)] // Each test program uses a part of it.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A directory with a counting kit, a pack, sources and a cache, removed
/// at the end.
pub struct World {
    pub dir: PathBuf,
}

/// The program that the counting `lld` writes. `MODE` is replaced by the
/// link mode, so the two modes give different programs.
pub const PROGRAM: &str = r#"#!/bin/sh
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
pub fn host() -> (&'static str, &'static str) {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => ("aarch64-apple-darwin", "aarch64-apple-darwin"),
        ("macos", "x86_64") => ("x86_64-apple-darwin", "x86_64-apple-darwin"),
        ("linux", "aarch64") => ("aarch64-unknown-linux-musl", "aarch64-unknown-linux-gnu"),
        ("linux", "x86_64") => ("x86_64-unknown-linux-musl", "x86_64-unknown-linux-gnu"),
        other => panic!("no toolchain for {other:?}"),
    }
}

/// Writes a script. Another process does it: a test in another thread can start
/// a process at any moment, which inherits the open files of this one, and
/// Linux does not start a program that is open for writing.
pub fn executable(path: &Path, text: &str) {
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .expect("start sh");
    let mut input = writer.stdin.take().expect("a pipe");
    input.write_all(text.as_bytes()).expect("write a script");
    drop(input);
    assert!(writer.wait().expect("wait for sh").success());
}

impl World {
    pub fn new(name: &str) -> World {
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
    "objects": ["{{input}}", "{{pack}}/rt.a", "-o", "{{output}}"],
    "library": ["{{input}}", "--export={{symbol}}:{{name}}", "-o", "{{output}}"]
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
    --export=*) mode="library ${{arg#*=}}" ;;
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
    pub fn toolchain(&self) -> String {
        format!(
            "{}:{}",
            self.dir.join("packs").display(),
            self.dir.join("kits").display()
        )
    }

    /// `runcil` with `args` in the directory of the world, with its kit,
    /// its pack and its cache, and the variables `env`.
    pub fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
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

    pub fn runcil(&self, args: &[&str]) -> Output {
        self.runcil_with(args, &[])
    }

    pub fn runcil_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.command(args, env).output().expect("start runcil")
    }

    /// The calls of the tools so far, one on each line.
    pub fn calls(&self) -> String {
        fs::read_to_string(self.dir.join("calls")).unwrap_or_default()
    }

    /// The programs in the cache.
    pub fn entries(&self) -> Vec<PathBuf> {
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

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}
