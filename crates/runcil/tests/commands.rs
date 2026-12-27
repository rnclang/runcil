//! Tests of the commands check, fmt, version, run, test and build: they start the
//! binary in a directory of sources and compare standard output, standard
//! error and the exit status.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A directory with sources, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Temp {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("commands-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in SOURCES {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write a source");
        }
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The sources of every test.
const SOURCES: [(&str, &str); 5] = [
    ("good.rcl", "message \"hi\"\n"),
    ("quote.rcl", "exec \"echo 'a b\"\n"),
    ("syntax.rcl", "message \"x\n"),
    ("dir/ugly.rcl", "message   \"hi\"\n"),
    ("dir/sub/good.rcl", "message \"hi\"\n"),
];

/// The output of `runcil` with `args` and `stdin` in `dir`: the status,
/// standard output and standard error.
fn runcil(dir: &Path, args: &[&str], stdin: &str) -> (i32, String, String) {
    runcil_with(dir, args, stdin, &[])
}

/// [`runcil`] with the variables `env`. The cache is a directory below
/// `dir`, and no variable of the environment of the test sets the toolchain
/// or the link mode.
fn runcil_with(
    dir: &Path,
    args: &[&str],
    stdin: &str,
    env: &[(&str, &str)],
) -> (i32, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_runcil"))
        .args(args)
        .current_dir(dir)
        .env_remove("RUNCIL_TOOLCHAIN")
        .env_remove("RUNCIL_FOLD")
        .env_remove("RUNCIL_LINK")
        .env_remove("RUNCIL_OFFLINE")
        .env("RUNCIL_CACHE", dir.join("cache"))
        .env("RUNCIL_HISTORY", "off")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start runcil");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait for runcil");
    (
        out.status.code().expect("an exit status"),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

const QUOTE: &str = "quote.rcl:1:12: error RCL2501: the quote is not closed
1 | exec \"echo 'a b\"
  |            ^
";

const SYNTAX: &str = "syntax.rcl:1:9: error RCL1004: the string is not closed on its line
1 | message \"x
  |         ^
";

const DIFF: &str = "--- dir/ugly.rcl (as it is)
+++ dir/ugly.rcl (canonical)
@@ -1 +1 @@
-message   \"hi\"
+message \"hi\"
";

#[test]
fn commands_give_their_output_and_status() {
    let temp = Temp::new("table");
    // The last two lines come from toolchain.lock, once it names released
    // parts.
    let lock = rcl_toolchain::Lock::parse(rcl_toolchain::LOCK).expect("the lock of this runcil");
    let released: String = [("runtime", lock.runtime), ("rust", lock.rust)]
        .into_iter()
        .filter_map(|(key, value)| Some(format!("{key} {}\n", value?)))
        .collect();
    let version = format!(
        "runcil {}\nlanguage 1\nspecification {}\n{released}",
        env!("CARGO_PKG_VERSION"),
        rcl_llvm::SPEC_COMMIT
    );
    let stdin_syntax = SYNTAX.replace("syntax.rcl", "<stdin>");
    // Each row: the arguments, standard input, the status, standard output,
    // and standard error. A standard error that ends with "..." is compared
    // up to there, because the line with the help follows.
    let host = rcl_toolchain::Target::host().expect("the host");
    let no_toolchain = format!(
        "{}...",
        no_toolchain(host.name(), &temp.0.join("cache"), false)
    );
    let rows: Vec<(&[&str], &str, i32, &str, &str)> = vec![
        (&["check", "good.rcl"], "", 0, "", ""),
        (&["check", "quote.rcl"], "", 3, "", QUOTE),
        (&["check", "syntax.rcl"], "", 3, "", SYNTAX),
        (&["check", "good.rcl", "quote.rcl"], "", 3, "", QUOTE),
        (&["check", "dir"], "", 0, "", ""),
        (
            &["check", "missing.rcl"],
            "",
            2,
            "",
            "runcil: missing.rcl: No such file or directory (os error 2)\n",
        ),
        (&["check"], "", 2, "", "runcil: check needs a path\n..."),
        (
            &["check", "--fast", "good.rcl"],
            "",
            2,
            "",
            "runcil: unknown option \"--fast\" of check\n...",
        ),
        (
            &["fmt", "--check", "good.rcl", "dir"],
            "",
            1,
            "dir/ugly.rcl\n",
            "",
        ),
        (&["fmt", "--check", "good.rcl"], "", 0, "", ""),
        (
            &["fmt", "--check", "syntax.rcl", "dir"],
            "",
            3,
            "dir/ugly.rcl\n",
            SYNTAX,
        ),
        (&["fmt", "--diff", "dir"], "", 0, DIFF, ""),
        (&["fmt", "-"], "message   \"x\"\n", 0, "message \"x\"\n", ""),
        (&["fmt", "-"], "message \"x\n", 3, "", &stdin_syntax),
        (
            &["fmt", "-", "good.rcl"],
            "",
            2,
            "",
            "runcil: fmt -: - must be the only argument\n...",
        ),
        (&["version"], "", 0, &version, ""),
        (&["--version"], "", 0, &version, ""),
        (
            &["licenses", "--target", "plan9/mips"],
            "",
            2,
            "",
            "runcil: unknown target \"plan9/mips\"; the targets are linux/amd64, linux/arm64, darwin/arm64, darwin/amd64\n...",
        ),
        (
            &["licenses", "musl"],
            "",
            2,
            "",
            "runcil: licenses takes --target os/arch or --self, not [\"musl\"]\n...",
        ),
        (
            &["licenses", "--self"],
            "",
            1,
            "",
            "runcil: this runcil is no release, and only a release holds the license texts of its crates\n",
        ),
        (&["run", "--offline", "good.rcl"], "", 1, "", &no_toolchain),
        (&["run", "quote.rcl"], "", 3, "", QUOTE),
        (&["build", "quote.rcl"], "", 3, "", QUOTE),
        (
            &["build", "--lang", "native", "quote.rcl"],
            "",
            3,
            "",
            QUOTE,
        ),
        (
            &["build", "--lang", "c", "good.rcl"],
            "",
            2,
            "",
            "runcil: --lang c: the option is reserved for other target languages; native is its only value\n...",
        ),
        (
            &["build", "--lang=wasm", "good.rcl"],
            "",
            2,
            "",
            "runcil: --lang wasm: the option is reserved for other target languages; native is its only value\n...",
        ),
        (&[], "", 2, "", "runcil: no command\n..."),
        (
            &["bogus"],
            "",
            2,
            "",
            "runcil: unknown command \"bogus\"\n...",
        ),
    ];
    for (args, stdin, status, stdout, stderr) in rows {
        let (got_status, got_stdout, got_stderr) = runcil(&temp.0, args, stdin);
        assert_eq!(got_status, status, "{args:?}: {got_stderr}");
        assert_eq!(got_stdout, stdout, "{args:?}");
        match stderr.strip_suffix("...") {
            Some(start) => assert!(got_stderr.starts_with(start), "{args:?}: {got_stderr}"),
            None => assert_eq!(got_stderr, stderr, "{args:?}"),
        }
    }
    // Nothing above changed a file.
    for (path, text) in SOURCES {
        assert_eq!(fs::read_to_string(temp.0.join(path)).expect("read"), text);
    }
}

#[test]
fn help_goes_to_standard_output() {
    let temp = Temp::new("help");
    for args in [
        &["--help"][..],
        &["help"],
        &["check", "--help"],
        &["fmt", "-h"],
        &["test", "--help"],
        &["doc", "--help"],
        &["history", "--help"],
        &["licenses", "--help"],
        &["toolchain", "--help"],
    ] {
        let (status, stdout, stderr) = runcil(&temp.0, args, "");
        assert_eq!(status, 0, "{args:?}");
        assert!(stdout.starts_with("usage: runcil"), "{args:?}: {stdout}");
        assert_eq!(stderr, "", "{args:?}");
    }
}

#[test]
fn fmt_rewrites_files_that_are_not_canonical() {
    let temp = Temp::new("write");
    let (status, stdout, stderr) = runcil(&temp.0, &["fmt", "dir", "syntax.rcl"], "");
    assert_eq!(status, 3);
    assert_eq!(stdout, "dir/ugly.rcl\n");
    assert_eq!(stderr, SYNTAX);
    let read = |p: &str| fs::read_to_string(temp.0.join(p)).expect("read");
    assert_eq!(read("dir/ugly.rcl"), "message \"hi\"\n");
    assert_eq!(read("syntax.rcl"), "message \"x\n");

    let (status, stdout, _) = runcil(&temp.0, &["fmt", "dir"], "");
    assert_eq!((status, stdout.as_str()), (0, ""));
}

#[test]
fn fmt_writes_canonical_property_commas() {
    let temp = Temp::new("commas");
    let path = temp.0.join("dir/commas.rcl");
    fs::write(
        &path,
        "exec \"ls\" as listing readOnly: true workdir: \"/tmp\"\nmessage, \"x\"\n",
    )
    .expect("write a source");
    // A comma after a bare head stands before a property, not an argument.
    let (status, _, stderr) = runcil(&temp.0, &["fmt", "--check", "dir/commas.rcl"], "");
    assert_eq!(status, 3);
    assert!(
        stderr.contains("commas.rcl:2:10: error RCL1101"),
        "{stderr}"
    );

    fs::write(
        &path,
        "exec \"ls\" as listing readOnly: true workdir: \"/tmp\"\nmessage, text: \"x\"\n",
    )
    .expect("write a source");
    let check = |temp: &Temp| runcil(&temp.0, &["fmt", "--check", "dir/commas.rcl"], "");
    assert_eq!(
        check(&temp),
        (1, "dir/commas.rcl\n".to_owned(), String::new())
    );
    let (status, stdout, stderr) = runcil(&temp.0, &["fmt", "dir/commas.rcl"], "");
    assert_eq!(
        (status, stdout.as_str(), stderr.as_str()),
        (0, "dir/commas.rcl\n", "")
    );
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "exec \"ls\" as listing, readOnly: true, workdir: \"/tmp\"\nmessage text: \"x\"\n"
    );
    assert_eq!(check(&temp), (0, String::new(), String::new()));
}

