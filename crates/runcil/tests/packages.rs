//! The CLI must resolve package imports offline, on disk as well as in
//! the in-memory conformance suite. All repositories below are local.
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("package-{name}-{}", std::process::id()));
        fs::create_dir(&root).expect("new test project");
        Self(root)
    }
    fn put(&self, path: &str, data: &str) {
        let file = self.0.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }
    fn cli(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_runcil"))
            .current_dir(&self.0)
            .env("RUNCIL_HISTORY", "off")
            .env("RUNCIL_OFFLINE", "1")
            .env("RUNCIL_CACHE", self.0.join("cache"))
            .env_remove("RUNCIL_TOOLCHAIN")
            .args(args)
            .output()
            .unwrap()
    }
    fn expect(&self, args: &[&str], code: i32, contains: &str) {
        let got = self.cli(args);
        let text = String::from_utf8_lossy(&got.stderr);
        assert_eq!(got.status.code(), Some(code), "{args:?}: {text}");
        assert!(
            text.contains(contains),
            "{args:?}: {text:?} lacks {contains:?}"
        );
    }
    fn git(&self, path: &str, args: &[&str]) {
        let got = Command::new("git")
            .current_dir(self.0.join(path))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Local Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            got.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&got.stderr)
        );
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const PROJECT: &str = "language: 1\npackages:\n  tools/hello: {path: ./lib}\n";
const HELLO: &str =
    "package: tools/hello\nlanguage: 1\noperations:\n  greet: {module: ./greet.rcl}\n";
const ENTRY: &str = "import \"tools/hello\"\n\nhello.greet \"Ada\"\n";
const GREET: &str = "primary param name: string\n\nmessage \"Hello, $name\"\n";

#[test]
fn a_package_alias_only_exposes_named_exports() {
    let dir = Tree::new("exports");
    dir.put("runcil.yaml", PROJECT);
    dir.put(
        "lib/package.yaml",
        &format!("{HELLO}constants: {{label: 'hello'}}\n"),
    );
    dir.put(
        "lib/greet.rcl",
        "import \"./helper.rcl\" as helper\n\nprimary param name: string\n\nvalues:\n    scratch: name\n\nhelper scratch\n\noutput: scratch\n",
    );
    dir.put("lib/helper.rcl", GREET);
    let source = |body: &str| {
        dir.put(
            "main.rcl",
            &format!("import \"tools/hello\" as app\n\n{body}\n"),
        );
    };
    source("app.greet app.label as greeting\n\noutput: greeting.output");
    dir.expect(&["check", "main.rcl"], 0, "");
    dir.expect(&["fmt", "--check", "main.rcl"], 0, "");
    for (body, code) in [
        ("output: app.scratch", "RCL2001"),
        ("output: app.name", "RCL2001"),
        ("output: label", "RCL2001"),
        ("app.helper \"Ada\"", "RCL2004"),
        ("output: app.greet", "RCL2009"),
    ] {
        source(body);
        dir.expect(&["check", "main.rcl"], 3, code);
    }

    dir.put(
        "main.rcl",
        "import \"std/apt\" as deb\n\ndeb.setHold \"worker\":\n    held: true\n",
    );
    dir.expect(&["check", "main.rcl"], 3, "RCL2004");
    dir.put(
        "main.rcl",
        "import \"std/apt/hold-state.rcl\" as helper\n\nhelper \"worker\":\n    held: true\n",
    );
    dir.expect(&["check", "main.rcl"], 3, "RCL2102");
}

