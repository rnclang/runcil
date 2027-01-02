//! The modules of the basic subset of design/ansible.md, section 2, and
//! the fixed mapping of their options to Runcil operations. docs/convert.md
//! lists the same mapping for people.

use rcl_value::diag::Pos;
use rcl_value::func::regex;
use rcl_value::value::Value as Data;

use crate::args::{Arg, Args, Form, plain_words, shell_words};
use crate::databases;
use crate::expr::{MapKey, both, checked_pattern, either};
use crate::jinja;
use crate::line::unexpanded;
use crate::options::expanded;
use crate::play::{Play, Reason};
use crate::source::{self, Prop, Step, Value};
use crate::template::string_code;
use crate::typed::{Part, Ty, Typed, inserted, level, shown};
use crate::value::Scalar;

/// A step that a module call gives.
pub struct Op {
    /// The step.
    pub step: Step,
    /// It works on a host, so `become` puts a session before it.
    pub host: bool,
    /// It runs a process, which Ansible counts as a change.
    pub process: bool,
    /// It takes `env`.
    pub env: bool,
    /// A condition of its own, beside that of the task.
    pub when: Option<Typed>,
    /// Whether it has changed something, if the task does not say it.
    pub changed: Option<String>,
    /// The result of the task is that of this step and of the last one
    /// together.
    pub counts: bool,
    /// An auxiliary step. Its result does not register changes or notify.
    pub looks: bool,
    /// Part of a sequence that must stop at the first failure.
    pub required: bool,
    /// Policies of its own, for a module that tries again by itself.
    pub policy: Vec<Prop>,
    /// A preview leaves the step out, and Ansible performs the task in check
    /// mode too.
    pub unplanned: bool,
}

impl Op {
    pub fn host(step: Step) -> Op {
        Op {
            step,
            host: true,
            process: false,
            env: false,
            when: None,
            changed: None,
            counts: false,
            looks: false,
            required: false,
            policy: Vec::new(),
            unplanned: false,
        }
    }

    fn command(step: Step) -> Op {
        Op {
            step,
            host: true,
            process: true,
            env: true,
            when: None,
            changed: None,
            counts: false,
            looks: false,
            required: false,
            policy: Vec::new(),
            unplanned: false,
        }
    }

    pub(crate) fn plain(step: Step) -> Op {
        Op {
            step,
            host: false,
            process: false,
            env: false,
            when: None,
            changed: None,
            counts: false,
            looks: false,
            required: false,
            policy: Vec::new(),
            unplanned: false,
        }
    }
}

/// What a module call gives.
pub enum Out {
    /// Steps, in their order.
    Ops(Vec<Op>),
    /// The variables of `set_fact`.
    Values(Vec<(String, Arg)>),
    /// The file of `include_vars`.
    File(Arg),
}

/// The modules of the subset, by their short names.
const MODULES: &[&str] = &[
    "apt",
    "dnf",
    "yum",
    "pacman",
    "package",
    "service",
    "systemd",
    "copy",
    "template",
    "file",
    "lineinfile",
    "blockinfile",
    "replace",
    "command",
    "shell",
    "user",
    "group",
    "authorized_key",
    "stat",
    "find",
    "getent",
    "slurp",
    "debug",
    "fail",
    "assert",
    "pause",
    "wait_for",
    "set_fact",
    "include_vars",
    "apt_repository",
    "deb822_repository",
    "apt_key",
    "yum_repository",
    "setup",
    "reboot",
    "sysctl",
    "timezone",
    "hostname",
    "unarchive",
    "cron",
    "ini_file",
    "git",
    "mount",
    "postgresql_user",
    "postgresql_db",
    "postgresql_privs",
    "mysql_user",
    "mysql_db",
];

/// The built-in spellings that task analysis and module dispatch accept.
/// Leave other collections intact, even if they have a task of the same name.
pub(crate) fn builtin_name(module: &str) -> &str {
    module
        .strip_prefix("ansible.builtin.")
        .or_else(|| module.strip_prefix("ansible.legacy."))
        .unwrap_or(module)
}

/// The short name of a module of the subset, or `None` for any other
/// module. `ansible.builtin.copy` is `copy`.
pub fn short_name(module: &str) -> Option<&'static str> {
    let own = databases::short_name(module).or_else(|| crate::tls::short_name(module));
    if let Some(short) = own.or_else(|| crate::compose::short_name(module)) {
        return Some(short);
    }
    let short = module
        .strip_prefix("ansible.posix.")
        .or_else(|| module.strip_prefix("community.general."))
        .unwrap_or_else(|| builtin_name(module));
    if module.starts_with("ansible.posix.")
        && !matches!(short, "authorized_key" | "sysctl" | "mount")
        || module.starts_with("community.general.")
            && !matches!(short, "timezone" | "ini_file" | "pacman")
    {
        return None;
    }
    let short = match short {
        "systemd_service" => "systemd",
        "get_url" | "uri" | "dpkg_selections" => {
            return MORE.iter().find(|m| **m == short).copied();
        }
        s => s,
    };
    if is_include(short) {
        return INCLUDES.iter().find(|m| **m == short).copied();
    }
    MODULES.iter().find(|m| **m == short).copied()
}

const MORE: [&str; 3] = ["get_url", "uri", "dpkg_selections"];

/// The modules that run the tasks of another file.
const INCLUDES: [&str; 4] = [
    "include_role",
    "import_role",
    "include_tasks",
    "import_tasks",
];

/// Whether `module` runs the tasks of another file.
pub fn is_include(module: &str) -> bool {
    INCLUDES.contains(&module)
}

/// Why a module that is not in the subset is not converted.
pub fn unknown(module: &str) -> Reason {
    let short = module.strip_prefix("ansible.builtin.").unwrap_or(module);
    match short {
        "include" => "include is not converted: write include_tasks or import_tasks".into(),
        "add_host" | "group_by" => {
            format!(
                "{short} is not converted: write the hosts and their groups into the inventory of the run"
            )
        }
        _ => format!("the module {module} is not in the basic subset"),
    }
}

/// How the module reads a string in the place of its arguments.
pub fn form(module: &str) -> Form {
    match module {
        "command" | "include_tasks" | "import_tasks" | "include_vars" => Form::Command,
        "shell" => Form::Script,
        _ => Form::Pairs,
    }
}

/// Converts the call of `module`.
pub fn call(p: &mut Play<'_>, module: &str, args: &mut Args, line: usize) -> Result<Out, Reason> {
    let ops = match module {
        "apt" | "dnf" | "yum" | "pacman" | "package" => package(p, module, args, line)?,
        "dpkg_selections" => selection(p, args)?,
        "service" | "systemd" => service(p, module, args, line)?,
        "copy" | "template" => copy(p, module, args, line)?,
        "file" => file(p, args, line)?,
        "lineinfile" => lineinfile(p, args, line)?,
        "blockinfile" => blockinfile(p, args, line)?,
        "replace" => replace_text(p, args, line)?,
        "command" => command(p, args, line, false)?,
        "shell" => command(p, args, line, true)?,
        "user" => user(p, args, line)?,
        "group" => group(p, args, line)?,
        "authorized_key" => authorized_key(p, args, line)?,
        "find" => crate::find::find(p, args, line)?,
        "stat" => {
            let path = required_path(p, args, &["path", "dest", "name"], line)?;
            if opt_bool(p, args, &["follow"], line)? == Some(true) {
                return Err("stat with follow is not converted".into());
            }
            args.ignore(&[
                "get_checksum",
                "get_mime",
                "get_attributes",
                "get_md5",
                "checksum_algorithm",
            ]);
            vec![Op::host(Step::new("fs.stat", Some(path)))]
        }
        "getent" => p.passwd_query(args, line)?,
        "slurp" => {
            let path = required_path(p, args, &["src", "path"], line)?;
            vec![Op::host(Step::new("fs.read", Some(path)))]
        }
        "debug" => debug(p, args, line)?,
        "fail" => {
            let msg = match args.get(&["msg"]) {
                Some(m) => public(p.text_of(&m, line)?, "a message")?,
                None => source::string("Failed as requested from task"),
            };
            vec![Op::plain(Step::new("fail", Some(msg)))]
        }
        "assert" => assert(p, args, line)?,
        "pause" => pause(p, args, line)?,
        "wait_for" => wait_for(p, args, line)?,
        "set_fact" => {
            if args.has(&["cacheable"]) {
                return Err("set_fact with cacheable is not converted".into());
            }
            let entries = args.entries.clone();
            for (name, value) in &entries {
                if let Some(Scalar::Str(s)) = value.scalar()
                    && matches!(
                        s.to_ascii_lowercase().as_str(),
                        "yes" | "no" | "true" | "false"
                    )
                {
                    return Err(format!(
                        "set_fact gives {name} the text {s:?}, which is a Boolean before ansible-core 2.19 \
                         and a text since: write a mapping with {s} without quotes for a Boolean"
                    ));
                }
            }
            let names: Vec<String> = entries.iter().map(|(k, _)| k.clone()).collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            args.ignore(&refs);
            return Ok(Out::Values(entries));
        }
        "include_vars" => {
            let file = crate::system_vars::file_in(args).ok_or("include_vars needs a file")?;
            return Ok(Out::File(file));
        }
        "apt_repository" => apt_repository(p, args, line)?,
        "deb822_repository" => crate::deb822::repository(p, args, line)?,
        "openssl_privatekey" | "openssl_csr" | "x509_certificate" => {
            crate::tls::convert(p, module, args, line)?
        }
        "apt_key" => {
            return Err("apt_key is not converted: give the key to apt.repository as key".into());
        }
        "yum_repository" => yum_repository(p, args, line)?,
        "sysctl" => sysctl(p, args, line)?,
        "timezone" => timezone(p, args, line)?,
        "hostname" => hostname(p, args, line)?,
        "cron" => cron(p, args, line)?,
        "ini_file" => ini_file(p, args, line)?,
        "git" => git(p, args, line)?,
        "docker_compose_v2" => crate::compose::convert(p, args, line)?,
        "mount" => mount(p, args, line)?,
        "unarchive" => unarchive(p, args, line)?,
        "postgresql_user" => databases::postgresql_user(p, args, line)?,
        "postgresql_db" => databases::postgresql_db(p, args, line)?,
        "postgresql_privs" => databases::postgresql_privs(p, args, line)?,
        "mysql_user" => databases::mysql_user(p, args, line)?,
        "mysql_db" => databases::mysql_db(p, args, line)?,
        "setup" => {
            if !args.entries.is_empty() {
                return Err("setup with options is not converted".into());
            }
            vec![Op::host(Step::new("facts", None))]
        }
        "reboot" => {
            if !args.entries.is_empty() {
                return Err("reboot with options is not converted".into());
            }
            vec![Op::host(Step::new("reboot", None))]
        }
        "get_url" => get_url(p, args, line)?,
        "uri" => uri(p, args, line)?,
        other => return Err(format!("the module {other} is not in the basic subset")),
    };
    Ok(Out::Ops(ops))
}

/// A Boolean option that must be literal: a value that a variable decides
/// would change what the step does, and is not converted.
fn literal_bool(p: &mut Play<'_>, a: &Arg, name: &str, line: usize) -> Result<bool, Reason> {
    match p.boolean(a, line)?.as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("{name} that a variable decides is not converted")),
    }
}

/// Refuses the options that have no argument in the step, unless they are
/// off.
pub(crate) fn only_off(
    p: &mut Play<'_>,
    args: &mut Args,
    names: &[&str],
    line: usize,
) -> Result<(), Reason> {
    for name in names {
        if opt_bool(p, args, &[name], line)? == Some(true) {
            return Err(format!("{name} of {} is not converted", args.module));
        }
    }
    Ok(())
}

/// Whether the task has `state: absent`, or `removed` as a package manager
/// says.
pub(crate) fn removes(args: &Args) -> bool {
    let mut entries = args.entries.iter();
    entries.any(|(k, v)| k == "state" && matches!(v.literal_text(), Some("absent" | "removed")))
}

/// The literal Boolean of the option `names`, if the call has it.
pub(crate) fn opt_bool(
    p: &mut Play<'_>,
    args: &mut Args,
    names: &[&str],
    line: usize,
) -> Result<Option<bool>, Reason> {
    match args.get(names) {
        None => Ok(None),
        Some(a) => literal_bool(p, &a, names[0], line).map(Some),
    }
}

pub(crate) fn required(
    p: &mut Play<'_>,
    args: &mut Args,
    names: &[&str],
    line: usize,
) -> Result<String, Reason> {
    let a = args
        .get(names)
        .ok_or_else(|| format!("{} needs {}", args.module, names[0]))?;
    p.string(&a, line)
}

/// As `required`, for the path of a file or a directory.
pub(crate) fn required_path(
    p: &mut Play<'_>,
    args: &mut Args,
    names: &[&str],
    line: usize,
) -> Result<String, Reason> {
    let a = args
        .get(names)
        .ok_or_else(|| format!("{} needs {}", args.module, names[0]))?;
    p.path(&a, line)
}

pub(crate) fn optional_string(
    p: &mut Play<'_>,
    args: &mut Args,
    names: &[&str],
    key: &str,
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    if let Some(a) = args.get(names) {
        let v = p.optional(&a, &Ty::Str, line, Play::string)?;
        step.prop(key, v);
    }
    Ok(())
}

/// The password of a request, which can be a secret.
fn password(p: &mut Play<'_>, args: &mut Args, step: &mut Step, line: usize) -> Result<(), Reason> {
    if let Some(a) = args.get(&["url_password", "password"]) {
        let v = match p.left_out(&a, &Ty::Str, line)? {
            Some(t) => t.code,
            None => p.protected(&a, line)?,
        };
        step.prop("password", v);
    }
    Ok(())
}