/// Starts `runcil` with `args` in `dir`, where no file can grow above a
/// kilobyte. A write above the limit is an error, as on a full disk.
fn runcil_with_little_space(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new("sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 1; exec \"$0\" \"$@\""])
        .arg(env!("CARGO_BIN_EXE_runcil"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("start sh");
    (
        out.status.code().expect("an exit status"),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Every path below `dir`, sorted, with the content of a file.
fn tree(dir: &Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).expect("read a directory") {
        let path = entry.expect("an entry").path();
        out.push((path.clone(), fs::read(&path).ok()));
        if path.is_dir() && !path.is_symlink() {
            out.extend(tree(&path));
        }
    }
    out.sort();
    out
}

#[test]
fn an_error_of_the_disk_leaves_every_file_as_it_was() {
    let temp = Temp::new("full");
    // The canonical text is longer than the source, as in most files.
    let site = "message \"line\",when:1<2,title:\"a title\"\n".repeat(100);
    fs::write(temp.0.join("site.rcl"), site).expect("a source");
    fs::write(temp.0.join("site.plan.json"), "an old plan").expect("an old output");
    let params: String = (0..20)
        .map(|i| format!("# The name of the host with the number {i}.\nparam host{i}: string\n\n"))
        .collect();
    fs::write(temp.0.join("hosts.rcl"), params + "message \"hi\"\n").expect("a source");
    let book = "- hosts: all\n  tasks:\n    - copy:\n        src: big\n        dest: /etc/big\n";
    fs::write(temp.0.join("book.yml"), book).expect("a playbook");
    fs::create_dir(temp.0.join("files")).expect("mkdir");
    fs::write(temp.0.join("files/big"), "text\n".repeat(1000)).expect("a file");
    let before = tree(&temp.0);

    // Each row: the arguments, and the path of the message.
    let rows: [(&[&str], &str); 5] = [
        (&["fmt", "site.rcl"], "site.rcl"),
        (&["doc", "-o", "hosts.md", "hosts.rcl"], "hosts.md"),
        (&["build", "--emit=plan", "site.rcl"], "site.plan.json"),
        (&["build", "--emit=plan", "-o", "new", "site.rcl"], "new"),
        (&["convert", "book.yml", "-o", "a/b"], "a/b/files/big"),
    ];
    for (args, path) in rows {
        let (status, err) = runcil_with_little_space(&temp.0, args);
        assert_eq!(status, 2, "{args:?}: {err}");
        let start = format!("runcil: {path}: File too large");
        assert!(err.starts_with(&start), "{args:?}: {err}");
        assert!(tree(&temp.0) == before, "{args:?} changed a file");
    }

    // The same commands work as soon as there is space.
    assert_eq!(
        runcil(&temp.0, &["fmt", "site.rcl"], "").1,
        "site.rcl\n",
        "the source is still there"
    );
    let (status, _, err) = runcil(&temp.0, &["convert", "book.yml", "-o", "a/b"], "");
    assert_eq!(status, 0, "{err}");
}

#[test]
fn fmt_keeps_what_belongs_to_a_file() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let temp = Temp::new("keep");
    let path = |name: &str| temp.0.join(name);
    let ugly = "message   \"hi\"\n";
    let good = "message \"hi\"\n";
    let read = |name: &str| fs::read_to_string(path(name)).expect("read");
    let mode = |name: &str| fs::metadata(path(name)).expect("metadata").mode() & 0o777;
    let chmod = |name: &str, mode: u32| {
        fs::set_permissions(path(name), fs::Permissions::from_mode(mode)).expect("chmod");
    };

    // A link stays, and the mode of the file does not become the usual one.
    fs::create_dir(path("links")).expect("mkdir");
    symlink("../dir/ugly.rcl", path("links/link.rcl")).expect("link");
    chmod("dir/ugly.rcl", 0o640);
    let (status, out, err) = runcil(&temp.0, &["fmt", "links"], "");
    assert_eq!((status, out.as_str()), (0, "links/link.rcl\n"), "{err}");
    assert!(path("links/link.rcl").is_symlink());
    assert_eq!(read("dir/ugly.rcl"), good);
    assert_eq!(mode("dir/ugly.rcl"), 0o640);

    // Every name of a file with several names shows the new text.
    fs::write(path("one.rcl"), ugly).expect("write");
    fs::hard_link(path("one.rcl"), path("two.rcl")).expect("link");
    assert_eq!(runcil(&temp.0, &["fmt", "one.rcl"], "").0, 0);
    assert_eq!(read("two.rcl"), good);
    assert_eq!(fs::metadata(path("one.rcl")).expect("metadata").nlink(), 2);

    // A directory that takes no new file is named as the reason.
    fs::create_dir(path("full")).expect("mkdir");
    fs::write(path("full/ugly.rcl"), ugly).expect("write");
    chmod("full", 0o555);
    if fs::write(path("full/new"), "").is_err() {
        let (status, _, err) = runcil(&temp.0, &["fmt", "full"], "");
        assert_eq!(status, 2);
        assert_eq!(
            err,
            "runcil: full/ugly.rcl: cannot make a new file next to it: \
             Permission denied (os error 13)\n"
        );
        assert_eq!(read("full/ugly.rcl"), ugly);
    }
    chmod("full", 0o755);

    // A file that nobody may write is not replaced. Root may write it.
    fs::write(path("locked.rcl"), ugly).expect("write");
    chmod("locked.rcl", 0o444);
    let may_write = fs::OpenOptions::new().write(true).open(path("locked.rcl"));
    let (status, _, err) = runcil(&temp.0, &["fmt", "locked.rcl"], "");
    if may_write.is_err() {
        assert_eq!(status, 2);
        assert!(err.starts_with("runcil: locked.rcl: Permission"), "{err}");
        assert_eq!(read("locked.rcl"), ugly);
    }
    assert_eq!(mode("locked.rcl"), 0o444);
}

#[cfg(target_os = "macos")]
#[test]
fn fmt_does_not_add_an_acl_from_the_parent_directory() {
    let temp = Temp::new("inherited");
    // Only files created from now on inherit the entry.
    let dir = temp.0.join("dir");
    assert!(
        Command::new("chmod")
            .args(["+a", "everyone allow execute,file_inherit"])
            .arg(&dir)
            .status()
            .unwrap()
            .success()
    );
    let (status, out, err) = runcil(&temp.0, &["fmt", "dir/ugly.rcl"], "");
    assert_eq!((status, out.as_str()), (0, "dir/ugly.rcl\n"), "{err}");
    let acl = Command::new("ls")
        .arg("-le")
        .arg(dir.join("ugly.rcl"))
        .output()
        .unwrap();
    assert!(acl.status.success());
    assert!(!String::from_utf8_lossy(&acl.stdout).contains("inherited allow execute"));
}

#[test]
fn fmt_keeps_extended_attributes_on_changed_and_unchanged_files() {
    use std::os::unix::fs::MetadataExt;
    let temp = Temp::new("attributes");
    let file = temp.0.join("dir/ugly.rcl");
    let inode = || fs::metadata(&file).unwrap().ino();
    let original = inode();
    #[cfg(target_os = "macos")]
    {
        assert!(
            Command::new("xattr")
                .args(["-w", "user.runcil", "value"])
                .arg(&file)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("chmod")
                .args(["+a", "everyone deny execute"])
                .arg(&file)
                .status()
                .unwrap()
                .success()
        );
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let fd = fs::File::open(&file).unwrap();
        // SAFETY: the name is terminated and the value has five bytes.
        let result = unsafe {
            libc::fsetxattr(
                fd.as_raw_fd(),
                c"user.runcil".as_ptr(),
                b"value".as_ptr().cast(),
                5,
                0,
            )
        };
        assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
    }
    let mut last = original;
    for changed in [true, false] {
        let (status, _, err) = runcil(&temp.0, &["fmt", "dir/ugly.rcl"], "");
        assert_eq!(status, 0, "{err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "message \"hi\"\n");
        assert_eq!(inode() != last, changed);
        last = inode();
        #[cfg(target_os = "macos")]
        {
            let attr = Command::new("xattr")
                .args(["-p", "user.runcil"])
                .arg(&file)
                .output()
                .unwrap();
            assert_eq!(attr.stdout, b"value\n");
            let acl = Command::new("ls").arg("-le").arg(&file).output().unwrap();
            assert!(String::from_utf8_lossy(&acl.stdout).contains("everyone deny execute"));
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let fd = fs::File::open(&file).unwrap();
            let mut value = [0u8; 5];
            // SAFETY: the name is terminated and the buffer has five bytes.
            let n = unsafe {
                libc::fgetxattr(
                    fd.as_raw_fd(),
                    c"user.runcil".as_ptr(),
                    value.as_mut_ptr().cast(),
                    value.len(),
                )
            };
            assert_eq!(n, 5);
            assert_eq!(&value, b"value");
        }
    }
}

#[test]
fn build_replaces_the_file_of_its_output() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    let temp = Temp::new("replace");
    let path = |name: &str| temp.0.join(name);
    let build = |output: &str| {
        let args = ["build", "--emit=plan", "-o", output, "good.rcl"];
        let (status, _, err) = runcil(&temp.0, &args, "");
        (status, err)
    };
    fs::write(path("old"), "old").expect("write");
    fs::set_permissions(path("old"), fs::Permissions::from_mode(0o600)).expect("chmod");
    symlink("old", path("link")).expect("link");
    assert_eq!(build("link").0, 0);
    assert!(path("link").is_symlink());
    let meta = fs::metadata(path("old")).expect("metadata");
    assert_eq!(meta.mode() & 0o777, 0o600);
    assert!(meta.len() > 3);

    symlink("absent", path("dangling")).expect("link");
    let (status, err) = build("dangling");
    assert_eq!(status, 2);
    assert_eq!(err, "runcil: dangling: the link points to no file\n");
    assert!(path("dangling").is_symlink() && !path("absent").exists());
}

