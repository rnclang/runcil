//! End-to-end documentation with no kit, pack or populated cache.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("reference-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn put(&self, name: &str, body: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_runcil"));
        cmd.current_dir(&self.0)
            .arg("doc")
            .args(args)
            .env_remove("RUNCIL_TOOLCHAIN")
            .env("RUNCIL_CACHE", self.0.join("absent-cache"))
            .env("RUNCIL_OFFLINE", "1");
        cmd
    }

    fn run(&self, args: &[&str], status: i32) -> Output {
        let out = self.command(args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(status),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stderr.is_empty(), status == 0, "{args:?} {out:?}");
        if status != 0 {
            assert!(out.stdout.is_empty(), "{args:?} {out:?}");
        }
        assert!(!self.0.join("absent-cache").exists());
        out
    }

    fn text(&self, args: &[&str]) -> String {
        String::from_utf8(self.run(args, 0).stdout).unwrap()
    }

    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|p| p.unwrap().file_name().to_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn design() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/design/doc")
}

#[test]
fn worked_examples_match_the_checked_reference_files() {
    for (dir, entry) in [("single", "release.rcl"), ("project", "main.rcl")] {
        let p = Project::new(dir);
        for file in [entry, "lib.rcl"] {
            let path = design().join(dir).join(file);
            if path.exists() {
                p.put(file, &fs::read_to_string(path).unwrap());
            }
        }
        for format in ["md", "json", "html"] {
            let reference =
                fs::read_to_string(design().join(dir).join(format!("reference.{format}"))).unwrap();
            let got = p.text(&["--show-defaults", "--format", format, "-o", "-", entry]);
            assert_eq!(got, reference);
            if format == "md" {
                assert_eq!(p.text(&["--show-defaults", entry]), reference);
            }
        }
    }
}

#[test]
fn inferred_scenario_and_template_inputs_publish_their_checked_types() {
    let p = Project::new("inferred");
    p.put(
        "main.rcl",
        r#"import "./lib.rcl" as lib
param port = 8080
param next = port + 1
template local:
    param hosts = ["web"]
    text: "$(join(hosts, ","))"
output: render(lib.service, port: next) + render(local)
"#,
    );
    p.put(
        "lib.rcl",
        "template service:\n    param port = 80\n    text: \"$port\"\n",
    );
    let text = p.text(&["--format=json", "--show-defaults", "main.rcl"]);
    let doc: Value = serde_json::from_str(&text).unwrap();
    let params = &doc["entries"][0]["params"];
    assert_eq!(params[0]["type"], "int");
    assert_eq!(params[0]["defaultSource"], "8080");
    assert_eq!(params[1]["type"], "int");
    assert_eq!(params[1]["defaultRedacted"], true);
    for t in doc["templates"].as_array().unwrap() {
        let expected = if t["name"] == "service" {
            "int"
        } else {
            "list[string]"
        };
        assert_eq!(t["params"][0]["type"], expected);
        assert_eq!(t["params"][0]["defaultRedacted"], true);
    }
    assert_eq!(doc["templates"].as_array().unwrap().len(), 2);
    assert!(!text.contains("port + 1"));
}

#[test]
fn only_used_direct_signatures_are_public_even_with_two_aliases() {
    let p = Project::new("refs");
    p.put(
        "main.rcl",
        r#"import "./lib.rcl" as one
import "./lib.rcl" as two

## Greeting.
template greet:
    text: "$(render(one.second)) $(render(two.first))"

test "fails if run":
    template: one.other
    expect: "wrong"

output: render(one.first) + render(greet)
"#,
    );
    p.put(
        "lib.rcl",
        r#"import "./lower.rcl"

template first:
    text: "first"

template second:
    text: "$(render(lower.deep))"

## Unused signature.
template other:
    text: "private"
"#,
    );
    p.put("lower.rcl", "template deep:\n    text: \"transitive\"\n");
    let text = p.text(&["--format=json", "main.rcl"]);
    let doc: Value = serde_json::from_str(&text).unwrap();
    let imports = &doc["entries"][0]["imports"];
    let first = "d-lib_2Ercl--template--first";
    let second = "d-lib_2Ercl--template--second";
    assert_eq!(imports[0]["refs"], serde_json::json!([first, second]));
    assert_eq!(imports[1]["refs"], serde_json::json!([first]));
    for forbidden in [
        "lower.rcl",
        "deep",
        "other",
        "Unused signature",
        "private",
        "wrong",
        "transitive",
    ] {
        assert!(!text.contains(forbidden), "{forbidden}: {text}");
    }
    assert_eq!(doc["templates"].as_array().unwrap().len(), 3);
    let all = p.text(&["--format=json"]);
    assert_eq!(
        all,
        p.text(&["--format=json", "main.rcl", ".", "lib.rcl", "main.rcl"])
    );
    assert!(all.contains("Unused signature."));
    assert!(!all.contains("private"));
}

