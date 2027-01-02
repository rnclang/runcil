//! The wrapper of a run over an inventory (inventory.md, section 5): a
//! scenario of the language that checks every selected host and then runs
//! the entry scenario, its module, on the hosts that passed.
//!
//! Its values that a run knows before the program is built, such as the
//! user of the login, are defaults of its parameters. The program gets the
//! others from its command line and its surroundings ([`Origin`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use rcl_plan::{Hosts, HostsOption, Module, Origin, Plan, Scenario, Type, Variable};

use crate::ansible::Play;

pub use rcl_check::WRAPPER;

/// When the inventory wrapper first needs a connection to a selected host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connect {
    /// Check every session before running the entry.
    Eager,
    /// Let the first operation that needs the session open it.
    Lazy,
}

impl Connect {
    /// The value of `inventory.connect` or `--connect`.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "eager" => Some(Self::Eager),
            "lazy" => Some(Self::Lazy),
            _ => None,
        }
    }
}

/// The options of a run over an inventory that the source of the wrapper
/// depends on (inventory.md, section 6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Login {
    /// `--connect` or the project setting. Defaults to eager.
    pub connect: Option<Connect>,
    /// `--user`.
    pub user: Option<String>,
    /// `--identity-file` is given.
    pub identity: bool,
    /// `--ask-password`.
    pub password: bool,
    /// `--verify`.
    pub verify: Option<String>,
    /// `--os`.
    pub os: Option<String>,
    /// `--become`.
    pub sudo: bool,
    /// `--become-user`.
    pub sudo_user: Option<String>,
    /// `--ask-become-password`.
    pub sudo_password: bool,
}

/// The wrapper of one entry scenario.
#[derive(Clone, Debug)]
pub struct Wrapper {
    /// Its source.
    pub source: String,
    /// The name of the secret that holds the key of `--identity-file`.
    pub identity: String,
    origins: Vec<(String, Origin)>,
    /// The modules of the plays and the names of their parameters, if the
    /// entry is a playbook with several.
    plays: Vec<(String, Vec<String>)>,
}

const PARAMS: &str = r#"import @path as @entry@

param @inventory@: Inventory
param @given@: map[any]
param @names@: list[string] = @value names
param @hostParams@: list[string] = @value hostParams
param @parallel@: int = 5
param @failureLimit@: int = 1
param @user@: string? = @value user
param @localUser@: string
param @verify@: string = @value verify
param @becomeUser@: string = @value becomeUser

"#;

const CHECK_HEAD: &str = r#"
group "Check the hosts" as @checked@:
    each: @h@ in @inventory@.hosts
    concurrency: @parallel@
    policy.allowFail: true

"#;

const CHECK: &str = r#"        @hostEntries@: collect
            each: @p@ in @hostParams@
            key: @p@
            item: @h@
        @hostArgs@: bind[@entry@.Args](merge(pick(@h@.vars, @names@), @given@, @hostEntries@))
"#;

const CHECK_OUTPUTS: &str = r#"
    outputs:
        host: @h@
"#;

const READY: &str = r#"
values:
    @failed@: len(@inventory@.hosts) - len(@checked@.items)
    @ready@: @checked@.items if @failed@ < @failureLimit@ else []
"#;

const RUN: &str = r#"
group "Run on the hosts" as @ran@:
    each: @c@ in @ready@
    concurrency: @parallel@
    maxFailures: max(1, @failureLimit@ - @failed@)

"#;

const END: &str = r#"
fail "Hosts failed the check":
    when: @failed@ > 0
"#;

const OUTPUT: &str = r#"
values:
    @outputs@: collect
        each: @r@ in @ran@.items
        key: @r@.name
        item: @r@.output

output: @outputs@
"#;

/// The scenario of [`Wrapper::arguments`]. Each list has an entry if the
/// inventory has the host.
const ARGUMENTS: &str = r#"import @path as entry

param inventory: Inventory
param host: string

values:
    found: collect
        each: h in inventory.hosts
        when: h.name == host
        item: @merged
    bound: [bind[entry.Args](a) for a in found]

output:
    names: [keys(a) for a in found]
    text: [@text for a in found]
    fits: len(bound)
"#;

/// The parameters behind the imports and those for the names of the plays.
const PLAY_PARAMS: &str = r#"param @parallel@: int = 5
param @failureLimit@: int = 1
param @user@: string? = @value user
param @localUser@: string
param @verify@: string = @value verify
param @becomeUser@: string = @value becomeUser

"#;