#[test]
fn package_constants_are_checked_through_the_local_alias() {
    let dir = Tree::new("constants");
    dir.put("runcil.yaml", PROJECT);
    dir.put(
        "lib/package.yaml",
        &format!("{HELLO}constants: {{label: 'yes'}}\n"),
    );
    dir.put(
        "main.rcl",
        "import \"tools/hello\" as app\n\noutput: app.label\n",
    );
    // A reference to a constant never loads a module for an unused operation.
    dir.expect(&["check", "main.rcl"], 0, "");
    dir.put(
        "main.rcl",
        "import \"tools/hello\" as app\n\noutput: app.lable\n",
    );
    dir.expect(&["check", "main.rcl"], 3, "main.rcl:3:13: error RCL2001");
    dir.put(
        "main.rcl",
        "import \"tools/hello\" as app\n\noutput: app.label\n",
    );
    for invalid in [
        "constants: 4",
        "constants: {label: [one, two]}",
        "constants: {label: {name: one}}",
        "constants: {label: true}",
        "constants: {label: 1}",
        "constants: {label: null}",
        "constants: {label: x, label: y}",
        "constants: {bad.name: x}",
        "constants: {greet: ambiguous}",
    ] {
        dir.put("lib/package.yaml", &format!("{HELLO}{invalid}\n"));
        dir.expect(&["check", "main.rcl"], 3, "RCL2102");
    }
    dir.put("lib/package.yaml", "package: tools/hello\nlanguage: 1\nconstants: {greet: ambiguous}\noperations: {greet.person: {module: ./greet.rcl}}\n");
    dir.expect(&["check", "main.rcl"], 3, "RCL2102");
    dir.put(
        "lib/package.yaml",
        "package: tools/hello\nlanguage: 1\nconstants: {label: '1'}\noperations: {}\n",
    );
    dir.expect(&["check", "main.rcl"], 0, "");
}

#[test]
fn an_import_uses_only_the_packages_declared_by_its_own_manifest() {
    let dir = Tree::new("imports");
    dir.put("main.rcl", ENTRY);
    dir.put("lib/package.yaml", HELLO);
    dir.put("lib/greet.rcl", GREET);
    dir.put("runcil.lock", "this is not a lock\n");
    dir.expect(&["check", "main.rcl"], 3, "main.rcl:1:8: error RCL2102");
    dir.put("runcil.yaml", PROJECT);
    dir.expect(&["check", "main.rcl"], 2, "runcil.lock:1:1");
    dir.put("runcil.lock", "");
    dir.expect(&["check", "main.rcl"], 2, "runcil.lock:1:1");
    dir.put("runcil.lock", "packages: {}\n");
    dir.expect(&["check", "main.rcl"], 0, "");
    dir.put("main.rcl", "import \"tools/hello\" as h\n\nh.greet 17\n");
    assert_eq!(dir.cli(&["check", "main.rcl"]).status.code(), Some(3));
    dir.put("main.rcl", ENTRY);
    dir.put(
        "lib/greet.rcl",
        &format!("import \"tools/other\"\n\n{GREET}"),
    );
    dir.put(
        "runcil.yaml",
        &format!("{PROJECT}  tools/other: {{path: ./other}}\n"),
    );
    dir.put(
        "other/package.yaml",
        "package: tools/other\nlanguage: 1\noperations: {}\n",
    );
    dir.expect(
        &["check", "main.rcl"],
        3,
        "lib/greet.rcl:1:8: error RCL2102",
    );
}

#[test]
fn manifest_identity_versions_and_native_permission_are_checked_before_use() {
    let dir = Tree::new("metadata");
    dir.put("main.rcl", "import \"tools/hello\"\n");
    dir.put("runcil.yaml", PROJECT);
    for (name, extra, code) in [
        ("other/hello", "", "RCL2102"),
        ("tools/hello", "version: 01.2.0\n", "RCL2102"),
        ("tools/hello", "version: 1.2\n", "RCL2102"),
        ("tools/hello", "unknown: {}\n", "RCL2102"),
        ("tools/hello", "packages: {a/b: {path: ./b}}\n", "RCL2102"),
        ("tools/hello", "native: true\n", "RCL2102"),
        ("tools/hello", "native: {}\n", "RCL2109"),
    ] {
        dir.put(
            "lib/package.yaml",
            &format!("package: {name}\nlanguage: 1\noperations: {{}}\n{extra}"),
        );
        dir.expect(&["check", "main.rcl"], 3, code);
    }
    dir.put(
        "runcil.yaml",
        &format!("{PROJECT}allow: {{native: [tools/another]}}\n"),
    );
    dir.expect(&["check", "main.rcl"], 3, "RCL2109");
    dir.put(
        "runcil.yaml",
        &format!("{PROJECT}allow: {{native: [tools/hello]}}\n"),
    );
    dir.expect(&["check", "main.rcl"], 0, "");
}