#[test]
fn an_interrupted_fmt_leaves_whole_files_and_nothing_else() {
    let temp = Temp::new("interrupt");
    let dir = temp.0.join("many");
    fs::create_dir(&dir).expect("mkdir");
    let ugly = "message   \"hi\"\n";
    for delay in [20, 60, 100, 140] {
        for i in 0..100 {
            fs::write(dir.join(format!("{i:03}.rcl")), ugly).expect("write");
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_runcil"))
            .args(["fmt", "many"])
            .current_dir(&temp.0)
            .stdout(Stdio::null())
            .spawn()
            .expect("start runcil");
        std::thread::sleep(std::time::Duration::from_millis(delay));
        let kill = Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .stderr(Stdio::null())
            .status();
        kill.expect("start kill");
        child.wait().expect("wait");
        let files = tree(&dir);
        assert_eq!(files.len(), 100);
        for (path, text) in files {
            let text = String::from_utf8(text.expect("a file")).expect("UTF-8");
            assert!(
                text == ugly || text == "message \"hi\"\n",
                "{}: {text:?}",
                path.display()
            );
        }
    }
}

#[test]
fn build_preserves_its_source() {
    let temp = Temp::new("source");
    let input = temp.0.join("good.rcl");
    let source = fs::read(&input).expect("source");
    fs::write(temp.0.join("no_extension"), &source).expect("extensionless");
    fs::hard_link(&input, temp.0.join("same")).expect("alias");
    for (path, output) in [
        ("good.rcl", Some("good.rcl")),
        ("good.rcl", Some("./dir/../good.rcl")),
        ("good.rcl", Some("same")),
        ("no_extension", None),
    ] {
        let mut args = vec!["build", path];
        if let Some(output) = output {
            args.extend(["--emit=plan", "-o", output]);
        }
        let (status, _, error) = runcil_with(&temp.0, &args, "", &[("RUNCIL_OFFLINE", "1")]);
        assert_eq!(
            fs::read(temp.0.join(path)).expect("source"),
            source,
            "{args:?}"
        );
        assert_eq!(status, 2, "{args:?}: {error}");
        assert!(error.contains("same file"), "{error}");
    }
}

/// The manifest and the lock file belong to the project, wherever its
/// scenario is, and an output does not take their places (#509).
#[test]
fn build_preserves_the_manifest_and_the_lock_file() {
    let temp = Temp::new("reserved");
    let path = |name: &str| temp.0.join(name);
    fs::copy(path("good.rcl"), path("dir/inner.rcl")).expect("copy");
    let manifest = "language: 1\n";
    let build = |entry: &str, output: &str| {
        let args = ["build", "--emit=plan", "-o", output, entry];
        let (status, _, err) = runcil_with(&temp.0, &args, "", &[]);
        (status, err)
    };
    let taken = |name: &str, output: &str| {
        format!("runcil: {output}: {name} is a file of the project, choose another path with -o\n")
    };

    // Without a manifest, the root is the directory of the scenario.
    for (output, name) in [
        ("runcil.yaml", "runcil.yaml"),
        ("./dir/../runcil.lock", "runcil.lock"),
    ] {
        assert_eq!(build("good.rcl", output), (2, taken(name, output)));
        assert!(!path(output).exists(), "{output}");
    }
    assert_eq!(build("good.rcl", "dir/runcil.yaml"), (0, String::new()));
    fs::remove_file(path("dir/runcil.yaml")).expect("remove");

    fs::write(path("runcil.yaml"), manifest).expect("write");
    fs::write(path("runcil.lock"), "").expect("write");
    std::os::unix::fs::symlink("runcil.yaml", path("link")).expect("link");
    fs::hard_link(path("runcil.lock"), path("other-name")).expect("link");
    for entry in ["good.rcl", "dir/inner.rcl"] {
        for output in [
            "runcil.yaml",
            "dir/../runcil.yaml",
            "link",
            "runcil.lock",
            "other-name",
        ] {
            let (status, err) = build(entry, output);
            assert_eq!(status, 2, "{entry} {output}: {err}");
            let same = "input and output are the same file, choose another path with -o\n";
            assert_eq!(err, format!("runcil: {output}: {same}"));
        }
    }
    assert_eq!(
        fs::read_to_string(path("runcil.yaml")).expect("read"),
        manifest
    );
    assert_eq!(fs::read(path("runcil.lock")).expect("read"), b"");
}

#[test]
fn missing_dynamic_output_suggests_a_fallback_only_for_the_whole_untyped_result() {
    let dir = Temp::new("missing-output");
    let source = dir.0.join("lookup.rcl");
    let rows = [
        (
            r#"param raw: string = '{"releases":[{"name":"api"}]}'

output: json.decode[any](raw).releases[0].name
"#,
            "3:9: error RCL2303",
            true,
        ),
        (
            "param data: any\noutput: data.name\n",
            "2:9: error RCL2303",
            true,
        ),
        (
            "param data: any\noutput: (data[0])\n",
            "2:10: error RCL2303",
            true,
        ),
        (
            "param data: any\noutput: string = data.name\n",
            "2:18: error RCL2303",
            false,
        ),
        (
            "param data: any\noutput: trim(data.name)\n",
            "2:14: error RCL2301",
            false,
        ),
        (
            "param data: any\noutput: data[true]\n",
            "2:14: error RCL2301",
            false,
        ),
        (
            "param data: any\noutput: unknown.a\n",
            "2:9: error RCL2001",
            false,
        ),
        (
            "param data: map[string]\noutput: data['item']\n",
            "2:9: error RCL2303",
            false,
        ),
    ];
    for (text, diagnostic, hint) in rows {
        fs::write(&source, text).unwrap();
        let (status, out, err) = runcil(&dir.0, &["check", "lookup.rcl"], "");
        assert_eq!(status, 3, "{text}: {err}");
        assert!(out.is_empty(), "{text}: {out}");
        assert!(
            err.starts_with(&format!("lookup.rcl:{diagnostic}:")),
            "{text}: {err}"
        );
        assert_eq!(
            err.lines().next().unwrap().contains("?? null"),
            hint,
            "{text}: {err}"
        );
    }
    for text in [
        "param data: any\noutput: data.name ?? null\n",
        "param data: any\noutput:\n    name: data.name\n",
    ] {
        fs::write(&source, text).unwrap();
        assert_eq!(
            runcil(&dir.0, &["check", "lookup.rcl"], ""),
            (0, String::new(), String::new()),
            "{text}"
        );
    }
}

#[test]
fn folding_switch_only_changes_the_plan() {
    use rcl_plan::{ExprKind, Plan, Step};
    let temp = Temp::new("fold");
    let source = temp.0.join("fold.rcl");
    let build =
        |env: &[(&str, &str)]| runcil_with(&temp.0, &["build", "--emit=plan", "fold.rcl"], "", env);
    fs::write(&source, "values:\n    a: 1 + 2\noutput: a\n").unwrap();
    let off = [("RUNCIL_FOLD", "off")];
    for (env, folded) in [(&[][..], true), (&off[..], false)] {
        let (status, _, err) = build(env);
        assert_eq!(status, 0, "{err}");
        let json = fs::read_to_string(temp.0.join("fold.plan.json")).unwrap();
        let p = Plan::from_json(&json).unwrap();
        let Step::Values(values) = &p.scenario.steps[0] else {
            panic!("values")
        };
        let a = &values.entries[0].value;
        if folded {
            assert!(matches!(a.kind, ExprKind::Int { value: 3 }));
        } else {
            assert!(matches!(
                a.kind,
                ExprKind::Binary {
                    op: rcl_plan::BinaryOp::Add,
                    ..
                }
            ));
        }
    }
    fs::write(source, "output: 1 / 0\n").unwrap();
    let bad = build(&[]);
    assert_eq!(bad, build(&off));
    assert_eq!(bad.0, 3);
    assert!(bad.2.contains("RCL4002"), "{bad:?}");
}

#[test]
fn plan_uses_the_entry_name_and_errors_use_the_input_path() {
    let temp = Temp::new("entry");
    let build = |path| runcil(&temp.0, &["build", "--emit=plan", path], "");
    let plan = temp.0.join("good.plan.json");
    assert_eq!(build("good.rcl").0, 0);
    let first = fs::read(&plan).expect("first plan");
    let other = temp.0.join("dir/sub/good.rcl");
    assert_eq!(build(other.to_str().expect("path")).0, 0);
    assert_eq!(fs::read(plan).expect("second plan"), first);

    let bad = temp.0.join("quote.rcl");
    let (status, _, error) = build(bad.to_str().expect("path"));
    assert_eq!(status, 3);
    assert!(error.contains(&format!("{}:", bad.display())), "{error}");
}

/// The first line of the error of an offline build for `target` with an
/// empty cache. It depends on the lock that the binary was built with,
/// which `cargo xtask lock --from` can change: a lock without archives says
/// that this runcil has no released toolchain, and a lock with archives
/// names the archives to install or the part that it lacks. The library
/// gives the message.
fn no_toolchain(target: &str, cache: &Path, pack_only: bool) -> String {
    let toolchain = rcl_toolchain::Toolchain {
        lock: rcl_toolchain::Lock::parse(rcl_toolchain::LOCK).expect("the lock of this runcil"),
        development: Vec::new(),
        release: None,
        cache: cache.join("toolchain"),
        offline: true,
        network: rcl_toolchain::Network::default(),
    };
    let target = rcl_toolchain::Target::parse(target).expect("a target");
    let err = if pack_only {
        toolchain.pack(target).expect_err("no pack")
    } else {
        toolchain.resolve(target).expect_err("no toolchain")
    };
    format!("runcil: {}", err.0.lines().next().unwrap_or_default())
}

/// A row of [`build_without_a_toolchain`]: the arguments, the variables,
/// the status and the beginning of standard error.
type BuildRow<'a> = (&'static [&'static str], Env, i32, &'a str);

/// Variables of the environment.
type Env = &'static [(&'static str, &'static str)];

#[test]
fn build_without_a_toolchain() {
    let temp = Temp::new("build");
    let host = rcl_toolchain::Target::host().expect("the host");
    let cache = temp.0.join("cache");
    let no_arm64 = &no_toolchain("linux/arm64", &cache, false);
    let no_pack = &no_toolchain(host.name(), &cache, true);
    let no_toolchain = &no_toolchain(host.name(), &cache, false);
    // Each row: the arguments, the variables, the status and the beginning
    // of standard error. Standard output stays empty. Every row runs
    // offline, so a lock with archives does not reach the network.
    let rows: Vec<BuildRow<'_>> = vec![
        (&["build", "--emit", "plan", "good.rcl"], &[], 0, ""),
        (
            &["build", "--emit=plan", "-o", "out.json", "dir/ugly.rcl"],
            &[],
            0,
            "",
        ),
        (&["build", "good.rcl"], &[], 1, no_toolchain),
        (&["build", "--emit", "llvm-ir", "good.rcl"], &[], 1, no_pack),
        (
            &[
                "build",
                "--target",
                "linux/arm64",
                "--link",
                "objects",
                "good.rcl",
            ],
            &[],
            1,
            no_arm64,
        ),
        (&["build", "--offline", "good.rcl"], &[], 1, no_toolchain),
        (&["build", "syntax.rcl"], &[], 3, SYNTAX),
        (
            &["build"],
            &[],
            2,
            "runcil: build needs the path of a scenario\n",
        ),
        (
            &["build", "good.rcl", "dir/ugly.rcl"],
            &[],
            2,
            "runcil: build takes one scenario\n",
        ),
        (
            &["build", "missing.rcl"],
            &[],
            2,
            "runcil: missing.rcl: No such file or directory",
        ),
        (
            &["build", "--emit", "exe", "good.rcl"],
            &[],
            2,
            "runcil: --emit exe: the kind is plan, llvm-ir, llvm-bc, bin or library\n",
        ),
        (
            &["build", "--link=fast", "good.rcl"],
            &[],
            2,
            "runcil: --link fast: the mode is merged or objects\n",
        ),
        (
            &["build", "--target", "windows/amd64", "good.rcl"],
            &[],
            2,
            "runcil: ",
        ),
        (&["build", "-o"], &[], 2, "runcil: -o needs a value\n"),
        (
            &["build", "--fast", "good.rcl"],
            &[],
            2,
            "runcil: unknown option \"--fast\" of build\n",
        ),
        (
            &["build", "good.rcl"],
            &[("RUNCIL_LINK", "fast")],
            2,
            "runcil: RUNCIL_LINK=fast: the mode is merged or objects\n",
        ),
        (
            &["build", "good.rcl"],
            &[("RUNCIL_LINK", "objects")],
            1,
            no_toolchain,
        ),
        (
            &["inventory", "args", "--inventory=h", "--host=a", "good.rcl"],
            &[],
            1,
            no_toolchain,
        ),
        (
            &["inventory", "args", "--host=a", "good.rcl"],
            &[],
            2,
            "runcil: inventory args needs --inventory\n",
        ),
        (
            &["inventory", "args", "--inventory=h", "good.rcl"],
            &[],
            2,
            "runcil: inventory args needs --host\n",
        ),
        (
            &["inventory", "args", "--host=a", "--host=b", "good.rcl"],
            &[],
            2,
            "runcil: --host is given twice\n",
        ),
        (
            &["inventory", "args", "--format=toml", "good.rcl"],
            &[],
            2,
            "runcil: --format \"toml\" is neither yaml nor json\n",
        ),
        (
            &["inventory", "list"],
            &[],
            2,
            "runcil: unknown command \"list\" of inventory\n",
        ),
    ];
    for (args, env, status, stderr) in rows {
        let env: Vec<(&str, &str)> = env
            .iter()
            .copied()
            .chain([("RUNCIL_OFFLINE", "1")])
            .collect();
        let (got_status, got_stdout, got_stderr) = runcil_with(&temp.0, args, "", &env);
        assert_eq!(got_status, status, "{args:?}: {got_stderr}");
        assert_eq!(got_stdout, "", "{args:?}");
        assert!(got_stderr.starts_with(stderr), "{args:?}: {got_stderr}");
    }
    let plan = |p: &str| {
        let text = fs::read_to_string(temp.0.join(p)).expect("the plan");
        rcl_plan::Plan::from_json(&text).unwrap_or_else(|e| panic!("{p}: {e:?}"))
    };
    plan("good.plan.json");
    plan("out.json");
    for missing in ["good", "good.ll", "good.bc", "syntax"] {
        assert!(!temp.0.join(missing).exists(), "{missing}");
    }
}