/// The address of a request, which can hold a secret. Ansible also reads
/// `file:` and `ftp:`, and a request of Runcil needs a server for HTTP.
fn address(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<String, Reason> {
    let a = args
        .get(&["url"])
        .ok_or_else(|| format!("{} needs url", args.module))?;
    let t = p.text_of(&a, line)?;
    let written = match &a {
        Arg::Scalar { raw, .. } => Some(raw.as_str()),
        _ => None,
    };
    let given = t.given.texts.iter().map(String::as_str);
    // An empty default says nothing about the address of a run.
    let mut texts: Vec<&str> = given.filter(|text| !text.is_empty()).collect();
    if texts.is_empty() {
        texts.extend(written);
    }
    // A caller can replace a default with another address, so one of the
    // known texts is enough. The operation checks the address of the run.
    let schemes = texts.iter().map(|text| other_scheme(text));
    let refused: Option<Vec<String>> = schemes.collect();
    match refused.and_then(|schemes| schemes.into_iter().next()) {
        // The rest of the address can be a secret.
        Some(scheme) => Err(format!(
            "an address with the scheme {scheme} is not converted, only http and https"
        )),
        None => Ok(t.code),
    }
}

/// The scheme of an address that is neither `http` nor `https`. A scheme that
/// an insertion gives is unknown here.
fn other_scheme(url: &str) -> Option<String> {
    let (scheme, _) = url.trim_start().split_once(':')?;
    let known = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    let scheme = scheme.to_ascii_lowercase();
    (known && !matches!(scheme.as_str(), "http" | "https")).then_some(scheme)
}

/// Puts a Boolean option of the module into the argument `key` of the step.
/// Without the option the step has no such argument. With `default(omit)` it
/// has one that can be missing.
pub(crate) fn optional_bool(
    p: &mut Play<'_>,
    args: &mut Args,
    names: &[&str],
    key: &str,
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    if let Some(a) = args.get(names) {
        let v = p.optional(&a, &Ty::Bool, line, Play::boolean)?;
        step.prop(key, v);
    }
    Ok(())
}

/// The `state` of an operation whose words are those of the module. A state
/// that a variable decides is passed on.
pub(crate) fn state(
    p: &mut Play<'_>,
    args: &mut Args,
    default: &str,
    words: &[(&str, &str)],
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    let Some(a) = args.get(&["state"]) else {
        return Ok(());
    };
    let Some(text) = a.literal_text() else {
        let t = p.open_text(&a, line)?;
        // The words of the input that the operation has under another name.
        let other = |(ansible, own): &&(&str, &str)| {
            ansible != own && t.given.texts.iter().any(|t| t == ansible)
        };
        let mut code = t.code.clone();
        for (ansible, own) in words.iter().filter(other) {
            let rest = if code == t.code {
                t.at(level::ELSE)
            } else {
                format!("({code})")
            };
            code = format!(
                "{} if {} == {} else {rest}",
                source::string(own),
                t.at(level::SUM),
                source::string(ansible)
            );
        }
        step.prop("state", code);
        return Ok(());
    };
    match words.iter().find(|(ansible, _)| *ansible == text) {
        Some((_, own)) if *own == default => Ok(()),
        Some((_, own)) => {
            step.prop("state", source::string(own));
            Ok(())
        }
        None => Err(format!(
            "the state {text} of {} is not converted",
            args.module
        )),
    }
}

/// The source of a text that a run shows.
fn public(t: Typed, place: &str) -> Result<String, Reason> {
    if t.secret {
        return Err(format!(
            "a secret in {place} is not converted: other people can read it there"
        ));
    }
    Ok(t.code)
}

/// File ownership is independent of where the permissions come from.
fn ownership(
    p: &mut Play<'_>,
    args: &mut Args,
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    optional_string(p, args, &["owner"], "owner", step, line)?;
    optional_string(p, args, &["group"], "group", step, line)
}

/// `owner`, `group` and `mode` of the file modules.
fn attributes(
    p: &mut Play<'_>,
    args: &mut Args,
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    ownership(p, args, step, line)?;
    if let Some(a) = args.get(&["mode"]) {
        let v = match &args.mode_table {
            Some(table) => {
                let key = p.open_arg(&a, Some(&Ty::Str), line)?.present()?;
                format!("{table}[{}]", key.code)
            }
            None => p.optional(&a, &Ty::Int, line, Play::mode)?,
        };
        step.prop("mode", v);
    }
    Ok(())
}

/// The command of `validate`. The operation adds the path as the last word, so
/// a shell puts it at another place.
fn validate(args: &mut Args, step: &mut Step) -> Result<(), Reason> {
    let Some(a) = args.get(&["validate"]) else {
        return Ok(());
    };
    let text = a
        .literal_text()
        .ok_or("a validate that is not literal is not converted")?;
    let words = plain_words(text).ok_or("the command of validate has an open quote")?;
    if text.matches("%s").count() != 1 || text.matches('%').count() != 1 {
        return Err("validate is converted only with one %s and no other %".into());
    }
    // A shell expands the words of its script itself.
    let script = matches!(
        words.first().map(String::as_str),
        Some("sh" | "bash" | "/bin/sh" | "/bin/bash")
    );
    if !script && let Some(reason) = words.iter().find_map(|w| expanded(w)) {
        return Err(format!("this validate is not converted: {reason}"));
    }
    let parts: Vec<String> = match words.split_last() {
        Some((last, words)) if last == "%s" => words.iter().map(|w| source::string(w)).collect(),
        _ => {
            let word = |w: &String| match w.split_once("%s") {
                Some((a, b)) => format!("{}\"$1\"{}", shell_word(a, true), shell_word(b, true)),
                None => shell_word(w, false),
            };
            let words: Vec<String> = words.iter().map(word).collect();
            let script = format!("exec {}", words.join(" "));
            ["sh", "-c", &script, "sh"].map(source::string).to_vec()
        }
    };
    if parts.is_empty() {
        return Err("validate has no command".into());
    }
    step.prop("validate", format!("[{}]", parts.join(", ")));
    Ok(())
}

/// A word of a command as a shell reads it. A part of a word can be empty.
fn shell_word(word: &str, part: bool) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./=:,@+".contains(c);
    if word.chars().all(plain) && (part || !word.is_empty()) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// One Debian package, optionally qualified with its architecture.
fn apt_name(text: &str) -> bool {
    let (name, arch) = text
        .split_once(':')
        .map_or((text, None), |(n, a)| (n, Some(a)));
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    name.len() >= 2
        && alnum(name.as_bytes()[0])
        && name.bytes().all(|c| alnum(c) || b"+.-".contains(&c))
        && arch.is_none_or(|a| {
            !a.is_empty() && alnum(a.as_bytes()[0]) && a.bytes().all(|c| alnum(c) || c == b'-')
        })
}

fn selection(p: &mut Play<'_>, args: &mut Args) -> Result<Vec<Op>, Reason> {
    let Some(name) = args.get(&["name"]) else {
        return Err("dpkg_selections needs name".into());
    };
    let name = name
        .literal_text()
        .filter(|n| apt_name(n))
        .ok_or("dpkg_selections needs one literal package name")?;
    let choice = args.get(&["selection"]);
    let action = match choice.as_ref().and_then(Arg::literal_text) {
        Some("hold") => "hold",
        Some("install") => "unhold",
        _ => return Err("dpkg_selections needs selection hold or install".into()),
    };
    let alias = p.import("std/apt");
    let step = Step::new(&format!("{alias}.{action}"), Some(source::string(name)));
    Ok(vec![Op::host(step)])
}

fn apt_manager(p: &mut Play<'_>, step: &mut Step) {
    step.prop("manager", format!("{}.manager", p.import("std/apt")));
}

/// A generic exact version may downgrade. Use the APT operation for every
/// pin, including pins where the task grants neither permission.
fn apt_install(
    p: &mut Play<'_>,
    args: &mut Args,
    line: usize,
    step: &mut Step,
    names: &Arg,
) -> Result<(), Reason> {
    if step.get("version").is_none()
        && !args.has(&["allow_change_held_packages", "allow_downgrade"])
    {
        apt_manager(p, step);
        return Ok(());
    }
    let held = opt_bool(p, args, &["allow_change_held_packages"], line)?.unwrap_or(false);
    let down = opt_bool(p, args, &["allow_downgrade"], line)?.unwrap_or(false);
    let why = "apt.install needs one exact name=version and state present";
    if step.get("version").is_none() || step.get("state").is_some() {
        return Err(why.into());
    }
    let (name, version) = names.raw().and_then(|s| s.split_once('=')).ok_or(why)?;
    if !apt_name(name)
        || version.is_empty()
        || names.literal_text().is_some()
            && (!version.as_bytes()[0].is_ascii_digit()
                || !version
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".+~:-".contains(&c)))
    {
        return Err(why.into());
    }
    step.head = format!("{}.install", p.import("std/apt"));
    if held {
        step.prop("allowChangeHeld", "true");
    }
    if down {
        step.prop("allowDowngrade", "true");
    }
    Ok(())
}

/// Keep cache age in the APT layer. The native limit is a duration, and
/// a dynamic number of seconds is converted by checked multiplication.
fn apt_refresh(
    p: &mut Play<'_>,
    seconds: Option<&str>,
    update: &str,
    standalone: bool,
) -> Result<Option<Op>, Reason> {
    let mut guard = None;
    let age = match seconds {
        None | Some("0") => {
            if update == "false" {
                return Ok(None);
            }
            if update != "true" {
                if standalone {
                    return Err("an index task without a package requires update_cache: true or a positive cache_valid_time".into());
                }
                guard = Some(Typed::test(
                    format!("({update})"),
                    level::ATOM,
                    format!("not ({update})"),
                    level::NOT,
                ));
            }
            None
        }
        Some(s) if s.parse::<i64>().is_ok() || s.bytes().all(|c| c.is_ascii_digit()) => {
            let nanos = s
                .parse::<i64>()
                .ok()
                .filter(|n| *n >= 0)
                .and_then(|n| n.checked_mul(1_000_000_000))
                .ok_or("cache_valid_time must fit a nonnegative duration")?;
            Some(rcl_value::value::format_duration(nanos))
        }
        Some(s) => {
            if update != "true" {
                if standalone || update != "false" {
                    return Err(
                        "a computed cache_valid_time needs an unambiguous update_cache choice"
                            .into(),
                    );
                }
                guard = Some(Typed::test(
                    format!("({s}) != 0"),
                    level::TEST,
                    format!("({s}) == 0"),
                    level::TEST,
                ));
            }
            Some(format!("({s}) * 1s"))
        }
    };
    let mut step = Step::new(&format!("{}.refresh", p.import("std/apt")), None);
    if let Some(age) = age {
        step.prop("maxAge", age);
    }
    let mut operation = Op::host(step);
    if !standalone {
        // Only the package transaction determines the registered change
        // and notifies handlers. Its prerequisite still has to succeed.
        operation.when = guard;
        operation.looks = true;
        operation.required = true;
        operation.policy.push(Prop::expr("changedWhen", "false"));
    }
    Ok(Some(operation))
}

/// Keep an APT index request and the corresponding package transaction
/// in the same task and session.
fn with_index(index: Option<Op>, task: Op) -> Result<Vec<Op>, Reason> {
    if let Some(index) = index {
        if task.when.is_some() {
            return Err(
                "an APT index request with a package list that may be empty is not converted"
                    .into(),
            );
        }
        return Ok(vec![index, task]);
    }
    Ok(vec![task])
}

fn package(
    p: &mut Play<'_>,
    module: &str,
    args: &mut Args,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let names = match module {
        // An empty name is none for apt.
        "apt" | "pacman" => args
            .get(&["name", "package", "pkg"])
            .filter(|a| a.scalar() != Some(&Scalar::Null)),
        "package" => args.get(&["name"]),
        _ => args.get(&["name", "pkg"]),
    };
    let stale = p.st.stale_index && matches!(module, "apt" | "package");
    let refresh = match args.get(&["update_cache", "update-cache"]) {
        Some(a) => p.boolean(&a, line)?,
        None => "false".into(),
    };
    let requested = refresh != "false";
    let refresh = if stale { "true".into() } else { refresh };
    let age = if module == "apt" {
        args.get(&["cache_valid_time"])
            .map(|a| p.int(&a, line))
            .transpose()?
    } else {
        None
    };
    let limited = age.as_deref().is_some_and(|s| s != "0");
    if limited && stale {
        return Err("a cache age limit cannot replace the refresh required by the preceding repository change".into());
    }
    let every = module != "pacman"
        && matches!(&names, Some(Arg::Scalar { value: Scalar::Str(s), .. }) if s == "*");
    if module == "pacman" {
        only_off(p, args, &["force", "remove_nosave"], line)?;
    }
    // APT operations already invoke apt-get. A negative choice may
    // select aptitude on the host. A computed choice needs a runtime
    // decision that this translation cannot make.
    if module == "apt" && opt_bool(p, args, &["force_apt_get"], line)? == Some(false) {
        return Err("only force_apt_get: true selects apt-get explicitly".into());
    }
    // upgrade of apt: full and dist may remove packages, as allowRemove.
    let (upgrade, allow_remove) = if module == "pacman" {
        (opt_bool(p, args, &["upgrade"], line)? == Some(true), false)
    } else if module == "apt" {
        match args.get(&["upgrade"]) {
            None => (false, false),
            Some(a) => match a.literal_text().map(str::to_ascii_lowercase).as_deref() {
                Some("no" | "false") => (false, false),
                Some("yes" | "true" | "safe") => (true, false),
                Some("full") => (true, true),
                Some("dist") => {
                    // In this branch the APT module returns the result of
                    // dist-upgrade before considering a cache cleanup.
                    if opt_bool(p, args, &["autoclean"], line)? == Some(true) {
                        p.note(line, "Ansible completes the distribution upgrade before autoclean, so the task does not clean the cache".into());
                    }
                    (true, true)
                }
                _ => return Err("this upgrade of apt is not converted".into()),
            },
        }
    } else {
        (false, false)
    };
    let standalone = !upgrade && names.is_none();
    // A named install refreshes only if it needs to make a change.
    // An explicit index request also runs for an already-current package.
    // An upgrade, in contrast, already refreshes before planning.
    let separate = !upgrade && !every && requested;
    let index = if module == "apt" && (limited || standalone || separate) {
        apt_refresh(p, age.as_deref(), &refresh, standalone)?
    } else {
        None
    };
    if index.is_some() {
        p.note(line, "apt.refresh records each update attempt in /var/lib/apt/runcil-refresh on the managed machine. Preview only reads this file. A failed mirror stops the update.".into());
    }
    if upgrade || every {
        if upgrade && names.is_some() {
            return Err("upgrade together with name is not converted: write two tasks".into());
        }
        if every && args.get(&["state"]).as_ref().and_then(Arg::literal_text) != Some("latest") {
            return Err(format!(
                "name: \"*\" of {module} is converted only with state: latest"
            ));
        }
        let mut step = Step::new("package.upgrade", None);
        if allow_remove {
            step.prop("allowRemove", "true");
        }
        if module == "apt" {
            apt_manager(p, &mut step);
        } else {
            p.note(
                line,
                format!(
                    "package.upgrade stops if the upgrade would remove a package, where {module} of Ansible \
                     replaces it: add allowRemove: true if the upgrade may remove packages"
                ),
            );
        }
        if index.is_none() && refresh != "false" {
            step.prop("refresh", refresh);
        }
        return with_index(index, Op::host(step));
    }
    let Some(names) = names else {
        if module == "apt" && args.has(&["autoremove"]) {
            if opt_bool(p, args, &["autoremove"], line)? != Some(true)
                || refresh != "false"
                || limited
            {
                return Err(
                    "standalone apt cleanup requires autoremove: true without a cache update"
                        .into(),
                );
            }
            let alias = p.import("std/apt");
            let mut step = Step::new(&format!("{alias}.removeUnused"), None);
            if opt_bool(p, args, &["purge"], line)? == Some(true) {
                step.prop("purge", "true");
            }
            return Ok(vec![Op::host(step)]);
        }
        if let Some(index) = index {
            if let Some(state) = args.get(&["state"])
                && state.literal_text() != Some("present")
            {
                return Err(
                    "an index refresh without a package only accepts state: present".into(),
                );
            }
            return Ok(vec![index]);
        }
        if module == "pacman" && refresh == "true" {
            args.ignore(&["state"]);
            let command = Some(source::string("pacman --sync --refresh"));
            return Ok(vec![Op::command(Step::new("exec", command))]);
        }
        if matches!(module, "dnf" | "yum") && refresh == "true" {
            return dnf_metadata(p, args, line);
        }
        return Err(format!("{module} without name is not converted"));
    };
    if module == "apt" && removes(args) {
        let pattern = |item: &Arg| item.literal_text().is_some_and(|s| s.contains('*'));
        let wildcard = match &names {
            Arg::List(items) => items.iter().any(pattern),
            item => pattern(item),
        };
        if wildcard || args.has(&["purge", "autoremove"]) {
            if refresh != "false" || limited {
                return Err("apt removal with a cache update is not converted".into());
            }
            return apt_removal(p, args, &names, line);
        }
    }
    package_names(module, &names)?;
    if module == "pacman" && removes(args) {
        p.note(
            line,
            "a group is not removed: pacman of Ansible removes the packages of a group with the name, and package only a package with it"
                .into(),
        );
    }
    let mut version = None;
    let mut guard = None;
    let mut list_input = false;
    let primary = match &names {
        Arg::Scalar {
            value: Scalar::Str(s),
            ..
        } if !s.contains(',') => match (module, s.split_once('=')) {
            ("apt", Some((name, v))) => {
                version = Some(source::string(v));
                source::string(name)
            }
            _ => source::string(s),
        },
        Arg::Scalar {
            value: Scalar::Template(_),
            ..
        } => match p.open_arg(&names, Some(&Ty::strings()), line)? {
            t if t.ty == Ty::Str => match (module, versioned(&t)?) {
                (_, None) => {
                    given_names(&t.given.texts)?;
                    t.present()?.code
                }
                ("apt", Some((name, v))) => {
                    version = Some(v);
                    source::string(&name)
                }
                (_, Some(_)) => {
                    return Err(
                        "a version of the package that a variable gives is not converted".into(),
                    );
                }
            },
            t => {
                let known = t.given.element().texts;
                given_names(&known)?;
                list_input = true;
                let list = p.list(&names, line, true)?;
                // Ansible installs nothing for an empty list.
                if known.is_empty() && matches!(t.ty, Ty::List(_)) {
                    if matches!(module, "dnf" | "yum") && refresh == "true" {
                        p.note(line, "with an empty list of packages the step does nothing. Ansible reads the metadata of dnf again then".into());
                    }
                    guard = Some(Typed::test(
                        format!("len({list}) > 0"),
                        level::TEST,
                        format!("len({list}) == 0"),
                        level::TEST,
                    ));
                }
                list
            }
        },
        Arg::List(items) if items.is_empty() => {
            return Err(format!(
                "{module} with an empty list of names does nothing: leave the task out"
            ));
        }
        other => {
            list_input = true;
            p.list(other, line, true)?
        }
    };
    let mut step = Step::new("package", Some(primary));
    state(
        p,
        args,
        "present",
        &[
            ("present", "present"),
            ("installed", "present"),
            ("latest", "latest"),
            ("absent", "absent"),
            ("removed", "absent"),
        ],
        &mut step,
        line,
    )?;
    if let Some(v) = version {
        step.prop("version", v);
    }
    if module == "apt" {
        apt_install(p, args, line, &mut step, &names)?;
    }
    if index.is_none() && refresh != "false" {
        step.prop("refresh", refresh);
    }
    if !matches!(module, "apt" | "pacman")
        && let Some(a) = args.get(&["enablerepo"])
        && let Some(names) = repositories(p, &a, line)?
    {
        step.prop("enableRepositories", names);
    }
    let manual = if module == "apt" {
        apt_manual(&step, list_input, guard.as_ref())
    } else {
        None
    };
    let mut ops = with_index(
        index,
        Op {
            when: guard,
            ..Op::host(step)
        },
    )?;
    ops.extend(manual);
    Ok(ops)
}

/// Keep an explicitly requested package installed when another package
/// stops depending on it. APT can leave an already current package marked
/// automatic. The Ansible task reports only the install or upgrade result.
fn apt_manual(step: &Step, list: bool, guard: Option<&Typed>) -> Option<Op> {
    let names = step.primary.as_ref()?;
    let mut when = Typed::test(
        "not run.dryRun".into(),
        level::NOT,
        "run.dryRun".into(),
        level::ATOM,
    );
    if let Some(condition) = guard {
        when = both(condition.clone(), when);
    }
    match step.get("state") {
        Some("\"absent\"") => return None,
        None | Some("\"latest\"") => {}
        Some(state) => {
            when = both(
                when,
                Typed::test(
                    format!("({state}) != \"absent\""),
                    level::TEST,
                    format!("({state}) == \"absent\""),
                    level::TEST,
                ),
            );
        }
    }
    let argv = if list {
        format!("concat([\"apt-mark\", \"manual\", \"--\"], {names})")
    } else {
        format!("[\"apt-mark\", \"manual\", \"--\", {names}]")
    };
    let mut op = Op::host(Step::new("exec", Some(argv)));
    op.when = Some(when);
    op.looks = true;
    op.required = true;
    op.policy.push(Prop::expr("changedWhen", "false"));
    Some(op)
}