#[test]
fn the_manifest_is_the_only_interface_to_a_registered_directory() {
    let dir = Tree::new("exports");
    dir.put("runcil.yaml", PROJECT);
    dir.put("lib/package.yaml", HELLO);
    dir.put("lib/hidden.rcl", "message \"internal\"\n");
    dir.put("lib/note.txt", "hello\n");
    dir.put(
        "lib/nested/call.rcl",
        "import \"../hidden.rcl\"\n\nhidden\n",
    );
    dir.put(
        "lib/greet.rcl",
        "import \"./nested/call.rcl\"\n\nprimary param name: string\n\ncall\nmessage \"$name\"\n",
    );
    dir.put("main.rcl", ENTRY);
    dir.expect(&["check", "main.rcl"], 0, "");
    dir.expect(
        &["check", "--project-root", ".", "lib/nested/call.rcl"],
        0,
        "",
    );
    symlink("lib", dir.0.join("alias")).unwrap();
    symlink("lib/hidden.rcl", dir.0.join("outside.rcl")).unwrap();
    symlink("lib/note.txt", dir.0.join("note.txt")).unwrap();
    for line in [
        "import \"./lib/hidden.rcl\" as helper\n\nhelper\n",
        "import \"./sub/../lib/nested/call.rcl\"\n\ncall\n",
        "import \"./outside.rcl\"\n\noutside\n",
        "import \"./alias/hidden.rcl\"\n\nhidden\n",
        "message @embed(\"./note.txt\")\n",
        "message @embed(\"./alias/note.txt\")\n",
        "template banner:\n    source: \"./note.txt\"\n",
        "import \"./lib/greet.rcl\" as direct\nimport \"tools/hello\"\n\nhello.greet \"Hi\"\ndirect \"Hi\"\n",
        "import \"tools/hello\"\nimport \"./lib/greet.rcl\" as direct\n\nhello.greet \"Hi\"\ndirect \"Hi\"\n",
    ] {
        dir.put("main.rcl", line);
        dir.expect(&["check", "main.rcl"], 3, "RCL2106");
    }
    dir.put("main.rcl", "import \"./lib/hidden.rcl\"\n\nhidden\n");
    dir.expect(&["build", "main.rcl", "-o", "program"], 3, "RCL2106");
    assert!(!dir.0.join("program").exists());
    dir.expect(&["run", "main.rcl", "--dry-run"], 3, "RCL2106");

    // Register the package through a link instead. Its physical directory
    // remains private, and relative imports within the package still work.
    dir.put("runcil.yaml", &PROJECT.replace("./lib", "./alias"));
    dir.expect(&["check", "main.rcl"], 3, "RCL2106");
    dir.put("main.rcl", ENTRY);
    dir.expect(&["check", "main.rcl"], 0, "");

    dir.put("runcil.yaml", "language: 1\n");
    dir.put("main.rcl", "import \"./lib/hidden.rcl\"\n\nhidden\n");
    dir.expect(&["check", "main.rcl"], 0, "");
}