#[test]
fn the_root_follows_the_entry_and_imports_are_protected_build_inputs() {
    let dir = Temp::new("local-imports");
    let path = &dir.0;
    let entry = "import \"../lib.rcl\"\noutput: render(lib.greeting)\n";
    let library = "template greeting:\n    text: \"Hi\"\n";
    fs::write(path.join("dir/main.rcl"), entry).unwrap();
    fs::write(path.join("lib.rcl"), library).unwrap();
    let (status, _, err) = runcil(path, &["check", "dir/main.rcl"], "");
    assert_eq!(status, 3);
    assert!(err.contains("dir/main.rcl:1:8: error RCL2106"), "{err}");
    assert_eq!(
        runcil(path, &["check", "--project-root=.", "dir/main.rcl"], "").0,
        0
    );
    fs::write(path.join("runcil.yaml"), "language: 1\n").unwrap();
    assert_eq!(runcil(path, &["check", "dir/main.rcl"], "").0, 0);

    fs::hard_link(path.join("lib.rcl"), path.join("link")).unwrap();
    for file in ["lib.rcl", "link"] {
        let (status, _, err) = runcil(
            path,
            &["build", "--emit", "plan", "-o", file, "dir/main.rcl"],
            "",
        );
        assert_eq!(status, 2, "{err}");
        assert!(err.contains("same file"), "{err}");
        assert_eq!(fs::read_to_string(path.join(file)).unwrap(), library);
    }

    fs::write(path.join("lib.rcl"), "output: nope\n").unwrap();
    for command in ["check", "run", "build"] {
        let (status, _, err) = runcil(path, &[command, "--project-root", ".", "dir/main.rcl"], "");
        assert_eq!(status, 3, "{err}");
        assert!(err.contains("lib.rcl:1:9: error RCL2001"), "{err}");
    }
}