/// APT expands these patterns against the package cache. APT itself
/// interprets an unknown name as a regular expression in some cases.
/// Let the operation validate and resolve the list before it calls apt-get.
fn apt_removal(
    p: &mut Play<'_>,
    args: &mut Args,
    names: &Arg,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let (primary, when) = if matches!(names.scalar(), Some(Scalar::Template(_))) {
        let list = p.open_arg(names, None, line)?.present()?;
        if list.ty != Ty::strings() {
            return Err("apt removal needs a list of package names".into());
        }
        // With no selection, autoremove may become a standalone cleanup.
        // Never introduce a system-wide cleanup based on the list's length.
        only_off(p, args, &["autoremove"], line)?;
        let guard = Typed::test(
            format!("len({}) > 0", list.code),
            level::TEST,
            format!("len({}) == 0", list.code),
            level::TEST,
        );
        (list.code, Some(guard))
    } else {
        apt_selectors(names)?;
        (p.list(names, line, true)?, None)
    };
    let alias = p.import("std/apt");
    let mut step = Step::new(&format!("{alias}.remove"), Some(primary));
    args.ignore(&["state"]);
    for key in ["purge", "autoremove"] {
        if opt_bool(p, args, &[key], line)? == Some(true) {
            step.prop(key, "true");
        }
    }
    Ok(vec![Op {
        when,
        ..Op::host(step)
    }])
}

fn apt_selectors(names: &Arg) -> Result<(), Reason> {
    let bad =
        "apt removal needs literal package names or a fixed prefix with -* and an optional suffix";
    let name = |item: &Arg| match item.scalar() {
        Some(Scalar::Str(s)) => Ok(s.clone()),
        _ => Err(bad),
    };
    let selectors = match names {
        Arg::List(items) => items.iter().map(name).collect::<Result<Vec<_>, _>>()?,
        _ => name(names)?
            .split(',')
            .map(|s| s.trim().to_owned())
            .collect(),
    };
    if selectors.is_empty()
        || selectors.iter().any(|s| {
            !found(
                r"^[a-z0-9]([a-z0-9+.-]+|[a-z0-9+.-]*-\*(-[a-z0-9+.-]+)?)$",
                s,
            )
        })
    {
        return Err(bad.into());
    }
    Ok(())
}

/// `dnf` with `update_cache` and no package. The module reports no change on
/// any run. With dnf5 it reads the metadata of every repository again, and
/// `makecache` alone keeps what has not expired. With dnf4 the module keeps
/// that too, so `--refresh` can read more there. The command writes to the
/// cache of dnf, so a preview must not start it.
fn dnf_metadata(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let mut argv = ["dnf", "--quiet", "--refresh"].map(source::string).to_vec();
    if let Some(a) = args.get(&["enablerepo"]) {
        let names = match &a {
            Arg::List(items) => items.iter().map(Arg::literal_text).collect(),
            a => a.literal_text().map(|text| text.split(',').collect()),
        };
        let names: Vec<&str> =
            names.ok_or("enablerepo of a metadata refresh needs literal names of repositories")?;
        for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            argv.push(source::string(&format!("--enablerepo={name}")));
        }
    }
    // Without a package the module only checks the word.
    if let Some(state) = args.get(&["state"])
        && !matches!(
            state.literal_text(),
            Some("present" | "installed" | "latest" | "absent" | "removed")
        )
    {
        return Err("a metadata refresh needs a literal state that the module knows".into());
    }
    argv.push(source::string("makecache"));
    let step = Step::new("exec", Some(format!("[{}]", argv.join(", "))));
    p.note(line, "a preview leaves the refresh of the dnf metadata out. Ansible writes the cache of dnf in check mode too".into());
    Ok(vec![Op {
        unplanned: true,
        changed: Some("false".into()),
        ..Op::host(step)
    }])
}

/// The repositories of `enablerepo`: a list, or a text with commas. An empty
/// text names none.
fn repositories(p: &mut Play<'_>, a: &Arg, line: usize) -> Result<Option<String>, Reason> {
    if let Some(text) = a.literal_text() {
        let names = text.split(',').filter(|name| !name.is_empty());
        let names: Vec<String> = names.map(source::string).collect();
        return Ok((!names.is_empty()).then(|| format!("[{}]", names.join(", "))));
    }
    if !matches!(a.scalar(), Some(Scalar::Template(_))) {
        return p.list(a, line, true).map(Some);
    }
    let text = match p.left_out(a, &Ty::Str, line)? {
        Some(t) => format!("{} ?? \"\"", p.open(a, t)?.code),
        None => match p.open_arg(a, None, line)? {
            t if matches!(t.ty, Ty::List(_)) => return p.list(a, line, true).map(Some),
            _ => p.string(a, line)?,
        },
    };
    let r = p.free_ident("r");
    p.st.used.remove(&r);
    Ok(Some(format!(
        "[{r} for {r} in split({text}, \",\") when {r} != \"\"]"
    )))
}

/// An error for a name in the value of a variable that is more than the name
/// of a package.
fn given_names(texts: &[String]) -> Result<(), Reason> {
    let more = |t: &&String| {
        let name = t.trim_matches('\0');
        name.contains(['=', '<', '>', '*', '?', '[', '/', '@', ' ', ','])
    };
    match texts.iter().find(more) {
        Some(t) => Err(format!(
            "the package {} of a variable is not converted: write a step for it, with the name alone and version for a version",
            t.replace('\0', "...")
        )),
        None => Ok(()),
    }
}

/// The name and the version of `name=version`, where a variable gives the
/// version.
fn versioned(t: &Typed) -> Result<Option<(String, String)>, Reason> {
    let Some([Part::Text(first), rest @ ..]) = t.parts.as_deref() else {
        return Ok(None);
    };
    let Some((name, start)) = first.split_once('=') else {
        return Ok(None);
    };
    if name.is_empty() || start.starts_with('=') {
        return Err(format!("the package {first} is not converted"));
    }
    let mut parts = vec![Part::Text(start.to_owned())];
    parts.extend(rest.iter().cloned());
    Ok(Some((name.to_owned(), Typed::joined(parts).code)))
}

/// An error for a name that `package` would look up as it is, and that is
/// more than the name of a package for Ansible: a version in a list, a
/// pattern, a file, a URL or a group.
fn package_names(module: &str, names: &Arg) -> Result<(), Reason> {
    let check = |name: &str, alone: bool| {
        let version =
            alone && module == "apt" && name.split_once('=').is_some_and(|(n, _)| !n.is_empty());
        let rest = if version {
            name.replacen('=', "", 1)
        } else {
            name.to_owned()
        };
        if rest.contains(['=', '<', '>', '*', '?', '[', '/', '@', ' ']) {
            return Err(format!(
                "the package {name} is not converted: write a step for it, with the name alone and version for a version"
            ));
        }
        Ok(())
    };
    match names {
        Arg::List(items) => items
            .iter()
            .try_for_each(|i| package_names_in_list(i, &check)),
        Arg::Scalar {
            value: Scalar::Str(s),
            ..
        } => {
            if s.trim().is_empty() {
                return Err("a package needs a name that is not empty".into());
            }
            let list: Vec<&str> = s.split(',').map(str::trim).collect();
            list.iter().try_for_each(|n| check(n, list.len() == 1))
        }
        _ => Ok(()),
    }
}

fn package_names_in_list(
    item: &Arg,
    check: &dyn Fn(&str, bool) -> Result<(), Reason>,
) -> Result<(), Reason> {
    match item.scalar() {
        Some(Scalar::Str(s)) => s.split(',').try_for_each(|n| check(n.trim(), false)),
        _ => Ok(()),
    }
}

fn service(
    p: &mut Play<'_>,
    module: &str,
    args: &mut Args,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let name = match module {
        "systemd" => args.get(&["name", "service", "unit"]),
        _ => args.get(&["name"]),
    };
    let reload = args
        .get(&["daemon_reload", "daemon-reload"])
        .map(|arg| p.bool_value(&arg, line))
        .transpose()?;
    if module == "systemd"
        && opt_bool(p, args, &["daemon_reexec", "daemon-reexec"], line)? == Some(true)
    {
        return Err("daemon_reexec is not converted".into());
    }
    let mut masked = None;
    if module == "systemd" {
        if let Some(s) = args.get(&["scope"])
            && s.literal_text() != Some("system")
        {
            return Err("a scope other than system is not converted".into());
        }
        masked = opt_bool(p, args, &["masked"], line)?;
        if opt_bool(p, args, &["no_block"], line)? == Some(true) {
            p.note(
                line,
                "no_block is left out: the step waits until the change of the unit has ended"
                    .into(),
            );
        }
    }
    let mut ops = Vec::new();
    if let Some(guard) = reload.filter(|value| value.code != "false") {
        let alias = p.import("std/systemd");
        let mut op = Op::host(Step::new(&format!("{alias}.reload"), None));
        if guard.code != "true" {
            op.when = Some(guard);
        }
        ops.push(op);
    }
    let Some(name) = name else {
        if masked.is_some() || args.has(&["state", "enabled"]) {
            return Err(format!("{module} without name is not converted"));
        }
        if ops.is_empty() {
            return Err(format!("{module} without name is not converted"));
        }
        return Ok(ops);
    };
    let name = p.string(&name, line)?;
    let mut computed = None;
    let state = match args.get(&["state"]) {
        Some(a) => match a.literal_text() {
            Some(text) => Some(text.to_owned()),
            None => {
                let t = p.open_text(&a, line)?;
                match t.given.texts.as_slice() {
                    // Nobody can give another word.
                    [text] if t.given.all && !text.contains('\0') => Some(text.clone()),
                    _ => {
                        computed = Some(t);
                        None
                    }
                }
            }
        },
        None => None,
    };
    let enabled = match args.get(&["enabled"]) {
        Some(a) => Some(p.boolean(&a, line)?),
        None => None,
    };
    // Like systemd_service, check the mask before the enabled state.
    // A masked unit already answers no to is-enabled, even if an old
    // wants link would enable it again after removing the mask.
    if let Some(masked) = masked {
        if masked
            && (computed.is_some()
                || state.as_deref().is_some_and(|s| s != "stopped")
                || enabled.as_deref().is_some_and(|e| e != "false"))
        {
            return Err(
                "masked: true needs a stopped or unchanged service with no request to enable it"
                    .into(),
            );
        }
        let alias = p.import("std/systemd");
        let mut step = Step::new(&format!("{alias}.mask"), Some(name.clone()));
        step.prop("masked", masked.to_string());
        ops.push(Op {
            counts: true,
            ..Op::host(step)
        });
    }
    let mut first = Step::new("service", Some(name.clone()));
    // service knows started and stopped, so each of the other words of Ansible
    // has a step of its own.
    let mut others = Vec::new();
    let mut when = None;
    if let Some(state) = computed {
        let words = &state.given.texts;
        let state_code = state.at(level::SUM);
        let is = |word: &str| {
            let word = source::string(word);
            Typed::test(
                format!("{state_code} == {word}"),
                level::TEST,
                format!("{state_code} != {word}"),
                level::TEST,
            )
        };
        if !words.is_empty() && words.iter().all(|w| w == "started" || w == "stopped") {
            first.prop("state", state.code.clone());
            if !state.given.all {
                p.note(line, format!("the state {} is started or stopped here, and a run that gives restarted or reloaded fails: write service.restart for it", state.code));
            }
        } else {
            for (word, head) in [
                ("restarted", "service.restart"),
                ("reloaded", "service.reload"),
            ] {
                others.push(Op {
                    when: Some(is(word)),
                    counts: true,
                    ..Op::host(Step::new(head, Some(name.clone())))
                });
            }
            let list = "[\"restarted\", \"reloaded\"]";
            if enabled.is_some() {
                let own = format!(
                    "{} if {state_code} not in {list} else null",
                    state.at(level::OR)
                );
                first.prop("state", own);
            } else {
                first.prop("state", state.code.clone());
                when = Some(Typed::test(
                    format!("{state_code} not in {list}"),
                    level::TEST,
                    format!("{state_code} in {list}"),
                    level::TEST,
                ));
            }
        }
    }
    let mut after = None;
    match state.as_deref() {
        None => {}
        Some("started") => first.prop("state", source::string("started")),
        Some("stopped") => first.prop("state", source::string("stopped")),
        Some("restarted") => after = Some(Step::new("service.restart", Some(name.clone()))),
        Some("reloaded") => after = Some(Step::new("service.reload", Some(name.clone()))),
        Some(s) => return Err(format!("the state {s} of {module} is not converted")),
    }
    if let Some(e) = enabled {
        first.prop("enabled", e);
    }
    if !first.props.is_empty() {
        ops.push(Op {
            when,
            counts: !others.is_empty(),
            ..Op::host(first)
        });
    }
    ops.append(&mut others);
    if let Some(step) = after {
        ops.push(Op::host(step));
    }
    if ops.is_empty() {
        return Err(format!(
            "{module} with neither state nor enabled does nothing"
        ));
    }
    Ok(ops)
}

/// The notes that hold for every such task. The report has each of them once.
pub(crate) const GENERAL: [&str; 12] = [
    FOLLOWS_LINKS,
    CREATES_NOTHING,
    ONLY_ASCII,
    ONLY_THE_LAST,
    THROUGH_LINKS,
    REPLACES_EDITS,
    ENDS_EARLY,
    SEVERAL_LINES,
    NOTHING_FOUND,
    TRIES_AGAIN,
    WITH_THEIR_BLOCK,
    WRITES_NOTHING,
];

/// The note about a symbolic link at the path of a file.
pub(crate) const THROUGH_LINKS: &str = "if dest is a symbolic link, the step writes the file behind it, and Ansible replaces the link: so does every get_url, and every copy and template without follow: yes";

/// The note about `recurse` and symbolic links.
pub(crate) const FOLLOWS_LINKS: &str = "recurse follows symbolic links, as in Ansible. A link itself keeps its owner and group, and Ansible changes them too: this holds for every recurse";

/// The note about a download that has nothing to compare the file with.
pub(crate) const REPLACES_EDITS: &str = "a download without a checksum fetches the file on every run and replaces a file that was edited on the machine. Ansible asks the server only for a newer file, so it can keep the edit: this holds for every get_url. A checksum gives both the same file";

/// The note about a loop with an item that fails, once in a report too.
pub(crate) const ENDS_EARLY: &str = "a loop ends at the first item that fails in this form, and in Ansible the other items run before the task fails";

/// The note about a search without a match.
pub(crate) const NOTHING_FOUND: &str = "regex_search without a match gives an empty text here and None in Ansible: a comparison with a text and the text None can differ. This holds for every regex_search";

/// The note about a failed task whose `until` is true.
pub(crate) const TRIES_AGAIN: &str = "the step is tried again as long as it fails, and Ansible stops where until is true, also after a failure: this holds for every until that does not test for success";

/// The note about the tags of the steps in `rescue` and `always`.
pub(crate) const WITH_THEIR_BLOCK: &str = "the steps of rescue and always run with their block, whatever tags a run selects, and Ansible selects each task of them by its own tags: this holds for every block that has them";

/// The note about a directory that does not exist, once in a report too.
pub(crate) const CREATES_NOTHING: &str = "the directory of a dest with a slash at its end has to exist here, and Ansible creates it: this holds for every copy and template";

/// The note about a string that is one `{% if %}` without `{% else %}`.
pub(crate) const WRITES_NOTHING: &str = "a string that is only an {% if %} without {% else %} is an empty text here where the condition is false, and None in Ansible: a comparison with a text can differ, and a file without content fails there. This holds for every such string";

/// The note about the letters that `lower` and `upper` change.
pub(crate) const ONLY_ASCII: &str = "lower and upper change only the letters of ASCII, and in Ansible those of every language: this holds for every lower and upper";

/// The note about the directories above one that a task creates.
pub(crate) const ONLY_THE_LAST: &str = "mode, owner and group of a directory do not reach the directories that the step creates above it, which get the mode 0o755, and in Ansible they do: this holds for every directory";

/// Whether the step gives a directory something that Ansible also gives to
/// those above it, and one of these can be missing. `/srv` is there on every
/// system, so `/srv/web` has no such directory.
fn gives_up(path: &str, step: &Step) -> bool {
    let given = step.get("owner").is_some()
        || step.get("group").is_some()
        || step.get("fullMode").is_some_and(|mode| mode != "0o755");
    reaches_up(path, given)
}

/// The same for a task that `given` says to give something.
pub(crate) fn reaches_up(path: &str, given: bool) -> bool {
    let shallow = path.starts_with("\"/") && !path.contains('$') && path.matches('/').count() <= 2;
    given && !shallow
}

/// The path of the file `name` for a `dest` that names a directory with a
/// slash at its end.
fn into_directory(dest: Arg, name: Option<&str>) -> Arg {
    match (&dest, name) {
        (Arg::Scalar { raw, .. }, Some(name)) if raw.trim().ends_with('/') && !name.is_empty() => {
            Arg::string(&format!("{}{name}", raw.trim()))
        }
        _ => dest,
    }
}

