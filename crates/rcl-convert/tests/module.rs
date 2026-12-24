//! A role as a module in memory: its files, and the lines of the input that
//! they come from.

use std::fs;
use std::path::{Path, PathBuf};

use rcl_convert::{Module, module};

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
    let web = module(&root, "roles/web", 1 << 20).unwrap();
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
    let web = module(&root, "web", 1 << 20).unwrap();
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
    let error = module(&root, "a", 1 << 20).unwrap_err();
    assert_eq!(error.place, Some(("a/tasks/b.yml".into(), 3)));
    let error = module(&root, "play.yml", 1 << 20).unwrap_err();
    assert_eq!(error.place, None);
    assert_eq!(error.text, "the file is no list of tasks");
    fs::remove_dir_all(&root).unwrap();
}