/// The files of `std/` are compiled into the tool. They are no input that an
/// output could replace, unlike a file of the project with the same path.
#[test]
fn a_build_replaces_its_output_also_with_the_standard_library() {
    let dir = Temp::new("standard-library");
    let path = &dir.0;
    fs::write(
        path.join("site.rcl"),
        "import \"std/apt\"\n\npackage \"nginx\"\nservice \"nginx\":\n    state: \"running\"\napt.key \"docker\":\n    key: \"k\"\n",
    )
    .unwrap();
    let build = |output: &str, source: &str| {
        let args = ["build", "--target=linux/amd64", "--emit=plan", "-o"];
        runcil(path, &[&args[..], &[output, source]].concat(), "")
    };
    for _ in 0..2 {
        let (status, _, err) = build("site.json", "site.rcl");
        assert_eq!((status, err.as_str()), (0, ""));
    }

    let own = "template hello:\n    text: \"Hello\"\n";
    let main = "import \"./std/prelude/service.rcl\" as own\n\nmessage render(own.hello)\n";
    fs::create_dir_all(path.join("std/prelude")).unwrap();
    fs::write(path.join("std/prelude/service.rcl"), own).unwrap();
    fs::write(path.join("main.rcl"), main).unwrap();
    let (status, _, err) = build("std/prelude/service.rcl", "main.rcl");
    assert_eq!(status, 2, "{err}");
    assert!(err.contains("same file"), "{err}");
    assert_eq!(
        fs::read_to_string(path.join("std/prelude/service.rcl")).unwrap(),
        own
    );
}

/// A file of the project and a module of `std/` can have the same path. A
/// diagnostic shows the line of the file that it is in.
#[test]
fn a_diagnostic_shows_the_line_of_its_own_file() {
    let dir = Temp::new("same-path");
    let path = &dir.0;
    fs::create_dir_all(path.join("std/apt")).unwrap();
    fs::write(path.join("std/apt/key.rcl"), "output: mine\n").unwrap();
    let imports = ["import \"std/apt\"", "import \"./std/apt/key.rcl\" as own"];
    let steps = "\n\napt.key \"docker\":\n    key: \"k\"\nown\n";
    for (first, second) in [(0, 1), (1, 0)] {
        let main = format!("{}\n{}{steps}", imports[first], imports[second]);
        fs::write(path.join("main.rcl"), main).unwrap();
        let (status, _, err) = runcil(path, &["check", "main.rcl"], "");
        assert_eq!(status, 3, "{err}");
        let want = "std/apt/key.rcl:1:9: error RCL2001";
        assert!(err.contains(want), "{err}");
        assert!(err.contains("\n1 | output: mine\n"), "{err}");
    }
}

/// A directory selects no file of a package (project.md, section 6).
#[test]
fn a_directory_leaves_out_the_packages_of_the_project() {
    let dir = Temp::new("packages");
    let path = &dir.0;
    let package = path.join(".runcil/packages/x");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("ugly.rcl"), "message   \"fetched\"\n").unwrap();
    fs::write(package.join("broken.rcl"), "output: unknown\n").unwrap();
    fs::write(path.join("runcil.yaml"), "language: 1\n").unwrap();
    fs::remove_file(path.join("quote.rcl")).unwrap();
    fs::remove_file(path.join("syntax.rcl")).unwrap();
    for directory in [".", ".runcil", ".runcil/packages/x"] {
        for command in ["check", "test", "lint", "doc", "fmt"] {
            let (status, out, err) = runcil(path, &[command, directory], "");
            // Only doc needs a file.
            let none = if command == "doc" && directory != "." {
                2
            } else {
                0
            };
            assert_eq!(status, none, "{command} {directory}: {err}");
            assert!(!out.contains(".runcil"), "{command} {directory}: {out}");
        }
    }
    assert_eq!(
        fs::read_to_string(package.join("ugly.rcl")).unwrap(),
        "message   \"fetched\"\n"
    );
    // A command still takes a file that it names.
    let (status, _, err) = runcil(path, &["check", ".runcil/packages/x/broken.rcl"], "");
    assert_eq!(status, 3, "{err}");
}

#[test]
fn links_may_share_storage_but_cannot_leave_the_project() {
    use std::os::unix::fs::symlink;
    let dir = Temp::new("local-links");
    let path = &dir.0;
    let library = "template greeting:\n    text: \"Hi\"\n";
    let entry = "import \"./lib.rcl\" as a\nimport \"./linked.rcl\" as b\noutput: render(a.greeting) + render(b.greeting)\n";
    fs::write(path.join("dir/main.rcl"), entry).unwrap();
    fs::write(path.join("dir/lib.rcl"), library).unwrap();
    symlink("lib.rcl", path.join("dir/linked.rcl")).unwrap();
    let limit = entry.len() + library.len();
    let arg = format!("--max-project-size={limit}B");
    let (status, _, err) = runcil(path, &["build", "--emit=plan", &arg, "dir/main.rcl"], "");
    assert_eq!(status, 0, "{err}");
    let plan = fs::read_to_string(path.join("main.plan.json")).unwrap();
    for name in ["lib.rcl", "linked.rcl"] {
        assert!(plan.contains(name));
    }
    assert!(!plan.contains(&path.display().to_string()));
    symlink("../good.rcl", path.join("dir/out.rcl")).unwrap();
    fs::write(path.join("dir/main.rcl"), "import \"./out.rcl\"\n").unwrap();
    let (status, _, err) = runcil(path, &["check", "dir/main.rcl"], "");
    assert_eq!(status, 3);
    assert!(err.contains("RCL2106"), "{err}");
    fs::write(path.join("dir/main.rcl"), "import \"./Lib.rcl\"\n").unwrap();
    let (status, _, err) = runcil(path, &["check", "dir/main.rcl"], "");
    assert_eq!(status, 3);
    assert!(err.contains("RCL2101"), "{err}");
}