#[test]
fn relative_paths_and_links_in_package_modules_stay_in_the_package() {
    let dir = Tree::new("boundaries");
    dir.put("main.rcl", ENTRY);
    dir.put("runcil.yaml", PROJECT);
    dir.put("lib/package.yaml", HELLO);
    dir.put("outside.rcl", "message \"outside\"\n");
    dir.put("banner.rclt", "outside\n");
    symlink("../outside.rcl", dir.0.join("lib/link.rcl")).unwrap();
    symlink("../banner.rclt", dir.0.join("lib/link.rclt")).unwrap();
    for path in ["../outside.rcl", "./link.rcl"] {
        dir.put(
            "lib/greet.rcl",
            &format!("import \"{path}\" as other\n\n{GREET}"),
        );
        dir.expect(
            &["check", "main.rcl"],
            3,
            "lib/greet.rcl:1:8: error RCL2106",
        );
    }
    for path in ["../banner.rclt", "./link.rclt"] {
        dir.put("lib/greet.rcl",&format!("primary param name: string\n\ntemplate text:\n    source: \"{path}\"\n\nmessage render(text)\n"));
        dir.expect(&["check", "main.rcl"], 3, "RCL2106");
    }
    dir.put("lib/greet.rcl", GREET);
    dir.put(
        "lib/package.yaml",
        &HELLO.replace("./greet.rcl", "./../outside.rcl"),
    );
    dir.expect(&["check", "main.rcl"], 3, "RCL2102");
}

fn tag(dir: &Tree, repo: &str, version: &str) {
    dir.put(
        &format!("{repo}/package.yaml"),
        &format!("{HELLO}version: {version}\n"),
    );
    dir.put(&format!("{repo}/greet.rcl"), GREET);
    dir.put(
        &format!("{repo}/README.md"),
        &format!("Release {version}\n"),
    );
    dir.git(repo, &["add", "."]);
    dir.git(repo, &["commit", "-qm", version]);
    dir.git(repo, &["tag", "-a", &format!("v{version}"), "-m", version]);
}
fn repository(dir: &Tree) -> String {
    let name = "local upstream";
    fs::create_dir(dir.0.join(name)).unwrap();
    dir.git(name, &["init", "-q"]);
    tag(dir, name, "1.2.0");
    dir.0.join(name).display().to_string()
}

#[test]
fn the_lock_pins_a_commit_and_all_files_until_an_explicit_update() {
    let dir = Tree::new("pins");
    let repo = repository(&dir);
    dir.put("main.rcl", ENTRY);
    dir.put("runcil.yaml", "# Keep comments\nlanguage: 1\n");
    dir.expect(
        &[
            "pkg",
            "add",
            "tools/hello",
            "--git",
            &repo,
            "--version",
            "^1.2",
        ],
        0,
        "",
    );
    let text = fs::read_to_string(dir.0.join("runcil.yaml")).unwrap();
    assert!(text.contains("# Keep comments"));
    let lock = || fs::read_to_string(dir.0.join("runcil.lock")).unwrap();
    let first = lock();
    assert!(first.contains("1.2.0") && first.contains("sha256:") && first.contains("commit:"));
    dir.expect(&["check", "main.rcl"], 0, "");
    dir.expect(&["pkg", "verify"], 0, "");
    tag(&dir, "local upstream", "1.10.0");
    tag(&dir, "local upstream", "2.0.0");
    let path = dir.0.join(".runcil/packages/tools/hello");
    fs::remove_dir_all(&path).unwrap();
    dir.expect(&["check", "main.rcl"], 3, "RCL2102");
    dir.expect(&["pkg", "fetch"], 0, "");
    assert_eq!(lock(), first);
    assert_eq!(
        fs::read_to_string(path.join("README.md")).unwrap(),
        "Release 1.2.0\n"
    );
    dir.expect(&["pkg", "update"], 0, "");
    let updated = lock();
    assert_ne!(first, updated);
    assert!(updated.contains("1.10.0"));
    fs::rename(&repo, dir.0.join("unavailable")).unwrap();
    dir.expect(&["check", "main.rcl"], 0, "");
    dir.expect(&["pkg", "verify"], 0, "");
    dir.put(".runcil/packages/tools/hello/README.md", "edited\n");
    dir.expect(&["check", "main.rcl"], 3, "main.rcl:1:8: error RCL2102");
    dir.expect(&["pkg", "verify"], 1, "tools/hello");
    assert_eq!(lock(), updated);
    dir.put(".runcil/packages/tools/hello/README.md", "Release 1.10.0\n");
    symlink("README.md", path.join("link")).unwrap();
    dir.expect(&["check", "main.rcl"], 3, "RCL2102");
    dir.expect(&["pkg", "verify"], 1, "tools/hello");
}