/// Keep both paths in the same session. A dry run never reads a stream,
/// so compare the files and the requested attributes on that host.
fn host_copy(
    p: &mut Play<'_>,
    args: &mut Args,
    dest: &Arg,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let src = args.get(&["src"]).ok_or("remote_src needs src")?;
    if args.has(&["content"]) {
        return Err("remote_src with content is not converted".into());
    }
    for path in [&src, dest] {
        if path.raw().is_some_and(|s| s.is_empty() || s.ends_with('/')) {
            return Err("remote_src needs two file paths, without a trailing slash".into());
        }
    }
    let src = p.path(&src, line)?;
    let dest = p.path(dest, line)?;
    let replace = opt_bool(p, args, &["force"], line)?.unwrap_or(true);
    let owner = args
        .get(&["owner"])
        .map(|a| p.string(&a, line))
        .transpose()?;
    let group = args
        .get(&["group"])
        .map(|a| p.string(&a, line))
        .transpose()?;
    if replace && (owner.is_none() || group.is_none()) {
        // Ansible can give a replacement file the identity of the caller.
        // Runcil would instead keep the previous owner and group.
        return Err("remote_src with replacement needs explicit owner and group".into());
    }
    let mode = args
        .get(&["mode"])
        .ok_or("remote_src needs mode or mode: preserve")?;
    let original = p.free_ident("original");
    let existing = p.free_ident("existing");
    let payload = p.free_ident("payload");
    let mode = if mode.literal_text() == Some("preserve") {
        // The source check fails before a missing source can reach the write.
        format!("{original}.output.permissions if {original}.output has value else 0o600")
    } else {
        p.mode(&mode, line)?
    };

    let inspect = |path: &str, alias: &str, test: &str| {
        let mut step = Step::new("fs.stat", Some(path.to_owned()));
        step.alias = Some(alias.to_owned());
        let invalid = format!(
            "result.failed or not startsWith({path}, \"/\") or endsWith({path}, \"/\") or ({test})"
        );
        Op {
            looks: true,
            required: true,
            policy: vec![Prop::expr("failedWhen", invalid)],
            ..Op::host(step)
        }
    };
    let mut ops = vec![
        inspect(
            &src,
            &original,
            "result.output is null or result.output.kind != \"file\"",
        ),
        inspect(
            &dest,
            &existing,
            "result.output has value and result.output.kind != \"file\"",
        ),
    ];
    // A skipped write still requires a readable source on the target.
    let readable = Step::new("exec.read", Some(format!("[\"test\", \"-r\", {src}]")));
    ops.push(Op {
        looks: true,
        ..Op::host(readable)
    });
    let none = format!("{existing}.output is null");
    let some = format!("{existing}.output has value");
    let mut file = Step::new("file", Some(dest.clone()));
    file.prop("content", format!("{payload}.output"));
    file.prop("mode", &mode);
    if let Some(user) = &owner {
        file.prop("owner", user);
    }
    if let Some(name) = &group {
        file.prop("group", name);
    }
    let mut write = Op::host(file);
    if let (true, Some(user), Some(name)) = (replace, owner, group) {
        // A preview cannot read the stream. During a real write, use the
        // result of the operation itself to decide whether to notify.
        let present = both(
            Typed::test(
                "run.dryRun".into(),
                level::ATOM,
                "not run.dryRun".into(),
                level::NOT,
            ),
            Typed::test(some.clone(), level::TEST, none, level::TEST),
        );
        let compare = p.free_ident("comparison");
        let mut bytes = Step::new(
            "exec.read",
            Some(format!("[\"cmp\", \"-s\", {src}, {dest}]")),
        );
        bytes.alias = Some(compare.clone());
        bytes.prop("okCodes", "[0, 1]");
        ops.push(Op {
            when: Some(present.clone()),
            looks: true,
            ..Op::host(bytes)
        });
        // find works with names and numeric IDs on Linux and macOS. Never
        // descend into the path, even if it changes after the initial stat.
        let identity = p.free_ident("ownership");
        let mut attrs = Step::new(
            "exec.read",
            Some(format!(
                "[\"find\", {dest}, \"-prune\", \"-user\", {user}, \"-group\", {name}, \"-print\"]"
            )),
        );
        attrs.alias = Some(identity.clone());
        ops.push(Op {
            when: Some(present),
            looks: true,
            ..Op::host(attrs)
        });
        write.changed = Some(format!(
            "(({existing}.output.permissions if {some} else -1) != ({mode}) or ({compare}.exitCode ?? 1) != 0 or ({identity}.stdout ?? \"\") == \"\") if run.dryRun else (result.changed ?? false)"
        ));
    } else {
        write.when = Some(Typed::test(none, level::TEST, some, level::TEST));
        write.changed = Some("true".into());
    }
    let mut stream = Step::new("fs.stream", Some(src));
    stream.alias = Some(payload);
    ops.push(Op {
        looks: true,
        ..Op::host(stream)
    });
    ops.push(write);
    p.note(line, "remote_src expects a regular source and a regular or absent destination on the same host. A link or directory stops the task".into());
    Ok(ops)
}

/// `copy` and `template`: a file with a content.
fn copy(p: &mut Play<'_>, module: &str, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let dest = args
        .get(&["dest", "path"])
        .ok_or_else(|| format!("{module} needs dest"))?;
    if opt_bool(p, args, &["remote_src"], line)? == Some(true) {
        if module != "copy" {
            return Err("remote_src is only supported for copy".into());
        }
        return host_copy(p, args, &dest, line);
    }
    let src = args.get(&["src"]);
    let name = src.as_ref().and_then(crate::sources::source_leaf);
    let slash = dest.clone();
    let dest = into_directory(dest, name);
    if dest != slash {
        p.note(line, CREATES_NOTHING.to_owned());
    }
    let dest_text = dest.literal_text().map(str::to_owned);
    let dest = p.path(&dest, line)?;
    if dest_text.as_deref().is_some_and(|d| d.ends_with('/')) {
        return Err(format!(
            "{module} into a directory is not converted: give the path of the file"
        ));
    }
    if opt_bool(p, args, &["follow"], line)? != Some(true) {
        p.note(line, THROUGH_LINKS.into());
    }
    // Without force, a file that exists stays as it is, with its attributes.
    let force = match args.get(&["force"]) {
        // A literal is a switch such as "yes", and no name of a variable.
        Some(a) if a.literal_text().is_some() => {
            (!literal_bool(p, &a, "force", line)?).then(|| Typed::bool(false))
        }
        Some(a) => Some(p.cond(&a, line)?).filter(|f| f.constant() != Some(true)),
        None => None,
    };
    let mut blocks = crate::jinja::Blocks::default();
    if module == "template" {
        for (key, option) in [
            ("trim_blocks", &mut blocks.trim),
            ("lstrip_blocks", &mut blocks.lstrip),
        ] {
            if let Some(on) = opt_bool(p, args, &[key], line)? {
                *option = on;
            }
        }
    }
    let preserve = args
        .get(&["mode"])
        .is_some_and(|a| a.literal_text() == Some("preserve"));
    if preserve && src.is_none() {
        return Err("mode: preserve needs a source file".into());
    }
    let mut source_mode = None;
    let mut step = Step::new("file", Some(dest.clone()));
    match (args.get(&["content"]), src) {
        (Some(_), Some(_)) => return Err("copy with content and src is not converted".into()),
        (Some(c), None) => {
            let v = p.content(&c, line)?;
            step.props.push(Prop {
                key: "content".into(),
                value: v,
            });
        }
        (None, Some(input)) => {
            let s = crate::sources::file_source(p, module, &input, preserve)?;
            source_mode = s.mode;
            let content = if module == "template" {
                p.rendered(s, blocks, line)?
            } else {
                p.embedded_file(s)?
            };
            step.prop("content", content);
        }
        (None, None) => return Err(format!("{module} needs src")),
    }
    if let Some(mode) = source_mode {
        ownership(p, args, &mut step, line)?;
        step.prop("mode", format!("0o{mode:03o}"));
        p.note(line, format!("mode: preserve captured the source permissions 0o{mode:03o}. Convert again after changing the source mode"));
    } else {
        attributes(p, args, &mut step, line)?;
    }
    validate(args, &mut step)?;
    if let Some(b) = args.get(&["backup"])
        && literal_bool(p, &b, "backup", line)?
    {
        let backup = match dest_text {
            Some(path) => source::string(&format!("{path}.bak")),
            None => format!("\"$({dest}).bak\""),
        };
        step.prop("backup", backup);
    }
    let Some(force) = force else {
        return Ok(vec![Op::host(step)]);
    };
    let (first, none, _) = look(p, &dest);
    let write = Op {
        when: Some(either(force, none)),
        ..Op::host(step)
    };
    Ok(vec![first, write])
}

/// A step that looks for `path`, with the tests that nothing and that
/// something is there.
fn look(p: &mut Play<'_>, path: &str) -> (Op, Typed, Typed) {
    let alias = p.free_ident("found");
    let none = format!("{alias}.output is null");
    let some = format!("{alias}.output has value");
    let mut step = Step::new("fs.stat", Some(path.to_owned()));
    step.alias = Some(alias);
    let test = |yes: &str, no: &str| Typed::test(yes.into(), level::TEST, no.into(), level::TEST);
    let op = Op {
        looks: true,
        ..Op::host(step)
    };
    (op, test(&none, &some), test(&some, &none))
}

/// `state: touch`: an empty file if there is none. A file that exists gets
/// the time of now, unless both times are kept, and the attributes.
fn touch(p: &mut Play<'_>, args: &mut Args, path: String, line: usize) -> Result<Vec<Op>, Reason> {
    let mut kept = 0;
    for key in ["modification_time", "access_time"] {
        match args.get(&[key]).as_ref().map(Arg::literal_text) {
            None | Some(Some("now")) => {}
            Some(Some("preserve")) => kept += 1,
            Some(_) => return Err(format!("this {key} is not converted")),
        }
    }
    if kept == 1 {
        return Err("a touch that keeps one of the two times is not converted".into());
    }
    let (first, none, some) = look(p, &path);
    let mut same = Step::new("file", Some(path.clone()));
    attributes(p, args, &mut same, line)?;
    let mut new = Step::new("file", Some(path.clone()));
    new.prop("content", source::string(""));
    new.props.extend(same.props.iter().cloned());
    let mut ops = vec![
        first,
        Op {
            when: Some(none),
            ..Op::host(new)
        },
    ];
    if kept == 0 {
        let words = [source::string("touch"), source::string("-c"), path];
        let step = Step::new("exec", Some(format!("[{}]", words.join(", "))));
        ops.push(Op {
            when: Some(some.clone()),
            changed: Some("true".into()),
            ..Op::command(step)
        });
    }
    if !same.props.is_empty() {
        ops.push(Op {
            when: Some(some),
            ..Op::host(same)
        });
    }
    let last = ops.len() - 1;
    for op in &mut ops[1..last] {
        op.counts = true;
    }
    Ok(ops)
}

fn file(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let path = required_path(p, args, &["path", "dest", "name"], line)?;
    let recurse = opt_bool(p, args, &["recurse"], line)? == Some(true);
    let state = match args.get(&["state"]) {
        Some(a) => a
            .literal_text()
            .ok_or("a state that is not literal is not converted")?
            .to_owned(),
        // Ansible takes what is there, and makes a directory otherwise.
        None if recurse => "directory".to_owned(),
        None => "file".to_owned(),
    };
    if recurse && state != "directory" {
        return Err("Ansible takes recurse only with state: directory".into());
    }
    if opt_bool(p, args, &["force"], line)? == Some(true) {
        return Err("force is not converted".into());
    }
    if opt_bool(p, args, &["follow"], line)? == Some(false) {
        return Err("follow: no is not converted".into());
    }
    if recurse {
        return crate::recurse::directory(p, args, &path, line);
    }
    if matches!(state.as_str(), "directory" | "file")
        && args
            .get(&["mode"])
            .as_ref()
            .and_then(crate::recurse::relative)
            .is_some()
    {
        let mut step = Step::new(&state, Some(path.clone()));
        ownership(p, args, &mut step, line)?;
        // Without a state, Ansible takes what is there.
        let file = state == "file" && args.entries.iter().any(|(key, _)| key == "state");
        return crate::recurse::changed(p, args, step, &path, file, line);
    }
    let step = match state.as_str() {
        "touch" => return touch(p, args, path, line),
        "directory" => {
            let mut step = Step::new("directory", Some(path.clone()));
            attributes(p, args, &mut step, line)?;
            directory_mode(&mut step)?;
            if gives_up(&path, &step) {
                p.note(line, ONLY_THE_LAST.to_owned());
            }
            step
        }
        "link" => {
            let mut step = Step::new("link", Some(path));
            let to = args.get(&["src"]).ok_or("file needs src for a link")?;
            step.prop("to", p.link_target(&to, line)?);
            if args.has(&["owner", "group", "mode"]) {
                return attributes_behind(p, args, step, &to, line);
            }
            step
        }
        "absent" => {
            let mut step = Step::new("file", Some(path));
            step.prop("state", source::string("absent"));
            step
        }
        "file" => {
            let mut step = Step::new("file", Some(path));
            attributes(p, args, &mut step, line)?;
            step
        }
        s => return Err(format!("the state {s} of file is not converted")),
    };
    Ok(vec![Op::host(step)])
}

/// Ansible assigns the whole mode, including any special bits to clear.
/// Keep a regular file behind a symbolic link on its own mode argument.
fn directory_mode(step: &mut Step) -> Result<(), Reason> {
    for prop in &mut step.props {
        if prop.key != "mode" {
            continue;
        }
        if let Value::Expr(m) = &prop.value
            && let Some(n) = m
                .strip_prefix("0o")
                .and_then(|o| i64::from_str_radix(o, 8).ok())
            && n > 0o7777
        {
            return Err(format!("the mode {m} of a directory is not converted"));
        }
        prop.key = "fullMode".to_owned();
    }
    Ok(())
}

/// The owner, the group and the mode of a link. Ansible sets them on what the
/// link points to, and leaves them out if nothing is there.
fn attributes_behind(
    p: &mut Play<'_>,
    args: &mut Args,
    link: Step,
    to: &Arg,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let target = p.path(to, line).map_err(|_| {
        "owner, group and mode of a link are converted only with a whole path as src".to_owned()
    })?;
    let (first, _, some) = look(p, &target);
    let kind = format!(
        "{}.output.kind",
        first.step.alias.as_deref().unwrap_or_default()
    );
    let is = |yes: &str, no: &str| {
        Typed::test(
            format!("{kind} {yes} \"directory\""),
            level::TEST,
            format!("{kind} {no} \"directory\""),
            level::TEST,
        )
    };
    let mut file = Step::new("file", Some(target.clone()));
    attributes(p, args, &mut file, line)?;
    let mut directory = Step::new("directory", Some(target));
    directory.props.extend(file.props.iter().cloned());
    directory_mode(&mut directory)?;
    Ok(vec![
        Op {
            counts: true,
            ..Op::host(link)
        },
        first,
        Op {
            when: Some(both(some.clone(), is("!=", "=="))),
            counts: true,
            ..Op::host(file)
        },
        Op {
            when: Some(both(some, is("==", "!="))),
            ..Op::host(directory)
        },
    ])
}

/// `insertafter` and `insertbefore` are converted only where they say what
/// Runcil does anyway: add at the end.
fn insert_at_end(args: &mut Args) -> Result<(), Reason> {
    if let Some(a) = args.get(&["insertafter"])
        && a.literal_text() != Some("EOF")
    {
        return Err("insertafter is not converted".into());
    }
    if args.get(&["insertbefore"]).is_some() {
        return Err("insertbefore is not converted".into());
    }
    Ok(())
}

/// The flags at the start of a pattern, such as `(?i)`, and the rest.
fn flags_of(pattern: &str) -> (&str, &str) {
    let end = pattern.strip_prefix("(?").and_then(|rest| {
        let end = rest.find(')')?;
        let flags = end > 0 && rest[..end].bytes().all(|b| b.is_ascii_alphabetic());
        flags.then_some(end + 3)
    });
    pattern.split_at(end.unwrap_or(0))
}

/// A check for lines that would be removed must never call the editor.
/// Python reads text with universal newlines. A regexp sees the final LF
/// of each terminated line. An equality test sees just the body.
pub(crate) fn check_lines(
    p: &mut Play<'_>,
    args: &mut Args,
    line: usize,
    hidden: bool,
) -> Result<Vec<Op>, Reason> {
    let path = required_path(p, args, &["path", "dest", "destfile", "name"], line)?;
    if args.get(&["state"]).as_ref().and_then(Arg::literal_text) != Some("absent") {
        return Err("check_mode of lineinfile needs state absent".into());
    }
    let literal = |a: Arg| match a.scalar() {
        Some(Scalar::Str(s)) if !s.contains(['\r', '\n']) => Ok(s.clone()),
        _ => Err("checking for a line needs a literal string without a line break"),
    };
    let test = if let Some(a) = args.get(&["regexp", "regex"]) {
        let pattern = literal(a)?;
        // Ansible also accepts a match just before the last LF for $.
        // Keep only simple patterns whose syntax agrees in both engines.
        let body = pattern.strip_suffix('$').unwrap_or(&pattern);
        if body.contains(['$', '\\']) || body.contains("(?") || body.contains("[:") {
            return Err("the pattern for a line check needs a common literal regexp".into());
        }
        checked_pattern(&pattern)?;
        let pattern = if body == pattern {
            pattern
        } else {
            format!(r"{body}(?:\n)?$")
        };
        format!("regex.matches(row[0], {})", source::string(&pattern))
    } else if let Some(a) = args.get(&["search_string"]) {
        format!("contains(row[0], {})", source::string(&literal(a)?))
    } else if let Some(a) = args.get(&["line", "value"]) {
        format!(
            r#"replace(row[0], "\n", "") == {}"#,
            source::string(&literal(a)?)
        )
    } else {
        return Err("checking for absent lines needs a regexp, search_string or line".into());
    };
    let (mut probe, _, exists) = look(p, &path);
    probe.policy.push(Prop::expr(
        "failedWhen",
        r#"result.output has value and result.output.kind != "file""#,
    ));
    let mut read = Step::new("fs.read", Some(path));
    if !hidden {
        read.prop("sensitive", "true");
    }
    let lines = r#"regex.findAll(replace(replace(result.output, "\r\n", "\n"), "\r", "\n"), '[^\n]*\n|[^\n]+')"#;
    let changed = format!("len([row for row in {lines} when {test}]) > 0");
    let inspect = Op {
        when: Some(exists),
        changed: Some(changed),
        ..Op::host(read)
    };
    p.note(line, "check_mode of lineinfile reports whether any lines would be removed. It reads a regular UTF-8 file and never edits it. A missing file reports no change".into());
    Ok(vec![probe, inspect])
}