#[test]
fn project_limits_are_checked_before_reading_or_building() {
    let dir = Temp::new("project-limits");
    let path = &dir.0;
    let source = "import \"./lib.rcl\"\n";
    fs::write(path.join("root.rcl"), source).unwrap();
    fs::write(path.join("lib.rcl"), "#".repeat(4096)).unwrap();
    for size in [
        "0",
        "1KB",
        "+1",
        "-1",
        "1.5MiB",
        "1 B",
        "",
        "18446744073709551615TiB",
    ] {
        for command in ["check", "run", "build"] {
            let (code, _, err) = runcil(path, &[command, "--max-file-size", size, "root.rcl"], "");
            assert_eq!(code, 2, "{size}: {err}");
            assert!(err.contains("positive size"), "{size}: {err}");
        }
    }
    let (status, _, err) = runcil(path, &["check", "--max-file-size=1", "root.rcl"], "");
    assert_eq!(status, 2, "{err}");
    for option in ["--max-project-size=4KiB", "--max-file-size=1KiB"] {
        let (status, _, err) = runcil(path, &["check", option, "root.rcl"], "");
        assert_eq!(status, 3, "{err}");
        assert!(err.contains("root.rcl:1:8: error RCL2107"), "{err}");
    }
    assert_eq!(
        runcil(path, &["check", "--max-file-size=4KiB", "root.rcl"], "").0,
        0
    );

    // The manifest sets a limit, and an option wins over it.
    for limit in ["maxFileSize: 1KiB", "maxProjectSize: 4096"] {
        let manifest = format!("language: 1\nlimits:\n  {limit}\n");
        fs::write(path.join("runcil.yaml"), manifest).unwrap();
        for command in ["check", "doc", "test", "lint", "run", "build"] {
            let (status, _, err) = runcil(path, &[command, "root.rcl"], "");
            assert_eq!(status, 3, "{command}, {limit}: {err}");
            assert!(err.contains("root.rcl:1:8: error RCL2107"), "{err}");
        }
        let options = ["--max-file-size=1MiB", "--max-project-size=1MiB"];
        let (status, _, err) = runcil(path, &["check", options[0], options[1], "root.rcl"], "");
        assert_eq!(status, 0, "{limit}: {err}");
    }
}

#[test]
fn an_error_of_the_manifest_is_an_error_of_every_command_that_loads_a_project() {
    let dir = Temp::new("manifest");
    let path = &dir.0;
    fs::create_dir(path.join("sub")).unwrap();
    // The errors of the scenario are not reported: nothing is checked.
    fs::write(path.join("sub/main.rcl"), "mesage \"Hello\"\n").unwrap();
    let manifest = "language: 1\nsecret:\n  token: {env: TOKEN}\nlimits: {maxFileSize: 0}\n";
    fs::write(path.join("runcil.yaml"), manifest).unwrap();
    for command in ["check", "doc", "test", "lint", "run", "build"] {
        let (status, out, err) = runcil(path, &[command, "sub/main.rcl"], "");
        assert_eq!((status, out.as_str()), (2, ""), "{command}: {err}");
        let lines: Vec<_> = err.lines().collect();
        assert_eq!(lines.len(), 2, "{command}: {err}");
        for (line, start) in lines.iter().zip([
            "runcil.yaml:2:1: error RCL6103: the manifest has no key secret",
            "runcil.yaml:4:23: error RCL6103: maxFileSize",
        ]) {
            assert!(line.starts_with(start), "{command}: {err}");
        }
    }
    // fmt loads no project.
    assert_eq!(runcil(path, &["fmt", "--check", "sub/main.rcl"], "").0, 0);

    // A valid scenario does not run either, above all not for a project that
    // needs a later tool.
    fs::write(path.join("sub/main.rcl"), "message \"Hello\"\n").unwrap();
    for (manifest, starts) in [
        ("language: 99\n", vec!["1:11: error: "]),
        (
            "language: 99\nnonsense: true\n",
            vec!["1:11: error: ", "2:1: error RCL6103: "],
        ),
        ("language: [\n", vec!["2:1: error RCL6101: "]),
        (
            "lint:\n  nosuchrule: error\n",
            vec!["1:1: error RCL6103: ", "2:3: error: "],
        ),
    ] {
        fs::write(path.join("runcil.yaml"), manifest).unwrap();
        for command in ["check", "doc", "test", "lint", "run", "build"] {
            let (status, out, err) = runcil(path, &[command, "sub/main.rcl"], "");
            assert_eq!((status, out.as_str()), (2, ""), "{command}: {err}");
            let lines: Vec<_> = err.lines().collect();
            assert_eq!(lines.len(), starts.len(), "{command}, {manifest:?}: {err}");
            for (line, start) in lines.iter().zip(&starts) {
                let start = format!("runcil.yaml:{start}");
                assert!(line.starts_with(&start), "{command}, {manifest:?}: {err}");
            }
        }
    }
}

#[test]
fn check_doc_and_build_select_the_source_for_the_build_target() {
    let temp = Temp::new("target");
    let dir = temp.0.join("targets");
    fs::create_dir_all(&dir).expect("mkdir");
    let files = [
        (
            "mac.rcl",
            "@unit.build(os): \"darwin\"\n\nmessage \"macOS only\"\n",
        ),
        (
            "linux.rcl",
            "## Linux only.\n\n@build(os): \"linux\"\nparam release: string = \"stable\"\n\n\
             @build(os): \"linux\"\nexec.read \"uname\" as info\n\n@build(arch): \"arm64\"\n\
             message \"arm\"\n",
        ),
    ];
    for (name, text) in files {
        fs::write(dir.join(name), text).expect("write a source");
    }
    // A directory leaves out the file that the target excludes. A file
    // that the command names is an error.
    assert_eq!(
        runcil(&temp.0, &["check", "--target=linux/amd64", "targets"], "").0,
        0
    );
    let (status, _, err) = runcil(
        &temp.0,
        &["check", "--target", "linux/amd64", "targets/mac.rcl"],
        "",
    );
    assert_eq!(status, 3, "{err}");
    assert!(err.contains("targets/mac.rcl:1:1: error RCL2108"), "{err}");
    assert_eq!(
        runcil(&temp.0, &["check", "--target=darwin/arm64", "targets"], "").0,
        0
    );
    for target in [
        "--target=windows/amd64",
        "--target=linux",
        "--target=Linux/amd64",
    ] {
        let (status, _, err) = runcil(&temp.0, &["check", target, "targets"], "");
        assert_eq!(status, 2, "{target}: {err}");
    }

    // doc lists no parameter that the target removes, and a selection
    // whose files are all left out is empty.
    let (status, linux, err) = runcil(
        &temp.0,
        &[
            "doc",
            "--format=json",
            "--target=linux/amd64",
            "targets/linux.rcl",
        ],
        "",
    );
    assert_eq!(status, 0, "{err}");
    assert!(linux.contains("\"release\""), "{linux}");
    let (status, darwin, err) = runcil(
        &temp.0,
        &[
            "doc",
            "--format=json",
            "--target=darwin/amd64",
            "targets/linux.rcl",
        ],
        "",
    );
    assert_eq!(status, 0, "{err}");
    assert!(!darwin.contains("\"release\""), "{darwin}");
    fs::remove_file(dir.join("linux.rcl")).expect("remove a source");
    let (status, _, err) = runcil(&temp.0, &["doc", "--target=linux/arm64", "targets"], "");
    assert_eq!(status, 2, "{err}");

    // The plan holds the steps of the target only.
    fs::write(
        dir.join("steps.rcl"),
        "@build(os): \"linux\"\nexec.read \"uname\"\n\n@build(arch): \"arm64\"\nmessage \"arm\"\n",
    )
    .expect("write a source");
    let steps = |target: &str| {
        let args = [
            "build",
            "--emit",
            "plan",
            "--target",
            target,
            "-o",
            "steps.json",
            "targets/steps.rcl",
        ];
        let (status, _, err) = runcil(&temp.0, &args, "");
        assert_eq!(status, 0, "{err}");
        let plan = fs::read_to_string(temp.0.join("steps.json")).expect("a plan");
        fs::remove_file(temp.0.join("steps.json")).expect("remove the plan");
        plan.matches("\"kind\": \"operation\"").count()
    };
    assert_eq!(steps("linux/arm64"), 2);
    assert_eq!(steps("linux/amd64"), 1);
    assert_eq!(steps("darwin/amd64"), 0);
}

#[test]
fn check_test_and_doc_take_the_profile_of_the_target() {
    let temp = Temp::new("os");
    fs::write(temp.0.join("site.rcl"), "exec \"uptime\"\n").expect("write a source");
    let rows: [(&[&str], i32); 8] = [
        (&["check", "--os=linux", "site.rcl"], 0),
        (
            &[
                "check",
                "--os",
                "darwin",
                "--target=linux/amd64",
                "site.rcl",
            ],
            0,
        ),
        (&["doc", "--os=linux", "site.rcl"], 0),
        (&["test", "--os", "darwin", "site.rcl"], 0),
        (&["check", "--os=windows", "site.rcl"], 2),
        (&["check", "--os=Linux", "site.rcl"], 2),
        (&["doc", "--os=", "site.rcl"], 2),
        (&["test", "--os=solaris", "site.rcl"], 2),
    ];
    for (args, want) in rows {
        let (status, _, err) = runcil(&temp.0, args, "");
        assert_eq!(status, want, "{args:?}: {err}");
        if want == 2 {
            assert!(err.contains("--os"), "{args:?}: {err}");
        }
    }
}