#[test]
fn a_package_can_only_use_its_own_declared_git_dependency() {
    let dir = Tree::new("transitive");
    let repo = repository(&dir);
    dir.put("runcil.yaml", "language: 1\n");
    dir.put("lib/package.yaml",&format!("package: local/app\nlanguage: 1\noperations:\n  start: {{module: ./start.rcl}}\npackages:\n  tools/hello:\n    git: '{repo}'\n    version: ^1\n"));
    dir.put("lib/start.rcl", ENTRY);
    dir.put("main.rcl", "import \"local/app\"\n\napp.start\n");
    dir.expect(&["pkg", "add", "local/app", "--path", "./lib"], 0, "");
    let lock = fs::read_to_string(dir.0.join("runcil.lock")).unwrap();
    assert!(lock.contains("tools/hello") && !lock.contains("local/app"));
    dir.expect(&["check", "main.rcl"], 0, "");
    dir.put("main.rcl", ENTRY);
    dir.expect(&["check", "main.rcl"], 3, "RCL2102");
    dir.put("main.rcl", "import \"local/app\"\n\napp.start\n");
    dir.put("runcil.yaml",&format!("language: 1\npackages:\n  local/app: {{path: ./lib}}\n  tools/hello: {{git: '{repo}', version: ^2}}\n"));
    dir.expect(&["pkg", "update"], 1, "tools/hello");
    assert_eq!(fs::read_to_string(dir.0.join("runcil.lock")).unwrap(), lock);
    dir.expect(&["check", "main.rcl"], 3, "RCL2102");
}

#[test]
fn the_types_module_exports_templates_and_records_alongside_operations() {
    let dir = Tree::new("types");
    dir.put("runcil.yaml", PROJECT);
    dir.put("lib/package.yaml", &format!("{HELLO}types: ./types.rcl\n"));
    dir.put("lib/greet.rcl", GREET);
    dir.put("lib/types.rcl", "template title:\n    text: \"Ada\"\n");
    dir.put(
        "main.rcl",
        "import \"tools/hello\" as h\n\nh.greet render(h.title)\n",
    );
    dir.expect(&["check", "main.rcl"], 0, "");
    dir.put("lib/types.rcl", "template other:\n    text: \"Ada\"\n");
    assert_eq!(dir.cli(&["check", "main.rcl"]).status.code(), Some(3));
}

#[test]
fn dotted_operation_names_use_their_whole_name() {
    let dir = Tree::new("dotted");
    dir.put("runcil.yaml", PROJECT);
    dir.put("lib/package.yaml", &HELLO.replace("greet:", "team.greet:"));
    dir.put("lib/greet.rcl", GREET);
    dir.put(
        "main.rcl",
        &ENTRY.replace("hello.greet", "hello.team.greet"),
    );
    dir.expect(&["check", "main.rcl"], 0, "");
}

#[test]
fn an_excluded_operation_module_is_an_error_at_the_import() {
    let dir = Tree::new("excluded");
    dir.put("runcil.yaml", PROJECT);
    dir.put("lib/package.yaml", HELLO);
    dir.put(
        "lib/greet.rcl",
        &format!("@unit.build(os): \"darwin\"\n\n{GREET}"),
    );
    dir.put("main.rcl", ENTRY);
    dir.expect(
        &["check", "--target", "linux/amd64", "main.rcl"],
        3,
        "main.rcl:1:8: error RCL2108",
    );
}