/// Convert a whole-file substitution. The helper owns the read, preview
/// and write so a condition, notification or retry covers them together.
fn replace_text(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let path = required_path(p, args, &["path", "dest", "destfile", "name"], line)?;
    let regexp = args.get(&["regexp"]).ok_or("replace needs regexp")?;
    let (pattern, groups) = substitution_pattern(
        regexp
            .literal_text()
            .ok_or("a computed regexp of replace is not converted")?,
    )?;
    let replacement = match args.get(&["replace"]) {
        Some(value) => crate::expr::replacement(
            value
                .literal_text()
                .ok_or("a computed replacement of replace is not converted")?,
            groups,
        )?,
        None => String::new(),
    };
    args.finish()?;
    let name = p.generated("replace.rcl", "replaceText", include_bytes!("replace.rcl"))?;
    let mut step = Step::new(&name, Some(path));
    step.prop("pattern", source::string(&pattern));
    step.prop("replacement", source::string(&replacement));
    Ok(vec![Op::host(step)])
}

/// Python uses Unicode character classes and multiline anchors here.
/// Validate the source before expanding any escape. In particular a range
/// cannot end in a class and an escaped backslash quotes no letter.
fn substitution_pattern(source: &str) -> Result<(String, usize), Reason> {
    // All the characters for which Python str.isspace() is true.
    const SPACE: &str = r"\x09-\x0d\x1c-\x20\x85\xa0\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}";
    let source = source.strip_prefix("(?m)").unwrap_or(source);
    checked_pattern(source)?;
    let mut pattern = String::from("(?m)");
    let mut class = false;
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            match c {
                '[' => class = true,
                ']' => class = false,
                _ => {}
            }
            pattern.push(c);
            continue;
        }
        let escape = chars
            .next()
            .ok_or("an incomplete escape in regexp of replace")?;
        match escape {
            's' if class => pattern.push_str(SPACE),
            's' | 'S' if !class => {
                pattern.push('[');
                if escape == 'S' {
                    pattern.push('^');
                }
                pattern.push_str(SPACE);
                pattern.push(']');
            }
            'w' | 'W' | 'b' | 'B' | 'd' | 'D' | 'S' => {
                return Err(format!(
                    "the Unicode escape \\{escape} in this regexp of replace is not converted"
                ));
            }
            'x' if chars.peek() == Some(&'{') => {
                return Err(
                    "Python does not accept a braced hexadecimal escape in regexp of replace"
                        .into(),
                );
            }
            _ => {
                pattern.push('\\');
                pattern.push(escape);
            }
        }
    }
    let checked = checked_pattern(&pattern)?;
    if found(&pattern, "") {
        return Err("a regexp of replace that can match empty text is not converted".into());
    }
    Ok(checked)
}

fn lineinfile(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let path = required_path(p, args, &["path", "dest", "destfile", "name"], line)?;
    let mut step = Step::new("file.line", Some(path));
    let text = args.get(&["line", "value"]);
    let mut literal = None;
    let pattern = match (args.get(&["regexp", "regex"]), args.get(&["search_string"])) {
        (Some(_), Some(_)) => return Err("regexp with search_string is not converted".into()),
        (Some(r), None) => {
            if let Some(text) = r.literal_text() {
                checked_pattern(text)?;
                literal = Some(text.to_owned());
            }
            p.note(line, SEVERAL_LINES.into());
            Some(p.string(&r, line)?)
        }
        (None, Some(s)) => {
            let s = s
                .literal_text()
                .ok_or("a search_string that is not literal is not converted")?;
            literal = Some(escape_regex(s));
            Some(source::string(&escape_regex(s)))
        }
        (None, None) => None,
    };
    let mut pattern = pattern;
    let text = match text {
        Some(t) => {
            let t = p.open_text(&t, line)?;
            if t.given.texts.iter().any(|t| t.contains('\n')) {
                return Err("a line of lineinfile with a line break is not converted: write blockinfile, or a step for each line".into());
            }
            // file.line wants a pattern that finds the new line too, so that a
            // second run does not add it again.
            if let Some(old) = &literal
                && !removes(args)
                && !finds(old, &t)
            {
                let new = match &t.known {
                    Some(known) => Part::Text(escape_regex(known)),
                    None => Part::Code(string_code(
                        format!("regex.escape({})", t.code),
                        level::ATOM,
                    )),
                };
                // Flags stand only at the start of a pattern.
                let (flags, old) = flags_of(old);
                if flags.contains('i') {
                    p.note(line, "the flag i of regexp holds for line too: a line of the file that differs from it only in the case of its letters is replaced, and Ansible adds one".into());
                }
                let parts = [
                    Part::Text(format!("{flags}(?:{old})|^")),
                    new,
                    Part::Text("$".into()),
                ];
                pattern = Some(Typed::joined(parts.to_vec()).code);
            }
            t.code
        }
        // state: absent with a pattern removes the lines that it finds.
        None if pattern.is_some() && removes(args) => "\"\"".to_owned(),
        None => return Err("lineinfile without line is not converted".into()),
    };
    step.prop("line", text);
    if let Some(r) = pattern {
        step.prop("pattern", r);
    }
    if let Some(a) = args.get(&["state"]) {
        match a.literal_text() {
            Some("present") => {}
            Some("absent") => step.prop("state", source::string("absent")),
            _ => return Err("the state of lineinfile is not converted".into()),
        }
    }
    optional_bool(p, args, &["create"], "create", &mut step, line)?;
    attributes(p, args, &mut step, line)?;
    validate(args, &mut step)?;
    insert_at_end(args)?;
    for key in ["backrefs", "backup", "firstmatch"] {
        if opt_bool(p, args, &[key], line)? == Some(true) {
            return Err(format!("{key} of lineinfile is not converted"));
        }
    }
    Ok(vec![Op::host(step)])
}

/// The note about a pattern of `lineinfile`, once in a report.
pub(crate) const SEVERAL_LINES: &str = "if regexp of lineinfile finds several lines of the file, the step fails, and Ansible replaces the last of them";

/// Whether `pattern` finds the text `t`, as far as the input gives it.
fn finds(pattern: &str, t: &Typed) -> bool {
    let known = t.known.iter().chain(&t.given.texts);
    let texts: Vec<String> = known.map(|t| t.replace('\0', "x")).collect();
    texts.iter().all(|text| found(pattern, text))
}

/// Whether the regular expression `pattern` finds something in `text`.
pub(crate) fn found(pattern: &str, text: &str) -> bool {
    let (text, pattern) = (Data::str(text), Data::str(pattern));
    let found = regex::matches(Pos(0), &text, &pattern);
    found.is_ok_and(|v| v == Data::bool(true))
}

