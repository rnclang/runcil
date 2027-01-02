//! The wrapper of a run over an inventory (inventory.md, section 5).

use rcl_contract::{Profiles, Target};
use rcl_plan::{Hosts, Origin, Plan, Step};
use rcl_project::{Connect, Limits, Login, Project, WRAPPER, Wrapper};

/// A scenario that uses names of the wrapper.
const ENTRY: &str = r#"
param user: string
param port: int = 80
param self: Host
param h: list[string] = ["a"]

secret password: string
## The token of the registry.
secret token: string

exec ["login", user] as failed:
    stdin: password

message "$(self.name) $(port) $(len(h))"

output: failed.exitCode
"#;

fn target() -> Target {
    Target::parse("linux/amd64").unwrap()
}

fn plan(project: &Project, os: Option<&str>) -> Plan {
    let mut profiles = Profiles::spec("linux").unwrap();
    profiles.target = os.map(str::to_owned);
    let checked = project.check_profiles(&rcl_contract::spec(), &profiles);
    checked.unwrap_or_else(|d| panic!("{d:?}")).plan
}

/// The plan of the wrapper around `entry`, and its source.
fn wrapped(entry: &str, login: &Login) -> (Plan, String) {
    let limits = Limits::default();
    let project = Project::memory(entry, &[], &target(), limits).unwrap();
    let entry_plan = plan(&project, Some(login.os.as_deref().unwrap_or("linux")));
    let wrapper = Wrapper::new(&entry_plan, login, &[]);
    let project = Project::wrapped_memory(&wrapper, entry, &[], &target(), limits).unwrap();
    let mut plan = plan(&project, None);
    wrapper.complete(&entry_plan, &mut plan);
    plan.validate().unwrap();
    (plan, wrapper.source)
}