impl Wrapper {
    /// A scenario that opens no session and gives the arguments of one host
    /// for the scenario `entry`: those that the wrapper takes from the
    /// inventory (inventory.md, section 5.3), as the text of an argument
    /// file, in JSON or in YAML.
    pub fn arguments(entry: &Plan, json: bool) -> Wrapper {
        let params = params_of(&entry.scenario, &entry.variables);
        let names = list(params.iter().map(|(name, _)| *name));
        let hosts: Vec<String> = params
            .iter()
            .filter(|(_, ty)| is_host(ty))
            .map(|(name, _)| format!("{}: h", literal(name)))
            .collect();
        let merged = match hosts.is_empty() {
            true => format!("pick(h.vars, {names})"),
            false => format!(
                "merge(pick(h.vars, {names}), map[any] {{{}}})",
                hosts.join(", ")
            ),
        };
        let text = if json {
            "json(a, indent: 2)"
        } else {
            "yaml(a)"
        };
        Wrapper {
            source: ARGUMENTS
                .replace("@path", &path(entry))
                .replace("@merged", &merged)
                .replace("@text", text),
            identity: String::new(),
            origins: Vec::new(),
            plays: Vec::new(),
        }
    }

    /// Lets the arguments of `entry` in the checked plan of
    /// [`Wrapper::arguments`] miss a required parameter: an inventory does not
    /// have to give all of them. Returns the names of those parameters.
    pub fn leave_out(entry: &Plan, plan: &mut Plan) -> Vec<String> {
        let names: Vec<&str> = params_of(&entry.scenario, &entry.variables)
            .iter()
            .map(|(name, _)| *name)
            .collect();
        for ty in &mut plan.types {
            let is_args = ty.name.starts_with("module.") && ty.name.ends_with(".args");
            if is_args
                && ty
                    .fields
                    .iter()
                    .map(|f| f.name.as_str())
                    .eq(names.iter().copied())
            {
                ty.fields.iter_mut().for_each(|f| f.optional = true);
            }
        }
        let params = entry.scenario.params.iter();
        params
            .filter(|p| p.default.is_none())
            .map(|p| entry.variables[p.var as usize].name.clone())
            .collect()
    }

    /// The wrapper of the scenario `entry`, which passed the check, for the
    /// options `login`. `plays` has the plays of a playbook, of which `entry`
    /// is the scenario that runs them.
    pub fn new(entry: &Plan, login: &Login, plays: &[Play]) -> Wrapper {
        if plays.len() > 1 {
            return Self::of_plays(entry, login, plays);
        }
        let secrets = secrets_of(&entry.scenario, &entry.variables);
        let params = params_of(&entry.scenario, &entry.variables);
        let names = Names {
            taken: params
                .iter()
                .map(|(name, _)| *name)
                .chain(secrets.iter().map(|(name, _)| *name))
                .collect(),
        };

        let mut text = PARAMS
            .replace("@path", &path(entry))
            .replace("@value names", &list(params.iter().map(|(n, _)| *n)))
            .replace(
                "@value hostParams",
                &list(params.iter().filter(|(_, ty)| is_host(ty)).map(|(n, _)| *n)),
            );
        text = settings(&text, login);
        declare_secrets(&mut text, login, &secrets);
        check_hosts(&mut text, login, CHECK, None);
        text.push_str("        args: @hostArgs@\n");
        text.push_str(READY);
        text.push_str(RUN);
        sessions(&mut text, "@c@.host", login);
        text.push_str("\n    steps:\n        @entry@ as @done@:\n            forward @c@.args\n");
        using(&mut text, &secrets);
        text.push_str("\n    outputs:\n        name: @c@.host.name\n");
        let output = entry.scenario.output.is_some();
        if output {
            text.push_str("        output: @done@.output\n");
        }
        text.push_str(END);
        if output {
            text.push_str(OUTPUT);
        }

        let own = ["names", "hostParams"].map(|name| (name.to_owned(), Origin::Default));
        Wrapper::with(&names, &text, login, own.into())
    }