/// A regular expression that finds `s` as it is.
fn escape_regex(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn blockinfile(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let path = required_path(p, args, &["path", "dest", "destfile", "name"], line)?;
    let mut step = Step::new("file.block", Some(path));
    let state = match args.get(&["state"]) {
        Some(a) => a
            .literal_text()
            .ok_or("a state that is not literal is not converted")?
            .to_owned(),
        None => "present".to_owned(),
    };
    match args.get(&["block", "content"]) {
        Some(b) if state == "present" && b.literal_text() == Some("") => {
            return Err(
                "blockinfile with an empty block removes the block: write state: absent".into(),
            );
        }
        Some(b) => {
            let v = p.text(&b, line)?;
            step.props.push(Prop {
                key: "content".into(),
                value: v,
            });
        }
        None if state == "absent" => step.prop("content", "\"\""),
        None => return Err("blockinfile without block is not converted".into()),
    }
    // Ansible writes its own marker. Keeping it finds the blocks that Ansible
    // wrote before.
    let marker = match args.get(&["marker"]) {
        Some(m) => p.string(&m, line)?,
        None => source::string("# {mark} ANSIBLE MANAGED BLOCK"),
    };
    step.prop("marker", marker);
    for (key, want) in [("marker_begin", "BEGIN"), ("marker_end", "END")] {
        if let Some(a) = args.get(&[key])
            && a.literal_text() != Some(want)
        {
            return Err(format!("{key} is not converted"));
        }
    }
    match state.as_str() {
        "present" => {}
        "absent" => step.prop("state", source::string("absent")),
        s => return Err(format!("the state {s} of blockinfile is not converted")),
    }
    optional_bool(p, args, &["create"], "create", &mut step, line)?;
    attributes(p, args, &mut step, line)?;
    validate(args, &mut step)?;
    insert_at_end(args)?;
    for key in ["backup", "append_newline", "prepend_newline"] {
        if opt_bool(p, args, &[key], line)? == Some(true) {
            return Err(format!("{key} of blockinfile is not converted"));
        }
    }
    Ok(vec![Op::host(step)])
}

fn command(p: &mut Play<'_>, args: &mut Args, line: usize, shell: bool) -> Result<Vec<Op>, Reason> {
    let module = if shell { "shell" } else { "command" };
    let text = match (args.free.clone(), args.get(&["cmd"])) {
        (Some(_), Some(_)) => {
            return Err(format!(
                "{module} with a free form and cmd is not converted"
            ));
        }
        (Some(t), None) => Some(Arg::string(&t)),
        (None, c) => c,
    };
    let argv = args.get(&["argv"]);
    let creates = args.get(&["creates"]);
    let removes = args.get(&["removes"]);
    let executable = args.get(&["executable"]);
    let stdin = args.get(&["stdin"]);
    let newline = match args.get(&["stdin_add_newline"]) {
        Some(a) => literal_bool(p, &a, "stdin_add_newline", line)?,
        None => true,
    };
    args.ignore(&["warn"]);
    if opt_bool(p, args, &["strip_empty_ends"], line)? == Some(false) {
        return Err("strip_empty_ends: no is not converted".into());
    }
    if opt_bool(p, args, &["expand_argument_vars"], line)? == Some(false) {
        return Err("expand_argument_vars is not converted".into());
    }
    let mut step = if let Some(argv) = argv {
        if shell || text.is_some() {
            return Err("argv with a command line is not converted".into());
        }
        match &argv {
            Arg::List(items) => {
                let mut words = Vec::new();
                for item in items {
                    let t = p.text_of(item, line)?;
                    if t.secret {
                        return Err(SECRET_WORD.into());
                    }
                    words.push(match t.parts {
                        Some(parts) => parts,
                        None => t.into_parts()?,
                    });
                }
                unexpanded(&words)?;
                exec(p.command(&words)?)
            }
            Arg::Scalar {
                value: Scalar::Template(_),
                ..
            } => {
                let t = p.arg(&argv, Some(&Ty::strings()), line)?.present()?;
                if t.secret {
                    return Err(SECRET_WORD.into());
                }
                if t.ty != Ty::strings() {
                    return Err("argv needs a nonempty list of strings".into());
                }
                for word in &t.given.element().texts {
                    if let Some(reason) = expanded(word) {
                        return Err(format!("a word of argv is not converted: {reason}"));
                    }
                }
                exec(Value::Expr(t.code))
            }
            _ => return Err("an argv that is not a list is not converted".into()),
        }
    } else {
        let text = text.ok_or_else(|| format!("{module} has no command"))?;
        // The condition and the loop of the task can read a secret.
        p.st.sensitive = false;
        if !shell && executable.is_some() {
            return Err("executable of command is not converted".into());
        }
        let literal = || {
            let text = text.literal_text();
            text.ok_or_else(|| format!("the command of {module} is not a text"))
        };
        if !shell {
            let words = match text.scalar() {
                Some(Scalar::Template(t)) => p.command_words(t, line)?,
                _ => shell_words(&[Part::Text(literal()?.to_owned())])
                    .ok_or("the command has an open quote")?,
            };
            if p.st.sensitive {
                return Err(SECRET_WORD.into());
            }
            if words.is_empty() {
                return Err("the command is empty".into());
            }
            exec(p.command(&words)?)
        } else {
            // sh has neither creates nor removes, exec has both.
            let exact = creates.is_some() || removes.is_some();
            let (parts, raw) = match text.scalar() {
                Some(Scalar::Template(t)) => p.script_parts(t, exact, line)?,
                _ => (vec![Part::Text(literal()?.to_owned())], exact),
            };
            if p.st.sensitive {
                return Err(SECRET_WORD.into());
            }
            let exe = match &executable {
                Some(e) => Some(p.string(e, line)?),
                None => None,
            };
            if raw {
                // The value is a part of the script, as in Ansible.
                let program = exe.unwrap_or_else(|| source::string("/bin/sh"));
                let script = Typed::joined(parts).code;
                Step::new("exec", Some(format!("[{program}, \"-c\", {script}]")))
            } else {
                let mut step = Step::new("sh", None);
                match script(&parts)? {
                    Value::Expr(e) => step.primary = Some(e),
                    value => step.props.push(Prop {
                        key: "script".into(),
                        value,
                    }),
                }
                if let Some(e) = exe {
                    step.prop("shell", e);
                }
                step
            }
        }
    };
    if let Some(dir) = args.get(&["chdir"]) {
        let v = p.path(&dir, line)?;
        step.prop("workdir", v);
    }
    for (key, a) in [("creates", creates), ("removes", removes)] {
        if let Some(a) = a {
            let v = p.plain_path(&a, line)?;
            step.prop(key, v);
        }
    }
    if let Some(s) = stdin {
        let mut value = s
            .literal_text()
            .ok_or("a stdin that is not literal is not converted")?
            .to_owned();
        if newline {
            value.push('\n');
        }
        step.props.push(Prop {
            key: "stdin".into(),
            value: source::text_value(&value),
        });
    }
    Ok(vec![Op::command(step)])
}

const SECRET_WORD: &str = "a secret in a command is not converted: other users of the machine can read it; give it through environment or stdin";

/// `exec` with its command on the line, or below it where it is long.
fn exec(command: Value) -> Step {
    match command {
        Value::Expr(e) => Step::new("exec", Some(e)),
        value => {
            let mut step = Step::new("exec", None);
            step.props.push(Prop {
                key: "cmd".into(),
                value,
            });
            step
        }
    }
}

/// Whether `script` has more than one command: a `;` or a line break between
/// other text. Those in quotes count only inside of `$(...)` and backquotes,
/// where commands stand too.
fn several_commands(script: &str) -> bool {
    // The quotes, parentheses and backquotes around the character.
    let mut around: Vec<char> = Vec::new();
    let mut before = ' ';
    let mut chars = script.trim().chars().peekable();
    while let Some(c) = chars.next() {
        let last = std::mem::replace(&mut before, c);
        match (around.last(), c) {
            (Some('\''), '\'') | (Some('"'), '"') | (Some('('), ')') => {
                around.pop();
            }
            (Some('\''), _) => {}
            (_, '\\') => {
                chars.next();
            }
            (_, '`') => match around.iter().rposition(|a| *a == '`') {
                Some(open) => around.truncate(open),
                None => around.push(c),
            },
            (Some('"'), '(') if last == '$' => around.push(c),
            (Some('"'), _) => {}
            (_, '\'' | '"' | '(') => around.push(c),
            (_, ';' | '\n') => return true,
            // A quote in a comment opens nothing.
            (_, '#') if last.is_whitespace() || last == '(' => {
                while chars.next_if(|c| *c != '\n').is_some() {}
            }
            _ => {}
        }
    }
    false
}

/// Whether the first command of `script` is a `set` that turns on `-e`.
fn stops_at_failure(script: &str) -> bool {
    let first = script
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or_default();
    let command = first.split([';', '&', '|']).next().unwrap_or_default();
    let mut words = command.split_whitespace();
    if words.next() != Some("set") {
        return false;
    }
    // The options end at the first word that is none, and at `--`.
    while let Some(word) = words.next() {
        let Some(letters) = word.strip_prefix('-').filter(|l| !l.starts_with('-')) else {
            return false;
        };
        if letters.contains('e') || letters.contains('o') && words.next() == Some("errexit") {
            return true;
        }
    }
    false
}

/// Places of a script where a shell reads the text of a value as an
/// expression or as a name, and documents, whose insertions `sh` refuses.
const EVALUATED: [&str; 14] = [
    "<<",
    "$((",
    "((",
    "$[",
    "[[",
    "let ",
    "declare ",
    "typeset ",
    "local ",
    "read ",
    "unset ",
    "printf -v",
    "eval ",
    "`",
];

/// The script of `sh`: a string literal, or a block for several lines.
fn script(parts: &[Part]) -> Result<Value, Reason> {
    let mut parts = parts.to_vec();
    if let Some(Part::Text(t)) = parts.first_mut() {
        *t = t.trim_start_matches('\n').to_owned();
    }
    // sh runs a script with -e, and the shell of Ansible without it.
    let text = shown(&parts);
    if several_commands(&text) && !stops_at_failure(&text) {
        parts.insert(0, Part::Text("set +e\n".into()));
        if let [Part::Text(first), Part::Text(second), ..] = parts.as_mut_slice() {
            first.push_str(second);
            parts.remove(1);
        }
    }
    if let [Part::Text(t)] = parts.as_slice() {
        if source::fits_block(t) {
            return Ok(Value::Text(t.clone()));
        }
        let one = t.trim_end_matches('\n');
        if one.contains('\n') || one.chars().any(char::is_control) {
            return Ok(Value::Expr(source::string(one)));
        }
        return Ok(match (one.contains('\''), one.contains(['"', '$', '\\'])) {
            (false, _) => Value::Expr(format!("'{one}'")),
            (true, false) => Value::Expr(source::string(one)),
            (true, true) => Value::Text(one.to_owned()),
        });
    }
    for (i, part) in parts.iter().enumerate() {
        let after = matches!(part, Part::Code(_)) && i > 0;
        if after && matches!(&parts[i - 1], Part::Text(t) if t.ends_with('\\')) {
            return Err("a value after a backslash in a script is not converted".into());
        }
    }
    let texts = parts.iter().any(|p| matches!(p, Part::Code(c) if c.string));
    // A word such as local, and not the end of another one.
    let stands = |word: &str| {
        text.match_indices(word).any(|(at, _)| {
            let inner = |c: char| c.is_ascii_alphanumeric() || "_-./".contains(c);
            !(word.starts_with(char::is_alphabetic) && text[..at].ends_with(inner))
        })
    };
    if let Some(word) = EVALUATED.iter().find(|w| stands(w))
        && (texts || *word == "<<")
    {
        return Err(format!(
            "a value in a script with {} is not converted: a shell can read it as code; give it through environment",
            word.trim()
        ));
    }
    let block = inserted(&parts, |t| t.replace('$', "$$"));
    let one = block.trim_end_matches('\n');
    if one.contains('\n') {
        if !source::fits_block(&block) {
            return Err(
                "a script with values and with spaces at the end of a line is not converted".into(),
            );
        }
        return Ok(Value::Insert(block));
    }
    if one.contains(['"', '\\']) {
        return Ok(Value::Insert(one.to_owned()));
    }
    Ok(Value::Expr(format!("\"{one}\"")))
}

fn user(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let name = required(p, args, &["name", "user"], line)?;
    let mut step = Step::new("user", Some(name));
    if let Some(a) = args.get(&["uid"]) {
        let v = p.optional(&a, &Ty::Int, line, Play::int)?;
        step.prop("uid", v);
    }
    optional_string(p, args, &["group"], "group", &mut step, line)?;
    if let Some(g) = args.get(&["groups"]) {
        let v = p.optional(&g, &Ty::strings(), line, |p, a, line| p.list(a, line, true))?;
        step.prop("groups", v);
    }
    optional_bool(p, args, &["append"], "append", &mut step, line)?;
    if let Some(comment) = args.get(&["comment"]) {
        // An omitted or null comment leaves the account alone. The empty
        // string explicitly clears its description.
        match comment.scalar() {
            Some(Scalar::Null) => {}
            Some(Scalar::Str(_) | Scalar::Template(_)) => {
                let text = p.optional(&comment, &Ty::Str, line, Play::string)?;
                step.prop("description", text);
            }
            _ => return Err("the comment of user must be text".into()),
        }
    }
    optional_string(p, args, &["shell"], "shell", &mut step, line)?;
    if let Some(a) = args.get(&["home"]) {
        let v = p.optional(&a, &Ty::Str, line, Play::path)?;
        step.prop("home", v);
    }
    let system = match args.get(&["system"]) {
        Some(a) => p.boolean(&a, line)?,
        None => "false".into(),
    };
    if system != "false" {
        step.prop("system", system.as_str());
    }
    let words = [("present", "present"), ("absent", "absent")];
    state(p, args, "present", &words, &mut step, line)?;
    // user makes the home directory of every account but a system account.
    let home = opt_bool(p, args, &["create_home", "createhome"], line)?;
    if home == Some(false) && system != "true" {
        return Err("create_home: no is not converted for an account without system: yes".into());
    }
    if step.props.is_empty() && args.finish().is_ok() {
        step.head = p.generated(
            "account.rcl",
            "ensureAccount",
            include_bytes!("account.rcl"),
        )?;
        p.note(
            line,
            "on Alpine, BusyBox may change an existing home: the step stops for a preexisting path without an account or a missing home of an existing account".into(),
        );
    } else {
        p.note(
            line,
            "these account operations use shadow on Alpine: account fields and home permissions can differ from BusyBox".into(),
        );
    }
    if home != Some(false) && system != "false" && step.get("state").is_none() {
        p.note(
            line,
            "Ansible makes the home directory of a system account, and user does not: add a directory step if the account needs it"
                .into(),
        );
    }
    crate::accounts::steps(p, args, step, line)
}

fn group(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let name = required(p, args, &["name"], line)?;
    let mut step = Step::new("user.group", Some(name));
    if let Some(a) = args.get(&["gid"]) {
        let v = p.optional(&a, &Ty::Int, line, Play::int)?;
        step.prop("gid", v);
    }
    optional_bool(p, args, &["system"], "system", &mut step, line)?;
    let words = [("present", "present"), ("absent", "absent")];
    state(p, args, "present", &words, &mut step, line)?;
    p.note(
        line,
        "these group operations use shadow on Alpine: automatic group IDs can differ from BusyBox"
            .into(),
    );
    Ok(vec![Op::host(step)])
}

fn authorized_key(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let user = required(p, args, &["user"], line)?;
    let key = args.get(&["key"]).ok_or("authorized_key needs key")?;
    if let Some(text) = key.literal_text() {
        if text.starts_with("http") {
            return Err("a URL as key is not converted: give the key itself".into());
        }
        if text.trim_end().contains('\n') {
            return Err("several keys in one task are not converted: write a step for each".into());
        }
    }
    let key = match key.scalar() {
        Some(Scalar::Str(s)) => source::string(s.trim_end()),
        _ => p.string(&key, line)?,
    };
    let alias = p.import("std/openssh");
    let mut step = Step::new(&format!("{alias}.authorizedKey"), Some(user));
    step.prop("key", key);
    if let Some(a) = args.get(&["state"]) {
        match a.literal_text() {
            Some("present") => {}
            Some("absent") => step.prop("state", source::string("absent")),
            _ => return Err("the state of authorized_key is not converted".into()),
        }
    }
    if opt_bool(p, args, &["manage_dir"], line)? == Some(false) {
        return Err("manage_dir: no is not converted".into());
    }
    if opt_bool(p, args, &["exclusive"], line)? == Some(true) {
        return Err("exclusive is not converted".into());
    }
    Ok(vec![Op::host(step)])
}

/// `sysctl`: `sysctl.value`.
fn sysctl(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    only_off(p, args, &["ignoreerrors"], line)?;
    let name = args.get(&["name", "key"]).ok_or("sysctl needs name")?;
    let name = p.string(&trimmed(name), line)?;
    let alias = p.import("std/sysctl");
    let mut step = Step::new(&format!("{alias}.value"), Some(name));
    let value = args.get(&["value", "val"]);
    if !removes(args) {
        let value = trimmed(value.ok_or("sysctl needs value")?);
        let word = value.literal_text().map(str::to_ascii_lowercase);
        let value = match word.as_deref() {
            Some("y" | "yes" | "on" | "true" | "t") => Arg::string("1"),
            Some("n" | "no" | "off" | "false" | "f") => Arg::string("0"),
            Some(_) => value,
            None => {
                p.note(
                    line,
                    "sysctl of Ansible writes 1 for a value such as yes and true, and the scenario writes the value as it is".into(),
                );
                value
            }
        };
        step.prop("value", p.string(&value, line)?);
    }
    let words = [("present", "present"), ("absent", "absent")];
    state(p, args, "present", &words, &mut step, line)?;
    let mut on = |names: &[&str], default: bool| match args.get(names) {
        Some(a) if a.literal_text().is_none() => p.condition(&a, line),
        Some(a) => literal_bool(p, &a, names[0], line).map(Typed::bool),
        None => Ok(Typed::bool(default)),
    };
    // Either of them brings the value into the kernel.
    let apply = either(on(&["sysctl_set"], false)?, on(&["reload"], true)?);
    if apply.constant() != Some(true) {
        step.prop("apply", apply.code);
    }
    let file = match args.get(&["sysctl_file"]) {
        Some(a) => p.path(&a, line)?,
        None => source::string("/etc/sysctl.conf"),
    };
    step.prop("path", file);
    Ok(vec![Op::host(step)])
}

/// A text without the white space around it.
fn trimmed(a: Arg) -> Arg {
    match &a {
        Arg::Scalar { raw, .. } if raw.trim() != raw => a.reshaped(|raw| raw.trim().to_owned()),
        _ => a,
    }
}

/// Unpacks an archive and gives a mode to all that it holds.
const UNPACK: &str = r#"tar -xf "$1" -C "$2" && tar -tf "$1" | while IFS= read -r f; do [ -L "$2/$f" ] || chmod "$3" "$2/$f" || exit 1; done"#;

/// `unarchive` of an archive that the machine has: `archive.extract`.
fn unarchive(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let remote = opt_bool(p, args, &["remote_src"], line)?;
    let copy = opt_bool(p, args, &["copy"], line)?;
    if remote != Some(true) && copy != Some(false) {
        return Err("unarchive is converted only with remote_src: yes: a file of the playbook has to be on the machine first".into());
    }
    args.ignore(&["list_files", "decrypt", "validate_certs", "io_buffer_size"]);
    let src = args.get(&["src"]).ok_or("unarchive needs src")?;
    let text = src.raw().ok_or("unarchive needs one src")?.trim();
    if text.contains("://") {
        return Err("a URL as src of unarchive is not converted: write get_url before it".into());
    }
    let format = archive_format(text)?;
    let from = p.path(&src, line)?;
    let dest = args.get(&["dest"]).ok_or("unarchive needs dest")?;
    let below = dest
        .raw()
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_owned();
    let to = if below.is_empty() {
        p.path(&dest, line)?
    } else {
        p.path(&Arg::string(&below), line)?
    };
    let creates = args.get(&["creates"]);
    if let Some(a) = args.get(&["mode"]) {
        return unpack_with_mode(p, &a, creates.as_ref(), format, from, to, line);
    }

    let alias = p.import("std/archive");
    let mut step = Step::new(&format!("{alias}.extract"), Some(from));
    step.prop("to", to);
    // The operation takes only a path that the archive brings, and Ansible
    // any path.
    let mut before = None;
    if let Some(a) = &creates {
        let path = p.path(a, line)?;
        let inside = a
            .raw()
            .and_then(|c| c.strip_prefix(&below))
            .is_some_and(|c| {
                c.len() > 1 && c.starts_with('/') && !c.ends_with('/') && !c.contains("/.")
            });
        if inside {
            step.prop("creates", path);
        } else {
            let (first, none, _) = look(p, &path);
            before = Some((first, none));
        }
    }
    if let Some(a) = args.get(&["extra_opts"])
        && let Some(strip) = strip(&a)?
    {
        step.prop("strip", strip.to_string());
    }
    match format {
        Format::Tar | Format::Zip => {}
        Format::OtherZip => step.prop("format", source::string("zip")),
        Format::Unknown => p.note(
            line,
            "the name of the archive has to say its format, as in .tar.gz or .zip: Ansible tries the programs one after the other".into(),
        ),
    }
    let owned = args.has(&["owner", "group"]);
    optional_string(p, args, &["owner"], "owner", &mut step, line)?;
    optional_string(p, args, &["group"], "group", &mut step, line)?;
    if !owned && matches!(format, Format::Tar | Format::Unknown) {
        p.note(
            line,
            "the files belong to the user of the step: Ansible as root keeps the owners that a tar archive names".into(),
        );
    }
    let step = Op::host(step);
    Ok(match before {
        None => vec![step],
        Some((first, none)) => vec![
            first,
            Op {
                when: Some(none),
                counts: true,
                ..step
            },
        ],
    })
}

/// What the name of an archive says about its format.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    /// A tar, also a compressed one.
    Tar,
    /// A zip.
    Zip,
    /// A zip whose name `archive.extract` does not know.
    OtherZip,
    /// A variable has the end of the name.
    Unknown,
}

fn archive_format(name: &str) -> Result<Format, Reason> {
    let name = name.to_lowercase();
    let tar = [".tar", ".tgz", ".tbz", ".tbz2", ".txz", ".tzst"];
    let packed = name
        .rsplit_once(".tar.")
        .is_some_and(|(_, end)| !end.is_empty() && end.bytes().all(|b| b.is_ascii_alphanumeric()));
    if packed || tar.iter().any(|end| name.ends_with(end)) {
        Ok(Format::Tar)
    } else if name.ends_with(".zip") {
        Ok(Format::Zip)
    } else if [".jar", ".war", ".ear"]
        .iter()
        .any(|end| name.ends_with(end))
    {
        Ok(Format::OtherZip)
    } else if name.ends_with("}}") {
        Ok(Format::Unknown)
    } else {
        Err("unarchive is converted only for a src with the name of a tar or a zip archive, such as .tar.gz".into())
    }
}

/// The number of directories that `extra_opts` leaves out. Any other option
/// is one of a program.
fn strip(options: &Arg) -> Result<Option<u32>, Reason> {
    let one = std::slice::from_ref(options);
    let list = match options {
        Arg::List(items) => items.as_slice(),
        _ => one,
    };
    let mut words = Vec::new();
    for item in list {
        let text = item
            .literal_text()
            .ok_or("extra_opts of unarchive is converted only if it is literal")?;
        words.extend(plain_words(text).ok_or("extra_opts of unarchive has an open quote")?);
    }
    let mut strip = None;
    let mut words = words.into_iter();
    while let Some(word) = words.next() {
        let (name, value) = match word.split_once('=') {
            Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
            None => (word, None),
        };
        // GNU tar takes the start of a long option for the option.
        if name.len() < "--strip".len() || !"--strip-components".starts_with(&name) {
            return Err(format!(
                "the option {name} in extra_opts of unarchive is not converted"
            ));
        }
        let value = value.or_else(|| words.next()).unwrap_or_default();
        let count = value
            .parse()
            .map_err(|_| "the number of --strip-components is not converted".to_owned())?;
        strip = Some(count);
    }
    Ok(strip.filter(|n| *n > 0))
}

/// `unarchive` with `mode`, which holds for all files of the archive. The
/// operation of the package keeps the modes of the archive, so `tar` and
/// `chmod` do it.
fn unpack_with_mode(
    p: &mut Play<'_>,
    mode: &Arg,
    creates: Option<&Arg>,
    format: Format,
    from: String,
    to: String,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let (Some(creates), Format::Tar) = (creates, format) else {
        return Err(
            "mode of unarchive is converted only for a tar archive, and with creates".into(),
        );
    };
    let mode = p.mode(mode, line)?;
    let digits = mode
        .strip_prefix("0o")
        .ok_or("a computed mode of unarchive is not converted")?;
    let mut words: Vec<_> = ["sh", "-c", UNPACK, "sh"].map(source::string).into();
    words.extend([from, to, source::string(digits)]);
    let mut step = Step::new("exec", Some(format!("[{}]", words.join(", "))));
    step.prop("creates", p.path(creates, line)?);
    Ok(vec![Op::command(step)])
}

/// `timezone`: `system.timeZone`.
fn timezone(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    if args.has(&["hwclock", "rtc"]) {
        return Err("hwclock of timezone is not converted".into());
    }
    let name = required(p, args, &["name"], line)?;
    let alias = p.import("std/system");
    let step = Step::new(&format!("{alias}.timeZone"), Some(name));
    Ok(vec![Op::host(step)])
}

/// `hostname`: `system.hostName`, which writes the file and the kernel itself,
/// so it needs no strategy.
fn hostname(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    args.ignore(&["use"]);
    let name = required(p, args, &["name"], line)?;
    p.note(
        line,
        "the facts of the machine keep the old host name for the rest of the run".into(),
    );
    let alias = p.import("std/system");
    let step = Step::new(&format!("{alias}.hostName"), Some(name));
    Ok(vec![Op::host(step)])
}