#[test]
fn an_inventory_wrapper_can_import_only_the_selected_package_entry_by_path() {
    use std::fs;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("package-entry-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("lib/nested")).unwrap();
    fs::write(
        dir.join("runcil.yaml"),
        "language: 1\npackages:\n  tools/hello: {path: ./lib}\n",
    )
    .unwrap();
    fs::write(
        dir.join("lib/package.yaml"),
        "package: tools/hello\nlanguage: 1\noperations:\n  greet: {module: ./greet.rcl}\n",
    )
    .unwrap();
    fs::write(dir.join("lib/greet.rcl"), "message \"hello\"\n").unwrap();
    fs::write(dir.join("lib/helper.rcl"), "message \"internal\"\n").unwrap();
    let entry = dir.join("lib/nested/call.rcl");
    let body = "import \"../helper.rcl\"\n\nparam workers: int\n\nhelper\noutput: workers\n";
    fs::write(&entry, body).unwrap();
    fs::write(dir.join("lib/nested/other.rcl"), body).unwrap();
    let options = rcl_project::Options {
        root: Some(dir.clone()),
        ..Default::default()
    };
    let project = Project::load(&entry, &target(), &options).unwrap();
    let selected = plan(&project, Some("linux"));
    for mut wrapper in [
        Wrapper::new(&selected, &Login::default(), &[]),
        Wrapper::arguments(&selected, false),
        Wrapper::arguments(&selected, true),
    ] {
        let project = Project::wrapped(&entry, &wrapper, &target(), &options).unwrap();
        plan(&project, None).validate().unwrap();

        // A wrapper is not itself a member of the package.
        assert!(wrapper.source.contains("./lib/nested/call.rcl"));
        wrapper.source = wrapper
            .source
            .replace("./lib/nested/call.rcl", "./lib/nested/other.rcl");
        let project = Project::wrapped(&entry, &wrapper, &target(), &options).unwrap();
        let profiles = Profiles::spec("linux").unwrap();
        let Err(errors) = project.check_profiles(&rcl_contract::spec(), &profiles) else {
            panic!("imported an unselected package file");
        };
        assert!(
            errors.iter().any(|d| d.code == rcl_diag::Code::InvalidPath),
            "{errors:?}"
        );
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_arguments_of_a_host_can_miss_a_required_parameter() {
    // The second entry has names of the source around it, and no host.
    let other = "param found: string\nparam h: int = 1\nparam a: bool\nmessage found\n";
    for (entry, required) in [
        (ENTRY, &["user", "self"][..]),
        (other, &["found", "a"]),
        ("message \"x\"\n", &[]),
    ] {
        for json in [false, true] {
            let limits = Limits::default();
            let project = Project::memory(entry, &[], &target(), limits).unwrap();
            let entry_plan = plan(&project, Some("linux"));
            let wrapper = Wrapper::arguments(&entry_plan, json);
            let project = Project::wrapped_memory(&wrapper, entry, &[], &target(), limits).unwrap();
            let mut plan = plan(&project, None);
            assert_eq!(Wrapper::leave_out(&entry_plan, &mut plan), required);
            plan.validate().unwrap();
            let mut args = plan.types.iter().filter(|t| t.name.ends_with(".args"));
            let fields = &args.next().expect("the type of the arguments").fields;
            assert_eq!(fields.len(), entry_plan.scenario.params.len());
            assert!(fields.iter().all(|f| f.optional), "{fields:?}");
            assert!(plan.scenario.secrets.is_empty(), "it asks for no secret");
        }
    }
}

/// Every option of a run over an inventory, one bit each.
fn login(bits: u32) -> Login {
    let is = |bit: u32| bits & 1 << bit != 0;
    let text = |bit, text: &str| is(bit).then(|| text.to_owned());
    Login {
        connect: is(8).then_some(Connect::Lazy),
        user: text(0, "de\"plo\\y$(x)@example ü"),
        identity: is(1),
        password: is(2),
        verify: text(3, "new"),
        os: text(4, "darwin"),
        sudo: is(5),
        sudo_user: text(6, "app"),
        sudo_password: is(7),
    }
}

#[test]
fn the_wrapper_passes_the_check_with_every_option() {
    for entry in [ENTRY, "message \"x\"\n"] {
        // No option, every pair of options, and all of them without one.
        let some = (0..1u32 << 9).filter(|bits| !(3..8).contains(&bits.count_ones()));
        for bits in some {
            wrapped(entry, &login(bits));
        }
    }
}

#[test]
fn the_wrapper_says_where_its_values_come_from() {
    let all = login(0b1111_1111);
    let (plan, _) = wrapped(ENTRY, &all);
    assert_eq!((&*plan.files[0], plan.entry()), (WRAPPER, Some("main.rcl")));
    let Hosts {
        modules,
        command_line,
        origins,
    } = plan.hosts.unwrap();
    let module = &plan.modules[modules[0] as usize];
    assert_eq!(&*module.scenario.file, "main.rcl");
    let options: Vec<_> = command_line
        .iter()
        .map(|o| &o.option)
        .map(|o| (&*o.option, &*module.variables[o.param as usize].name))
        .collect();
    let same = ["user", "port", "self", "h"].map(|n| (n, n));
    assert_eq!(options, same);

    let named = |want: &Origin| -> Vec<&str> {
        let vars = origins.iter().filter(|(_, o)| *o == want);
        vars.map(|(&v, _)| &*plan.variables[v as usize].name)
            .collect()
    };
    assert_eq!(named(&Origin::Given), ["given"]);
    assert_eq!(named(&Origin::Forks), ["parallel"]);
    assert_eq!(named(&Origin::MaxFailures), ["failureLimit"]);
    assert_eq!(named(&Origin::User), ["localUser"]);
    // The entry scenario has the names user and password.
    let defaults = ["names", "hostParams", "userOwn", "verify", "becomeUser"];
    assert_eq!(named(&Origin::Default), defaults);
    let secrets = plan.scenario.secrets.iter();
    let docs: Vec<_> = secrets.clone().map(|s| s.doc.as_deref()).collect();
    let token = Some("The token of the registry.");
    assert_eq!(docs, [None, None, None, None, token]);
    let secrets: Vec<_> = secrets
        .map(|s| (&*plan.variables[s.var as usize].name, origins.get(&s.var)))
        .collect();
    assert_eq!(secrets[0], ("identity", None));
    assert!(matches!(
        secrets[1],
        ("passwordOwn", Some(Origin::Prompt(_)))
    ));
    assert!(matches!(
        secrets[2],
        ("becomePassword", Some(Origin::Prompt(_)))
    ));
    assert_eq!(secrets[3..], [("password", None), ("token", None)]);
}

#[test]
fn a_wrapper_names_its_module_and_its_own_parameters() {
    type Change = fn(&mut Hosts);
    let changes: [(&str, Change); 6] = [
        ("another module", |h| h.modules = vec![1]),
        ("no module", |h| h.modules.clear()),
        ("an option of a module that does not run", |h| {
            h.command_line[0].module = 1;
        }),
        ("a parameter that is no parameter", |h| {
            h.origins.insert(10_000, Origin::Given);
        }),
        ("a parameter with a prompt", |h| {
            let given = h.origins.iter().find(|(_, o)| **o == Origin::Given);
            let given = *given.unwrap().0;
            h.origins.insert(given, Origin::Prompt("Password".into()));
        }),
        ("an option of another module", |h| {
            h.command_line[0].option.param = 10_000
        }),
    ];
    for (name, change) in changes {
        let (mut plan, _) = wrapped(ENTRY, &Login::default());
        change(plan.hosts.as_mut().unwrap());
        assert!(plan.validate().is_err(), "{name}");
    }
    // The record of the run names the files of the project.
    let (plan, _) = wrapped(ENTRY, &Login::default());
    let sources: Vec<_> = plan.sources.iter().map(|s| &*s.path).collect();
    assert_eq!(sources, ["main.rcl"]);
}

#[test]
fn a_run_without_options_works_as_the_user_of_the_host() {
    let (plan, source) = wrapped("message \"x\"\n", &Login::default());
    let sessions = |step: &Step| match step {
        Step::Group(group) => Some(group.steps.sessions.iter().map(|s| s.ty.clone()).collect()),
        _ => None,
    };
    let sessions: Vec<Vec<_>> = plan.scenario.steps.iter().filter_map(sessions).collect();
    assert_eq!(sessions, [["ssh/ssh"], ["ssh/ssh"]], "{source}");
    assert!(!source.contains("secret"), "{source}");
    assert!(!source.contains("output:"), "{source}");
}

#[test]
fn lazy_connections_skip_only_the_remote_check() {
    let defaults = login(255);
    let (_, default) = wrapped(ENTRY, &defaults);
    let mut options = defaults;
    options.connect = Some(Connect::Eager);
    let (_, eager) = wrapped(ENTRY, &options);
    assert_eq!(default, eager);
    assert_eq!(eager.matches("fs.stat").count(), 1);
    options.connect = Some(Connect::Lazy);
    let (plan, lazy) = wrapped(ENTRY, &options);
    assert!(!lazy.contains("fs.stat"), "{lazy}");
    assert!(lazy.contains("bind["), "{lazy}");
    let sessions: Vec<_> = plan
        .scenario
        .steps
        .iter()
        .filter_map(|step| match step {
            Step::Group(group) => Some(group.steps.sessions.len()),
            _ => None,
        })
        .collect();
    assert_eq!(sessions, [0, 2]);
    let run = "group \"Run on the hosts\"";
    assert_eq!(
        eager.split_once(run).unwrap().1,
        lazy.split_once(run).unwrap().1
    );
}

/// The wrapper runs each play of a playbook in a group of its own.
#[test]
fn a_playbook_with_several_plays() {
    let dir = env!("CARGO_TARGET_TMPDIR");
    let dir = std::path::Path::new(dir).join(format!("plays-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let playbook = "- hosts: web
  tasks:
    - command: \"deploy {{ release }} {{ inventory_hostname }}\"
- hosts: localhost
  tasks:
    - command: \"notify {{ release }} {{ channel }}\"
- hosts: db
  tasks:
    - wait_for: {port: \"{{ service_port }}\"}
    - command: \"echo {{ args }} {{ ready }} {{ failed }}\"
";
    let entry = dir.join("site.yml");
    std::fs::write(&entry, playbook).unwrap();
    let options = rcl_project::Options {
        inventory: Some(rcl_project::Given {
            path: dir.join("hosts.yaml"),
            text: "hosts:\n  web1: {groups: [web]}\n  db1: {groups: [db]}\n".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    for bits in 0..1u32 << 9 {
        let login = login(bits);
        let project = Project::load(&entry, &target(), &options).unwrap();
        let entry_plan = plan(&project, Some(login.os.as_deref().unwrap_or("linux")));
        let wrapper = Wrapper::new(&entry_plan, &login, project.plays());
        let project = Project::wrapped(&entry, &wrapper, &target(), &options).unwrap();
        let mut plan = plan(&project, None);
        wrapper.complete(&entry_plan, &mut plan);
        plan.validate().unwrap();
        assert_eq!(plan.entry(), Some("site.yml"));

        let hosts = plan.hosts.as_ref().unwrap();
        let files = hosts.modules.iter().map(|id| &plan.modules[*id as usize]);
        let files: Vec<&str> = files.map(|m| &*m.scenario.file).collect();
        let want = [1, 2, 3].map(|n| format!("site.yml//site-{n}.rcl"));
        assert_eq!(files, want);
        let of = |module: u32| hosts.modules.iter().position(|id| *id == module);
        let options = hosts.command_line.iter();
        let options = options.map(|o| (&*o.option.option, of(o.module).unwrap()));
        let options: Vec<_> = options.filter(|(name, _)| *name != "host").collect();
        let want = [("release", 0), ("channel", 1), ("service-port", 2)];
        assert_eq!(options[..3], want);
        let count = |want: &Origin| hosts.origins.values().filter(|o| *o == want).count();
        assert_eq!((count(&Origin::Plays), count(&Origin::Given)), (1, 1));

        // The local play and a lazy check have no remote sessions.
        let groups = plan.scenario.steps.iter().filter_map(|step| match step {
            Step::Group(group) => Some(group.steps.sessions.len()),
            _ => None,
        });
        let some = 1 + usize::from(login.sudo);
        let check = if login.connect == Some(Connect::Lazy) {
            0
        } else {
            some
        };
        assert_eq!(groups.collect::<Vec<_>>(), [check, some, 0, some]);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Only a parameter of the prelude type takes the hosts itself.
#[test]
fn a_scenario_that_takes_the_hosts_needs_no_wrapper() {
    for (source, takes) in [
        ("param all: Inventory\n", true),
        ("param port: int\nparam all: Inventory\n", true),
        ("param all: list[Host]\n", false),
        (
            "type Inventory:\n    id: int\n\nparam all: Inventory\n",
            false,
        ),
        ("message \"x\"\n", false),
    ] {
        let project = Project::memory(source, &[], &target(), Limits::default()).unwrap();
        assert_eq!(project.takes_inventory(), takes, "{source}");
        let plan = plan(&project, None);
        let var = |v: u32| &plan.variables[v as usize].ty;
        let mut types = plan.scenario.params.iter().map(|p| var(p.var));
        let prelude = types.any(|ty| *ty == rcl_plan::Type::Record("core/Inventory".into()));
        assert_eq!(prelude, takes, "{source}");
    }
}