    /// The wrapper of the plays of a playbook (inventory.md, section 8.4).
    fn of_plays(entry: &Plan, login: &Login, plays: &[Play]) -> Wrapper {
        let module = |play: &Play| {
            let mut modules = entry.modules.iter();
            let found = modules.find(|m| *m.scenario.file == *play.module);
            found.expect("the scenario of the playbook invokes each play")
        };
        let modules: Vec<&Module> = plays.iter().map(module).collect();
        let mut secrets: Vec<(&str, String)> = Vec::new();
        let mut taken = BTreeSet::new();
        for module in &modules {
            for secret in secrets_of(&module.scenario, &module.variables) {
                if !secrets.contains(&secret) {
                    secrets.push(secret);
                }
            }
            let params = params_of(&module.scenario, &module.variables);
            taken.extend(params.iter().map(|(name, _)| *name));
        }
        taken.extend(secrets.iter().map(|(name, _)| *name));
        let names = Names { taken };
        let plays: Vec<(usize, &Play, &Module)> = (1..)
            .zip(plays.iter().zip(modules))
            .map(|(n, (play, module))| (n, play, module))
            .collect();

        let mut text = String::new();
        for (n, play, _) in &plays {
            let path = literal(&format!("./{}", play.module));
            let _ = writeln!(text, "import {path} as @play{n}@");
        }
        text.push_str(
            "\nparam @inventory@: Inventory\nparam @given@: map[any]\nparam @plays@: list[list[string]]\n",
        );
        let mut own = vec![("plays".to_owned(), Origin::Plays)];
        for (n, _, module) in &plays {
            let params = params_of(&module.scenario, &module.variables);
            let all = list(params.iter().map(|(name, _)| *name));
            let hosts = params.iter().filter(|(_, ty)| is_host(ty));
            let hosts = list(hosts.map(|(name, _)| *name));
            let _ = writeln!(text, "param @names{n}@: list[string] = {all}");
            let _ = writeln!(text, "param @hostParams{n}@: list[string] = {hosts}");
            own.push((format!("names{n}"), Origin::Default));
            own.push((format!("hostParams{n}"), Origin::Default));
        }
        text.push_str(&settings(PLAY_PARAMS, login));
        declare_secrets(&mut text, login, &secrets);

        let mut bindings = String::new();
        for (n, ..) in &plays {
            let _ = write!(
                bindings,
                "        @hostEntries{n}@: collect
            each: @p@ in @hostParams{n}@
            key: @p@
            item: @h@
        @args{n}@: bind[@play{n}@.Args](merge(pick(@h@.vars, @names{n}@), pick(@given@, @names{n}@), @hostEntries{n}@)) if @h@.name in @plays@[{}] else null
",
                n - 1
            );
        }
        let remote = plays.iter().filter(|(_, play, _)| !play.hosts.local);
        let remote: Vec<String> = remote.map(|(n, ..)| format!("@args{n}@ != null")).collect();
        check_hosts(&mut text, login, &bindings, Some(&remote.join(" or ")));
        for (n, ..) in &plays {
            let _ = writeln!(text, "        args{n}: @args{n}@");
        }
        text.push_str(READY);
        // The hosts that go on, and how many failed before.
        let (mut ready, mut failed) = ("@ready@".to_owned(), "@failed@".to_owned());
        for (n, play, module) in &plays {
            let _ = write!(
                text,
                "\ngroup \"Run on the hosts\" as @ran{n}@:
    each: @c@ in {ready}
    when: @c@.args{n} != null
    concurrency: @parallel@
    maxFailures: max(1, @failureLimit@ - {failed})
    policy.allowFail: true

"
            );
            if !play.hosts.local {
                sessions(&mut text, "@c@.host", login);
            }
            let _ = write!(
                text,
                "\n    steps:\n        @play{n}@:\n            forward @c@.args{n}\n"
            );
            using(&mut text, &secrets_of(&module.scenario, &module.variables));
            let _ = write!(
                text,
                "
values:
    @ready{n}@: collect
        each: @i@, @c@ in {ready}
        when: not @ran{n}@.iterations[@i@].failed
        item: @c@
    @failed{n}@: {failed} + len({ready}) - len(@ready{n}@)
"
            );
            (ready, failed) = (format!("@ready{n}@"), format!("@failed{n}@"));
        }
        let _ = write!(text, "\nfail \"Hosts failed\":\n    when: {failed} > 0\n");
        let of_play = |play: &Play, module: &Module| {
            let params = params_of(&module.scenario, &module.variables).into_iter();
            let params = params.map(|(name, _)| name.to_owned());
            (play.module.clone(), params.collect())
        };
        Wrapper {
            plays: plays
                .iter()
                .map(|(_, play, module)| of_play(play, module))
                .collect(),
            ..Wrapper::with(&names, &text, login, own)
        }
    }

    /// The names of the parameters of each play, for a playbook with several.
    pub fn params_of_plays(&self) -> impl Iterator<Item = &[String]> {
        self.plays.iter().map(|(_, params)| &**params)
    }

