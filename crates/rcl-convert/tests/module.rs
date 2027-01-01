//! A role as a module in memory: its files, and the lines of the input that
//! they come from.

use std::fs;
use std::path::{Path, PathBuf};

use rcl_convert::{Given, Kind, Limits, Module, Use, Why, module};

const LIMITS: Limits = Limits {
    file: 1 << 20,
    project: 1 << 20,
};

fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    dir.canonicalize().unwrap()
}

/// The place that the first line with `text` in the file `path` comes from.
fn place(module: &Module, path: &str, text: &str) -> String {
    let (path, bytes) = module
        .files
        .iter()
        .find(|f| f.0 == Path::new(path))
        .unwrap();
    let source = std::str::from_utf8(bytes).unwrap();
    let line = source.lines().position(|l| l.contains(text));
    let line = line.unwrap_or_else(|| panic!("{text:?} is not in {source}")) as u32 + 1;
    let origins = module.origins[path].iter();
    let origin = origins.take_while(|o| o.line <= line).last().unwrap();
    format!("{}:{}", origin.file, origin.at)
}

#[test]
fn lines_have_origins() {
    let tasks = "# The page.
- name: Page
  template: {src: page.j2, dest: \"{{ dir }}/page\"}
  notify: Reload

# \u{1}7 other.yml
- block:
    - include_tasks: more.yml
      when: port > 1024
  rescue:
    - fail: {msg: broken}
- set_fact:
    a: 1
    b: \"{{ port + 1 }}\"
- debug: {msg: \"{{ a }} {{ b }}\"}
";
    let files = [
        (
            "roles/web/defaults/main.yml",
            "---\ndir: /srv\n\nport: 80\n",
        ),
        ("roles/web/tasks/main.yml", tasks),
        (
            "roles/web/tasks/more.yml",
            "- command: \"echo {{ port }}\"\n",
        ),
        (
            "roles/web/handlers/main.yml",
            "- name: Other\n  command: a\n- name: Reload\n  command: b\n",
        ),
        ("roles/web/templates/page.j2", "in {{ dir }}\nend\n"),
    ];
    let root = project("origins", &files);
    let web = module(&root, "roles/web", LIMITS, Use::Import).unwrap();
    assert_eq!(web.files[0].0, Path::new("web.rcl"));
    for (text, want) in [
        ("param dir: ", "defaults/main.yml:2"),
        ("param port: ", "defaults/main.yml:4"),
        ("template page:", "templates/page.j2:1"),
        ("handler reload:", "handlers/main.yml:3"),
        ("exec \"b\"", "handlers/main.yml:3"),
        ("title: \"Page\"", "tasks/main.yml:2"),
        ("more:", "tasks/main.yml:8"),
        ("fail \"broken\"", "tasks/main.yml:11"),
        ("message ", "tasks/main.yml:15"),
    ] {
        let place = place(&web, "web.rcl", text);
        assert_eq!(place, format!("roles/web/{want}"), "{text}");
    }
    let more = place(&web, "more.rcl", "exec ");
    assert_eq!(more, "roles/web/tasks/more.yml:1");
    let template = place(&web, "templates/page.rclt", "end");
    assert_eq!(template, "roles/web/templates/page.j2:2");
    let mut read: Vec<_> = web.read.iter().map(|(p, _)| p.to_str().unwrap()).collect();
    read.sort_unstable();
    let mut want = files.map(|(path, _)| path);
    want.sort_unstable();
    assert_eq!(read, want);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn lines_of_templates_and_variables_have_origins() {
    let page = "# head
{# a comment
 of two lines #}
a {{ a }}
{% if on %}
  b {{ b }}
{% elif off %}
c {{ c }}
{% endif %}

{% for x in list %}
{{ x }}
{% endfor %}
end {{ word | int + 1 }}
";
    let files = [
        (
            "web/defaults/main.yml",
            "a: 1\nb: 2\nc: 3\n\"on\": true\n\"off\": false\nlist: [x]\nword: '1'\n",
        ),
        (
            "web/tasks/main.yml",
            "- include_vars: more.yml\n- template: {src: page.j2, dest: /srv/page}\n- debug: {msg: \"{{ sum }}\"}\n",
        ),
        (
            "web/vars/more.yml",
            "---\n# The sum.\nsum: \"{{ word | int + 1 }}\"\n",
        ),
        ("web/templates/page.j2", page),
    ];
    let root = project("templates", &files);
    let web = module(&root, "web", LIMITS, Use::Import).unwrap();
    for (file, text, line) in [
        ("templates/page.rclt", "a $", 4),
        ("templates/page.rclt", "$[list_lines]", 11),
        ("templates/page.rclt", "end ", 14),
        ("web.rcl", "text: \"b $b\"", 6),
        ("web.rcl", "text: \"c $c\"", 8),
        ("web.rcl", "section list_lines", 11),
        ("web.rcl", "$x", 12),
    ] {
        let at = place(&web, file, text);
        assert_eq!(at, format!("web/templates/page.j2:{line}"), "{text}");
    }
    let sum = place(&web, "web.rcl", "sum: ");
    assert_eq!(sum, "web/vars/more.yml:3");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_error_has_its_place() {
    let files = [
        ("a/tasks/main.yml", "- include_tasks: b.yml\n"),
        ("a/tasks/b.yml", "- command: a\n- {\n"),
        ("play.yml", "- hosts: all\n"),
    ];
    let root = project("errors", &files);
    let error = module(&root, "a", LIMITS, Use::Import).unwrap_err();
    assert_eq!(error.place, Some(("a/tasks/b.yml".into(), 3)));
    let error = module(&root, "play.yml", LIMITS, Use::Import).unwrap_err();
    assert_eq!(error.place, None);
    assert_eq!(error.text, "the file is no list of tasks");
    fs::remove_dir_all(&root).unwrap();
}

/// Two files of tasks have a template with the same name and text, each next to
/// it. Each module keeps the places of its own.
#[test]
fn equal_templates_of_two_directories() {
    let page = "# head\n{{ word }}\n";
    let task = "- template: {src: page.j2, dest: /srv/page}\n";
    let files = [
        ("web/defaults/main.yml", "word: a\n"),
        (
            "web/tasks/main.yml",
            "- include_tasks: one/a.yml\n- include_tasks: two/b.yml\n",
        ),
        ("web/tasks/one/a.yml", task),
        ("web/tasks/two/b.yml", task),
        ("web/tasks/one/templates/page.j2", page),
        ("web/tasks/two/templates/page.j2", page),
    ];
    let root = project("equal", &files);
    let web = module(&root, "web", LIMITS, Use::Import).unwrap();
    let templates = web.origins.iter();
    let templates = templates.filter(|(p, _)| p.extension().is_some_and(|e| e == "rclt"));
    let mut from: Vec<&str> = templates.map(|(_, origins)| &*origins[0].file).collect();
    from.sort_unstable();
    let want = ["one", "two"].map(|dir| format!("web/tasks/{dir}/templates/page.j2"));
    assert_eq!(from, want);
    fs::remove_dir_all(&root).unwrap();
}

/// The name of a file can have white space and the sign that encodes it.
#[test]
fn a_path_with_white_space() {
    let files = [
        ("we\nb %41;/defaults/main.yml", "word: a\n"),
        (
            "we\nb %41;/tasks/main.yml",
            "- debug: {msg: \"{{ word }}\"}\n",
        ),
    ];
    let root = project("space", &files);
    let web = module(&root, "we\nb %41;", LIMITS, Use::Import).unwrap();
    let main = web.files[0].0.to_str().unwrap();
    assert_eq!(
        place(&web, main, "param word"),
        "we\nb %41;/defaults/main.yml:1"
    );
    assert_eq!(place(&web, main, "message "), "we\nb %41;/tasks/main.yml:1");
    fs::remove_dir_all(&root).unwrap();
}

/// All files together are no larger than the project.
#[test]
fn the_files_are_below_the_limit_of_the_project() {
    let tasks = "- copy: {src: a, dest: /srv/a}\n- copy: {src: b, dest: /srv/b}\n";
    let page = "a".repeat(100);
    let files = [
        ("web/tasks/main.yml", tasks),
        ("web/files/a", &page),
        ("web/files/b", &page),
    ];
    let root = project("budget", &files);
    let read = |project| {
        let limits = Limits { file: 150, project };
        let web = module(&root, "web", limits, Use::Import).unwrap();
        web.read.iter().map(|(_, bytes)| bytes.len()).sum::<usize>()
    };
    let all = tasks.len() + 200;
    assert_eq!(read(all as u64), all);
    // The project reports the file that has no bytes here.
    assert_eq!(read(all as u64 - 1), all - 100);
    fs::remove_dir_all(&root).unwrap();
}

/// A repeated file can use its own share of a full project again, without
/// taking the share of the next file or changing the order of the inputs.
#[test]
fn repeated_inputs_share_the_project_budget() {
    let tasks = "- copy: {src: one, dest: /srv/first}
- copy: {src: two, dest: /srv/second}
- copy: {src: one, dest: /srv/again}
- copy: {src: three, dest: /srv/last}
- copy: {src: two, dest: /srv/at-capacity}
";
    let files = [
        ("web/tasks/main.yml", tasks),
        ("web/files/one", "first"),
        ("web/files/two", "second"),
        ("web/files/three", "third"),
    ];
    let root = project("repeat-budget", &files);
    let full = files.iter().map(|(_, text)| text.len() as u64).sum::<u64>();
    for (project, last) in [(full, "third"), (full - 1, "")] {
        let limits = Limits {
            file: tasks.len() as u64,
            project,
        };
        let web = module(&root, "web", limits, Use::Import).unwrap();
        let actual: Vec<_> = web
            .read
            .iter()
            .map(|(p, bytes)| (p.as_path(), bytes.as_slice()))
            .collect();
        let mut expected = files.map(|(p, s)| (Path::new(p), s.as_bytes()));
        expected[3].1 = last.as_bytes();
        assert_eq!(actual, expected);

        let result = rcl_convert::convert_in(&root, &[root.join("web")], limits);
        if project == full {
            let export = result.expect("a repeated source fits even at capacity");
            assert!(
                export.files.iter().any(|(_, bytes)| {
                    String::from_utf8_lossy(bytes).contains("/srv/at-capacity")
                })
            );
        } else {
            let Err(error) = result else {
                panic!("no room for the last unique file")
            };
            let text = error.to_string();
            assert!(
                text.contains("files/three") && text.contains("limit"),
                "{text}"
            );
        }
    }
    fs::remove_dir_all(&root).unwrap();
}

/// An expression of a template that is not converted has its line there.
#[test]
fn an_error_in_a_template_names_its_line() {
    let task = "- template: {src: page.j2, dest: /srv/page}\n";
    for (page, line) in [
        ("a\n\nb {{ word | unknown }}\n", 3),
        ("a\n{% if word | unknown %}\nb\n{% endif %}\n", 2),
        (
            "a\n{% if word == 'a' %}\nb\n{% elif word | unknown %}\nc\n{% endif %}\n",
            4,
        ),
        (
            "{{ word }}\n{% for x in word | unknown %}\n{{ x }}\n{% endfor %}\n",
            2,
        ),
        ("a {% if word | unknown %}b{% endif %}\n", 1),
    ] {
        let files = [
            ("web/defaults/main.yml", "word: a\n"),
            ("web/tasks/main.yml", task),
            ("web/templates/page.j2", page),
        ];
        let root = project("unknown", &files);
        let web = module(&root, "web", LIMITS, Use::Import).unwrap();
        let gap = web.report.iter().find(|l| l.kind == Kind::NotConverted);
        let gap = &gap.unwrap_or_else(|| panic!("no report: {page}")).text;
        let end = format!("in the template page.j2, line {line}");
        assert!(gap.ends_with(&end), "{gap}: {end}");
        fs::remove_dir_all(&root).unwrap();
    }
}

/// Only a run on this machine reads the variables next to a playbook. They win
/// over the defaults of the roles, and the vars of the play over them.
#[test]
fn a_run_reads_the_variables_of_localhost() {
    let play = "- hosts: localhost
  vars: {mine: play}
  roles: [a, b]
  tasks:
    - debug: {msg: \"{{ mine }} {{ clash }} {{ host }}\"}
";
    let files = [
        ("site.yml", play),
        (
            "group_vars/all.yml",
            "mine: group\nclash: group\nhost: group\nunread: 1\n",
        ),
        (
            "host_vars/localhost/main.yml",
            "---\nhost: \"{{ clash }} host\"\n",
        ),
        ("roles/a/defaults/main.yml", "clash: a\n"),
        (
            "roles/a/tasks/main.yml",
            "- debug: {msg: \"{{ clash }}\"}\n",
        ),
        ("roles/b/defaults/main.yml", "clash: b\n"),
        (
            "roles/b/tasks/main.yml",
            "- debug: {msg: \"{{ clash }}\"}\n",
        ),
    ];
    let root = project("localhost", &files);
    let text = |module: &Module| String::from_utf8(module.files[0].1.clone()).unwrap();
    let run = module(&root, "site.yml", LIMITS, Use::Run).unwrap();
    let source = text(&run);
    for line in [
        "param clash: string = \"group\"\n",
        "param host: string = \"$clash host\"\n",
        "a:\n    clash: clash\n",
        "b:\n    clash: clash\n",
        "message \"$mine $clash $host\"\n",
    ] {
        assert!(source.contains(line), "{line:?} is not in {source}");
    }
    assert!(!source.contains("unread"), "{source}");
    let at = place(&run, "site.rcl", "param host");
    assert_eq!(at, "host_vars/localhost/main.yml:2");
    let read = |module: &Module, path: &str| module.read.iter().any(|f| f.0 == Path::new(path));
    assert!(read(&run, "group_vars/all.yml"));
    let [(_, hosts)] = &run.plays[..] else {
        panic!("one play")
    };
    assert!(hosts.local);
    assert_eq!((&*hosts.file, hosts.line), ("site.yml", 1));

    let entry = module(&root, "site.yml", LIMITS, Use::Entry).unwrap();
    assert!(!text(&entry).contains("group"));
    assert!(!read(&entry, "group_vars/all.yml"));
    let note = "the files of group_vars and host_vars next to the playbook are not read";
    let notes = |module: &Module| module.report.iter().any(|l| l.text.starts_with(note));
    assert!(notes(&entry) && !notes(&run));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn hosts_of_a_play() {
    let rows = [
        ("localhost", "", Some("localhost"), true),
        (
            "[localhost, 127.0.0.1]",
            "",
            Some("localhost 127.0.0.1"),
            true,
        ),
        ("\"::1\"", "", Some("::1"), true),
        ("web", ", connection: local", Some("web"), true),
        ("web:!db", "", Some("web !db"), false),
        ("\"localhost,web\"", "", Some("localhost web"), false),
        ("all", "", Some("all"), false),
        ("\"{{ target }}\"", "", None, false),
    ];
    for (hosts, more, entries, local) in rows {
        let text = format!("- {{hosts: {hosts}{more}, tasks: [{{command: a}}]}}\n");
        let root = project("hosts", &[("site.yml", &text)]);
        let play = module(&root, "site.yml", LIMITS, Use::Run).unwrap();
        let got = play.plays[0].1.clone();
        let names = got.entries.map(|e| e.join(" "));
        assert_eq!((names.as_deref(), got.local), (entries, local), "{hosts}");
        fs::remove_dir_all(&root).unwrap();
    }
}

/// Variables that move the work to another machine or user are no parameters.
#[test]
fn a_connection_of_localhost() {
    let files = [
        (
            "site.yml",
            "- hosts: localhost\n  tasks:\n    - command: a\n",
        ),
        (
            "host_vars/localhost.yml",
            "ansible_connection: ssh\nansible_host: web1\nansible_become: true\nansible_python_interpreter: python3\n",
        ),
        (
            "group_vars/all.yml",
            "ansible_connection: local\nansible_host: 127.0.0.1\n",
        ),
    ];
    let root = project("connection", &files);
    let run = module(&root, "site.yml", LIMITS, Use::Run).unwrap();
    let report = run.report.iter();
    let gaps = report.filter(|l| l.kind == rcl_convert::Kind::NotConverted);
    let gaps: Vec<_> = gaps.map(|l| (&*l.file, l.line)).collect();
    let file = "host_vars/localhost.yml";
    assert_eq!(gaps, [(file, 1), (file, 2), (file, 3)]);
    fs::remove_dir_all(&root).unwrap();
}

/// The gaps of the report, each with its file and line.
fn gaps(module: &Module) -> Vec<(&str, usize)> {
    let lines = module.report.iter();
    let gaps = lines.filter(|l| l.kind == Kind::NotConverted);
    gaps.map(|l| (&*l.file, l.line)).collect()
}

/// A variable of the host reaches a role inside a role, also as a secret, and
/// no file keeps the default in its place.
#[test]
fn a_variable_of_localhost_in_a_nested_role() {
    for (value, taken) in [
        ("text", "param pw: string"),
        ("!vault |\n  $ANSIBLE_VAULT;1.1;AES256\n  00\n", "secret pw"),
    ] {
        let vars = format!("pw: {value}\n");
        let files = [
            ("site.yml", "- hosts: localhost\n  roles: [r]\n"),
            ("group_vars/all.yml", &vars),
            (
                "roles/r/tasks/main.yml",
                "- debug: {msg: \"{{ out | default('z') }}\"}\n- include_role: {name: d}\n",
            ),
            ("roles/d/defaults/main.yml", "pw: insecure\n"),
            (
                "roles/d/tasks/main.yml",
                "- debug: {msg: \"{{ out | default('z') }}\"}\n- copy: {content: \"{{ pw }}\", dest: /srv/pw}\n",
            ),
        ];
        let root = project("nested", &files);
        let run = module(&root, "site.yml", LIMITS, Use::Run).unwrap();
        assert_eq!(gaps(&run), [], "{:?}", run.report);
        let sources = run
            .files
            .iter()
            .filter(|(p, _)| p.extension().is_some_and(|e| e == "rcl"));
        let texts: Vec<String> = sources
            .map(|(_, text)| String::from_utf8(text.clone()).unwrap())
            .collect();
        assert_eq!(texts.len(), 3);
        for text in &texts {
            assert!(text.contains(taken), "{text}");
            assert!(
                taken.starts_with("param") || !text.contains("insecure"),
                "{text}"
            );
        }
        fs::remove_dir_all(&root).unwrap();
    }
}

/// A value next to the playbook wins over the default of a role, also where
/// the role runs in a file of tasks.
#[test]
fn a_variable_of_localhost_behind_a_file_of_tasks() {
    for (name, first, second) in [
        (
            "imported",
            "import_tasks: more.yml",
            "import_role: {name: r}",
        ),
        (
            "included",
            "include_tasks: more.yml",
            "include_role: {name: r}",
        ),
        ("deeper", "import_tasks: more.yml", "import_tasks: last.yml"),
    ] {
        let play = format!("- hosts: localhost\n  tasks:\n    - {first}\n");
        let tasks = format!("- command: first\n- {second}\n");
        let files = [
            ("site.yml", play.as_str()),
            ("more.yml", tasks.as_str()),
            ("last.yml", "- command: last\n- import_role: {name: r}\n"),
            ("group_vars/all.yml", "size: group\n"),
            ("roles/r/defaults/main.yml", "size: own\n"),
            ("roles/r/tasks/main.yml", "- command: \"show {{ size }}\"\n"),
        ];
        let root = project(&format!("behind-{name}"), &files);
        let run = module(&root, "site.yml", LIMITS, Use::Run).unwrap();
        let source = String::from_utf8(run.files[0].1.clone()).unwrap();
        assert!(
            source.contains("param size: string = \"group\"\n"),
            "{name}: {source}"
        );
        // The file gets the value itself, and not only one from outside.
        assert!(source.contains("    forward params\n"), "{name}: {source}");
        fs::remove_dir_all(&root).unwrap();
    }
}

/// Such a value is the same one for the tasks around the role, so they can read
/// it too.
#[test]
fn a_variable_of_localhost_that_a_role_and_its_caller_read() {
    let read = "- command: \"show {{ size }}\"\n";
    let include = format!("- include_role: {{name: r}}\n{read}");
    let role = "- hosts: localhost\n  roles: [o]\n";
    let file = "- hosts: localhost\n  tasks:\n    - import_tasks: more.yml\n";
    for (name, play, tasks, meta) in [
        ("dependency", role, read, "dependencies: [r]\n"),
        ("include", role, include.as_str(), "dependencies: []\n"),
        ("file", file, include.as_str(), "dependencies: []\n"),
    ] {
        let files = [
            ("site.yml", play),
            ("more.yml", tasks),
            ("host_vars/localhost.yml", "size: host\n"),
            ("roles/o/meta/main.yml", meta),
            ("roles/o/tasks/main.yml", tasks),
            ("roles/r/defaults/main.yml", "size: own\n"),
            ("roles/r/tasks/main.yml", read),
        ];
        let root = project(&format!("both-{name}"), &files);
        let run = module(&root, "site.yml", LIMITS, Use::Run).unwrap();
        assert_eq!(gaps(&run), [], "{name}: {:?}", run.report);
        let source = String::from_utf8(run.files[0].1.clone()).unwrap();
        assert!(
            source.contains("param size: string = \"host\"\n"),
            "{name}: {source}"
        );
        fs::remove_dir_all(&root).unwrap();
    }
}

/// A play that works here under another name than `localhost` has the variables
/// of no host, and the report says so.
#[test]
fn the_variables_of_a_local_play_for_other_hosts() {
    let role = [
        ("roles/r/defaults/main.yml", "port: 80\n"),
        ("roles/r/tasks/main.yml", "- debug: {msg: \"{{ port }}\"}\n"),
        ("group_vars/web.yml", "port: 8080\n"),
        ("host_vars/web1.yml", "port: 9090\n"),
        ("host_vars/localhost.yml", "port: 1\n"),
        ("host_vars/127.0.0.1.yml", "port: 2\n"),
    ];
    let run = |play: &str| {
        let files = [&[("site.yml", play)], &role[..]].concat();
        let root = project("names", &files);
        let run = module(&root, "site.yml", LIMITS, Use::Run).unwrap();
        fs::remove_dir_all(&root).unwrap();
        run
    };
    let web = run("- hosts: web\n  connection: local\n  roles: [r]\n");
    assert_eq!(gaps(&web), [("site.yml", 1)]);
    let notes = web.report.iter().filter(|l| l.kind == Kind::OfRun);
    let notes: Vec<&str> = notes.map(|l| &*l.text).collect();
    assert_eq!(
        notes,
        [
            "the run on this machine has no inventory, so these are not read: host_vars/127.0.0.1.yml, host_vars/localhost.yml, host_vars/web1.yml"
        ]
    );
    for (host, port) in [("localhost", 1), ("127.0.0.1", 2)] {
        let local = run(&format!("- hosts: {host}\n  roles: [r]\n"));
        assert_eq!(gaps(&local), []);
        let text = String::from_utf8(local.files[0].1.clone()).unwrap();
        assert!(
            text.contains(&format!("param port: int = {port}\n")),
            "{text}"
        );
    }
}

/// Nothing else gives the host of a run without an inventory.
#[test]
fn the_name_of_this_machine_in_a_run() {
    let files = [
        ("site.yml", "- hosts: 127.0.0.1\n  roles: [r]\n"),
        (
            "roles/r/tasks/main.yml",
            "- debug: {msg: \"{{ inventory_hostname }}\"}\n",
        ),
    ];
    let root = project("name", &files);
    for (use_, default) in [(Use::Run, " = {name: \"127.0.0.1\"}"), (Use::Entry, "")] {
        let made = module(&root, "site.yml", LIMITS, use_).unwrap();
        let role = made.files.iter().find(|(p, _)| p.ends_with("r.rcl"));
        let text = String::from_utf8(role.unwrap().1.clone()).unwrap();
        assert!(
            text.contains(&format!("param host: Host{default}\n")),
            "{text}"
        );
    }
    fs::remove_dir_all(&root).unwrap();
}

/// A file of variables without a mapping is no empty one.
#[test]
fn variables_that_are_no_mapping() {
    let files = [
        ("site.yml", "- hosts: localhost\n  tasks: [{command: a}]\n"),
        ("group_vars/all/a.yml", "- port: 8080\n"),
        ("group_vars/all/b.yml", "---\n"),
        ("group_vars/all/README", "The variables of all hosts\n"),
    ];
    let root = project("no-mapping", &files);
    let run = module(&root, "site.yml", LIMITS, Use::Run).unwrap();
    let mut places = gaps(&run);
    places.sort_unstable();
    assert_eq!(
        places,
        [("group_vars/all/README", 1), ("group_vars/all/a.yml", 1)]
    );
    fs::remove_dir_all(&root).unwrap();
}

/// A play without `hosts` runs nowhere, also with an entry in `ansible.accept`.
#[test]
fn a_play_without_hosts() {
    let files = [("site.yml", "- name: a\n  tasks: [{command: a}]\n")];
    let root = project("no-hosts", &files);
    let run = module(&root, "site.yml", LIMITS, Use::Run).unwrap();
    assert_eq!(run.plays, []);
    assert_eq!(run.refused.len(), 1);
    assert_eq!(run.refused[0].line, 1);
    fs::remove_dir_all(&root).unwrap();
}

/// The scenario that runs the plays of a playbook in their order.
#[test]
fn several_plays() {
    let files = [
        (
            "site.yml",
            "- hosts: localhost
  tasks:
    - debug: {msg: \"release {{ release }}\"}
- hosts: web
  vars:
    motd: \"{{ greeting | default('hi') }}\"
  roles: [web]
  tasks:
    - copy: {content: \"{{ motd }}\", dest: /etc/motd}
    - wait_for: {port: \"{{ service_port }}\"}
- hosts: all
  tasks: []
- import_playbook: db.yml
",
        ),
        (
            "db.yml",
            "- hosts: db
  tasks:
    - command: \"echo {{ service_port }} {{ greeting }} {{ inventory_hostname }}\"
",
        ),
        (
            "roles/web/defaults/main.yml",
            "# The directory of the site.
root: /srv/web
logs: \"{{ root }}/logs\"
users:
  - {name: \"{{ root }}\", uid: 1}
",
        ),
        (
            "roles/web/tasks/main.yml",
            "- file: {path: \"{{ logs }}\", state: directory}
- command: \"adduser {{ item.name }} {{ item.uid }}\"
  loop: \"{{ users }}\"
",
        ),
    ];
    let root = project("several", &files);
    let run = module(&root, "site.yml", LIMITS, Use::Entry).unwrap();
    assert_eq!(run.refused, []);
    let entry = String::from_utf8(run.files[0].1.clone()).unwrap();
    let want = "## The plays of site.yml, in their order.

import \"./site-1.rcl\" as play1
import \"./site-2.rcl\" as play2
import \"./site-4.rcl\" as play3

type User:
    name: string
    uid: int

param release: string
param greeting: string
## The directory of the site.
param root: string = \"/srv/web\"
param logs: string = \"$root/logs\"
param users: list[User] = [{name: root, uid: 1}]
param service_port: int
## The host of the inventory, in a run over an inventory.
param host: Host

play1:
    forward args only [release]

play2:
    forward args only [greeting, root, logs, users, service_port]

play3:
    forward args only [service_port, greeting]
    host: host
";
    assert_eq!(entry, want);
    assert_eq!(place(&run, "site.rcl", "play2:"), "site.yml:4");
    assert_eq!(place(&run, "site.rcl", "play3:"), "db.yml:1");
    let plays = run.plays.iter();
    let plays = plays.map(|(path, hosts)| (path.to_str().unwrap(), &*hosts.file, hosts.line));
    let want = [
        ("site-1.rcl", "site.yml", 1),
        ("site-2.rcl", "site.yml", 4),
        ("site-4.rcl", "db.yml", 1),
    ];
    assert_eq!(plays.collect::<Vec<_>>(), want);
    fs::remove_dir_all(&root).unwrap();
}

/// What no run can have, by the line of the play or of the import.
#[test]
fn plays_that_cannot_follow_others() {
    let files = [
        (
            "site.yml",
            "- hosts: web
  tasks:
    - command: hostname
      register: found
    - command: \"id {{ token }} {{ found.stdout }}\"
- hosts: web
  vars: {found: a}
  tasks:
    - command: \"echo {{ found }}\"
- hosts: web
  tasks:
    - command: uptime
      register: found
    - command: \"echo {{ found.stdout }}\"
- import_playbook: other/site.yml
- import_playbook: site.yml
- hosts: web
  tasks:
    - command: \"echo {{ item }}\"
      loop: \"{{ token }}\"
- hosts: web
  tasks:
    - wait_for: {port: \"{{ token }}\"}
",
        ),
        ("other/site.yml", "- {hosts: web, tasks: [{command: a}]}\n"),
        ("other/group_vars/all.yml", "a: 1\n"),
    ];
    let root = project("refused", &files);
    let run = module(&root, "site.yml", LIMITS, Use::Entry).unwrap();
    let mut lines: Vec<(usize, &str)> = run.refused.iter().map(|l| (l.line, &*l.text)).collect();
    lines.sort();
    let begin = |text: &'static str| move |line: &(usize, &str)| line.1.contains(text);
    let want = [
        (
            6,
            "the play reads found, which a task of an earlier play sets",
        ),
        (15, "the playbook other/site.yml is in another directory"),
        (16, "the playbook site.yml imports itself"),
        (17, "the play needs a list of texts for the variable token"),
        (
            21,
            "the play needs an integer for the variable token, and an earlier play needs",
        ),
    ];
    assert_eq!(lines.len(), want.len(), "{lines:?}");
    for (line, (at, text)) in lines.iter().zip(want) {
        assert!(line.0 == at && begin(text)(line), "{line:?}");
    }
    fs::remove_dir_all(&root).unwrap();
}

/// A value that a task sets stays with the host in Ansible, and wins until a
/// task of the later play sets the variable for certain. The rows: the tasks
/// of the first play, the second play, and whether that one is refused.
#[test]
fn a_variable_of_an_earlier_play() {
    const SET: &str = "[{set_fact: {x: one}}]";
    const INCLUDE: &str = "[{include_vars: x.yml}]";
    const REGISTER: &str = "[{command: a, register: x}]";
    let rows = [
        // The order of the tasks decides.
        (
            SET,
            "vars: {x: a}, tasks: [{command: \"b {{ x }}\"}, {set_fact: {x: two}}]",
            true,
        ),
        (
            SET,
            "vars: {x: a}, tasks: [{set_fact: {x: two}}, {command: \"b {{ x }}\"}]",
            false,
        ),
        // So does a condition, but a skipped task registers a result too.
        (
            SET,
            "vars: {x: a}, tasks: [{set_fact: {x: two}, when: y | bool}, {command: \"b {{ x }}\"}]",
            true,
        ),
        (
            REGISTER,
            "tasks: [{command: b, register: x, when: y | bool}, {command: \"b {{ x.stdout | default('') }}\"}]",
            false,
        ),
        // A variable in the value of another one.
        (
            SET,
            "vars: {x: a, z: \"{{ x }}\"}, tasks: [{command: \"b {{ z }}\"}]",
            true,
        ),
        // One that no task reads.
        (
            SET,
            "vars: {x: a, z: \"{{ x }}\"}, tasks: [{command: b}]",
            false,
        ),
        // The variable of a loop is another one.
        (
            "[{command: a, register: item}]",
            "tasks: [{command: \"b {{ item }}\", loop: [a]}]",
            false,
        ),
        // set_fact and register win over include_vars.
        (
            SET,
            "tasks: [{include_vars: x.yml}, {command: \"b {{ x }}\"}]",
            true,
        ),
        (
            INCLUDE,
            "tasks: [{include_vars: x.yml}, {command: \"b {{ x }}\"}]",
            false,
        ),
        (
            INCLUDE,
            "vars: {x: a}, tasks: [{command: \"b {{ x }}\"}]",
            true,
        ),
        // The defaults and the vars of a role lose.
        (SET, "roles: [defaults]", true),
        (
            SET,
            "tasks: [{set_fact: {x: two}}, {include_role: {name: defaults}}]",
            false,
        ),
        (SET, "roles: [vars]", true),
        (INCLUDE, "roles: [vars]", true),
        (REGISTER, "tasks: [{include_role: {name: vars}}]", true),
        ("[{command: a}]", "roles: [vars]", false),
    ];
    for (first, second, refused) in rows {
        let book = format!("- {{hosts: web, tasks: {first}}}\n- {{hosts: web, {second}}}\n");
        let task = "- command: \"b {{ x }}\"\n- set_fact: {x: three}\n- command: \"b {{ x }}\"\n";
        let files = [
            ("site.yml", &*book),
            ("x.yml", "x: two\n"),
            ("roles/defaults/defaults/main.yml", "x: a\n"),
            ("roles/defaults/tasks/main.yml", task),
            ("roles/vars/vars/main.yml", "x: a\n"),
            ("roles/vars/tasks/main.yml", task),
        ];
        let root = project("earlier", &files);
        let run = module(&root, "site.yml", LIMITS, Use::Entry).unwrap();
        let refusals = run.refused.iter().map(|l| (&*l.file, l.line));
        let lines: Vec<(&str, usize)> = refusals.chain(gaps(&run)).collect();
        let want: &[(&str, usize)] = if refused { &[("site.yml", 2)] } else { &[] };
        assert_eq!(lines, want, "{book}");
        fs::remove_dir_all(&root).unwrap();
    }
}

/// A task before a role wins over the `vars` of the role, and one of the role
/// itself is no reason to refuse it.
#[test]
fn the_vars_of_a_role_behind_a_task() {
    let role = "- command: \"b {{ x }}\"\n- set_fact: {x: three}\n- command: \"b {{ x }}\"\n";
    for (tasks, refused) in [
        ("[{set_fact: {x: one}}, {include_role: {name: vars}}]", 1),
        ("[{include_vars: x.yml}, {include_role: {name: vars}}]", 1),
        ("[{include_role: {name: vars}}]", 0),
        (
            "[{include_role: {name: vars}}, {include_role: {name: vars}}]",
            1,
        ),
    ] {
        let book = format!("- {{hosts: web, tasks: {tasks}}}\n");
        let files = [
            ("site.yml", &*book),
            ("x.yml", "x: two\n"),
            ("roles/vars/vars/main.yml", "x: a\n"),
            ("roles/vars/tasks/main.yml", role),
        ];
        let root = project("behind", &files);
        let run = module(&root, "site.yml", LIMITS, Use::Entry).unwrap();
        let gaps = run.report.iter().filter(|l| l.kind == Kind::NotConverted);
        let lines: Vec<&str> = gaps.map(|l| &*l.text).collect();
        assert_eq!(lines.len(), refused, "{book}{lines:?}");
        let text = "the role vars has x in its vars, and a task before it sets x";
        assert!(lines.iter().all(|l| l.contains(text)), "{lines:?}");
        fs::remove_dir_all(&root).unwrap();
    }
}

/// A play on this machine has the host `localhost`, also if the inventory has
/// none, and `all` of another play does not select it.
#[test]
fn a_play_on_this_machine_among_others() {
    let play = "- {hosts: localhost, tasks: [{command: \"a {{ x }}\"}]}\n- {hosts: all, tasks: [{command: b}]}\n";
    let files = [
        ("site.yml", play),
        ("hosts.ini", "[web]\nweb1\n"),
        ("own.yaml", "hosts:\n  web1: {groups: [web]}\n"),
        ("named.ini", "localhost\nweb1\n"),
    ];
    let vars = ("group_vars/all.yml", "x: 1\n");
    for (inventory, vars, local, hosts) in [
        ("hosts.ini", Some(vars), vec!["localhost"], vec!["web1"]),
        ("own.yaml", None, vec!["localhost"], vec!["web1"]),
        ("named.ini", Some(vars), vec![], vec!["localhost", "web1"]),
    ] {
        let files: Vec<_> = files.into_iter().chain(vars).collect();
        let root = project("among", &files);
        let given = given(&root, inventory);
        let run = module(&root, "site.yml", LIMITS, Use::Over(&given)).unwrap();
        assert_eq!(run.refused, []);
        let inventory = run.inventory.unwrap().unwrap();
        assert_eq!(inventory.local.iter().collect::<Vec<_>>(), local);
        let selected = |i: usize| inventory.select(Some(&run.plays[i].1)).unwrap().hosts;
        assert_eq!(selected(0).iter().collect::<Vec<_>>(), ["localhost"]);
        assert_eq!(selected(1).iter().collect::<Vec<_>>(), hosts);
        let entry = String::from_utf8(run.files[0].1.clone()).unwrap();
        assert!(entry.contains("local.play1:"), "{entry}");
        if vars.is_some() {
            assert!(inventory.text.contains("localhost"), "{}", inventory.text);
        }
        fs::remove_dir_all(&root).unwrap();
    }
}

/// The options of a run over the inventory `path` below `root`.
fn given(root: &Path, path: &str) -> Given {
    let path = root.join(path);
    Given {
        text: fs::read_to_string(&path).unwrap(),
        path,
        ..Given::default()
    }
}

/// The variables of an inventory and of the directories next to it and to the
/// playbook give the hosts their values, and every line has its place.
#[test]
fn a_run_over_an_inventory_of_ansible() {
    let files = [
        (
            "plays/site.yml",
            "- hosts: web:!web2\n  roles: [r]\n  tasks:\n    - copy: {content: \"{{ inventory_hostname }} {{ rack }} {{ pw }}\", dest: /srv/a}\n",
        ),
        ("plays/roles/r/defaults/main.yml", "port: 80\n"),
        (
            "plays/roles/r/tasks/main.yml",
            "- debug: {msg: \"{{ port }}\"}\n",
        ),
        ("plays/group_vars/web.yml", "# The port.\nport: 8080\n"),
        (
            "plays/group_vars/all.yml",
            "pw: !vault |\n  $ANSIBLE_VAULT;1.1;AES256\n  00\n",
        ),
        ("stage/host_vars/web1.yml", "rack: a1\n"),
        (
            "stage/hosts",
            "[web]\nweb1 ansible_host=192.0.2.1 ansible_user=deploy\nweb2 rack=b1\n\n[db]\ndb1 rack=c1\n",
        ),
    ];
    let root = project("over", &files);
    let given = given(&root, "stage/hosts");
    let made = module(&root, "plays/site.yml", LIMITS, Use::Over(&given)).unwrap();
    assert_eq!(gaps(&made), []);
    for (name, part) in [
        ("r.rcl", "param port: int = 80\n"),
        ("site.rcl", "param rack: string\n"),
        ("site.rcl", "secret pw: string\n"),
    ] {
        let file = made.files.iter().find(|(path, _)| path.ends_with(name));
        let text = String::from_utf8(file.unwrap().1.clone()).unwrap();
        assert!(text.contains(part), "{text}");
    }
    let inventory = made.inventory.unwrap().unwrap();
    let gaps = inventory.report.iter().filter(|l| l.is_gap());
    assert_eq!(gaps.count(), 0, "{:?}", inventory.report);
    assert!(!inventory.text.contains("ANSIBLE_VAULT"));
    let web1: Vec<&str> = inventory.hosts["web1"].iter().map(String::as_str).collect();
    assert_eq!(web1, ["web"]);
    let hosts = made.plays[0].1.clone();
    let selected = inventory.select(Some(&hosts)).unwrap();
    assert_eq!(selected.hosts.iter().collect::<Vec<_>>(), ["web1"]);
    let place = |text: &str| {
        let line = inventory.text.lines().position(|l| l.trim() == text);
        let line = line.unwrap_or_else(|| panic!("no {text} in {}", inventory.text)) + 1;
        let line = u32::try_from(line).unwrap();
        let place = inventory.places.iter().find(|p| p.line == line);
        let place = place.unwrap_or_else(|| panic!("no place of {text}"));
        let path = Path::new(&*place.file);
        let file = path.strip_prefix(&root).unwrap_or(path);
        (file.to_str().unwrap().to_owned(), place.at)
    };
    assert_eq!(place("web1:"), ("stage/hosts".into(), 2));
    assert_eq!(place("rack: a1"), ("stage/host_vars/web1.yml".into(), 1));
    assert_eq!(place("port: 8080"), ("plays/group_vars/web.yml".into(), 2));
    fs::remove_dir_all(&root).unwrap();
}

/// The parameter for a variable of the inventory has the name that the
/// inventory uses for it, also where something else has this name.
#[test]
fn names_of_the_variables_of_an_inventory() {
    let files = [
        (
            "site.yml",
            "- hosts: all\n  roles: [users]\n  tasks:\n    - command: \"echo {{ inventory_hostname }} {{ host }} {{ tags }} {{ tags_var }} {{ apt }} {{ i }}\"\n      register: out\n    - debug: {msg: \"{{ out.stdout }}\"}\n    - apt: {name: git}\n",
        ),
        ("roles/users/defaults/main.yml", "users: [nobody]\n"),
        (
            "roles/users/tasks/main.yml",
            "- user: {name: \"{{ item }}\"}\n  loop: \"{{ users }}\"\n",
        ),
        (
            "group_vars/all.yml",
            "users: [ann, bob]\nhost: h\ntags: t\ntags_var: v\napt: a\ni: x\nout: o\n",
        ),
        ("hosts", "a\n"),
    ];
    let root = project("over-names", &files);
    let given = given(&root, "hosts");
    let made = module(&root, "site.yml", LIMITS, Use::Over(&given)).unwrap();
    let inventory = made.inventory.unwrap().unwrap();
    for (key, value) in [
        ("users", "[ann, bob]"),
        ("host", "h"),
        ("tags_var", "v"),
        ("tags_var_2", "t"),
        ("apt", "a"),
        ("i", "x"),
    ] {
        let line = format!("{key}: {value}\n");
        assert!(inventory.text.contains(&line), "{line}{}", inventory.text);
    }
    let text = |name: &str| {
        let mut files = made.files.iter();
        let file = files.find(|(path, _)| path.ends_with(name)).unwrap();
        String::from_utf8(file.1.clone()).unwrap()
    };
    let site = text("site.rcl");
    for param in [
        "host: string",
        "tags_var: string",
        "tags_var_2: string",
        "apt: string",
    ] {
        assert!(
            site.contains(&format!("\nparam {param}")),
            "{param}\n{site}"
        );
    }
    assert!(
        !site.contains(" as users\n") && !site.contains("host_2: string"),
        "{site}"
    );
    let role = text("users.rcl");
    assert!(role.contains("param users: list[string]"), "{role}");
    fs::remove_dir_all(&root).unwrap();
}

/// The groups of a host are those that Ansible gives it, and a value keeps its
/// own line.
#[test]
fn groups_and_lines_of_a_run_over_an_inventory() {
    let files = [
        (
            "site.yml",
            "- hosts: all\n  tasks:\n    - debug: {msg: \"{{ group_names | join(',') }} {{ a }}\"}\n    - debug: {msg: x}\n      when: \"'ungrouped' in group_names\"\n",
        ),
        (
            "hosts.yml",
            "all:\n  hosts:\n    lone:\n      ansible_host: 192.0.2.1\n      ansible_ssh_host: 192.0.2.2\n      b: 1\n  children:\n    web:\n      hosts:\n        w1:\n",
        ),
        ("group_vars/ungrouped.yml", "a: lone\n"),
        ("group_vars/web.yml", "a: web\n"),
    ];
    let root = project("over-groups", &files);
    let given = given(&root, "hosts.yml");
    let made = module(&root, "site.yml", LIMITS, Use::Over(&given)).unwrap();
    let inventory = made.inventory.unwrap().unwrap();
    let text = &inventory.text;
    assert!(text.contains("groups: [all, ungrouped]"), "{text}");
    assert!(text.contains("groups: [all, web]"), "{text}");
    assert!(
        text.contains("a: lone") && text.contains("192.0.2.2"),
        "{text}"
    );
    let site = String::from_utf8(made.files[0].1.clone()).unwrap();
    assert!(
        site.contains("in host.groups when") && site.contains("!= \"all\""),
        "{site}"
    );
    assert!(site.contains("\"ungrouped\" in host.groups"), "{site}");
    let line = text.lines().position(|l| l.trim() == "b: 1").unwrap() as u32 + 1;
    let place = inventory.places.iter().rfind(|o| o.line <= line).unwrap();
    assert_eq!(place.at, 6, "{text}");
    fs::remove_dir_all(&root).unwrap();
}

/// A link that leads back is an error and no endless reading.
#[test]
fn a_directory_of_variables_that_leads_back_to_itself() {
    let files = [
        ("site.yml", "- hosts: all\n  tasks: [{command: a}]\n"),
        ("hosts", "a\n"),
        ("group_vars/all/one.yml", "a: 1\n"),
    ];
    let root = project("over-links", &files);
    let dir = root.join("group_vars/all");
    std::os::unix::fs::symlink(".", dir.join("left")).unwrap();
    std::os::unix::fs::symlink(".", dir.join("right")).unwrap();
    let given = given(&root, "hosts");
    let made = module(&root, "site.yml", LIMITS, Use::Over(&given)).unwrap();
    let error = made.inventory.unwrap().unwrap_err().to_string();
    assert!(error.contains("left: the link leads to"), "{error}");
    fs::remove_dir_all(&root).unwrap();
}

/// A run has one answer for all hosts about `sudo` and passwords.
#[test]
fn connection_variables_in_a_run_over_an_inventory() {
    let files = [
        ("site.yml", "- hosts: all\n  tasks: [{command: a}]\n"),
        (
            "hosts",
            "a ansible_become=true ansible_python_interpreter=python3\nb ansible_password=x\nc ansible_connection=local\n",
        ),
    ];
    let root = project("over-connection", &files);
    let lines = |given: &Given| {
        let made = module(&root, "site.yml", LIMITS, Use::Over(given)).unwrap();
        let inventory = made.inventory.unwrap().unwrap();
        let gaps = inventory.report.iter().filter(|l| l.is_gap());
        gaps.map(|l| l.line).collect::<Vec<_>>()
    };
    let mut given = given(&root, "hosts");
    assert_eq!(lines(&given), [1, 2, 3]);
    given.sudo = true;
    assert_eq!(lines(&given), [2, 3]);
    given.password = true;
    assert_eq!(lines(&given), [3]);
    fs::remove_dir_all(&root).unwrap();
}

/// An inventory file of Runcil stays as it is, and has no directories of
/// variables.
#[test]
fn a_run_over_an_inventory_file_of_runcil() {
    let text = "groups:\n  web: {}\nhosts:\n  a: {address: 192.0.2.1, groups: [web]}\n  b: {}\n";
    let files = [
        ("site.yml", "- hosts: web\n  tasks: [{command: a}]\n"),
        ("hosts.yaml", text),
        ("other/site.yml", "- hosts: web\n  tasks: [{command: a}]\n"),
        ("other/group_vars/web.yml", "a: 1\n"),
        ("program", "#!/bin/sh\n"),
        ("sealed", "$ANSIBLE_VAULT;1.1;AES256\n00\n"),
    ];
    let root = project("over-own", &files);
    let read = |play: &str, path: &str| {
        let given = given(&root, path);
        let made = module(&root, play, LIMITS, Use::Over(&given)).unwrap();
        made.inventory.unwrap()
    };
    let inventory = read("site.yml", "hosts.yaml").unwrap();
    assert_eq!((&*inventory.text, inventory.places.len()), (text, 0));
    let names: Vec<&String> = inventory.hosts.keys().collect();
    assert_eq!(names, ["a", "b"]);
    for (play, path, part) in [
        ("other/site.yml", "hosts.yaml", "has no group_vars"),
        ("site.yml", "program", "is not run"),
        ("site.yml", "sealed", "under a vault"),
    ] {
        let error = read(play, path).unwrap_err().to_string();
        assert!(error.contains(part), "{error}");
    }
    fs::remove_dir_all(&root).unwrap();
}

/// The tasks that need `sudo`, and those that would be root with it.
#[test]
fn become_of_the_tasks_of_an_entry() {
    let files = [
        (
            "site.yml",
            "- hosts: all\n  tasks:\n    - command: a\n    - command: b\n      become: true\n    - command: c\n      become: false\n",
        ),
        (
            "play.yml",
            "- hosts: all\n  become: true\n  tasks: [{command: a}]\n",
        ),
        ("none.yml", "- hosts: all\n  tasks: [{command: a}]\n"),
    ];
    let root = project("become", &files);
    let sudo = |path: &str| module(&root, path, LIMITS, Use::Entry).unwrap().sudo;
    let site = sudo("site.yml");
    assert!(site.used);
    let without: Vec<_> = site.without.iter().map(|w| (w.line, &w.why)).collect();
    assert_eq!(without, [(3, &Why::Silent), (6, &Why::Written)]);
    assert_eq!(
        (sudo("play.yml").used, sudo("play.yml").without.len()),
        (true, 0)
    );
    assert!(!sudo("none.yml").used);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn role_value_directories_keep_the_winning_sources_and_only_selected_inputs() {
    let files = [
        (
            "web/tasks/main.yml",
            "- debug: {msg: '{{ label }} {{ region }} {{ color }}'}\n",
        ),
        (
            "web/defaults/main/10-defaults.yml",
            "label: overwritten\nregion: east\n",
        ),
        (
            "web/defaults/main/20-later/labels.yaml",
            "# Selected by the role.\nlabel: final_name\n",
        ),
        ("web/vars/main/colors.json", "{\"color\":\"green\"}\n"),
    ];
    let root = project("role-value-inputs", &files);
    for ignored in [
        ".private.yml",
        "scratch.txt",
        "backup~",
        "docs.old/extra.yml",
    ] {
        let path = root.join("web/defaults/main").join(ignored);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "this must not be read\n").unwrap();
    }
    let web = module(&root, "web", LIMITS, Use::Import).unwrap();
    let code = std::str::from_utf8(&web.files[0].1).unwrap();
    assert!(
        code.contains("final_name") && code.contains("east") && code.contains("green"),
        "{code}"
    );
    assert!(!code.contains("overwritten"), "{code}");
    assert!(code.contains("Selected by the role."), "{code}");
    assert_eq!(
        place(&web, "web.rcl", "param label:"),
        "web/defaults/main/20-later/labels.yaml:2"
    );
    assert_eq!(
        place(&web, "web.rcl", "param region:"),
        "web/defaults/main/10-defaults.yml:2"
    );
    let mut read: Vec<_> = web.read.iter().map(|(p, _)| p.to_str().unwrap()).collect();
    read.sort_unstable();
    let mut expected = files.map(|(p, _)| p);
    expected.sort_unstable();
    assert_eq!(read, expected);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn role_value_directories_use_only_the_first_entry_and_skip_empty_files() {
    let root = project(
        "role-value-priority",
        &[
            ("app/tasks/main.yml", "- debug: {msg: '{{ label }}'}\n"),
            (
                "app/vars/main.yml/1.yaml",
                "label: '{{ missing | unknown_filter }}'\n",
            ),
            ("app/vars/main.yml/2", "# Empty\n"),
            ("app/vars/main.yml/3.yml", "label: winner\n"),
            ("app/vars/main.yml/4.json", "null\n"),
            ("app/vars/main.yaml", "invalid: [\n"),
            ("app/vars/main/fallback.yml", "- invalid\n"),
        ],
    );
    let app = module(&root, "app", LIMITS, Use::Import).unwrap();
    let code = std::str::from_utf8(&app.files[0].1).unwrap();
    assert!(
        code.contains("\"winner\"") && !code.contains("missing"),
        "{code}"
    );
    assert_eq!(app.read.len(), 5);
    assert_eq!(
        place(&app, "app.rcl", "winner"),
        "app/vars/main.yml/3.yml:1"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn role_value_files_come_before_directories() {
    let root = project(
        "role-value-order",
        &[
            ("app/tasks/main.yml", "- debug: {msg: '{{ label }}'}\n"),
            ("app/defaults/main.yml", "label: first\n"),
            ("app/defaults/main.yaml", "label: second\n"),
            ("app/defaults/main.json", "{\"label\":\"third\"}\n"),
            ("app/defaults/main/first", "label: last\n"),
        ],
    );
    for (selected, value) in [
        ("main.yml", "first"),
        ("main.yaml", "second"),
        ("main.json", "third"),
        ("main/first", "last"),
    ] {
        let app = module(&root, "app", LIMITS, Use::Import).unwrap();
        let code = std::str::from_utf8(&app.files[0].1).unwrap();
        assert!(code.contains(&format!("\"{value}\"")), "{code}");
        assert_eq!(
            app.read.len(),
            2,
            "{:?}",
            app.read.iter().map(|(p, _)| p).collect::<Vec<_>>()
        );
        let path = format!("app/defaults/{selected}");
        assert!(
            app.read.iter().any(|(p, _)| p == Path::new(&path)),
            "{path}"
        );
        fs::remove_file(root.join(path)).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn role_value_directories_keep_limits_and_fail_on_malformed_data() {
    let var = "label: the_first_assignment_in_the_directory\n";
    let task = "- debug: {msg: '{{ label }}'}\n";
    let root = project(
        "role-value-limits",
        &[
            ("app/tasks/main.yml", task),
            ("app/vars/main/one.yml", var),
            ("app/vars/main/two.yml", "label: last\n"),
        ],
    );
    let run = |limits| rcl_convert::convert_in(&root, &[root.join("app")], limits);
    let total = (task.len() + var.len() + "label: last\n".len()) as u64;
    assert!(
        run(Limits {
            file: var.len() as u64,
            project: total
        })
        .is_ok()
    );
    for limits in [
        Limits {
            file: var.len() as u64 - 1,
            project: total,
        },
        Limits {
            file: total,
            project: total - 1,
        },
    ] {
        let Err(error) = run(limits) else {
            panic!("missed a role input limit")
        };
        assert!(error.to_string().contains("limit"), "{error}");
    }
    fs::write(root.join("app/vars/main/one.yml"), "- a list\n").unwrap();
    let Err(error) = run(LIMITS) else {
        panic!("ignored a malformed file")
    };
    assert!(
        error.to_string().contains("vars/main/one.yml") && error.to_string().contains("mapping"),
        "{error}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn role_value_directories_respect_the_project_and_do_not_follow_cycles() {
    use std::os::unix::fs::symlink;
    let dir = project(
        "role-value-links",
        &[
            (
                "project/app/tasks/main.yml",
                "- debug: {msg: '{{ label }}'}\n",
            ),
            ("project/app/defaults/main/base.yml", "label: local_data\n"),
            ("external/more.yml", "label: unrelated_data\n"),
        ],
    );
    let root = dir.join("project");
    let base = root.join("app/defaults/main");
    for (link, target, reason) in [
        ("outside", dir.join("external"), "outside"),
        ("outside.yml", dir.join("external/more.yml"), "outside"),
        ("cycle", base.clone(), "leads to a directory"),
    ] {
        let p = base.join(link);
        symlink(target, &p).unwrap();
        let Err(error) = rcl_convert::convert_in(&root, &[root.join("app")], LIMITS) else {
            panic!("read {link}")
        };
        assert!(error.to_string().contains(reason), "{link}: {error}");
        fs::remove_file(p).unwrap();
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn scoped_conversion_never_drops_a_role_task_above_a_limit() {
    let task = "- debug: {msg: retained_task}\n";
    let root = project("scoped-limit", &[("web/tasks/main.yml", task)]);
    let convert = |file, project| {
        rcl_convert::convert_in(&root, &[root.join("web")], Limits { file, project })
    };
    for (file, project) in [(16, 4096), (4096, 16)] {
        let Err(error) = convert(file, project) else {
            panic!("a task was silently dropped at limits {file}, {project}");
        };
        let text = error.to_string();
        assert!(
            text.contains("main.yml") && text.contains("limit"),
            "{text}"
        );
    }
    for limit in [task.len() as u64, u64::MAX] {
        let conversion = convert(limit, limit).expect("a task within the limit");
        assert!(
            conversion
                .files
                .iter()
                .any(|(_, text)| { String::from_utf8_lossy(text).contains("retained_task") })
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn scoped_conversion_distinguishes_a_missing_vars_directory_from_an_outside_one() {
    use std::os::unix::fs::symlink;
    let dir = project(
        "scoped-vars",
        &[
            ("project/hosts.yml", "all:\n  hosts: {server: {}}\n"),
            ("external/all.yml", "label: foreign\n"),
            ("external/server.yml", "label: foreign\n"),
            ("project/values/all.yml", "label: local_data\n"),
            ("project/values/server.yml", "label: local_data\n"),
        ],
    );
    let root = dir.join("project");
    let convert = || rcl_convert::convert_in(&root, &[root.join("hosts.yml")], LIMITS);
    assert!(convert().is_ok());
    for name in ["group_vars", "host_vars"] {
        let path = root.join(name);
        symlink(dir.join("external"), &path).unwrap();
        let Err(error) = convert() else {
            panic!("the converter lost the variables of {name}");
        };
        let text = error.to_string();
        assert!(text.contains(name) && text.contains("outside"), "{text}");
        fs::remove_file(&path).unwrap();
        symlink(root.join("values"), &path).unwrap();
        let conversion = convert().unwrap();
        assert!(
            conversion
                .files
                .iter()
                .any(|(_, text)| { String::from_utf8_lossy(text).contains("local_data") })
        );
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir_all(dir).unwrap();
}