#[test]
fn public_shapes_and_embedded_parameters_do_not_expose_source_data() {
    let p = Project::new("private");
    p.put("seed.txt", "private payload");
    p.put(
        "main.rcl",
        r#"type Options:
    ## Port in use.
    webPort: int = 8080

params:
    embed Options
    ## A switch.
    secure: bool = true

param address: string = "$webPort"
param count: int = 10 + 5

exec ["touch", "ran"]

output:
    content: @embed("./seed.txt")
    settings:
        port: webPort
        tls: secure
"#,
    );
    let raw = p.text(&["--format=json"]);
    assert!(!raw.contains("8080"));
    let shown = p.text(&["--format=json", "--show-defaults"]);
    let doc: Value = serde_json::from_str(&shown).unwrap();
    let entry = &doc["entries"][0];
    assert_eq!(
        entry["output"]["type"],
        "{content: string, settings: {port: int, tls: bool}}"
    );
    let params = &entry["params"];
    assert_eq!(params[0]["option"], "--web-port");
    assert_eq!(params[0]["doc"], "Port in use.");
    assert_eq!(params[0]["defaultSource"], "8080");
    assert_eq!(params[1]["defaultSource"], "true");
    assert_eq!(params[2]["defaultRedacted"], true);
    assert_eq!(params[3]["defaultRedacted"], true);
    for text in [raw, shown, p.text(&["--show-defaults"])] {
        for secret in [
            "seed.txt",
            "secretText",
            "private payload",
            "$webPort",
            "10 + 5",
            "record.0.",
            "touch",
            p.0.to_str().unwrap(),
        ] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
    }
    assert!(!p.0.join("ran").exists());
}

#[test]
fn inferred_common_records_document_their_fields_without_internal_ids() {
    let p = Project::new("common");
    p.put(
        "main.rcl",
        r#"type Local:
    host: string
    port?: int
type Remote:
    port: int
    host?: string

param localServer: Local
param remoteServer: Remote
param allServers = [localServer, remoteServer]

output: allServers
"#,
    );
    let doc: Value = serde_json::from_str(&p.text(&["--format=json"])).unwrap();
    let expected = "list[{host?: string, port?: int}]";
    assert_eq!(doc["entries"][0]["output"]["type"], expected);
    assert_eq!(doc["entries"][0]["params"][2]["type"], expected);
    assert!(!doc.to_string().contains("record.common."));
}

#[test]
fn author_markdown_stays_plain_text_and_ids_encode_utf8() {
    let p = Project::new("prose");
    let name = "Ω-_<img>.rcl";
    p.put(
        name,
        r####"## <script>bad</script>
## [click](https://example.invalid)
##
### Heading | ![img](//example.invalid)

## </a> **bold** | ``` www.example.invalid
param text: string = "a`b|c"
output: text
"####,
    );
    let md = p.text(&["--show-defaults"]);
    assert!(
        md.contains("id=\"d-_CE_A9_2D_5F_3Cimg_3E_2Ercl--param--text\""),
        "{md}"
    );
    for control in [
        "<script>", "<img>", "[click](", "https://", "![img]", "**bold**", "```", "www.",
    ] {
        assert!(!md.contains(control), "{control}: {md}");
    }
    assert!(md.contains("&#124;") && md.contains("<br><br>"));
    let row = md.lines().find(|line| line.starts_with("| <a")).unwrap();
    assert_eq!(row.matches('|').count(), 7, "{row}");
    let json: Value = serde_json::from_str(&p.text(&["--format=json"])).unwrap();
    assert!(
        json["entries"][0]["doc"]
            .as_str()
            .unwrap()
            .contains("\n\n# Heading |")
    );
}