    /// The wrapper with this source. `own` has the origins of the parameters
    /// that not every wrapper has.
    fn with(names: &Names<'_>, text: &str, login: &Login, own: Vec<(String, Origin)>) -> Wrapper {
        let mut origins = vec![
            ("user", Origin::Default),
            ("verify", Origin::Default),
            ("becomeUser", Origin::Default),
            ("given", Origin::Given),
            ("parallel", Origin::Forks),
            ("failureLimit", Origin::MaxFailures),
            ("localUser", Origin::User),
        ];
        if login.password {
            let question = "Password for the login on the hosts";
            origins.push(("password", Origin::Prompt(question.to_owned())));
        }
        if login.sudo_password {
            let question = "Password for sudo on the hosts";
            origins.push(("becomePassword", Origin::Prompt(question.to_owned())));
        }
        let origins = origins.into_iter().map(|(name, o)| (name.to_owned(), o));
        Wrapper {
            source: names.put(text),
            identity: names.fresh("identity"),
            origins: own
                .into_iter()
                .chain(origins)
                .map(|(name, origin)| (names.fresh(&name), origin))
                .collect(),
            plays: Vec::new(),
        }
    }

    /// Adds to the checked plan of the wrapper what its program needs:
    /// the command line of `entry`, the comments of its secrets and the
    /// origins of the values.
    ///
    /// # Panics
    ///
    /// If `plan` is not the plan of this wrapper around `entry`.
    pub fn complete(&self, entry: &Plan, plan: &mut Plan) {
        let files = match self.plays.is_empty() {
            true => vec![&*entry.scenario.file],
            false => self.plays.iter().map(|(module, _)| &**module).collect(),
        };
        let module = |file: &&str| {
            let mut modules = plan.modules.iter();
            let found = modules.find(|m| *m.scenario.file == **file);
            found.expect("the wrapper invokes the entry scenario")
        };
        let modules: Vec<&Module> = files.iter().map(module).collect();
        // Plays that have one parameter have one type for it.
        let command_line = entry.command_line.iter().map(|option| {
            let name = &entry.variables[option.param as usize].name;
            let mut places = modules.iter().filter_map(|module| {
                let mut params = module.scenario.params.iter().map(|p| p.var);
                let param = params.find(|&var| module.variables[var as usize].name == *name);
                Some((module.id, param?))
            });
            let place = places.next();
            let (module, param) = place.expect("a module has each parameter of the entry");
            HostsOption {
                module,
                option: rcl_plan::CliOption {
                    param,
                    ..option.clone()
                },
            }
        });
        let command_line: Vec<HostsOption> = command_line.collect();
        let modules = modules.iter().map(|module| module.id).collect();
        let docs: BTreeMap<&str, &str> = (entry.scenario.secrets.iter())
            .filter_map(|s| {
                let name = &entry.variables[s.var as usize].name;
                Some((name.as_str(), s.doc.as_deref()?))
            })
            .collect();
        for secret in &mut plan.scenario.secrets {
            let name = plan.variables[secret.var as usize].name.as_str();
            secret.doc = docs.get(name).map(|&doc| doc.to_owned());
        }
        let inputs = (plan.scenario.params.iter().map(|p| p.var))
            .chain(plan.scenario.secrets.iter().map(|s| s.var));
        let origins = inputs.filter_map(|var| {
            let name = &plan.variables[var as usize].name;
            let origin = self.origins.iter().find(|(n, _)| n == name)?;
            Some((var, origin.1.clone()))
        });
        plan.hosts = Some(Hosts {
            modules,
            command_line,
            origins: origins.collect(),
        });
    }
}

/// The parameters of a scenario with their types.
fn params_of<'a>(scenario: &'a Scenario, variables: &'a [Variable]) -> Vec<(&'a str, &'a Type)> {
    let params = scenario.params.iter();
    let params = params.map(|p| &variables[p.var as usize]);
    params.map(|v| (v.name.as_str(), &v.ty)).collect()
}

/// The secrets of a scenario with the sources of their types.
fn secrets_of<'a>(scenario: &Scenario, variables: &'a [Variable]) -> Vec<(&'a str, String)> {
    let secrets = scenario.secrets.iter();
    let secrets = secrets.map(|s| &variables[s.var as usize]);
    secrets
        .map(|v| (v.name.as_str(), v.ty.source_name()))
        .collect()
}

/// Whether a parameter of this type gets the host.
fn is_host(ty: &Type) -> bool {
    matches!(ty, Type::Record(name) if name == "core/Host")
}