#[test]
fn adding_a_second_dependency_preserves_comments_and_other_fields() {
    for (n, manifest) in [
        "language: 1\n# retained\npackages:\n  old/name: {path: ./older}\n",
        "# retained\nlanguage: 1\npackages: {old/name: {path: ./older}}\n",
        "# retained\n{language: 1, packages: {old/name: {path: ./older}}}\n",
        "language: 1\n# retained\npackages: {}\n",
        "# retained\n{language: 1}\n",
        "# retained\nlanguage: 1\nansible:\n  accept: [tasks/web.yml]\n",
        "# retained\nlanguage: 1\npackages: {}\nansible: {accept: [old.yml]}\n",
    ]
    .iter()
    .enumerate()
    {
        let dir = Tree::new(&format!("insert-{n}"));
        dir.put("runcil.yaml", manifest);
        dir.put("lib/package.yaml", HELLO);
        dir.put("lib/greet.rcl", GREET);
        dir.put(
            "older/package.yaml",
            "package: old/name\nlanguage: 1\noperations: {}\n",
        );
        dir.expect(&["pkg", "add", "tools/hello", "--path", "./lib"], 0, "");
        let text = fs::read_to_string(dir.0.join("runcil.yaml")).unwrap();
        assert!(text.contains("# retained"));
        assert_eq!(text.contains("old/name"), manifest.contains("old/name"));
        assert!(!dir.0.join("runcil.lock").exists());
        dir.expect(
            &["pkg", "add", "tools/hello", "--path", "./lib"],
            2,
            "already",
        );
        dir.expect(&["pkg", "verify"], 0, "");
        assert_eq!(fs::read_to_string(dir.0.join("runcil.yaml")).unwrap(), text);
    }
}

#[test]
fn failed_fetch_and_updates_leave_existing_dependencies_and_settings_intact() {
    let dir = Tree::new("recover");
    let repo = repository(&dir);
    dir.put("runcil.yaml", "language: 1\n");
    dir.expect(
        &["pkg", "add", "bad/name", "--git", &repo, "--version", "^1"],
        1,
        "bad/name",
    );
    assert_eq!(
        fs::read_to_string(dir.0.join("runcil.yaml")).unwrap(),
        "language: 1\n"
    );
    assert!(!dir.0.join("runcil.lock").exists());
    dir.expect(
        &[
            "pkg",
            "add",
            "tools/hello",
            "--git",
            &repo,
            "--version",
            "^1",
        ],
        0,
        "",
    );
    let lock = fs::read_to_string(dir.0.join("runcil.lock")).unwrap();
    let local = ".runcil/packages/tools/hello/README.md";
    dir.put(local, "Local edit\n");
    tag(&dir, "local upstream", "1.9.0");
    dir.expect(&["pkg", "update"], 1, "local files");
    assert_eq!(
        fs::read_to_string(dir.0.join(local)).unwrap(),
        "Local edit\n"
    );
    assert_eq!(fs::read_to_string(dir.0.join("runcil.lock")).unwrap(), lock);
    assert!(!dir.0.join(".runcil/fetch-in-progress").exists());
    // Changing only the expected digest must never authorize a new fetch.
    let digest = lock.lines().find(|line| line.contains("sha256:")).unwrap();
    dir.put(
        "runcil.lock",
        &lock.replace(digest, &format!("    sha256: '{}'", "f".repeat(64))),
    );
    fs::remove_dir_all(dir.0.join(".runcil/packages/tools/hello")).unwrap();
    dir.expect(&["pkg", "fetch"], 1, "digest");
    assert!(!dir.0.join(".runcil/packages/tools/hello").exists());
}

#[test]
fn a_linked_package_store_is_not_a_destination() {
    let dir = Tree::new("redirect");
    let repo = repository(&dir);
    fs::create_dir(dir.0.join("elsewhere")).unwrap();
    symlink("elsewhere", dir.0.join(".runcil")).unwrap();
    dir.expect(
        &[
            "pkg",
            "add",
            "tools/hello",
            "--git",
            &repo,
            "--version",
            "^1",
        ],
        1,
        "directory",
    );
    assert_eq!(fs::read_dir(dir.0.join("elsewhere")).unwrap().count(), 0);
    assert!(!dir.0.join("runcil.yaml").exists());
}