/// `cron`: `cron.job`, which finds the entries of Ansible by their comment
/// line.
fn cron(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    if opt_bool(p, args, &["env"], line)? == Some(true) {
        return Err("a variable of a table of cron is not converted".into());
    }
    if opt_bool(p, args, &["disabled"], line)? == Some(true) {
        return Err("a job that is disabled is not converted".into());
    }
    if opt_bool(p, args, &["backup"], line)? == Some(true) {
        return Err("backup of cron is not converted".into());
    }
    if let Some(a) = args.get(&["cron_file"])
        && p.left_out(&a, &Ty::Str, line)?
            .is_none_or(|t| t.code != "null")
    {
        return Err(
            "cron_file is not converted: write the file in /etc/cron.d with a step file".into(),
        );
    }
    let name = required(p, args, &["name"], line)?;
    let alias = p.import("std/cron");
    let mut step = Step::new(&format!("{alias}.job"), Some(name));
    let words = [("present", "present"), ("absent", "absent")];
    state(p, args, "present", &words, &mut step, line)?;
    let removes = removes(args);
    let mut fields = Vec::new();
    for names in [
        ["minute", ""],
        ["hour", ""],
        ["day", "dom"],
        ["month", ""],
        ["weekday", "dow"],
    ] {
        if !fields.is_empty() {
            fields.push(Part::Text(" ".into()));
        }
        fields.append(&mut p.parts_or(args.get(&names).as_ref(), "*", line)?);
    }
    let fields = Typed::joined(fields);
    let schedule = match args.get(&["special_time"]) {
        None => fields.code,
        Some(a) => match p.left_out(&a, &Ty::Str, line)? {
            // No element of the loop has the field.
            Some(t) if t.code == "null" => fields.code,
            Some(t) => {
                let word =
                    Typed::joined([vec![Part::Text("@".into())], t.clone().there()].concat());
                format!(
                    "{} if {} has value else {}",
                    word.code,
                    t.at(level::SUM),
                    fields.code
                )
            }
            None => {
                let word = p.open_text(&a, line)?.into_parts()?;
                Typed::joined([vec![Part::Text("@".into())], word].concat()).code
            }
        },
    };
    let job = args.get(&["job", "value"]);
    if !removes {
        step.prop("schedule", schedule);
        let job = match job.ok_or("cron needs job")? {
            a @ Arg::Scalar { .. } => a.reshaped(|raw| raw.trim_matches(['\r', '\n']).to_owned()),
            _ => return Err("the job of cron is no text".into()),
        };
        step.prop("command", p.string(&job, line)?);
    }
    optional_string(p, args, &["user"], "user", &mut step, line)?;
    step.prop("marker", source::string("#Ansible: "));
    Ok(vec![Op::host(step)])
}

/// `ini_file`: `ini.option`, or `ini.section` for a task without an option.
fn ini_file(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    only_off(p, args, &["backup"], line)?;
    if opt_bool(p, args, &["exclusive"], line)? == Some(false) {
        return Err("exclusive: no of ini_file is not converted".into());
    }
    if args.has(&["values", "section_has_values"]) {
        return Err("values and section_has_values of ini_file are not converted".into());
    }
    // ini.option compares without the white space around the `=`, and never
    // takes the place of a line that is commented out.
    args.ignore(&["ignore_spaces", "modify_inactive_option"]);
    let given = |a: &Arg| !matches!(a.scalar(), Some(Scalar::Null)) && a.raw() != Some("");
    let path = required_path(p, args, &["path", "dest"], line)?;
    let section = args.get(&["section"]).filter(given);
    let option = args.get(&["option"]).filter(given);
    let value = args.get(&["value"]);
    let alone = opt_bool(p, args, &["allow_no_value"], line)? == Some(true);
    let dense = opt_bool(p, args, &["no_extra_spaces"], line)? == Some(true);
    let removes = removes(args);
    let value = value.filter(|v| !matches!(v.scalar(), Some(Scalar::Null)));
    if value.is_none() && !alone && !removes {
        return Err("ini_file needs value, or allow_no_value: yes".into());
    }
    let alias = p.import("std/ini");
    let word = if option.is_some() {
        "option"
    } else {
        "section"
    };
    let mut step = Step::new(&format!("{alias}.{word}"), Some(path));
    if let Some(option) = option {
        if let Some(section) = section {
            step.prop(
                "section",
                p.optional(&section, &Ty::Str, line, Play::string)?,
            );
        }
        step.prop("name", p.string(&option, line)?);
        if let Some(value) = value.filter(|_| !removes) {
            if value.literal_text().is_some_and(|t| t.contains('\n')) {
                return Err("a value of ini_file with a line break is not converted".into());
            }
            let value = trimmed(value);
            let code = if alone {
                p.optional(&value, &Ty::Str, line, Play::string)?
            } else {
                p.string(&value, line)?
            };
            step.prop("value", code);
        }
        if dense && !removes {
            step.prop("separator", source::string("="));
        }
    } else {
        if value.is_some_and(|v| given(&v)) {
            return Err("ini_file with a value needs option".into());
        }
        let section = section.ok_or("ini_file needs section or option")?;
        step.prop("name", p.string(&section, line)?);
    }
    let words = [("present", "present"), ("absent", "absent")];
    state(p, args, "present", &words, &mut step, line)?;
    let create = match args.get(&["create"]) {
        Some(a) => p.optional(&a, &Ty::Bool, line, Play::boolean)?,
        None => "true".into(),
    };
    if !removes && create != "false" {
        step.prop("create", create);
    }
    attributes(p, args, &mut step, line)?;
    Ok(vec![Op::host(step)])
}

/// `git`: `git.checkout`.
fn git(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let off = ["bare", "track_submodules", "verify_commit", "single_branch"];
    only_off(p, args, &off, line)?;
    if opt_bool(p, args, &["clone"], line)? == Some(false) {
        return Err("clone: no of git is not converted".into());
    }
    if let Some(a) = args.get(&["remote"])
        && a.literal_text() != Some("origin")
    {
        return Err("another remote of git than origin is not converted".into());
    }
    let url = required(p, args, &["repo", "name"], line)?;
    let to = required_path(p, args, &["dest"], line)?;
    let alias = p.import("std/git");
    let mut step = Step::new(&format!("{alias}.checkout"), Some(url));
    step.prop("to", to);
    match args.get(&["version"]) {
        None => {}
        Some(a) if a.literal_text() == Some("HEAD") => {}
        Some(a) if a.literal_text().is_some_and(|t| t.starts_with("refs/")) => {
            return Err("a version of git that starts with refs/ is not converted: name the branch or the tag".into());
        }
        Some(a) => step.prop("ref", p.string(&a, line)?),
    }
    optional_bool(p, args, &["update"], "update", &mut step, line)?;
    optional_bool(p, args, &["force"], "force", &mut step, line)?;
    if let Some(a) = args.get(&["depth"]) {
        step.prop("depth", p.optional(&a, &Ty::Int, line, Play::int)?);
    }
    optional_bool(p, args, &["recursive"], "submodules", &mut step, line)?;
    if let Some(a) = args.get(&["key_file"]) {
        step.prop("identityFile", p.path(&a, line)?);
    }
    if opt_bool(p, args, &["accept_hostkey"], line)? == Some(true) {
        p.note(
            line,
            "accept_hostkey also accepts a key that has changed, and the step only one of a new host".into(),
        );
        args.ignore(&["accept_newhostkey"]);
        step.prop("acceptNewHostKey", "true");
    } else {
        let names = ["accept_newhostkey"];
        optional_bool(p, args, &names, "acceptNewHostKey", &mut step, line)?;
    }
    Ok(vec![Op::host(step)])
}

/// `mount` of swap space, which has no directory: its line in the table.
fn swap_line(
    p: &mut Play<'_>,
    args: &mut Args,
    path: &Arg,
    present: bool,
    apply: bool,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    if present && apply {
        return Err("mount of swap space is converted only with state: present or absent".into());
    }
    let mut text = |name: &str, default: Option<&str>| {
        let a = args.get(&[name]);
        // The parts become one line, and there these braces would insert
        // something.
        if a.as_ref()
            .and_then(Arg::literal_text)
            .is_some_and(|text| ["{{", "{%", "{#"].iter().any(|m| text.contains(m)))
        {
            return Err(format!("braces in {name} of swap space are not converted"));
        }
        let text = a.as_ref().map_or(default, Arg::raw).map(str::trim);
        let text = text.filter(|t| !t.is_empty());
        let text = text.ok_or_else(|| format!("mount of swap space needs {name}"))?;
        Ok::<_, Reason>(text.to_owned())
    };
    let src = text("src", None)?;
    let kind = text("fstype", (!present).then_some("swap"))?;
    let [opts, dump, pass] = [("opts", "defaults"), ("dump", "0"), ("passno", "0")]
        .map(|(name, default)| text(name, Some(default)));
    if kind != "swap" {
        return Err("mount without a directory is converted only for swap space".into());
    }
    let table = match args.get(&["fstab"]) {
        Some(a) => p.path(&a, line)?,
        None => source::string("/etc/fstab"),
    };
    let mut step = Step::new("file.line", Some(table));
    let word = Arg::string(&src);
    let pattern = if word.literal_text().is_some() {
        source::string(&format!("^\\s*{}\\s+\\S+\\s+swap\\s", escape_regex(&src)))
    } else {
        let code = p.string(&word, line)?;
        format!("\"^\\\\s*$(regex.escape({code}))\\\\s+\\\\S+\\\\s+swap\\\\s\"")
    };
    if present {
        let path = path.literal_text().unwrap_or("none");
        let text = format!("{src} {path} swap {} {} {}", opts?, dump?, pass?);
        step.prop("line", p.string(&Arg::string(&text), line)?);
        step.prop("pattern", pattern);
        step.prop("create", "true");
    } else {
        // The pattern alone says which line goes.
        step.prop("line", source::string(""));
        step.prop("pattern", pattern);
        step.prop("state", source::string("absent"));
    }
    Ok(vec![Op::host(step)])
}

/// `mount`: `mount.point`.
fn mount(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    only_off(p, args, &["backup"], line)?;
    if opt_bool(p, args, &["boot"], line)? == Some(false) {
        return Err("boot: no of mount is not converted: write noauto into opts".into());
    }
    if opt_bool(p, args, &["opts_no_log"], line)? == Some(true) {
        return Err(
            "opts_no_log of mount is not converted: write no_log: true for the task".into(),
        );
    }
    let state = args.get(&["state"]).ok_or("mount needs state")?;
    let (present, apply) = match state.literal_text() {
        Some("mounted") => (true, true),
        Some("present") => (true, false),
        Some("absent") => (false, true),
        Some("absent_from_fstab") => (false, false),
        Some(other) => return Err(format!("the state {other} of mount is not converted")),
        None => return Err("a state of mount that a variable decides is not converted".into()),
    };
    let path = args.get(&["path", "name"]).ok_or("mount needs path")?;
    let path = match path.literal_text() {
        Some(text) if text.len() > 1 && text.ends_with('/') => {
            path.reshaped(|raw| raw.trim_end_matches('/').to_owned())
        }
        _ => path,
    };
    if matches!(path.literal_text(), Some("none" | "swap")) {
        return swap_line(p, args, &path, present, apply, line);
    }
    let path = p.path(&path, line)?;
    let alias = p.import("std/mount");
    let mut step = Step::new(&format!("{alias}.point"), Some(path));
    if present {
        step.prop("source", required(p, args, &["src"], line)?);
        step.prop("type", required(p, args, &["fstype"], line)?);
        match args.get(&["opts"]) {
            None => {}
            Some(a) => match a.literal_text() {
                Some("defaults") => {}
                Some(text) => {
                    let words: Vec<_> = text.split(',').map(source::string).collect();
                    step.prop("options", format!("[{}]", words.join(", ")));
                }
                None => {
                    let text = p.string(&a, line)?;
                    step.prop("options", format!("split({text}, \",\")"));
                }
            },
        }
        for (name, key) in [("dump", "dump"), ("passno", "pass")] {
            if let Some(a) = args.get(&[name]) {
                step.prop(key, p.optional(&a, &Ty::Int, line, Play::int)?);
            }
        }
    } else {
        args.ignore(&["src", "fstype", "opts", "dump", "passno"]);
        step.prop("state", source::string("absent"));
    }
    if !apply {
        step.prop("apply", "false");
    } else if !present {
        p.note(
            line,
            "Ansible also removes the empty directory of the mount, and the step leaves it".into(),
        );
    }
    if let Some(a) = args.get(&["fstab"]) {
        step.prop("table", p.path(&a, line)?);
    }
    Ok(vec![Op::host(step)])
}

/// `assert`: a step `fail` with the opposite condition. A text of the task
/// stands for all conditions, and without one each condition has a step that
/// names it. A condition that the types and the values of the scenario make
/// true needs no step.
fn assert(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let that = args.get(&["that"]).ok_or("assert needs that")?;
    let text = args.get(&["fail_msg", "msg"]);
    if args.has(&["success_msg"]) {
        p.note(line, "the success_msg of the assertion is left out".into());
    }
    args.ignore(&["quiet", "success_msg"]);
    let conditions = match that {
        Arg::List(items) => items,
        one => vec![one],
    };
    if conditions.is_empty() {
        return Err("assert without a condition is not converted".into());
    }
    let mut known = Vec::new();
    let mut left = Vec::new();
    let mut wrong: Vec<(String, Typed)> = Vec::new();
    for c in &conditions {
        let Arg::Scalar { raw, .. } = c else {
            return Err(
                "a condition of assert that is a list or a mapping is not converted".into(),
            );
        };
        let shown = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        p.st.asserting = true;
        let holds = p.under(&known, |p| p.cond(c, line));
        p.st.asserting = false;
        let holds = holds?;
        if holds.constant() == Some(true) {
            left.push(shown);
            continue;
        }
        known.extend_from_slice(&holds.yes);
        wrong.push((shown, holds.negated()));
    }
    if !left.is_empty() {
        p.note(
            line,
            format!(
                "left out of the assertion, because the types and the values of the scenario decide it: {}",
                left.join("; ")
            ),
        );
    }
    let steps = match text {
        Some(text) => {
            let Some(when) = wrong.into_iter().map(|(_, w)| w).reduce(either) else {
                return Ok(Vec::new());
            };
            if matches!(text, Arg::List(_)) {
                return Err("a list in fail_msg is not converted: write one text".into());
            }
            vec![(
                public(p.assertion_message(&text, line)?, "a message")?,
                when,
            )]
        }
        None => wrong
            .into_iter()
            .map(|(shown, when)| (source::string(&format!("Assertion failed: {shown}")), when))
            .collect(),
    };
    Ok(steps
        .into_iter()
        .map(|(text, when)| Op {
            when: Some(when),
            changed: None,
            ..Op::plain(Step::new("fail", Some(text)))
        })
        .collect())
}

fn debug(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    if let Some(v) = args.get(&["verbosity"])
        && v.scalar() != Some(&Scalar::Int(0))
    {
        return Err("debug with verbosity is not converted".into());
    }
    let text = match (args.get(&["msg"]), args.get(&["var"])) {
        (Some(_), Some(_)) => return Err("debug with msg and var is not converted".into()),
        (Some(Arg::List(items)), None) => {
            let mut parts = Vec::new();
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    parts.push(Part::Text("\n".into()));
                }
                let t = p.text_of(item, line)?;
                public(t.clone(), "a message")?;
                parts.extend(t.into_parts()?);
            }
            Typed::joined(parts).code
        }
        (Some(m), None) => {
            let t = match m.scalar() {
                Some(Scalar::Template(_)) => {
                    p.system_text(line, |p| p.arg(&m, Some(&Ty::Str), line))?
                }
                _ => p.text_of(&m, line)?,
            };
            public(printed(p, t)?, "a message")?
        }
        (None, Some(v)) => {
            let name = v
                .literal_text()
                .ok_or("a var that is not literal is not converted")?
                .to_owned();
            let e = jinja::parse(&name)
                .map_err(|e| format!("the expression {name:?} is not converted: {e}"))?;
            let t = p.system_text(line, |p| p.expr(&e, None, line))?;
            let t = printed(p, t)?;
            public(t.clone(), "a message")?;
            let mut parts = vec![Part::Text(format!("{name}: "))];
            parts.extend(t.into_parts()?);
            Typed::joined(parts).code
        }
        (None, None) => source::string("Hello world!"),
    };
    Ok(vec![Op::plain(Step::new("message", Some(text)))])
}

/// The text of a value in a message: the output of a command, and JSON for a
/// list or a mapping.
fn printed(p: &Play<'_>, t: Typed) -> Result<Typed, Reason> {
    let secret = t.secret || p.st.protected.contains(&t.code) || p.st.private.contains(&t.code);
    let t = match &t.ty {
        Ty::Result(crate::typed::Kind::Process) => {
            let done = t.absent == crate::typed::Absent::Never;
            let code = format!("{}.text{}", t.code, if done { "" } else { " ?? \"\"" });
            let level = if done {
                crate::typed::level::ATOM
            } else {
                crate::typed::level::ELSE
            };
            Typed::new(code, Ty::Str, level)
        }
        Ty::List(_) | Ty::Record(_) | Ty::Map(_) => {
            let t = t.present()?;
            Typed::new(
                format!("json({})", t.code),
                Ty::Str,
                crate::typed::level::ATOM,
            )
        }
        _ => t,
    };
    Ok(Typed {
        secret,
        ..Typed::joined(t.into_parts()?)
    })
}

fn pause(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    if args.has(&["prompt"]) {
        return Err("pause with a prompt is not converted".into());
    }
    let (amount, unit) = match (args.get(&["seconds"]), args.get(&["minutes"])) {
        (Some(s), None) => (s, "s"),
        (None, Some(m)) => (m, "m"),
        _ => return Err("pause needs seconds or minutes".into()),
    };
    let n = p.int(&amount, line)?;
    if !n.bytes().all(|b| b.is_ascii_digit()) {
        return Err("a pause that a variable decides is not converted".into());
    }
    args.ignore(&["echo"]);
    Ok(vec![Op::plain(Step::new(
        "sleep",
        Some(format!("{n}{unit}")),
    ))])
}

