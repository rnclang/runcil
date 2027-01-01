//! Tests of files of Ansible in an import: what `check` and `lint` say about
//! them, and which files they take.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A directory with files, removed at the end.
struct Temp(PathBuf);

impl Temp {
    fn new(name: &str, files: &[(&str, &str)]) -> Temp {
        // Tests run at the same time, and two of them can choose one name.
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("imports-{name}-{}-{count}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (path, text) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
            fs::write(path, text).expect("write a file");
        }
        Temp(dir)
    }

    /// The run reached the build and reported the missing parts for this lock.
    fn stopped_at_build(&self, err: &str) -> bool {
        let host = rcl_toolchain::Target::host().expect("the host");
        let missing = support::no_toolchain(host.name(), &self.0.join("cache"), false);
        err.lines().any(|line| line == missing)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The status and standard error of `runcil` with `args` in `dir`. Keep runs
/// offline with a private cache so they stop before building the program.
fn runcil(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_runcil"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env_remove("RUNCIL_TOOLCHAIN")
        .env_remove("RUNCIL_LINK")
        .env("RUNCIL_CACHE", dir.join("cache"))
        .env("RUNCIL_OFFLINE", "1")
        .env("RUNCIL_HISTORY", "off")
        .output()
        .expect("start runcil");
    (
        out.status.code().expect("an exit status"),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn check(dir: &Temp) -> (i32, String) {
    runcil(&dir.0, &["check", "--os=linux", "main.rcl"])
}

const MAIN: &str = "import \"./roles/web\" as web\n\nweb\n";

/// A task that the converter reports.
const GAP: &str = "- command: /usr/local/bin/export\n  async: 600\n  poll: 0\n";

#[test]
fn check_counts_the_notes_and_lint_shows_them() {
    let dir = Temp::new(
        "notes",
        &[
            ("main.rcl", MAIN),
            (
                "roles/web/tasks/main.yml",
                "- debug: {msg: a}\n- template: {src: a.j2, dest: /srv/a}\n",
            ),
            ("roles/web/templates/a.j2", "text\n"),
        ],
    );
    let (status, err) = check(&dir);
    assert_eq!(status, 0, "{err}");
    assert_eq!(
        err,
        "runcil: main.rcl: 1 note about files of Ansible: runcil lint shows them\n"
    );
    let (status, err) = runcil(&dir.0, &["lint", "--os=linux", "main.rcl"]);
    assert_eq!(status, 0, "{err}");
    assert!(
        err.starts_with("roles/web/tasks/main.yml:2: note: if dest is a symbolic link"),
        "{err}"
    );
}

#[test]
fn an_error_shows_the_line_of_the_file_of_ansible() {
    let dir = Temp::new(
        "gap",
        &[
            ("main.rcl", MAIN),
            (
                "roles/web/tasks/main.yml",
                "- debug: {msg: a}\n- include_tasks: more.yml\n",
            ),
            ("roles/web/tasks/more.yml", GAP),
        ],
    );
    let (status, err) = check(&dir);
    assert_eq!(status, 3, "{err}");
    assert!(
        err.starts_with("roles/web/tasks/more.yml:1:1: error RCL2110: not converted: "),
        "{err}"
    );
    assert!(
        err.contains("1 | - command: /usr/local/bin/export\n"),
        "{err}"
    );
}

#[test]
fn doc_names_the_file_of_ansible() {
    let dir = Temp::new(
        "doc",
        &[
            ("main.rcl", MAIN),
            ("roles/web/tasks/main.yml", "- command: a\n"),
        ],
    );
    let out = Command::new(env!("CARGO_BIN_EXE_runcil"))
        .args(["doc", "main.rcl"])
        .current_dir(&dir.0)
        .output()
        .expect("start runcil");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("Imports `roles/web/tasks/main.yml` as `web`."),
        "{text}"
    );
}

/// Nobody finds a file with the name that the converter gives to a module.
#[test]
fn doc_names_the_templates_by_the_file_of_ansible() {
    let loop_ = "{% for w in words %}\n{% if w != 'a' %}\n{{ w }}\n{% endif %}\n{% endfor %}\n";
    let files = [
        (
            "site.yml",
            "- hosts: localhost\n  vars: {words: [a, b]}\n  tasks:\n    - template: {src: t.j2, dest: /srv/t}\n",
        ),
        ("templates/t.j2", loop_),
    ];
    let dir = Temp::new("doc-templates", &files);
    for format in ["md", "json"] {
        let out = Command::new(env!("CARGO_BIN_EXE_runcil"))
            .args(["doc", "--format", format, "site.yml"])
            .current_dir(&dir.0)
            .output()
            .expect("start runcil");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("site.yml"), "{text}");
        assert!(!text.contains("//"), "{text}");
    }
}

/// An error in the module is one of the source that nobody sees.
#[test]
fn an_error_of_the_module_says_what_it_is_about() {
    let dir = Temp::new(
        "module",
        &[
            ("main.rcl", MAIN),
            (
                "roles/web/tasks/main.yml",
                "- command: a\n- package: {name: nginx}\n",
            ),
        ],
    );
    let (status, err) = runcil(&dir.0, &["check", "--os=darwin", "main.rcl"]);
    assert_eq!(status, 3, "{err}");
    let first = err.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("roles/web/tasks/main.yml:2:1: error RCL"),
        "{err}"
    );
    assert!(
        first.ends_with(", in the source that runcil convert writes for this file"),
        "{err}"
    );
    assert!(err.contains("2 | - package: {name: nginx}\n"), "{err}");
}

/// The parameters of the module are those of the role, and no message has a
/// name that only the tool knows.
#[test]
fn a_missing_argument_names_the_role() {
    let dir = Temp::new(
        "argument",
        &[
            ("main.rcl", MAIN),
            (
                "roles/web/tasks/main.yml",
                "- file: {path: \"{{ web_dir }}\", state: directory}\n",
            ),
        ],
    );
    let (status, err) = check(&dir);
    assert_eq!(status, 3, "{err}");
    let first = err.lines().next().unwrap_or_default();
    assert_eq!(
        first,
        "main.rcl:3:1: error RCL2203: the argument web_dir of roles/web/tasks/main.yml is not bound"
    );
}

#[test]
fn a_file_that_gives_no_module() {
    let rows: [(&str, &str, &str, &str); 4] = [
        (
            "syntax",
            "./roles/web",
            "- a: [\n",
            "roles/web/tasks/main.yml:2:1: error RCL2110",
        ),
        (
            "map",
            "./roles/web/tasks/main.yml",
            "a: 1\n",
            "main.rcl:1:8: error RCL2110",
        ),
        (
            "missing",
            "./roles/web/tasks/other.yml",
            "",
            "main.rcl:1:8: error RCL2101",
        ),
        ("role", "./roles/db", "", "main.rcl:1:8: error RCL2101"),
    ];
    for (name, path, tasks, head) in rows {
        let main = format!("import \"{path}\" as web\n\nweb\n");
        let files = [("main.rcl", &*main), ("roles/web/tasks/main.yml", tasks)];
        let dir = Temp::new(name, &files);
        let (status, err) = check(&dir);
        assert_eq!(status, 3, "{name}: {err}");
        assert!(err.starts_with(head), "{name}: {err}");
    }
}

#[test]
fn the_manifest_accepts_only_what_needs_it() {
    let manifest = |path: &str| format!("language: 1\nansible:\n  accept:\n    - {path}\n");
    let rows = [
        (
            "roles/web/tasks/main.yml",
            "runcil.yaml:4:7: error: ansible.accept: nothing of roles/web/tasks/main.yml needs it, so remove the entry\n",
        ),
        (
            "roles/web/tasks/other.yml",
            "runcil.yaml:4:7: error: ansible.accept: the project has no file roles/web/tasks/other.yml\n",
        ),
        (
            "../web.yml",
            "runcil.yaml:4:7: error: \"../web.yml\" is no path of a file from the root\n",
        ),
    ];
    for (path, message) in rows {
        let dir = Temp::new(
            "accept",
            &[
                ("runcil.yaml", &*manifest(path)),
                ("main.rcl", MAIN),
                ("roles/web/tasks/main.yml", "- command: a\n"),
            ],
        );
        let (status, err) = check(&dir);
        assert_eq!((status, &*err), (2, message), "{path}");
    }
    // A file that this scenario does not import is not judged.
    let dir = Temp::new(
        "accept",
        &[
            ("runcil.yaml", &*manifest("tasks/other.yml")),
            ("main.rcl", MAIN),
            ("roles/web/tasks/main.yml", "- command: a\n"),
            ("tasks/other.yml", "- command: a\n"),
        ],
    );
    assert_eq!(check(&dir).0, 0);
}

/// The rules for local paths and the limits hold for each file that the
/// converter reads.
#[test]
fn every_file_is_inside_the_project_and_below_the_limits() {
    let tasks = "- copy: {src: page, dest: /srv/page}\n";
    let limits = "language: 1\nlimits:\n  maxFileSize: 100\n";
    let page = "a".repeat(101);
    let dir = Temp::new(
        "limits",
        &[
            ("runcil.yaml", limits),
            ("main.rcl", MAIN),
            ("roles/web/tasks/main.yml", tasks),
            ("roles/web/files/page", &page),
        ],
    );
    let (status, err) = check(&dir);
    assert_eq!(status, 3, "{err}");
    let first = err.lines().next().unwrap_or_default();
    assert_eq!(
        first,
        "main.rcl:1:8: error RCL2107: file or project exceeds its size limit: \"roles/web/files/page\""
    );

    let dir = Temp::new(
        "outside",
        &[
            ("project/main.rcl", MAIN),
            ("project/roles/web/tasks/main.yml", tasks),
            ("page", "text\n"),
        ],
    );
    let files = dir.0.join("project/roles/web/files");
    fs::create_dir(&files).expect("mkdir");
    std::os::unix::fs::symlink("../../../../page", files.join("page")).expect("a link");
    let (status, err) = runcil(&dir.0, &["check", "--os=linux", "project/main.rcl"]);
    assert_eq!(status, 3, "{err}");
    let first = err.lines().next().unwrap_or_default();
    assert_eq!(
        first,
        "project/main.rcl:1:8: error RCL2106: invalid path or path outside the project: \"roles/web/files/page\""
    );
}

/// An error about a directory stands in a file, which the manifest can accept.
#[test]
fn a_place_without_a_file() {
    let dir = Temp::new(
        "directory",
        &[
            ("main.rcl", MAIN),
            (
                "roles/web/meta/main.yml",
                "dependencies: [{role: common}]\n",
            ),
            ("roles/web/tasks/main.yml", "- command: a\n"),
            ("roles/common/tasks/main/one.yml", "- command: b\n"),
        ],
    );
    let (status, err) = check(&dir);
    assert_eq!(status, 3, "{err}");
    assert!(
        err.starts_with(
            "roles/common/tasks/main/one.yml:1:1: error RCL2110: not converted: the directory tasks/main of the role"
        ),
        "{err}"
    );
}

/// Two roles that depend on the same one report its places once.
#[test]
fn a_shared_dependency() {
    let dir = Temp::new(
        "shared",
        &[
            (
                "main.rcl",
                "import \"./roles/web\" as web\nimport \"./roles/db\" as db\n\nweb\n\ndb\n",
            ),
            (
                "roles/web/meta/main.yml",
                "dependencies: [{role: common}]\n",
            ),
            ("roles/web/tasks/main.yml", "- command: a\n"),
            ("roles/db/meta/main.yml", "dependencies: [{role: common}]\n"),
            ("roles/db/tasks/main.yml", "- command: b\n"),
            ("roles/common/tasks/main.yml", GAP),
        ],
    );
    let (status, err) = check(&dir);
    assert_eq!(status, 3, "{err}");
    assert_eq!(err.matches("error RCL2110").count(), 1, "{err}");
    assert!(
        err.starts_with("roles/common/tasks/main.yml:1:1: "),
        "{err}"
    );
}

/// The error stands at the import, because the file as a whole is wrong.
#[test]
fn a_file_that_is_no_list_of_tasks() {
    let rows = [
        (
            "plays",
            "- hosts: all\n  tasks: []\n",
            "the file is no list of tasks",
        ),
        (
            "mixed",
            "- hosts: all\n- command: a\n",
            "all.yml:2: the file has a task here and a play in line 1",
        ),
        (
            "none",
            "[]\n",
            "all.yml:1: the list has neither plays nor tasks",
        ),
        ("mapping", "a: b\n", "the file is no list of tasks"),
    ];
    for (name, tasks, text) in rows {
        let main = "import \"./all.yml\"\n\nall\n";
        let dir = Temp::new(name, &[("main.rcl", main), ("all.yml", tasks)]);
        let (status, err) = check(&dir);
        assert_eq!(status, 3, "{name}: {err}");
        assert!(
            err.starts_with("main.rcl:1:8: error RCL2110") && err.contains(text),
            "{name}: {err}"
        );
    }
}

/// Two dependencies that depend on the same role: it runs once.
#[test]
fn a_dependency_of_two_dependencies() {
    let meta = |roles: &str| format!("dependencies: [{roles}]\n");
    let common = "{role: common}";
    let dir = Temp::new(
        "diamond",
        &[
            ("main.rcl", MAIN),
            ("roles/web/meta/main.yml", &meta("{role: a}, {role: b}")),
            ("roles/web/tasks/main.yml", "- command: web\n"),
            ("roles/a/meta/main.yml", &meta(common)),
            ("roles/a/tasks/main.yml", "- command: a\n"),
            ("roles/b/meta/main.yml", &meta(common)),
            ("roles/b/tasks/main.yml", "- command: b\n"),
            ("roles/common/tasks/main.yml", "- command: common\n"),
        ],
    );
    let (status, err) = check(&dir);
    assert_eq!(status, 0, "{err}");
}

/// The system goes up from the directory that a link names.
#[test]
fn an_include_above_a_link() {
    let dir = Temp::new(
        "above",
        &[
            ("main.rcl", MAIN),
            (
                "shared/web/tasks/main.yml",
                "- include_tasks: ../../common/x.yml\n",
            ),
            ("shared/common/x.yml", GAP),
            ("roles/README.md", ""),
        ],
    );
    let link = dir.0.join("roles/web");
    std::os::unix::fs::symlink("../shared/web", link).expect("a link");
    let (status, err) = check(&dir);
    assert_eq!(status, 3, "{err}");
    let head = "shared/common/x.yml:1:1: error RCL2110: not converted: ";
    assert!(err.starts_with(head), "{err}");
}

/// An entry of the manifest is judged only after a conversion.
#[test]
fn an_error_comes_before_a_needless_entry() {
    let accept = "language: 1\nansible:\n  accept:\n    - roles/web/tasks/main.yml\n";
    let dir = Temp::new(
        "first",
        &[
            ("runcil.yaml", accept),
            ("main.rcl", MAIN),
            ("roles/web/tasks/main.yml", GAP),
            ("roles/web/defaults/main.yml", "a: [\n"),
        ],
    );
    let (status, err) = check(&dir);
    assert_eq!(status, 3, "{err}");
    let head = "roles/web/defaults/main.yml:2:1: error RCL2110";
    assert!(err.starts_with(head), "{err}");
}

/// The name of a file has the letters of the disk, whatever the volume does.
#[test]
fn the_manifest_spells_a_file_as_the_disk_does() {
    let accept = "language: 1\nansible:\n  accept:\n    - roles/web/tasks/Main.yml\n";
    let dir = Temp::new(
        "letters",
        &[
            ("runcil.yaml", accept),
            ("main.rcl", MAIN),
            ("roles/web/tasks/main.yml", GAP),
        ],
    );
    let (status, err) = check(&dir);
    let want = "runcil.yaml:4:7: error: ansible.accept: the project has no file roles/web/tasks/Main.yml\n";
    assert_eq!((status, &*err), (2, want));
}

/// A file that cannot be read as YAML with its variables is an error, and not
/// a file that the role does not have.
#[test]
fn a_file_that_is_no_text_or_no_mapping() {
    let dir = Temp::new(
        "latin",
        &[
            ("main.rcl", MAIN),
            ("roles/web/tasks/main.yml", "- command: a\n"),
        ],
    );
    fs::create_dir(dir.0.join("roles/web/meta")).expect("mkdir");
    let bytes = b"---\n# caf\xe9\ndependencies: []\n";
    fs::write(dir.0.join("roles/web/meta/main.yml"), bytes).expect("write a file");
    let (status, err) = check(&dir);
    assert_eq!(status, 3, "{err}");
    let head = "roles/web/meta/main.yml:2:1: error RCL2110: \"./roles/web\" gives no module: the file is not UTF-8";
    assert!(err.starts_with(head), "{err}");
    let (status, err) = runcil(&dir.0, &["convert", "roles/web", "-o", "out"]);
    let want = "runcil: roles/web/meta/main.yml:2: the file is not UTF-8\n";
    assert_eq!((status, &*err), (2, want));

    let dir = Temp::new(
        "list",
        &[
            ("main.rcl", MAIN),
            ("roles/web/defaults/main.yml", "# Ports.\n- port: 80\n"),
            ("roles/web/tasks/main.yml", "- command: a\n"),
        ],
    );
    let (status, err) = check(&dir);
    assert_eq!(status, 3, "{err}");
    let head = "roles/web/defaults/main.yml:2:1: error RCL2110: \"./roles/web\" gives no module: the file holds no mapping";
    assert!(err.starts_with(head), "{err}");
}

/// A run does not change this machine for a play that is for other hosts.
#[test]
fn a_run_of_a_play_for_other_hosts() {
    let play = |head: &str| format!("- {head}\n  tasks:\n    - command: a\n");
    let hosts = "hosts: {web1: {}}\n";
    let other = "the play is for the hosts web, !db, and the run would change this machine: only a play with hosts: localhost or connection: local does that";
    let rows: [(&str, &[&str], &str); 3] = [
        ("hosts: web:!db", &["run", "site.yml"], other),
        ("hosts: web:!db", &["run", "--dry-run", "site.yml"], other),
        (
            "hosts: localhost",
            &["run", "--inventory", "hosts.yaml", "site.yml"],
            "the play works on this machine, so the run takes no --inventory",
        ),
    ];
    for (head, args, message) in rows {
        let files = [("site.yml", &*play(head)), ("hosts.yaml", hosts)];
        let dir = Temp::new("other", &files);
        let (status, err) = runcil(&dir.0, args);
        let want = format!("runcil: site.yml:1: {message}\n");
        assert_eq!((status, &*err), (2, &*want), "{args:?}");
        let (status, err) = runcil(&dir.0, &["check", "--os=linux", "site.yml"]);
        assert_eq!(status, 0, "{err}");
    }
}

/// A role in the working directory, and a project around it.
#[test]
fn a_role_is_one_scenario() {
    let dir = Temp::new(
        "role",
        &[
            ("runcil.yaml", "language: 1\n"),
            ("other/site.yml", "- hosts: all\n"),
            ("roles/web/tasks/main.yml", GAP),
            ("roles/web/main.rcl", "not read\n"),
        ],
    );
    let head = "roles/web/tasks/main.yml:1:1: error RCL2110: not converted: ";
    let (status, err) = runcil(&dir.0, &["check", "--os=linux", "roles/web"]);
    assert_eq!(status, 3, "{err}");
    assert!(err.starts_with(head), "{err}");
    let (status, err) = runcil(&dir.0.join("roles/web"), &["check", "--os=linux", "."]);
    assert_eq!(status, 3, "{err}");
    assert!(err.starts_with(&head["roles/web/".len()..]), "{err}");
    let dir = Temp::new("role", &[("tasks/main.yml", "- command: a\n")]);
    let (status, err) = runcil(&dir.0, &["build", "."]);
    assert_eq!(status, 2, "{err}");
    assert!(err.starts_with("runcil: build . needs -o"), "{err}");
}

#[test]
fn lint_shows_the_notes_of_a_playbook() {
    let dir = Temp::new(
        "notes",
        &[
            (
                "site.yml",
                "- hosts: web\n  tasks:\n    - debug: {msg: \"{{ port }}\"}\n",
            ),
            ("group_vars/all.yml", "port: 80\n"),
        ],
    );
    let (status, err) = runcil(&dir.0, &["lint", "--deny", "site.yml"]);
    let want = "site.yml:1: note: the files of group_vars next to the playbook are not read: only runcil run reads the variables of its hosts\n\
                site.yml:3: note: the variable port became the parameter port\n";
    assert_eq!((status, &*err), (0, want));
}

/// Only a run reads the variables of the hosts, so what a playbook needs in the
/// manifest is not the same for a check and a run.
#[test]
fn the_manifest_accepts_for_a_check_what_a_run_does_not_need() {
    let files = [
        (
            "runcil.yaml",
            "language: 1\nansible:\n  accept:\n    - site.yml\n",
        ),
        (
            "site.yml",
            "- hosts: localhost\n  tasks:\n    - debug: {msg: \"{{ conf.a }}\"}\n",
        ),
        ("group_vars/all.yml", "conf: {a: 5}\n"),
    ];
    let dir = Temp::new("both", &files);
    let (status, err) = runcil(&dir.0, &["check", "--os=linux", "site.yml"]);
    assert_eq!(status, 0, "{err}");
    let (_, err) = runcil(&dir.0, &["run", "--dry-run", "site.yml"]);
    assert!(!err.contains("ansible.accept"), "{err}");
}

/// The plays of a playbook and of those that it imports are one scenario. An
/// error of an imported playbook stands at its line there, as in a check.
#[test]
fn a_run_of_an_imported_playbook() {
    let site = "- import_playbook: web.yml\n- import_playbook: db.yml\n";
    let db = "- hosts: localhost\n  tasks: [{command: b}]\n";
    let web = |task: &str| format!("- hosts: localhost\n  tasks:\n    - {task}\n");
    let good = web("command: a");
    let files = [("site.yml", site), ("web.yml", &*good), ("db.yml", db)];
    let dir = Temp::new("imports", &files);
    let (status, err) = runcil(&dir.0, &["check", "site.yml"]);
    assert_eq!(status, 0, "{err}");
    // The run comes to the program, which only a toolchain can build.
    let (status, err) = runcil(&dir.0, &["run", "--dry-run", "site.yml"]);
    assert_eq!(status, 1, "{err}");
    assert!(dir.stopped_at_build(&err), "{err}");
    let bad = web("command: a\n      loop_with: b");
    let files = [("site.yml", site), ("web.yml", &*bad), ("db.yml", db)];
    let dir = Temp::new("wrong-import", &files);
    for command in ["check", "run"] {
        let (status, err) = runcil(&dir.0, &[command, "site.yml"]);
        assert_eq!(status, 3, "{err}");
        assert!(err.starts_with("web.yml:3:"), "{err}");
    }
}

/// An error about a file that the entry includes names that file.
#[test]
fn an_error_of_another_file_than_the_entry() {
    let files = [
        (
            "plays/site.yml",
            "- hosts: localhost\n  tasks:\n    - import_tasks: ../common/t.yml\n",
        ),
        (
            "plays/big.yml",
            "- hosts: localhost\n  tasks:\n    - copy: {src: big, dest: /srv/a}\n",
        ),
        ("common/t.yml", "- command: a\n"),
        ("plays/big", &"a".repeat(2000)),
    ];
    let dir = Temp::new("other-file", &files);
    for (path, want) in [
        ("plays/site.yml", "common/t.yml is outside the project root"),
        (
            "plays/big.yml",
            "big exceeds the file or project size limit",
        ),
    ] {
        let args = ["check", "--os=linux", "--max-file-size=1000", path];
        let (status, err) = runcil(&dir.0, &args);
        assert_eq!(status, 2, "{err}");
        assert!(err.trim_end().ends_with(want), "{err}");
        assert!(!err.contains("entry"), "{err}");
    }
}

/// `lint` does not read the variables of the hosts, so `run` shows its notes
/// about them itself.
#[test]
fn a_run_shows_the_notes_that_lint_has_not() {
    let files = [
        (
            "site.yml",
            "- hosts: localhost\n  tasks:\n    - debug: {msg: a}\n    - copy: {content: \"{{ pw }}\", dest: /srv/pw}\n",
        ),
        (
            "group_vars/all.yml",
            "pw: !vault |\n  $ANSIBLE_VAULT;1.1;AES256\n  00\n",
        ),
    ];
    let dir = Temp::new("run-notes", &files);
    let (_, err) = runcil(&dir.0, &["run", "site.yml"]);
    assert!(err.contains("group_vars/all.yml:1: note: "), "{err}");
}

/// The name of a role can have a dot in it.
#[test]
fn build_takes_the_whole_name_of_a_role() {
    let files = [("roles/acme.web/tasks/main.yml", "- command: a\n")];
    let dir = Temp::new("dotted", &files);
    let args = ["build", "--emit=plan", "roles/acme.web"];
    let (status, err) = runcil(&dir.0, &args);
    assert_eq!(status, 0, "{err}");
    let made = fs::read_dir(&dir.0).expect("the directory");
    let made = made.map(|e| e.expect("an entry").file_name());
    let made: Vec<_> = made.filter(|name| name != "roles").collect();
    assert_eq!(made.len(), 1, "{made:?}");
    let name = made[0].to_string_lossy();
    assert!(name.starts_with("acme.web."), "{name}");
}

const PLAY: &str = "- hosts: web\n  tasks:\n    - command: a\n      become: true\n    - command: \"echo {{ port }}\"\n";
const HOSTS: &str = "[web]\nweb1 port=80\n";

/// Everything that a run over an inventory refuses before it builds a program.
#[test]
fn a_run_over_an_inventory_that_starts_nothing() {
    let play = |hosts: &str| PLAY.replace("web", hosts);
    let root = "the task has no become: true, and it would work as root: with --ask-become-password, the whole session of a host works through sudo";
    let rows: [(&str, &str, &[&str], &str); 20] = [
        (
            PLAY,
            HOSTS,
            &["--inventory=none"],
            "the inventory none cannot be read: ",
        ),
        (
            PLAY,
            HOSTS,
            &["--inventory=vars"],
            "it is a directory, and a run takes one file",
        ),
        (
            PLAY,
            HOSTS,
            &["--inventory=hosts", "--inventory=hosts"],
            "--inventory is given twice",
        ),
        (PLAY, "[web\n", &["--inventory=hosts"], "runcil: hosts:1: "),
        (
            PLAY,
            "[web]\nweb1 port=80 ansible_connection=local\n",
            &["--inventory=hosts"],
            "runcil: hosts:2: not converted: ansible_connection is not converted",
        ),
        (
            &play("web[0]"),
            HOSTS,
            &["--inventory=hosts"],
            "runcil: site.yml:1: hosts has \"web[0]\"",
        ),
        (
            &play("web:db"),
            "[web]\nweb1 port=80\nweb2 port=80 ansible_become=true\n",
            &["--inventory=hosts"],
            "runcil: hosts:3: not converted: ansible_become is not converted",
        ),
        (
            PLAY,
            HOSTS,
            &["--inventory=hosts", "--ask-become-password"],
            root,
        ),
        (
            &PLAY.replace("become: true", "become: false"),
            HOSTS,
            &["--inventory=hosts", "--become"],
            "runcil: site.yml:3: the task has become: false, and it would work as root: with --become, ",
        ),
        (
            &PLAY.replace("      become: true\n", ""),
            HOSTS,
            &["--inventory=hosts", "--ask-become-password"],
            "--ask-become-password needs --become",
        ),
        (
            PLAY,
            HOSTS,
            &["--inventory=hosts", "--become", "--become-user=app"],
            "a task has become: true, and with --become-user its sudo would start from that user",
        ),
        (
            &play("\"web db\""),
            HOSTS,
            &["--inventory=hosts"],
            "runcil: site.yml:1: hosts has \"web db\": write a comma between two entries",
        ),
        (
            &PLAY.replace("become: true", "become_user: app"),
            HOSTS,
            &["--inventory=hosts", "--become"],
            "runcil: site.yml:3: the task has become_user: app, and it would work as root: with --become, ",
        ),
        (
            &(PLAY.to_owned() + "    - command: b\n      become_user: app\n"),
            HOSTS,
            &["--inventory=hosts", "--ask-become-password"],
            "runcil: site.yml:6: the task has no become: true, and it would work as root",
        ),
        (
            &PLAY.replace("become: true", "delegate_to: localhost"),
            HOSTS,
            &["--inventory=hosts", "--become"],
            "runcil: site.yml:3: the task works on this machine, and with --become ",
        ),
        // A task of a local play among others, and hosts of the second play.
        (
            &(PLAY.replace(
                "true\n    - command",
                "true\n    - become: true\n      command",
            ) + "- hosts: localhost\n  tasks: [{command: b}]\n"),
            HOSTS,
            &["--inventory=hosts", "--become"],
            "runcil: site.yml:8: the task works on this machine, and with --become ",
        ),
        (
            &(PLAY.to_owned() + &play("web db")),
            HOSTS,
            &["--inventory=hosts"],
            "runcil: site.yml:6: hosts has \"web db\": write a comma between two entries",
        ),
        (
            &PLAY.replace("become: true", "become: true\n      become_user: app"),
            "[web]\nweb1 port=80 ansible_become_user=root\n",
            &["--inventory=hosts"],
            "runcil: hosts:2: ansible_become_user is not converted: it wins over become_user of the task at site.yml:3",
        ),
        (
            PLAY,
            "[web]\nweb1 port=80 ansible_become=\"{{ x }}\"\n",
            &["--inventory=hosts", "--become"],
            "runcil: hosts:2: not converted: ansible_become is not converted",
        ),
        (
            PLAY,
            "[web]\nweb1 port=80\n[web:vars]\nansible_become_method=\"{{ x }}\"\n",
            &["--inventory=hosts"],
            "runcil: hosts:4: not converted: ansible_become_method is not converted",
        ),
    ];
    for (play, hosts, options, message) in rows {
        let files = [
            ("site.yml", play),
            ("hosts", hosts),
            ("vars/a.yml", "a: 1\n"),
        ];
        let dir = Temp::new("over", &files);
        let args = [&["run"], options, &["site.yml"]].concat();
        let (status, err) = runcil(&dir.0, &args);
        assert_eq!(status, 2, "{args:?}: {err}");
        assert!(err.contains(message), "{args:?}: {err}");
    }
}

/// The other runs come to the program, which only a machine with a toolchain
/// can build: tests/run-over-hosts.sh runs one.
#[test]
fn a_run_over_an_inventory_that_starts() {
    let local = HOSTS.to_owned() + "web2 port=80 ansible_connection=local\n";
    let own = "hosts:\n  web1: {groups: [web], vars: {port: 80}}\n";
    let accept = "language: 1\nansible:\n  accept: [hosts]\n";
    let rows: [(&str, &str, &str, &str); 4] = [
        ("hosts", HOSTS, "language: 1\n", ""),
        (
            "hosts",
            &local,
            accept,
            "hosts:3: not converted: ansible_connection is not converted",
        ),
        ("hosts.yaml", own, "language: 1\n", ""),
        (
            "hosts",
            "[db]\ndb1 port=80\n",
            "language: 1\n",
            "runcil: site.yml:1: the inventory has no host and no group web\n",
        ),
    ];
    for (name, hosts, manifest, note) in rows {
        let files = [("site.yml", PLAY), (name, hosts), ("runcil.yaml", manifest)];
        let dir = Temp::new("starts", &files);
        let (status, err) = runcil(&dir.0, &["run", "--inventory", name, "site.yml"]);
        assert_eq!(status, 1, "{name}: {err}");
        assert!(
            dir.stopped_at_build(&err) && err.contains(note),
            "{name}: {err}"
        );
    }
    // Each play has its own hosts, and one can be for this machine.
    let local = "- hosts: localhost\n  tasks: [{command: b}]\n";
    let site = PLAY.to_owned() + &PLAY.replace("web", "db") + local;
    let files = [
        ("site.yml", &*site),
        ("hosts", HOSTS),
        ("runcil.yaml", "language: 1\n"),
    ];
    let dir = Temp::new("starts-plays", &files);
    let (status, err) = runcil(&dir.0, &["run", "--inventory=hosts", "site.yml"]);
    let note = "runcil: site.yml:6: the inventory has no host and no group db\n";
    assert_eq!(status, 1, "{err}");
    assert!(dir.stopped_at_build(&err) && err.contains(note), "{err}");
    // The tasks of the module say themselves that they have become: true.
    let files = [
        (
            "site.yml",
            "- hosts: web\n  roles: [r]\n  tasks: [{import_tasks: more.yml}]\n",
        ),
        ("roles/r/tasks/main.yml", "- command: a\n  become: true\n"),
        ("more.yml", "- command: b\n  become: true\n"),
        ("hosts", HOSTS),
        ("runcil.yaml", "language: 1\n"),
    ];
    let dir = Temp::new("starts-modules", &files);
    let run = |options: &[&str]| {
        let (status, err) = runcil(&dir.0, &[&["run"], options, &["site.yml"]].concat());
        assert!(
            status == 1 && dir.stopped_at_build(&err),
            "{options:?}: {err}"
        );
    };
    run(&["--inventory=hosts", "--ask-become-password"]);
    // Nothing reads the inventory for the tags.
    run(&["--inventory=none", "--list-tags"]);
}

/// An entry of ansible.accept for an inventory without a place to accept.
#[test]
fn an_idle_entry_for_an_inventory() {
    let manifest = "language: 1\nansible:\n  accept: [hosts]\n";
    let files = [
        ("site.yml", PLAY),
        ("hosts", HOSTS),
        ("runcil.yaml", manifest),
    ];
    let dir = Temp::new("idle-inventory", &files);
    let (status, err) = runcil(&dir.0, &["run", "--inventory=hosts", "site.yml"]);
    assert_eq!(status, 2, "{err}");
    let message =
        "runcil: runcil.yaml:3:12: ansible.accept: nothing of hosts needs it, so remove the entry";
    assert!(err.contains(message), "{err}");
}

/// A block of fields and braces mean the same where the parameter of a module
/// is a record or a map (language.md, section 11.2).
#[test]
fn a_parameter_takes_a_record_as_a_block_of_fields() {
    let module = "type Store:
    key: string
    bucket: string = \"files\"
    labels?: map[string]

param store: Store
param other: Store? = null
param tags: map[string]? = null
param single stores: list[Store?] = []

message \"$(store.key) $(store.bucket) $(json(tags ?? {}))\"

message other.key:
    when: other has value
";
    for (arguments, want) in [
        ("    store:\n        key: \"k\"\n", ""),
        ("    store: {key: \"k\"}\n", ""),
        (
            "    store:\n        key: \"k\"\n        labels:\n            a: \"1\"\n",
            "",
        ),
        (
            "    store: {key: \"k\"}\n    other:\n        key: \"o\"\n    tags:\n        a: \"1\"\n",
            "",
        ),
        ("    args:\n        store:\n            key: \"k\"\n", ""),
        (
            "    store: {key: \"k\"}\n    stores:\n        key: \"s\"\n",
            "",
        ),
        (
            "    store:\n        bucket: \"b\"\n",
            "main.rcl:5:9: error RCL2203:",
        ),
        (
            "    store:\n        key: \"k\"\n        size: 1\n",
            "main.rcl:6:9: error RCL2002:",
        ),
        (
            "    store:\n        key: 1\n",
            "main.rcl:5:14: error RCL2301:",
        ),
    ] {
        let main = format!("import \"./store.rcl\" as store_\n\nstore_:\n{arguments}");
        let dir = Temp::new("record", &[("store.rcl", module), ("main.rcl", &main)]);
        let (status, err) = runcil(&dir.0, &["check", "main.rcl"]);
        assert_eq!(status, if want.is_empty() { 0 } else { 3 }, "{main}\n{err}");
        assert!(err.contains(want), "{main}\n{err}");
    }
}

/// The export of a role call with a long mapping is a program.
#[test]
fn the_export_of_a_role_with_a_long_mapping_checks() {
    let text = "a-value-that-makes-the-line-too-long";
    let site = format!(
        "- hosts: localhost
  gather_facts: false
  roles:
    - role: store
      place: {{first_key: {text}, second_key: {text}, third_key: {text}}}
"
    );
    let task =
        "- debug: {msg: '{{ place.first_key }} {{ place.second_key }} {{ place.third_key }}'}\n";
    let defaults = "place: {first_key: a, second_key: b, third_key: c}\n";
    let dir = Temp::new(
        "long-mapping",
        &[
            ("site.yml", &site),
            ("roles/store/tasks/main.yml", task),
            ("roles/store/defaults/main.yml", defaults),
        ],
    );
    let (status, err) = runcil(&dir.0, &["convert", "site.yml", "-o", "out"]);
    assert_eq!(status, 0, "{err}");
    for source in ["site.yml", "out/site.rcl"] {
        let (status, err) = runcil(&dir.0, &["check", "--os", "linux", source]);
        assert_eq!(status, 0, "{source}: {err}");
    }
}
