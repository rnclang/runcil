//! Files of Ansible in an import: the files of the project and the places in
//! the plan.

use std::fs;
use std::path::Path;

use rcl_contract::Profile;
use rcl_plan::Pos;
use rcl_project::{Options, Project};

#[test]
fn the_plan_names_the_files_of_ansible() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("project-ansible-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in [
        ("main.rcl", "import \"./roles/web\"\n\nweb\n"),
        ("roles/web/defaults/main.yml", "dir: /srv\n"),
        (
            "roles/web/tasks/main.yml",
            "# The page.\n- template: {src: page.j2, dest: \"{{ dir }}/page\"}\n",
        ),
        ("roles/web/templates/page.j2", "in {{ dir }}\n"),
        ("roles/web/README.md", "Not read.\n"),
    ] {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let target = rcl_contract::Target::new("linux", "amd64").unwrap();
    let project = Project::load(&dir.join("main.rcl"), &target, &Options::default()).unwrap();
    let mut files: Vec<&str> = project.files().collect();
    files.sort_unstable();
    let want = [
        "main.rcl",
        "roles/web/defaults/main.yml",
        "roles/web/tasks/main.yml",
        "roles/web/templates/page.j2",
    ];
    assert_eq!(files, want);

    let contracts = rcl_contract::spec();
    let checked = project
        .check(&contracts, &Profile::all(&contracts))
        .unwrap();
    let sources = checked.plan.sources.iter();
    assert_eq!(sources.map(|f| &*f.path).collect::<Vec<_>>(), want);
    let module = &checked.plan.modules[0].scenario;
    let step = module.steps.last().unwrap();
    let place = checked.plan.place(step.at().unwrap()).unwrap();
    let task = Pos {
        file: "roles/web/tasks/main.yml".into(),
        line: 2,
        column: 1,
    };
    assert_eq!(place, task);
    let own = checked.plan.scenario.steps[0].at().unwrap();
    assert_eq!(checked.plan.place(own), None);
    fs::remove_dir_all(&dir).unwrap();
}

/// The record names the playbook, and its files are those of Ansible.
#[test]
fn a_playbook_is_the_entry() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("project-playbook-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in [
        ("site.yml", "- hosts: localhost\n  roles: [web]\n"),
        ("group_vars/all.yml", "dir: /srv\n"),
        ("roles/web/tasks/main.yml", "- command: \"ls {{ dir }}\"\n"),
    ] {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let target = rcl_contract::Target::new("linux", "amd64").unwrap();
    let contracts = rcl_contract::spec();
    for (runs_here, want) in [
        (false, &["roles/web/tasks/main.yml", "site.yml"][..]),
        (
            true,
            &["group_vars/all.yml", "roles/web/tasks/main.yml", "site.yml"],
        ),
    ] {
        let options = Options {
            runs_here,
            ..Options::default()
        };
        let project = Project::load(&dir.join("site.yml"), &target, &options).unwrap();
        let mut files: Vec<&str> = project.files().collect();
        files.sort_unstable();
        assert_eq!(files, want);
        let checked = project
            .check(&contracts, &Profile::all(&contracts))
            .unwrap();
        assert_eq!(checked.plan.entry(), Some("site.yml"));
    }
    fs::remove_dir_all(&dir).unwrap();
}