#[test]
fn every_format_shows_the_operations_that_a_file_declares() {
    let p = Project::new("operations");
    p.put(
        "tools.rcl",
        r#"type Place:
    folder: string

## Unpacks an archive.
@nolint(missing-title): "The caller has the title."
operation unpack:
    ## The path of the archive.
    primary param archive: string = "a.tar"
    param place: Place
    param command command: list[string] = ["tar"]

    directory place.folder

    output: place
"#,
    );
    let text = p.text(&["--format=json", "--show-defaults", "tools.rcl"]);
    let doc: Value = serde_json::from_str(&text).unwrap();
    let entry = &doc["entries"][0];
    assert_eq!(entry["params"].as_array().unwrap().len(), 0);
    assert!(entry.get("usage").is_none(), "{text}");
    let operation = &entry["operations"][0];
    assert_eq!(operation["name"], "unpack");
    assert_eq!(operation["doc"], "Unpacks an archive.");
    assert_eq!(operation["output"]["type"], "Place");
    let params = operation["params"].as_array().unwrap();
    assert_eq!(params[0]["defaultSource"], "\"a.tar\"");
    assert_eq!(params[0]["positional"], true);
    assert_eq!(params[1]["type"], "Place");
    assert_eq!(params[1]["required"], true);
    assert_eq!(params[2]["marker"], "command");
    assert!(params.iter().all(|param| param.get("option").is_none()));
    let id = "d-tools_2Ercl--operation--unpack";
    assert_eq!(operation["id"], id);

    let text = p.text(&["--format=md", "tools.rcl"]);
    assert!(text.contains(&format!("<a id=\"{id}\"></a>\n### unpack")));
    assert!(text.contains("Unpacks an archive."), "{text}");
    assert!(!text.contains("a.tar"), "{text}");
    let text = p.text(&["--format=html", "tools.rcl"]);
    assert!(text.contains(&format!("<a href=\"#{id}\">tools.rcl / unpack</a>")));
    assert!(text.contains(&format!("<h2 id=\"{id}\"")), "{text}");
}

#[test]
fn html_is_portable_and_every_local_link_resolves_once() {
    let a = Project::new("html-A");
    let b = Project::new("html-B");
    for p in [&a, &b] {
        p.put(
            "a-b.rcl",
            r#"## <img src="file:absent"> & </nav>
##
## 'One' or "two"?

import "./a_b.rcl" as lib

## <a href="https://example.invalid">text</a>
param private: string = "classified"

output: render(lib.greet, private)
"#,
        );
        p.put(
            "a_b.rcl",
            r#"## </h2><script>plain</script>
template greet:
    ## A name.
    param name: string
    text: "$name"
"#,
        );
        p.put("a~<aside>.rcl", "output: false\n");
    }
    let html = a.text(&["--format=html", "a_b.rcl", "a-b.rcl", "a~<aside>.rcl"]);
    assert_eq!(html, b.text(&["--format", "html", "."]));
    assert_eq!(html.matches("<h1>").count(), 1);
    assert_eq!(html.matches("<section ").count(), 4);
    assert_eq!(html.matches("<h2 ").count(), 4);
    assert!(html.contains("<nav aria-label=\"Contents\">"));
    assert!(html.contains("default hidden"));
    for expected in [
        "&lt;img src=&quot;file:absent&quot;&gt; &amp; &lt;/nav&gt;",
        "&#39;One&#39; or &quot;two&quot;?",
        "a~&lt;aside&gt;.rcl",
        "&lt;script&gt;plain&lt;/script&gt;",
        "id=\"d-a_2Db_2Ercl\"",
        "id=\"d-a_5Fb_2Ercl\"",
        "id=\"d-a_7E_3Caside_3E_2Ercl\"",
        "<a href=\"#d-a_5Fb_2Ercl--template--greet\"><code>lib.greet</code></a>",
    ] {
        assert!(html.contains(expected), "{expected}");
    }
    for forbidden in [
        "<img",
        "<script",
        "<aside>",
        "<iframe",
        "<link ",
        "<base ",
        "<object",
        "<form",
        "url(",
        "@import",
        "classified",
        a.0.to_str().unwrap(),
    ] {
        assert!(!html.contains(forbidden), "{forbidden}");
    }
    let mut ids = std::collections::BTreeSet::new();
    for suffix in html.split(" id=\"").skip(1) {
        let id = suffix.split_once('"').unwrap().0;
        assert!(ids.insert(id), "duplicate {id}");
    }
    let mut count = 0;
    for suffix in html.split(" href=\"").skip(1) {
        let href = suffix.split_once('"').unwrap().0;
        let id = href.strip_prefix('#').expect("a local fragment");
        assert!(ids.contains(id), "missing {href}");
        count += 1;
    }
    assert_eq!(count, 6);
    let shown = a.text(&["--format=html", "--show-defaults", "a-b.rcl"]);
    assert!(shown.contains("default <code>&quot;classified&quot;</code>"));
}