#[test]
fn run_checks_the_options_of_a_run_over_an_inventory_before_it_needs_a_kit() {
    let temp = Temp::new("inventory");
    fs::write(temp.0.join("site.rcl"), "exec \"uptime\"\n").expect("write a source");
    fs::write(temp.0.join("hosts.rcl"), "param inventory: Inventory\n").expect("write a source");
    fs::write(temp.0.join("linux.rcl"), "service \"nginx\"\n").expect("write a source");
    fs::write(temp.0.join("hosts.yaml"), "hosts:\n  web01: {}\n").expect("write a file");
    // Each row: the arguments, the status, and a part of the message.
    let rows: [(&[&str], i32, &str); 14] = [
        (
            &["run", "--become", "site.rcl"],
            2,
            "--become needs --inventory",
        ),
        (
            &["run", "--os=linux", "site.rcl"],
            2,
            "--os needs --inventory",
        ),
        (
            &["run", "--forks=3", "site.rcl"],
            2,
            "--forks needs --inventory",
        ),
        (
            &["run", "--limit=web", "site.rcl"],
            2,
            "--limit needs --inventory",
        ),
        (
            &["run", "--become-user=app", "site.rcl"],
            2,
            "needs --become",
        ),
        (
            &["run", "--ask-become-password", "site.rcl"],
            2,
            "needs --become",
        ),
        (&["run", "--verify=all", "site.rcl"], 2, "--verify"),
        (&["run", "--os=windows", "site.rcl"], 2, "--os"),
        (
            &["run", "--max-failures=0", "site.rcl"],
            2,
            "--max-failures",
        ),
        (&["run", "--forks", "two", "site.rcl"], 2, "--forks"),
        (&["run", "--user=a", "--user=b", "site.rcl"], 2, "twice"),
        (&["run", "--become=yes", "site.rcl"], 2, "takes no value"),
        (
            &["run", "--inventory=hosts.yaml", "--become", "hosts.rcl"],
            2,
            "parameter of the type Inventory",
        ),
        // The scenario is checked with the profile of the hosts.
        (
            &["run", "--inventory=hosts.yaml", "--os=darwin", "linux.rcl"],
            3,
            "RCL2104",
        ),
    ];
    for (args, want, part) in rows {
        let (status, _, err) = runcil(&temp.0, args, "");
        assert_eq!(status, want, "{args:?}: {err}");
        assert!(err.contains(part), "{args:?}: {err}");
    }
}

#[test]
fn test_checks_its_options_and_all_sources_before_it_needs_a_kit() {
    let temp = Temp::new("test");
    let dir = temp.0.join("dir");
    assert_eq!(
        runcil(&dir, &["test", "--offline"], ""),
        (0, String::new(), String::new())
    );
    assert!(!dir.join("cache").exists());
    for args in [
        &["test", "--link", "unknown"][..],
        &["test", "--target=linux/x86_64"],
        &["test", "--offline=yes"],
        &["test", "--max-file-size=0"],
        &["test", "--project-root"],
        &["test", "--no-cache", "absent.rcl"],
    ] {
        assert_eq!(runcil(&dir, args, "").0, 2, "{args:?}");
    }
    assert_eq!(
        runcil_with(&dir, &["test"], "", &[("RUNCIL_LINK", "unknown")]).0,
        2
    );
    assert_eq!(
        runcil_with(
            &dir,
            &["test", "--link=objects"],
            "",
            &[("RUNCIL_LINK", "unknown")]
        )
        .0,
        0
    );
    fs::write(dir.join("test.rcl"), "template label:\n    text: \"x\"\n\ntest \"name\":\n    template: label\n    expect: \"y\"\n").expect("write test");
    let (status, out, err) = runcil(
        &temp.0,
        &[
            "test",
            "--offline",
            "dir",
            "syntax.rcl",
            "./syntax.rcl",
            "quote.rcl",
        ],
        "",
    );
    assert_eq!(
        (status, out, err),
        (3, String::new(), format!("{SYNTAX}{QUOTE}"))
    );
    assert!(!temp.0.join("cache").exists());
}

#[test]
fn a_link_in_a_directory_that_points_nowhere_is_no_file() {
    use std::os::unix::fs::symlink;
    let temp = Temp::new("dangling");
    let dir = temp.0.join("dir");
    // Emacs marks a file that has changes with such a link.
    symlink("user@host.123", dir.join(".#ugly.rcl")).expect("link");
    symlink("loop.rcl", dir.join("loop.rcl")).expect("link");
    for (args, status, out) in [
        (&["check", "dir"][..], 0, ""),
        (&["lint", "dir"], 0, ""),
        (&["test", "dir"], 0, ""),
        (&["fmt", "--check", "dir"], 1, "dir/ugly.rcl\n"),
        (&["fmt", "dir"], 0, "dir/ugly.rcl\n"),
    ] {
        assert_eq!(
            runcil(&temp.0, args, ""),
            (status, out.to_owned(), String::new()),
            "{args:?}"
        );
    }
    // A path of the command line has to exist.
    for command in ["check", "lint", "test", "fmt"] {
        let (status, _, err) = runcil(&temp.0, &[command, "dir/.#ugly.rcl"], "");
        assert_eq!(status, 2, "{command}");
        assert_eq!(
            err, "runcil: dir/.#ugly.rcl: No such file or directory (os error 2)\n",
            "{command}"
        );
    }
}

/// Sets the mode of `path`, and tells whether it keeps this process out.
/// It does not for root.
fn lock(path: &Path, mode: u32) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
    if path.is_dir() {
        fs::read_dir(path).is_err()
    } else {
        fs::read(path).is_err()
    }
}

#[test]
fn a_file_that_cannot_be_read_hides_no_other_file() {
    let temp = Temp::new("unreadable");
    fs::write(temp.0.join("secret.rcl"), "message \"hi\"\n").expect("write");
    if !lock(&temp.0.join("secret.rcl"), 0) {
        return;
    }
    let denied = "runcil: secret.rcl: Permission denied (os error 13)\n";
    for command in ["check", "lint"] {
        for paths in [["syntax.rcl", "secret.rcl"], ["secret.rcl", "syntax.rcl"]] {
            let (status, _, err) = runcil(&temp.0, &[command, paths[0], paths[1]], "");
            assert_eq!(status, 3, "{command} {paths:?}");
            assert!(err.contains(denied) && err.contains(SYNTAX), "{err}");
        }
    }
    let args = ["fmt", "syntax.rcl", "secret.rcl", "dir/ugly.rcl"];
    assert_eq!(
        runcil(&temp.0, &args, ""),
        (3, "dir/ugly.rcl\n".to_owned(), format!("{SYNTAX}{denied}"))
    );

    // The same for a directory below the one of the command line.
    fs::write(temp.0.join("dir/z.rcl"), "message \"x\n").expect("write");
    assert!(lock(&temp.0.join("dir/sub"), 0));
    let (status, _, err) = runcil(&temp.0, &["check", "dir"], "");
    lock(&temp.0.join("dir/sub"), 0o755);
    assert_eq!(status, 3, "{err}");
    assert!(
        err.starts_with("runcil: dir/sub: Permission denied (os error 13)\ndir/z.rcl:1:9:"),
        "{err}"
    );

    // An error of the project is the same for each of its files.
    fs::write(temp.0.join("dir/runcil.yaml"), "language: 2\n").expect("write");
    let (status, _, err) = runcil(&temp.0, &["check", "dir", "syntax.rcl"], "");
    assert_eq!(status, 3, "{err}");
    assert_eq!(err.matches("dir/runcil.yaml:1:11").count(), 1, "{err}");
    assert!(err.ends_with(SYNTAX), "{err}");
}

#[test]
fn a_directory_that_cannot_be_listed_can_hold_a_scenario() {
    let temp = Temp::new("unlisted");
    fs::write(temp.0.join("dir/main.rcl"), "import \"./sub/good.rcl\"\n").expect("write");
    if !lock(&temp.0.join("dir"), 0o311) {
        return;
    }
    let rows = ["dir/main.rcl", "dir/sub/good.rcl", "dir/Main.rcl"];
    let results = rows.map(|path| runcil(&temp.0, &["check", path], ""));
    lock(&temp.0.join("dir"), 0o755);
    for result in &results[..2] {
        assert_eq!(*result, (0, String::new(), String::new()));
    }
    // Also on a volume that ignores the case.
    assert_eq!(results[2].0, 2, "{}", results[2].2);
}

