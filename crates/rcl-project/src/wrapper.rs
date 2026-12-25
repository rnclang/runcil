//! The wrapper of a run over an inventory (inventory.md, section 5): a
//! scenario of the language that checks every selected host and then runs
//! the entry scenario, its module, on the hosts that passed.
//!
//! Its values that a run knows before the program is built, such as the
//! user of the login, are defaults of its parameters. The program gets the
//! others from its command line and its surroundings ([`Origin`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use rcl_plan::{Hosts, Origin, Plan, Type};

pub use rcl_check::WRAPPER;

/// The options of a run over an inventory that the source of the wrapper
/// depends on (inventory.md, section 6).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Login {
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

const CHECK: &str = r#"
group "Check the hosts" as @checked@:
    each: @h@ in @inventory@.hosts
    concurrency: @parallel@
    policy.allowFail: true

    values:
        @hostEntries@: collect
            each: @p@ in @hostParams@
            key: @p@
            item: @h@
        @hostArgs@: bind[@entry@.Args](merge(pick(@h@.vars, @names@), @given@, @hostEntries@))

"#;

const CHECK_STEPS: &str = r#"
    steps:
        fs.stat "/"

    outputs:
        host: @h@
        args: @hostArgs@

values:
    @failed@: len(@inventory@.hosts) - len(@checked@.items)
    @ready@: @checked@.items if @failed@ < @failureLimit@ else []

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

impl Wrapper {
    /// A scenario that opens no session and gives the arguments of one host
    /// for the scenario `entry`: those that the wrapper takes from the
    /// inventory (inventory.md, section 5.3), as the text of an argument
    /// file, in JSON or in YAML.
    pub fn arguments(entry: &Plan, json: bool) -> Wrapper {
        let params = params(entry);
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
        }
    }

    /// Lets the arguments of `entry` in the checked plan of
    /// [`Wrapper::arguments`] miss a required parameter: an inventory does not
    /// have to give all of them. Returns the names of those parameters.
    pub fn leave_out(entry: &Plan, plan: &mut Plan) -> Vec<String> {
        let names: Vec<&str> = params(entry).iter().map(|(name, _)| *name).collect();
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
    /// options `login`.
    pub fn new(entry: &Plan, login: &Login) -> Wrapper {
        let secrets: Vec<(&str, String)> = entry
            .scenario
            .secrets
            .iter()
            .map(|s| &entry.variables[s.var as usize])
            .map(|v| (v.name.as_str(), v.ty.source_name()))
            .collect();
        let params = params(entry);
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
            )
            .replace(
                "@value user",
                &login.user.as_deref().map_or("null".into(), literal),
            )
            .replace(
                "@value verify",
                &literal(login.verify.as_deref().unwrap_or("known")),
            )
            .replace(
                "@value becomeUser",
                &literal(login.sudo_user.as_deref().unwrap_or("root")),
            );
        for (given, name) in [
            (login.identity, "identity"),
            (login.password, "password"),
            (login.sudo_password, "becomePassword"),
        ] {
            if given {
                let _ = writeln!(text, "secret @{name}@: string");
            }
        }
        for (name, ty) in &secrets {
            let _ = writeln!(text, "secret {name}: {ty}");
        }
        text.push_str(CHECK);
        sessions(&mut text, "@h@", login);
        text.push_str(CHECK_STEPS);
        sessions(&mut text, "@c@.host", login);
        text.push_str("\n    steps:\n        @entry@ as @done@:\n            forward @c@.args\n");
        if !secrets.is_empty() {
            text.push_str("            using:\n");
            for (name, _) in &secrets {
                let _ = writeln!(text, "                {name}: {name}");
            }
        }
        text.push_str("\n    outputs:\n        name: @c@.host.name\n");
        let output = entry.scenario.output.is_some();
        if output {
            text.push_str("        output: @done@.output\n");
        }
        text.push_str(END);
        if output {
            text.push_str(OUTPUT);
        }

        let mut origins = vec![
            ("names", Origin::Default),
            ("hostParams", Origin::Default),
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
        Wrapper {
            source: names.put(&text),
            identity: names.fresh("identity"),
            origins: origins
                .into_iter()
                .map(|(name, origin)| (names.fresh(name), origin))
                .collect(),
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
        let file = &entry.scenario.file;
        let module = plan
            .modules
            .iter()
            .find(|m| m.scenario.file == *file)
            .expect("the wrapper invokes the entry scenario");
        let command_line = entry.command_line.iter().map(|option| {
            let name = &entry.variables[option.param as usize].name;
            let params = module.scenario.params.iter();
            let param = params
                .map(|p| p.var)
                .find(|&var| module.variables[var as usize].name == *name);
            rcl_plan::CliOption {
                param: param.expect("the module has the parameters of the entry scenario"),
                ..option.clone()
            }
        });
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
            module: module.id,
            command_line: command_line.collect(),
            origins: origins.collect(),
        });
    }
}

/// The parameters of the scenario `entry` with their types.
fn params(entry: &Plan) -> Vec<(&str, &Type)> {
    let params = entry.scenario.params.iter();
    params
        .map(|p| &entry.variables[p.var as usize])
        .map(|v| (v.name.as_str(), &v.ty))
        .collect()
}

fn is_host(ty: &Type) -> bool {
    matches!(ty, Type::Record(name) if name == "core/Host")
}

/// The path of `entry` in an import of a file next to it, as a literal.
fn path(entry: &Plan) -> String {
    let file = rcl_plan::made_from(&entry.scenario.file);
    literal(&format!("./{file}"))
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
        let mut number = 2;
        // The name of a parameter has to form an option.
        while self.taken.contains(out.as_str()) {
            out = format!("{name}{number}");
            number += 1;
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