#[test]
fn output_is_exclusive_and_input_errors_never_publish() {
    let p = Project::new("publish");
    p.put("main.rcl", "output: true\n");
    p.put("kept", "unchanged");
    p.put("bad.rcl", "import \"./absent.rcl\"\n");
    p.put("broken.rcl", "param :\n");
    fs::create_dir(p.0.join("dir")).unwrap();
    symlink("kept", p.0.join("link")).unwrap();
    symlink("absent", p.0.join("dangling")).unwrap();
    let before = p.names();
    for path in [
        "main.rcl",
        "kept",
        "dir",
        "link",
        "dangling",
        "absent/result",
        "dir/",
    ] {
        p.run(&["main.rcl", "-o", path], 2);
    }
    for bad in ["bad.rcl", "broken.rcl"] {
        p.run(&["main.rcl", bad, "-o", "never"], 3);
        p.run(&["main.rcl", bad], 3);
    }
    assert_eq!(p.names(), before);
    assert_eq!(fs::read_to_string(p.0.join("kept")).unwrap(), "unchanged");
    assert_eq!(fs::read_link(p.0.join("link")).unwrap(), Path::new("kept"));
    let want = p.text(&["main.rcl"]);
    let published = p.text(&["main.rcl", "-o", "page.md"]);
    assert_eq!(published, "");
    assert_eq!(fs::read_to_string(p.0.join("page.md")).unwrap(), want);
    p.run(&["main.rcl", "-o", "page.md"], 2);
    assert_eq!(p.names().len(), before.len() + 1);
}