#[test]
fn a_project_root_that_does_not_exist_is_named() {
    let temp = Temp::new("root");
    for (root, reason) in [
        ("nodir", "No such file or directory (os error 2)"),
        ("good.rcl", "not a directory"),
    ] {
        for command in ["check", "lint", "test", "doc", "run", "build"] {
            assert_eq!(
                runcil(&temp.0, &[command, "--project-root", root, "good.rcl"], ""),
                (2, String::new(), format!("runcil: {root}: {reason}\n")),
                "{command}"
            );
        }
    }
}

#[test]
fn an_argument_that_is_not_utf_8_is_named() {
    use std::os::unix::ffi::OsStrExt;
    let temp = Temp::new("bytes");
    for args in [
        &[&b"check"[..], b"\xff.rcl"][..],
        &[b"run", b"good.rcl", b"\xff"],
        &[b"\xff"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_runcil"))
            .args(args.iter().map(|arg| std::ffi::OsStr::from_bytes(arg)))
            .current_dir(&temp.0)
            .output()
            .expect("start runcil");
        let err = String::from_utf8_lossy(&out.stderr);
        let want = format!("runcil: the argument {} is not valid UTF-8:", args.len());
        assert_eq!(out.status.code(), Some(2), "{err}");
        assert!(err.starts_with(&want), "{err}");
        assert_eq!(err.lines().count(), 1, "{err}");
    }
}

#[test]
fn a_reader_that_ended_changes_no_status_and_stops_no_work() {
    let temp = Temp::new("pipe");
    fs::write(temp.0.join("dir/zebra.rcl"), "message   \"hi\"\n").expect("write");
    fs::create_dir(temp.0.join("history")).expect("mkdir");
    // Each command starts with a pipe that nobody reads, for its standard
    // output and for its standard error, and has the status that it has
    // with a reader.
    let rows: [(&[&str], i32); 14] = [
        (&["--help"], 0),
        (&["check", "--help"], 0),
        (&["run", "--help"], 0),
        (&["version"], 0),
        (&["cache", "dir"], 0),
        (&["toolchain", "list"], 0),
        (&["history"], 0),
        (&["doc", "good.rcl"], 0),
        (&["fmt", "--diff", "dir"], 0),
        (&["fmt", "--check", "dir"], 1),
        (&["fmt", "dir"], 0),
        (&["check", "syntax.rcl"], 3),
        (&["check", "missing.rcl"], 2),
        (&["check", "--bad"], 2),
    ];
    for (args, status) in rows {
        let closed = || {
            let (reader, writer) = std::io::pipe().expect("a pipe");
            drop(reader);
            writer
        };
        let got = Command::new(env!("CARGO_BIN_EXE_runcil"))
            .args(args)
            .current_dir(&temp.0)
            .env("RUNCIL_CACHE", temp.0.join("cache"))
            .env("RUNCIL_HISTORY", temp.0.join("history"))
            .stdout(closed())
            .stderr(closed())
            .status()
            .expect("start runcil");
        assert_eq!(got.code(), Some(status), "{args:?}");
    }
    for name in ["dir/ugly.rcl", "dir/zebra.rcl"] {
        let text = fs::read_to_string(temp.0.join(name)).expect("read");
        assert_eq!(text, "message \"hi\"\n", "{name}");
    }
}

/// A result that is not written counts as an error of the command line, also
/// if it is a text on standard output (tool.md, section "Exit status").
/// `/dev/full` of Linux acts as a file on a full disk.
#[test]
fn a_text_that_cannot_be_written_ends_with_2() {
    let temp = Temp::new("full-output");
    for args in [
        &["--help"][..],
        &["version"],
        &["cache", "dir"],
        &["doc", "good.rcl"],
        &["fmt", "--diff", "dir"],
        &["fmt", "--check", "dir"],
    ] {
        let Ok(full) = fs::OpenOptions::new().write(true).open("/dev/full") else {
            return;
        };
        let got = Command::new(env!("CARGO_BIN_EXE_runcil"))
            .args(args)
            .current_dir(&temp.0)
            .env("RUNCIL_CACHE", temp.0.join("cache"))
            .stdout(full)
            .output()
            .expect("start runcil");
        let err = String::from_utf8_lossy(&got.stderr);
        assert_eq!(got.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains("runcil: standard output: "), "{args:?}: {err}");
    }
}

#[test]
fn a_source_sends_no_escape_sequence_to_the_terminal() {
    let temp = Temp::new("escape");
    let title = "\x1b]0;owned\x07";
    let source = format!("message \"a\" + # {title}\x1b[2Jno error\n");
    let name = format!("{title}.rcl");
    for name in ["x.rcl", &name] {
        fs::write(temp.0.join(name), &source).expect("write");
    }
    fs::create_dir(temp.0.join("yaml")).expect("mkdir");
    fs::write(temp.0.join("yaml/a.rcl"), "message \"hi\"\n").expect("write");
    fs::write(temp.0.join("yaml/runcil.yaml"), format!("\"{title}\": 1\n")).expect("write");
    for (args, status) in [
        (&["check", "x.rcl"][..], 3),
        (&["fmt", "x.rcl"], 3),
        (&["lint", &name], 3),
        (&["check", &format!("no{name}")], 2),
        (&["check", &format!("--{title}")], 2),
        (&["check", "yaml/a.rcl"], 2),
    ] {
        let (got, _, err) = runcil(&temp.0, args, "");
        assert_eq!(got, status, "{args:?}: {err}");
        assert!(
            !err.contains(|c: char| c.is_control() && c != '\n'),
            "{args:?}: {err:?}"
        );
    }
}

#[test]
fn an_error_of_the_command_line_is_visible() {
    let temp = Temp::new("short");
    let hint = |command: &str| format!("Run runcil{command} --help for the usage.\n");
    // Only an error of the form of the command line points to the help.
    let rows: [(&[&str], String); 7] = [
        (
            &["check", "--bad"],
            format!("unknown option \"--bad\" of check\n{}", hint(" check")),
        ),
        (
            &["toolchain", "get"],
            format!("unknown command toolchain get\n{}", hint(" toolchain")),
        ),
        (
            &["bogus"],
            format!("unknown command \"bogus\"\n{}", hint("")),
        ),
        (&[], format!("no command\n{}", hint(""))),
        (
            &["build", "--link=merged", "-o", "good.rcl", "good.rcl"],
            "good.rcl: input and output are the same file, choose another path with -o\n".into(),
        ),
        (
            &["run", "--link=merged", "session.rcl"],
            "session.rcl: the scenario requires the session db, which nothing binds\n".into(),
        ),
        (
            &["build", "good.rcl"],
            "RUNCIL_LINK=fast: the mode is merged or objects\n".into(),
        ),
    ];
    fs::write(temp.0.join("session.rcl"), "session db: host\n").expect("write");
    for (args, text) in rows {
        assert_eq!(
            runcil_with(&temp.0, args, "", &[("RUNCIL_LINK", "fast")]),
            (2, String::new(), format!("runcil: {text}")),
            "{args:?}"
        );
    }

    // --help stands anywhere in the arguments of a command.
    for (args, start) in [
        (&["check", "good.rcl", "--help"][..], "usage: runcil check"),
        (&["toolchain", "list", "--help"], "usage: runcil toolchain"),
        (&["test", "good.rcl", "-h"], "usage: runcil test"),
    ] {
        let (status, out, err) = runcil(&temp.0, args, "");
        assert_eq!((status, err.as_str()), (0, ""), "{args:?}");
        assert!(out.starts_with(start), "{args:?}: {out}");
    }
}

#[test]
fn embedded_files_are_read_once_and_protected_from_build_output() {
    let temp = Temp::new("embedded");
    let path = &temp.0;
    fs::write(path.join("data"), b"\x00\xff").unwrap();
    fs::hard_link(path.join("data"), path.join("alias")).unwrap();
    fs::write(
        path.join("bytes.rcl"),
        "output: len(data: @embed.bytes(\"./data\"))\n",
    )
    .unwrap();
    assert_eq!(runcil(path, &["check", "bytes.rcl"], "").0, 0);
    for dest in ["data", "alias"] {
        let (code, _, err) = runcil(
            path,
            &["build", "--emit", "plan", "-o", dest, "bytes.rcl"],
            "",
        );
        assert_eq!(code, 2, "{err}");
        assert!(err.contains("same file"), "{err}");
        assert_eq!(fs::read(path.join(dest)).unwrap(), b"\x00\xff");
    }
    fs::write(path.join("text.rcl"), "output: @embed(\"./data\")\n").unwrap();
    let (code, _, err) = runcil(path, &["check", "text.rcl"], "");
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("text.rcl:1:16: error RCL1001"), "{err}");
}