/// The path of `entry` in an import of a file next to it, as a literal.
fn path(entry: &Plan) -> String {
    let file = rcl_plan::made_from(&entry.scenario.file);
    literal(&format!("./{file}"))
}

/// Check the same argument bindings before invoking any entry in either mode.
/// In lazy mode the session of the entry opens on its first use.
fn check_hosts(text: &mut String, login: &Login, bindings: &str, when: Option<&str>) {
    text.push_str(CHECK_HEAD);
    if login.connect == Some(Connect::Lazy) {
        text.push_str("    steps:\n        values:\n");
        for line in bindings.lines() {
            let _ = writeln!(text, "    {line}");
        }
    } else {
        text.push_str("    values:\n");
        text.push_str(bindings);
        text.push('\n');
        sessions(text, "@h@", login);
        text.push_str("\n    steps:\n        fs.stat \"/\"");
        if let Some(condition) = when {
            let _ = write!(text, ":\n            when: {condition}");
        }
        text.push('\n');
    }
    text.push_str(CHECK_OUTPUTS);
}

/// Puts the values of the options in their places.
fn settings(text: &str, login: &Login) -> String {
    let user = login.user.as_deref().map_or("null".into(), literal);
    let verify = login.verify.as_deref().unwrap_or("known");
    let become_user = login.sudo_user.as_deref().unwrap_or("root");
    text.replace("@value user", &user)
        .replace("@value verify", &literal(verify))
        .replace("@value becomeUser", &literal(become_user))
}

/// Declares the secrets of the wrapper and those of its scenarios.
fn declare_secrets(text: &mut String, login: &Login, secrets: &[(&str, String)]) {
    for (given, name) in [
        (login.identity, "identity"),
        (login.password, "password"),
        (login.sudo_password, "becomePassword"),
    ] {
        if given {
            let _ = writeln!(text, "secret @{name}@: string");
        }
    }
    for (name, ty) in secrets {
        let _ = writeln!(text, "secret {name}: {ty}");
    }
}

/// Gives a scenario its secrets.
fn using(text: &mut String, secrets: &[(&str, String)]) {
    if !secrets.is_empty() {
        text.push_str("            using:\n");
        for (name, _) in secrets {
            let _ = writeln!(text, "                {name}: {name}");
        }
    }
}

/// The sessions of a group over the hosts, and the target of its steps.
fn sessions(text: &mut String, host: &str, login: &Login) {
    let _ = write!(
        text,
        "    sessions:
        @remote@: ssh:
            host: {host}.address ?? {host}.name
            port: {host}.port
            user: @user@ ?? {host}.user ?? @localUser@
"
    );
    if let Some(os) = &login.os {
        let _ = writeln!(text, "            os: {}", literal(os));
    }
    if login.identity {
        text.push_str("            identity: @identity@\n");
    }
    if login.password {
        text.push_str("            password: @password@\n");
    }
    text.push_str("            agent: true\n            verify: @verify@\n");
    if !login.sudo {
        text.push_str("\n    on: @remote@\n");
        return;
    }
    text.push_str(
        "        @root@: sudo:\n            via: @remote@\n            user: @becomeUser@\n",
    );
    if login.sudo_password {
        text.push_str("            password: @becomePassword@\n");
    }
    text.push_str("\n    on: @root@\n");
}

/// The names of the wrapper. A parameter or a secret of the entry scenario
/// can have one of them, and then the wrapper takes another.
struct Names<'a> {
    taken: BTreeSet<&'a str>,
}

impl Names<'_> {
    fn fresh(&self, name: &str) -> String {
        let mut out = name.to_owned();
        // The name of a parameter has to form an option. A number would give
        // the name that the wrapper has for a play, such as `ready2`.
        while self.taken.contains(out.as_str()) {
            out.push_str("Own");
        }
        out
    }

    /// Puts the names in the places `@name@` of a source.
    fn put(&self, text: &str) -> String {
        // The parts at odd places are names: a literal has no such sign.
        let parts = text.split('@').enumerate();
        parts
            .map(|(i, part)| match i % 2 {
                1 => self.fresh(part),
                _ => part.to_owned(),
            })
            .collect()
    }
}

/// A string literal of the language, without the sign of [`Names::put`].
fn literal(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '$' => out.push_str("$$"),
            '@' => out.push_str("\\u0040"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn list<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<String> = names.map(literal).collect();
    format!("[{}]", names.join(", "))
}