/// `wait_for`: `net.check` for a port, `fs.stat` for a path, and `sleep`
/// without both. Ansible tries again until its timeout, and here the policies
/// of the step do that.
fn wait_for(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let mut number = |name: &'static str, default: i64| match args.get(&[name]) {
        None => Ok(default),
        Some(a) => {
            // A number of the form key=value is a text.
            let number = match a.scalar() {
                Some(Scalar::Int(n)) => Some(*n),
                _ => a.literal_text().and_then(|text| text.parse().ok()),
            };
            number.filter(|n| *n >= 0).ok_or_else(|| {
                format!("{name} of wait_for that is not a literal number is not converted")
            })
        }
    };
    let timeout = number("timeout", 300)?;
    let before = number("delay", 0)?;
    let between = number("sleep", 1)?;
    let connect = number("connect_timeout", 5)?;
    let state = match args.get(&["state"]).as_ref().map(Arg::literal_text) {
        None | Some(Some("started" | "present")) => true,
        Some(Some("absent" | "stopped")) => false,
        Some(Some(other)) => return Err(format!("the state {other} of wait_for is not converted")),
        Some(None) => return Err("a computed state of wait_for is not converted".into()),
    };
    let pause = |seconds: i64| Op::plain(Step::new("sleep", Some(format!("{seconds}s"))));
    let host = args.get(&["host"]);
    let (port, path) = (args.get(&["port"]), args.get(&["path"]));
    if args.has(&["msg"]) {
        args.ignore(&["msg"]);
        p.note(
            line,
            "msg of wait_for is left out: the failure has a message of its own".into(),
        );
    }
    let (step, failed) = match (port, path) {
        (None, None) => return Ok(vec![pause(before.saturating_add(timeout))]),
        (Some(_), Some(_)) => return Err("wait_for takes a port or a path".into()),
        (Some(_), None) if !state => {
            return Err("a wait until a port is closed is not converted".into());
        }
        (Some(port), None) => {
            let host = host.unwrap_or_else(|| Arg::string("127.0.0.1"));
            let mut step = Step::new("net.check", Some(p.string(&host, line)?));
            step.prop("port", p.int(&port, line)?);
            step.prop("connectTimeout", format!("{}s", connect.max(1)));
            (step, None)
        }
        (None, Some(path)) => {
            let failed = if state {
                "result.output is null"
            } else {
                "result.output has value"
            };
            (
                Step::new("fs.stat", Some(p.path(&path, line)?)),
                Some(failed),
            )
        }
    };
    // The time of Ansible begins before the delay.
    if between == 0 {
        p.note(
            line,
            "sleep: 0 of wait_for becomes a pause of one second between two attempts".into(),
        );
    }
    let between = between.max(1);
    let timeout = timeout - before;
    if timeout <= 0 {
        return Err("a wait_for whose timeout is over before it looks for the first time is not converted: it always fails".into());
    }
    let attempts = timeout.saturating_add(between - 1) / between;
    let mut policy = vec![
        Prop::expr("attempts", attempts.to_string()),
        Prop::expr("delay", format!("{between}s")),
        Prop::expr("timeout", format!("{timeout}s")),
    ];
    policy.extend(failed.map(|f| Prop::expr("failedWhen", f)));
    let wait = Op {
        policy,
        ..Op::host(step)
    };
    Ok(if before > 0 {
        // With a loop, Ansible waits before each item.
        let first = Op {
            looks: true,
            ..pause(before)
        };
        vec![first, wait]
    } else {
        vec![wait]
    })
}

/// The words of a text. An insertion belongs to the word that has it.
pub(crate) fn words_of(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let (mut depth, mut start) = (0, None);
    for (at, c) in text.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if c.is_whitespace() && depth <= 0 {
            words.extend(start.take().map(|s: usize| &text[s..at]));
        } else {
            start.get_or_insert(at);
        }
    }
    words.extend(start.map(|s| &text[s..]));
    words
}

/// The parts of a line of sources.list: `deb [options] url suite parts`, each
/// as the playbook writes it.
fn deb_line(line: &str) -> Result<(String, String, Vec<String>, Option<String>), Reason> {
    let rest = line
        .trim()
        .strip_prefix("deb ")
        .ok_or_else(|| format!("the repository {line:?} is not converted"))?;
    let mut rest = rest.trim();
    let mut arch = None;
    if let Some(after) = rest.strip_prefix('[') {
        let (options, tail) = after
            .split_once(']')
            .ok_or("the options of the repository are not closed")?;
        for option in words_of(options) {
            match option.split_once('=') {
                Some(("arch", a)) if !a.contains(',') => arch = Some(a.to_owned()),
                _ => {
                    return Err(format!(
                        "the option {option} of the repository is not converted"
                    ));
                }
            }
        }
        rest = tail.trim();
    }
    let mut words = words_of(rest).into_iter();
    let url = words.next().ok_or("the repository has no URL")?.to_owned();
    let suite = words
        .next()
        .ok_or("the repository has no suite")?
        .to_owned();
    let components: Vec<String> = words.map(str::to_owned).collect();
    Ok((url, suite, components, arch))
}

/// The name of the file of a repository: the letters and digits of its URL
/// without the scheme and the user, as in Ansible, and of its suite, its
/// components and its architecture.
fn repository_name(words: &[&str]) -> String {
    let all = words.join(" ");
    let address = all.split_once("://").map_or(all.as_str(), |(_, rest)| rest);
    let host = address.find(['/', ' ']).unwrap_or(address.len());
    let start = address[..host].rfind('@').map_or(0, |at| at + 1);
    let parts = address[start..].split(|c: char| !c.is_ascii_alphanumeric());
    parts
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

/// Whether the playbook shows the parts of the line, which can have
/// insertions but no statements.
fn is_plain_line(raw: &str) -> bool {
    raw.trim().starts_with("deb ") && !raw.contains("{%") && !raw.contains("{#")
}

fn apt_repository(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let repo = args.get(&["repo"]).ok_or("apt_repository needs repo")?;
    let original = repo;
    let computed = original.literal_text().is_none();
    let repo = match &original {
        Arg::Scalar { raw, .. } if !computed || is_plain_line(raw) => raw.trim().to_owned(),
        _ => return Err("a repo that a variable gives is not converted".into()),
    };
    if computed && p.task_loops() {
        return Err("a repo that is not literal is not converted in a loop".into());
    }
    if repo.contains("signed-by=") {
        return crate::apt_source::repository(p, args, &original, &repo, line);
    }
    if let Some(a) = args.get(&["state"])
        && a.literal_text() != Some("present")
    {
        return Err("apt_repository with a state other than present is not converted".into());
    }
    let (url, suite, components, arch) = deb_line(&repo)?;
    let alias = p.import("std/apt");
    let mut part = |text: &str| p.string(&Arg::string(text), line);
    let (url_code, suite_code) = (part(&url)?, part(&suite)?);
    let parts = components.iter().map(|c| part(c));
    let parts: Vec<String> = parts.collect::<Result<_, _>>()?;
    let arch_code = arch.as_deref().map(part).transpose()?;
    let mut step = Step::new(&format!("{alias}.repository"), Some(url_code));
    if args.has(&["filename"]) {
        if let Some(name) = args.get(&["filename"]).as_ref().and_then(Arg::literal_text)
            && p.project.repository(name, &repo)
        {
            p.note(line, format!("another task writes the repository file {name} too: the file has one repository, and Ansible adds a second one to it"));
        }
        optional_string(p, args, &["filename"], "name", &mut step, line)?;
    } else {
        // The host is not enough: it can have several repositories.
        let words: Vec<&str> = [url.as_str(), suite.as_str()]
            .into_iter()
            .chain(components.iter().map(String::as_str))
            .chain(arch.as_deref())
            .collect();
        // Two repositories can give the same name, and the second one would
        // replace the first.
        let base = repository_name(&words);
        let mut name = base.clone();
        let mut n = 1;
        while p.project.repository(&name, &repo) {
            n += 1;
            name = format!("{base}_{n}");
        }
        step.prop("name", source::string(&name));
    }
    step.prop("suite", suite_code);
    if components != ["main"] {
        step.prop("components", format!("[{}]", parts.join(", ")));
    }
    if let Some(a) = arch_code {
        step.prop("arch", a);
    }
    if opt_bool(p, args, &["update_cache", "update-cache"], line)? != Some(false) {
        p.st.stale_index = true;
    }
    Ok(vec![Op::host(step)])
}

fn yum_repository(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let name = required(p, args, &["name"], line)?;
    let alias = p.import("std/yum");
    let mut step = Step::new(&format!("{alias}.repository"), Some(name));
    let baseurl = match args
        .get(&["baseurl"])
        .ok_or("yum_repository needs baseurl")?
    {
        Arg::List(items) if items.len() == 1 => items[0].clone(),
        Arg::List(_) => return Err("more than one baseurl is not converted".into()),
        a => a,
    };
    let v = p.string(&baseurl, line)?;
    step.prop("baseurl", v);
    optional_string(p, args, &["description"], "description", &mut step, line)?;
    optional_string(p, args, &["gpgkey"], "gpgkey", &mut step, line)?;
    optional_bool(p, args, &["gpgcheck"], "gpgcheck", &mut step, line)?;
    optional_bool(p, args, &["enabled"], "enabled", &mut step, line)?;
    if let Some(a) = args.get(&["state"])
        && a.literal_text() != Some("present")
    {
        return Err("yum_repository with a state other than present is not converted".into());
    }
    Ok(vec![Op::host(step)])
}

/// The last part of the path of a URL, which can have insertions.
fn file_of_url(url: &Arg) -> Option<String> {
    let Arg::Scalar { raw, .. } = url else {
        return None;
    };
    let (mut depth, mut start, mut end) = (0, None, raw.len());
    for (at, c) in raw.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            '/' if depth == 0 => start = Some(at + 1),
            '?' | '#' if depth == 0 => {
                end = at;
                break;
            }
            _ => {}
        }
    }
    let name = raw.get(start?..end)?.trim();
    // An insertion alone can hold a slash.
    let plain = !name.is_empty() && !(name.starts_with("{{") && name.ends_with("}}"));
    // The host is no file.
    let path = raw
        .split_once("://")
        .is_none_or(|(_, rest)| rest.contains('/'));
    (plain && path).then(|| name.to_owned())
}

/// A direct field of the current loop item. Plain words alone would not
/// prove that every possible value is in the permission or checksum set.
fn download_field(
    p: &mut Play<'_>,
    value: &Arg,
    prefix: &str,
    line: usize,
) -> Result<Option<Typed>, Reason> {
    let Some((name, _)) = &p.st.item else {
        return Ok(None);
    };
    let Some(Scalar::Template(template)) = value.scalar() else {
        return Ok(None);
    };
    let Some(text) = template.strip_prefix(prefix) else {
        return Ok(None);
    };
    let Ok(pieces) = jinja::pieces(text) else {
        return Ok(None);
    };
    let [jinja::Piece::Insert(e @ jinja::Expr::Attr(base, _))] = pieces.as_slice() else {
        return Ok(None);
    };
    if !matches!(base.as_ref(), jinja::Expr::Name(n) if n==name) {
        return Ok(None);
    }
    let field = p.expr(e, None, line)?.present()?;
    if field.ty != Ty::Str {
        return Ok(None);
    }
    if field.secret || !field.given.only_literals() {
        return Err(
            "a download mode or digest from a loop needs a fixed list of public strings".into(),
        );
    }
    Ok(Some(field))
}

fn download_checksum(p: &mut Play<'_>, value: &Arg, line: usize) -> Result<String, Reason> {
    let valid = |text: &str| text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit());
    let why = "only a checksum sha256:<digest> is converted";
    if let Some(field) = download_field(p, value, "sha256:", line)? {
        if !field.given.texts.iter().all(|s| valid(s)) {
            return Err(why.into());
        }
        return Ok(format!("lower({})", field.code));
    }
    let raw = value
        .literal_text()
        .ok_or("a checksum that is not literal is not converted")?;
    let digest = raw
        .strip_prefix("sha256:")
        .filter(|d| valid(d))
        .ok_or(why)?;
    Ok(source::string(&digest.to_ascii_lowercase()))
}

fn get_url(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let from = args.get(&["url"]);
    let url = address(p, args, line)?;
    let dest = args.get(&["dest"]).ok_or("get_url needs dest")?;
    let directory = matches!(&dest, Arg::Scalar { raw, .. } if raw.trim().ends_with('/'));
    let dest = if directory {
        let name = from.as_ref().and_then(file_of_url);
        let name = name.ok_or("get_url into a directory is not converted where the name of the file is not at the end of the URL: give the path of the file")?;
        p.note(line, format!("the file gets the name {name} from the URL, and Ansible takes the name that the server gives, if there is one"));
        into_directory(dest, Some(&name))
    } else {
        dest
    };
    let dest = p.path(&dest, line)?;
    p.note(line, THROUGH_LINKS.into());
    let mut step = Step::new("net.download", Some(url));
    step.prop("to", dest.clone());
    if let Some(a) = args.get(&["mode"]) {
        let v = if let Some(field) = download_field(p, &a, "", line)? {
            let table = crate::options::mode_table("get_url", field.given.texts)?;
            format!("{table}[{}]", field.code)
        } else {
            p.mode(&a, line)?
        };
        step.prop("mode", v);
    }
    let checksum = args.get(&["checksum"]);
    if let Some(c) = &checksum {
        step.prop("sha256", download_checksum(p, c, line)?);
    }
    match (opt_bool(p, args, &["force"], line)?, &checksum) {
        // Ansible sends this header too, so no cache on the way can answer.
        (Some(true), checksum) => {
            step.prop("headers", r#"{"Cache-Control": "no-cache"}"#);
            if checksum.is_some() {
                p.note(line, "force downloads the file on every run in Ansible. With a checksum, the step asks for it only if the file on the machine differs".into());
            }
        }
        // net.download cannot ask for a file only if it is newer.
        (Some(false), None) => {
            return Err("force: false without a checksum is not converted, because net.download replaces a file that was edited on the machine: give a checksum".into());
        }
        (None, None) => p.note(line, REPLACES_EDITS.into()),
        // A file with the checksum stays, and Ansible fetches any other one.
        (_, Some(_)) => {}
    }
    optional_string(
        p,
        args,
        &["url_username", "username"],
        "user",
        &mut step,
        line,
    )?;
    password(p, args, &mut step, line)?;
    if opt_bool(p, args, &["validate_certs"], line)? == Some(false) {
        return Err("validate_certs: no is not converted".into());
    }
    if !args.has(&["owner", "group"]) {
        return Ok(vec![Op::host(step)]);
    }
    let mut own = Step::new("file", Some(dest));
    optional_string(p, args, &["owner"], "owner", &mut own, line)?;
    optional_string(p, args, &["group"], "group", &mut own, line)?;
    let load = Op {
        counts: true,
        ..Op::host(step)
    };
    Ok(vec![load, Op::host(own)])
}

fn uri(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let url = address(p, args, line)?;
    let method = match args.get(&["method"]) {
        Some(m) => m
            .literal_text()
            .ok_or("a method that is not literal is not converted")?
            .to_ascii_uppercase(),
        None => "GET".to_owned(),
    };
    let head = match method.as_str() {
        "GET" => "http.get",
        "POST" => "http.post",
        "PUT" => "http.put",
        "PATCH" => "http.patch",
        "DELETE" => "http.delete",
        m => return Err(format!("the method {m} is not converted")),
    };
    let mut step = Step::new(head, Some(url));
    // Ansible accepts the status 200 only, and http.get every one from 200 to
    // 299.
    let expect = match args.get(&["status_code"]) {
        Some(Arg::List(items)) if items.len() == 1 => p.int(&items[0], line)?,
        Some(Arg::List(_)) => return Err("more than one status_code is not converted".into()),
        Some(a) => p.int(&a, line)?,
        None => "200".into(),
    };
    step.prop("expect", expect);
    let body = args.get(&["body"]);
    if body.is_some() && head == "http.get" {
        return Err("a body of GET is not converted".into());
    }
    let json = match body.as_ref().and_then(|_| args.get(&["body_format"])) {
        None => false,
        Some(format) => match format.literal_text() {
            Some("raw") => false,
            Some("json") => true,
            _ => return Err("body_format is not converted yet".into()),
        },
    };
    if json || args.has(&["headers"]) {
        let Arg::Map(entries) = args
            .get(&["headers"])
            .unwrap_or_else(|| Arg::Map(Vec::new()))
        else {
            return Err("uri headers need a mapping with literal names".into());
        };
        if entries
            .iter()
            .any(|(key, _)| !key.string || !matches!(crate::value::text(&key.text), Scalar::Str(_)))
        {
            return Err("uri headers need literal header names".into());
        }
        let mut fields = entries
            .iter()
            .map(|(key, value)| Ok((MapKey::Name(key.text.clone()), p.text_of(value, line)?)))
            .collect::<Result<Vec<_>, Reason>>()?;
        if json
            && !entries
                .iter()
                .any(|(key, _)| key.text.eq_ignore_ascii_case("Content-Type"))
        {
            fields.push((
                MapKey::Name("Content-Type".into()),
                Typed::text("application/json"),
            ));
        }
        step.prop("headers", p.map_of(fields, &Ty::Str)?.code);
    }
    if let Some(b) = body {
        let v = if json {
            p.json_body(&b, line)?
        } else {
            p.protected(&b, line)?
        };
        step.prop("body", v);
    }
    optional_string(p, args, &["url_username", "user"], "user", &mut step, line)?;
    password(p, args, &mut step, line)?;
    args.ignore(&["return_content"]);
    if opt_bool(p, args, &["validate_certs"], line)? == Some(false) {
        return Err("validate_certs: no is not converted".into());
    }
    Ok(vec![Op::host(step)])
}