#[test]
fn one_of_two_writers_can_publish_a_new_document() {
    use std::process::Stdio;
    let p = Project::new("writers");
    p.put("main.rcl", "output: true\n");
    let mut children = Vec::new();
    for format in ["md", "json"] {
        children.push(
            p.command(&["--format", format, "main.rcl", "-o", "result"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    let mut statuses = Vec::new();
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(out.stdout.is_empty());
        statuses.push(out.status.code().unwrap());
    }
    statuses.sort();
    assert_eq!(statuses, [0, 2]);
    assert_eq!(p.names(), ["main.rcl", "result"]);
    let body = fs::read_to_string(p.0.join("result")).unwrap();
    assert!(
        [
            p.text(&["main.rcl"]),
            p.text(&["--format=json", "main.rcl"])
        ]
        .contains(&body)
    );
}

#[test]
fn selection_uses_one_root_and_respects_limits_and_directory_links() {
    let p = Project::new("roots");
    p.put("a.rcl", "output: 1\n");
    p.put("sub/b.rcl", "output: 2\n");
    symlink("sub", p.0.join("shortcut")).unwrap();
    symlink("a.rcl", p.0.join("linked.rcl")).unwrap();
    for args in [
        &["--format=xml"][..],
        &["--format"],
        &["--format", "md", "--format=json"],
        &["--show-defaults=yes"],
        &["--other"],
        &["-o"],
        &["-o", "--show-defaults"],
        &["shortcut"],
        &["absent.rcl"],
        &["--max-file-size=2", "a.rcl"],
        &["--max-project-size", "1B", "a.rcl"],
        &["a.rcl", "sub/b.rcl"],
    ] {
        p.run(args, 2);
    }
    let text = p.text(&["--project-root", ".", "--format=json"]);
    let doc: Value = serde_json::from_str(&text).unwrap();
    let entries = doc["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{text}");
    assert_eq!(entries[0]["path"], "a.rcl");
    assert_eq!(entries[1]["path"], "sub/b.rcl");
    assert_eq!(
        text,
        p.text(&["sub/b.rcl", "--format", "json", "a.rcl", "--project-root=."])
    );
}

#[test]
fn shared_anonymous_records_cannot_expand_without_bound() {
    use std::fmt::Write as _;
    let p = Project::new("expansion");
    let mut source = String::from("values:\n    x0: host: \"localhost\"\n");
    for i in 1..=24 {
        writeln!(source, "    x{i}: left: x{0}, right: x{0}", i - 1).unwrap();
    }
    source.push_str("output: x24\n");
    p.put("main.rcl", &source);
    let out = p.run(&["--format=json", "-o", "page.json"], 2);
    assert!(String::from_utf8_lossy(&out.stderr).contains("Use a named record"));
    assert_eq!(p.names(), ["main.rcl"]);
}

#[test]
fn formatting_preserves_the_public_document() {
    let p = Project::new("fmt");
    for (before, want) in [
        ("  ## Detached.\nparam host: string\n", None),
        (
            "  ## Detached.\n## Kept.\nparam host: string\n",
            Some("Kept."),
        ),
        ("params:\n## Outside.\n    host: string\n", None),
        ("params:\n  ## Normal.\n  host: string\n", Some("Normal.")),
        (
            "type T:\n      ## Wrong.\n  ## Original.\n  host: string\nparams:\n  embed T\n",
            Some("Original."),
        ),
        ("## File.\n\n## Real.\nparam host: string\n", Some("Real.")),
        ("## File.\n\n", None),
        ("## File.", None),
        ("# Header\n   ## Private.\n\nparam host: string\n", None),
        (
            "param port: int\n    ## Group only.\n## Host.\nparam host: string\n",
            Some("Host."),
        ),
    ] {
        p.put("main.rcl", before);
        let reference = p.text(&["--format=json"]);
        let doc: Value = serde_json::from_str(&reference).unwrap();
        let entry = &doc["entries"][0];
        assert_eq!(
            entry["doc"].as_str(),
            before.starts_with("## File.").then_some("File."),
            "{before}"
        );
        let params = entry["params"].as_array().unwrap();
        assert_eq!(
            params.last().and_then(|param| param["doc"].as_str()),
            want,
            "{before}"
        );
        let formatted = rcl_fmt::format("main.rcl", before.as_bytes()).unwrap();
        assert_eq!(
            rcl_fmt::format("main.rcl", formatted.as_bytes()).unwrap(),
            formatted,
            "{before}"
        );
        p.put("main.rcl", &formatted);
        assert_eq!(
            p.text(&["--format=json"]),
            reference,
            "{before:?} -> {formatted:?}"
        );
    }
}

#[test]
fn the_reference_lists_only_handlers_that_can_reach_the_caller() {
    let p = Project::new("deferred");
    p.put(
        "db.rcl",
        r#"## Reload <db> | now.
@build: true
handler reload:
    message "private body"

@build: false
handler removed:
    message "not selected"

message "configure"
"#,
    );
    p.put(
        "main.rcl",
        r#"import "./db.rcl"

operation deploy:
    ## Check the app.
    handler verify:
        message "private body"

    db:
        deferHandlers: true

handler finish:
    message "private body"

deploy:
    deferHandlers: true

deploy:
    deferHandlers: true

group "local":
    ## Never publish this.
    handler internal:
        message "private body"
    steps:
        message "local"
"#,
    );

    let render = |format| {
        let text = p.text(&["--format", format, "main.rcl"]);
        for absent in [
            "private body",
            "Never publish",
            "internal",
            "removed",
            p.0.to_str().unwrap(),
        ] {
            assert!(!text.contains(absent), "{absent} in {text}");
        }
        text
    };
    let doc: Value = serde_json::from_str(&render("json")).unwrap();
    let entry = &doc["entries"][0];
    let expected = serde_json::json!([
        {"path":"db.rcl","name":"reload","doc":"Reload <db> | now."},
        {"path":"main.rcl","name":"verify","doc":"Check the app."},
        {"path":"main.rcl","name":"finish"}
    ]);
    assert_eq!(entry["handlers"], expected);
    assert_eq!(
        entry["operations"][0]["handlers"].as_array().unwrap(),
        &expected.as_array().unwrap()[..2]
    );

    for (format, escaped) in [
        ("md", "Reload &#60;db&#62; &#124; now."),
        ("html", "Reload &lt;db&gt; | now."),
    ] {
        let text = render(format);
        assert_eq!(text.matches(escaped).count(), 2, "{text}");
        assert_eq!(text.matches("Check the app.").count(), 2, "{text}");
        assert!(text.find(escaped).unwrap() < text.find("Check the app.").unwrap());
        assert!(text.find("Check the app.").unwrap() < text.find("finish").unwrap());
        assert!(!text.contains("<db>"), "{text}");
    }
}

#[test]
fn required_bindings_belong_to_their_caller_and_never_show_values() {
    let p = Project::new("bindings");
    p.put(
        "worker.rcl",
        r#"secret importedOnly: string

session upstream: host

upstream.exec ["cat"], stdin: importedOnly
"#,
    );
    p.put(
        "main.rcl",
        r#"import "./worker.rcl"

## Send <data> | never publish it.
@build: true
secret payload: string
@build: false
secret excluded: string

## Second machine.
session extra: host

sessions:
    managed: ssh:
        host: "hidden.example"
        user: "hiddenUser"
        agent: true

operation store:
    ## Job bytes.
    secret data: bytes

    ## Destination <host>.
    session sink: ssh

    sink.exec ["cat"], stdin: data

operation quiet:
    message "ready"

worker:
    using:
        importedOnly: payload
        upstream: extra
"#,
    );

    for format in ["json", "md", "html"] {
        let out = p
            .command(&["--format", format, "--show-defaults", "main.rcl"])
            .env("RUNCIL_SECRET_payload", "fixture-value")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        for absent in [
            "fixture-value",
            "excluded",
            "importedOnly",
            "upstream",
            "hidden.example",
            "hiddenUser",
            "managed",
        ] {
            assert!(!text.contains(absent), "{absent}: {text}");
        }
        if format == "json" {
            let doc: Value = serde_json::from_str(&text).unwrap();
            let entry = &doc["entries"][0];
            assert_eq!(doc["version"], 1);
            assert_eq!(
                entry["secrets"],
                serde_json::json!([
                    {"name":"payload","type":"string","doc":"Send <data> | never publish it."}
                ])
            );
            assert_eq!(
                entry["sessions"],
                serde_json::json!([
                    {"name":"extra","type":"host","doc":"Second machine."}
                ])
            );
            let store = &entry["operations"][0];
            assert_eq!(
                store["secrets"],
                serde_json::json!([
                    {"name":"data","type":"bytes","doc":"Job bytes."}
                ])
            );
            assert_eq!(
                store["sessions"],
                serde_json::json!([
                    {"name":"sink","type":"ssh","doc":"Destination <host>."}
                ])
            );
            for key in ["secrets", "sessions"] {
                assert!(entry["operations"][1].get(key).is_none());
            }
        } else {
            assert!(!text.contains("<data>") && !text.contains("<host>"));
            let marker = if format == "md" {
                "<a id=\""
            } else {
                "<section aria-labelledby=\""
            };
            let section = |id: &str| {
                text.split(marker)
                    .find(|part| part.starts_with(&format!("{id}\"")))
                    .unwrap_or_else(|| panic!("missing section {id}: {text}"))
            };
            let entry = section("d-main_2Ercl");
            let store = section("d-main_2Ercl--operation--store");
            let quiet = section("d-main_2Ercl--operation--quiet");
            assert!(!quiet.contains("Required in"), "{quiet}");
            for (owner, md, html) in [
                (
                    entry,
                    "| Secret | `payload` | `string` | Send &#60;data&#62; &#124; never publish it. |",
                    r#"Secret <code>payload: string</code><p class="prose">Send &lt;data&gt; | never publish it.</p>"#,
                ),
                (
                    entry,
                    "| Session | `extra` | `host` | Second machine. |",
                    r#"Session <code>extra: host</code><p class="prose">Second machine.</p>"#,
                ),
                (
                    store,
                    "| Secret | `data` | `bytes` | Job bytes. |",
                    r#"Secret <code>data: bytes</code><p class="prose">Job bytes.</p>"#,
                ),
                (
                    store,
                    "| Session | `sink` | `ssh` | Destination &#60;host&#62;. |",
                    r#"Session <code>sink: ssh</code><p class="prose">Destination &lt;host&gt;.</p>"#,
                ),
            ] {
                let row = if format == "md" { md } else { html };
                assert!(owner.contains(row), "missing {row}: {owner}");
                assert_eq!(text.matches(row).count(), 1, "{row}: {text}");
            }
        }
    }
}
