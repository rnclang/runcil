//! A role as a module in memory: its files, and the lines of the input that
//! they come from.

use std::fs;
use std::path::{Path, PathBuf};

use rcl_convert::{Kind, Limits, Module, module};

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
    let web = module(&root, "roles/web", LIMITS).unwrap();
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
    let web = module(&root, "web", LIMITS).unwrap();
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
    let error = module(&root, "a", LIMITS).unwrap_err();
    assert_eq!(error.place, Some(("a/tasks/b.yml".into(), 3)));
    let error = module(&root, "play.yml", LIMITS).unwrap_err();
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
    let web = module(&root, "web", LIMITS).unwrap();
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
    let web = module(&root, "we\nb %41;", LIMITS).unwrap();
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
        let web = module(&root, "web", limits).unwrap();
        web.read.iter().map(|(_, bytes)| bytes.len()).sum::<usize>()
    };
    let all = tasks.len() + 200;
    assert_eq!(read(all as u64), all);
    // The project reports the file that has no bytes here.
    assert_eq!(read(all as u64 - 1), all - 100);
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
        let web = module(&root, "web", LIMITS).unwrap();
        let gap = web.report.iter().find(|l| l.kind == Kind::NotConverted);
        let gap = &gap.unwrap_or_else(|| panic!("no report: {page}")).text;
        let end = format!("in the template page.j2, line {line}");
        assert!(gap.ends_with(&end), "{gap}: {end}");
        fs::remove_dir_all(&root).unwrap();
    }
}