#[test]
fn every_importer_must_agree_on_one_version_even_when_discovered_late() {
    let dir = Tree::new("shared");
    let repo = repository(&dir);
    tag(&dir, "local upstream", "1.10.0");
    dir.put("runcil.yaml",&format!("language: 1\npackages:\n  tools/hello: {{git: '{repo}', version: ^1}}\n  util/shared: {{path: ./shared}}\n"));
    dir.put("shared/package.yaml",&format!("package: util/shared\nlanguage: 1\noperations: {{}}\npackages:\n  tools/hello: {{git: '{repo}', version: 1.2.0}}\n"));
    dir.expect(&["pkg", "fetch"], 0, "");
    let lock = fs::read_to_string(dir.0.join("runcil.lock")).unwrap();
    assert!(lock.contains("version: 1.2.0"));
    assert_eq!(lock.matches("tools/hello:").count(), 1);
    dir.expect(&["pkg", "verify"], 0, "");
}

#[test]
fn project_lock_errors_report_each_place_and_stop_before_checking() {
    let dir = Tree::new("lock-errors");
    dir.put("runcil.yaml", "language: 1\n");
    dir.put("main.rcl", "missing \"operation\"\n");
    dir.put("runcil.lock","packages:\n  tools/hello:\n    git: false\n    version: 1.2\n    commit: 'a'\n    sha256: xyz\n");
    let got = dir.cli(&["check", "main.rcl"]);
    let text = String::from_utf8(got.stderr).unwrap();
    assert_eq!(got.status.code(), Some(2), "{text}");
    for line in 3..=6 {
        assert!(text.contains(&format!("runcil.lock:{line}:")), "{text}")
    }
    assert!(!text.contains("RCL2004"));
}

#[test]
fn the_reference_package_checks_and_verifies_without_git() {
    let dir = rcl_spec::dir().join("spec/project/example");
    for args in [
        &["pkg", "verify"][..],
        &["check", "--os", "linux", "main.rcl"],
    ] {
        let got = Command::new(env!("CARGO_BIN_EXE_runcil"))
            .args(args)
            .current_dir(&dir)
            .env("RUNCIL_HISTORY", "off")
            .env("RUNCIL_OFFLINE", "1")
            .env_remove("RUNCIL_TOOLCHAIN")
            .env("PATH", "")
            .output()
            .expect("run without Git");
        assert!(
            got.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&got.stderr)
        );
    }
}

#[test]
fn checking_incompatible_constraints_is_independent_of_import_order() {
    let dir = Tree::new("order");
    let repo = repository(&dir);
    dir.put("runcil.yaml", &format!(
        "language: 1\npackages:\n  tools/hello: {{git: '{repo}', version: ^1}}\n  local/app: {{path: ./lib}}\n"
    ));
    dir.put("lib/start.rcl", "message \"ready\"\n");
    let package = |range: &str| {
        dir.put("lib/package.yaml", &format!(
        "package: local/app\nlanguage: 1\noperations:\n  start: {{module: ./start.rcl}}\npackages:\n  tools/hello: {{git: '{repo}', version: {range}}}\n"
    ))
    };
    package("^1");
    dir.expect(&["pkg", "fetch"], 0, "");
    for (first, second) in [("local/app", "tools/hello"), ("tools/hello", "local/app")] {
        dir.put(
            "main.rcl",
            &format!("import \"{first}\"\nimport \"{second}\"\n\napp.start\nhello.greet \"Ada\"\n"),
        );
        package("^1");
        dir.expect(&["check", "main.rcl"], 0, "");
        package("^2");
        dir.expect(&["check", "main.rcl"], 3, "RCL2102");
    }
}
