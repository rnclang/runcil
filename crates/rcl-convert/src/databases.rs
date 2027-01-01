//! The modules for database servers: `postgresql_user`, `postgresql_db`,
//! `postgresql_privs`, `mysql_user` and `mysql_db`, and the names that MariaDB
//! has for the last two. The operations are those of `std/postgres` and
//! `std/mysql`.

use crate::args::{Arg, Args};
use crate::modules::{Op, only_off, opt_bool, optional_string, removes, state};
use crate::options::shown_texts;
use crate::play::{Play, Reason, names_read};
use crate::source::{self, Prop, Step, Value};
use crate::typed::{Ty, Typed, level};
use crate::value::Scalar;

/// The short name of a module of this file.
pub fn short_name(module: &str) -> Option<&'static str> {
    let (collection, short) = module.rsplit_once('.').unwrap_or(("", module));
    let known = match collection {
        "" => true,
        "community.postgresql" => short.starts_with("postgresql_"),
        "community.mysql" | "ansible.mysql" => short.starts_with("mysql_"),
        "ansible.mariadb" => short.starts_with("mariadb_"),
        _ => false,
    };
    match short {
        "postgresql_user" if known => Some("postgresql_user"),
        "postgresql_db" if known => Some("postgresql_db"),
        "postgresql_privs" if known => Some("postgresql_privs"),
        "mysql_user" | "mariadb_user" if known => Some("mysql_user"),
        "mysql_db" | "mariadb_db" if known => Some("mysql_db"),
        _ => None,
    }
}

/// Refuses an option that has no argument in the step, unless the task leaves
/// it out: with an empty text, an empty mapping, or `default(omit)` of a value
/// that nobody gives.
fn unused(p: &mut Play<'_>, args: &mut Args, names: &[&str], line: usize) -> Result<(), Reason> {
    for name in names {
        let Some(a) = args.get(&[name]) else {
            continue;
        };
        let empty = match &a {
            Arg::Map(entries) => entries.is_empty(),
            Arg::List(items) => items.is_empty(),
            Arg::Scalar { .. } => {
                a.literal_text() == Some("")
                    || p.left_out(&a, &Ty::Str, line)?
                        .is_some_and(|t| t.code == "null")
            }
        };
        if !empty {
            return Err(match *name {
                "login_password" => format!(
                    "login_password of {} is not converted: {}",
                    args.module,
                    if args.module.contains("postgres") {
                        "give the password in the file .pgpass of the user who connects"
                    } else {
                        "give the password in an option file, with config_file"
                    }
                ),
                _ => format!("{name} of {} is not converted", args.module),
            });
        }
    }
    Ok(())
}

/// An option for which an empty text means the same as no option.
fn text(
    p: &mut Play<'_>,
    args: &mut Args,
    names: &[&str],
    key: &str,
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    let given = args
        .entries
        .iter()
        .find(|(k, _)| names.contains(&k.as_str()));
    if given.is_some_and(|(_, a)| a.literal_text() == Some("")) {
        args.ignore(names);
        return Ok(());
    }
    optional_string(p, args, names, key, step, line)
}

/// A number that `default(omit)` can leave out.
fn number(
    p: &mut Play<'_>,
    args: &mut Args,
    names: &[&str],
    key: &str,
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    if let Some(a) = args.get(names) {
        step.prop(key, p.optional(&a, &Ty::Int, line, Play::int)?);
    }
    Ok(())
}

/// The step for the password of the account that `account` keeps. A secret of
/// a module is always bound, so an account without a password has no such step.
fn password(
    p: &mut Play<'_>,
    args: &mut Args,
    head: String,
    account: &Step,
    shared: &[&str],
    line: usize,
) -> Result<Option<Op>, Reason> {
    let Some(a) = args.get(&["password"]) else {
        return Ok(None);
    };
    if removes(args) {
        return Ok(None);
    }
    if a.literal_text() == Some("") {
        return Err(format!(
            "an empty password of {} is not converted",
            args.module
        ));
    }
    let mut conditions = Vec::new();
    // A literal state other than "present" is "absent", and that has gone.
    if let Some(state) = account.get("state") {
        conditions.push(format!("({state}) == \"present\""));
    }
    let code = match p.left_out(&a, &Ty::Str, line)? {
        Some(t) if t.code == "null" => return Ok(None),
        Some(t) => {
            conditions.push(format!("{} has value", t.at(level::SUM)));
            t.code
        }
        None => p.protected(&a, line)?,
    };
    let mut step = Step::new(&head, account.primary.clone());
    for prop in &account.props {
        if shared.contains(&prop.key.as_str()) {
            step.props.push(prop.clone());
        }
    }
    step.props.push(Prop {
        key: "using".into(),
        value: Value::Block(vec![Prop::expr("password", code)]),
    });
    let when = (!conditions.is_empty())
        .then(|| Typed::new(conditions.join(" and "), Ty::Bool, level::AND));
    Ok(Some(Op {
        when,
        ..Op::host(step)
    }))
}

/// Whether PostgreSQL takes none of the names `bad`, and `name` can have one.
/// The items of a loop count, because a run would stop between two of them.
/// The condition of the task can keep such a name away: then the run decides.
fn refused(p: &Play<'_>, arg: &Arg, name: &Typed, bad: impl Fn(&str) -> bool) -> bool {
    if arg.literal_text().is_some() {
        return name
            .known
            .as_deref()
            .is_some_and(|known| known.contains('\0') || bad(known));
    }
    let read = arg
        .raw()
        .and_then(|raw| raw.trim().strip_prefix("{{")?.strip_suffix("}}"));
    let tested = |read: &str| p.st.tests.iter().any(|test| reads(test, read.trim()));
    if read.is_none_or(tested) && p.st.conditional {
        return false;
    }
    let item =
        p.st.item
            .as_ref()
            .is_some_and(|(item, _)| names_read(arg).contains(item));
    // U+0000 stands for a part that the input does not give.
    (item || name.given.all || name.known.is_some())
        && shown_texts(name)
            .iter()
            .any(|text| !text.contains('\0') && bad(text))
}

/// Whether the condition `test` reads the variable or the field `read`.
fn reads(test: &str, read: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.');
    test.match_indices(read).any(|(at, _)| {
        let after = test[at + read.len()..].chars().next();
        !test[..at].ends_with(word) && !after.is_some_and(word)
    })
}

/// Whether `name` can be empty or longer than a name of PostgreSQL. A variable
/// that is empty often turns a task off, so this counts only for a task
/// without a condition.
fn no_name(p: &Play<'_>, arg: &Arg, name: &Typed) -> bool {
    let literal = arg.literal_text().is_some();
    (literal || !p.st.conditional)
        && refused(p, arg, name, |text| text.is_empty() || text.len() > 63)
}

/// The name of a database or of a role that the task needs.
fn server_name(
    p: &mut Play<'_>,
    args: &mut Args,
    keys: &[&str],
    line: usize,
) -> Result<Typed, Reason> {
    let value = args
        .get(keys)
        .ok_or_else(|| format!("{} needs {}", args.module, keys[0]))?;
    let name = p.open_text(&value, line)?;
    if no_name(p, &value, &name) {
        return Err(format!(
            "{} needs a nonempty {} of at most 63 bytes without NUL",
            args.module, keys[0]
        ));
    }
    Ok(name)
}

/// How the modules for PostgreSQL connect.
const POSTGRES: [&str; 4] = ["host", "port", "user", "adminDatabase"];

/// The connection can fail independently of the object being managed.
fn admin_database(
    p: &mut Play<'_>,
    args: &mut Args,
    keys: &[&str],
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    if let Some(value) = args.get(keys) {
        let session = p.open_text(&value, line)?;
        if no_name(p, &value, &session) {
            return Err(format!(
                "{} needs a nonempty database name of at most 63 bytes without NUL",
                keys[0]
            ));
        }
        step.prop("adminDatabase", session.code);
    }
    Ok(())
}

fn postgres_connection(
    p: &mut Play<'_>,
    args: &mut Args,
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    unused(p, args, &["login_password"], line)?;
    let host = args.get(&["login_host", "host"]);
    let socket = args
        .get(&["login_unix_socket", "unix_socket"])
        .filter(|a| a.literal_text() != Some(""));
    // The directory of the socket counts only for this computer.
    let here = match &host {
        None => Some(true),
        Some(a) => {
            let t = p.text_of(a, line)?;
            t.known.map(|text| text.is_empty() || text == "localhost")
        }
    };
    match (host, socket, here) {
        (_, Some(socket), Some(true)) => {
            step.prop("host", p.optional(&socket, &Ty::Str, line, Play::path)?);
        }
        (Some(_), Some(_), None) => {
            return Err(format!(
                "login_host of {} that a variable decides is not converted together with login_unix_socket",
                args.module
            ));
        }
        (Some(host), _, _) if host.literal_text() != Some("") => {
            step.prop("host", p.optional(&host, &Ty::Str, line, Play::string)?);
        }
        _ => {}
    }
    number(p, args, &["login_port", "port"], "port", step, line)?;
    // The module connects as postgres, and psql as the user of the session.
    if args.has(&["login_user", "user"]) {
        optional_string(p, args, &["login_user"], "user", step, line)?;
    }
    if step.get("user").is_none() {
        step.prop("user", source::string("postgres"));
    }
    Ok(())
}

/// `postgresql_user`: `postgres.role`, and `postgres.password` for a password.
pub fn postgresql_user(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let name = server_name(p, args, &["name", "user"], line)?;
    let alias = p.import("std/postgres");
    let mut step = Step::new(&format!("{alias}.role"), Some(name.code));
    if opt_bool(p, args, &["fail_on_user", "fail_on_role"], line)? == Some(false) {
        return Err("fail_on_user: no of postgresql_user is not converted".into());
    }
    only_off(
        p,
        args,
        &["no_password_changes", "reset_unspecified_configuration"],
        line,
    )?;
    let without = [
        "expires",
        "comment",
        "configuration",
        "session_role",
        "priv",
    ];
    unused(p, args, &without, line)?;
    // Every server that the operation knows encrypts the password.
    args.ignore(&["encrypted", "trust_input"]);
    admin_database(p, args, &["login_db", "db"], &mut step, line)?;
    postgres_connection(p, args, &mut step, line)?;
    let words = [("present", "present"), ("absent", "absent")];
    state(p, args, "present", &words, &mut step, line)?;
    if let Some(a) = args.get(&["role_attr_flags"]) {
        let left_out = p.left_out(&a, &Ty::Str, line)?;
        if left_out.is_none_or(|t| t.code != "null") {
            let flags = p.text_of(&a, line)?.known.ok_or(
                "role_attr_flags that a variable decides is not converted: name the attributes in the step",
            )?;
            for flag in flags.split(',').filter(|f| !f.is_empty()) {
                let flag = flag.to_ascii_uppercase();
                let (on, word) = match flag.strip_prefix("NO") {
                    Some(word) => (false, word),
                    None => (true, flag.as_str()),
                };
                let key = match word {
                    "SUPERUSER" => "superuser",
                    "CREATEDB" => "createDatabase",
                    "CREATEROLE" => "createRole",
                    "REPLICATION" => "replication",
                    "BYPASSRLS" => "bypassRowSecurity",
                    "INHERIT" => "inherit",
                    "LOGIN" if on => continue,
                    "LOGIN" => "login",
                    _ => {
                        return Err(format!(
                            "the flag {flag} of role_attr_flags is not converted"
                        ));
                    }
                };
                step.prop(key, on.to_string());
            }
        }
    }
    number(p, args, &["conn_limit"], "connectionLimit", &mut step, line)?;
    let head = format!("{alias}.password");
    let password = password(p, args, head, &step, &POSTGRES, line)?;
    Ok(steps(step, password))
}

/// The step for an account and the one for its password.
fn steps(account: Step, password: Option<Op>) -> Vec<Op> {
    let mut ops = vec![Op {
        counts: password.is_some(),
        ..Op::host(account)
    }];
    ops.extend(password);
    ops
}

/// The grant defaults to the session database. An explicit target does not
/// change how the account connects.
pub fn postgresql_privs(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    if !args
        .get(&["type"])
        .is_some_and(|a| a.literal_text() == Some("database"))
        || !args.get(&["privs", "priv"]).is_some_and(|a| {
            a.literal_text()
                .is_some_and(|s| s.eq_ignore_ascii_case("CONNECT"))
        })
        || args
            .get(&["state"])
            .is_some_and(|a| a.literal_text() != Some("present"))
    {
        return Err("only a present CONNECT privilege on a database is converted".into());
    }
    let database = args
        .get(&["login_db", "db", "database"])
        .ok_or("postgresql_privs needs login_db")?;
    let role = args
        .get(&["roles", "role"])
        .ok_or("postgresql_privs needs roles")?;
    let (database_arg, role_arg) = (database, role);
    let database = p.open_text(&database_arg, line)?;
    let role = p.open_text(&role_arg, line)?;
    for (arg, name) in [(&database_arg, &database), (&role_arg, &role)] {
        if no_name(p, arg, name) || refused(p, arg, name, |s| s.contains(',')) {
            return Err("postgresql_privs needs one database and one role".into());
        }
    }
    let implicit = ["PUBLIC", "CURRENT_ROLE", "CURRENT_USER", "SESSION_USER"];
    if refused(p, &role_arg, &role, |s| {
        implicit.iter().any(|word| s.eq_ignore_ascii_case(word))
    }) {
        return Err("an implicit role of postgresql_privs is not converted".into());
    }
    let target = match args.get(&["objs", "obj"]) {
        None => database.code.clone(),
        Some(obj) => {
            let value = p.open_text(&obj, line)?;
            match value.known.as_deref() {
                Some("") => database.code.clone(),
                Some("ALL_IN_SCHEMA") | None => {
                    return Err(
                        "postgresql_privs needs one literal target database when objs is given"
                            .into(),
                    );
                }
                Some(s) if s.len() > 63 || s.contains([',', '\0']) => {
                    return Err("postgresql_privs needs one target database of at most 63 bytes without NUL".into());
                }
                Some(_) => value.code,
            }
        }
    };
    let alias = p.import("std/postgres");
    let mut step = Step::new(&format!("{alias}.connect"), Some(target));
    step.prop("grantee", role.code);
    step.prop("adminDatabase", database.code);
    postgres_connection(p, args, &mut step, line)?;
    Ok(vec![Op::host(step)])
}

/// `postgresql_db`: `postgres.database`.
pub fn postgresql_db(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let name = server_name(p, args, &["name", "db"], line)?;
    let alias = p.import("std/postgres");
    let mut step = Step::new(&format!("{alias}.database"), Some(name.code));
    only_off(p, args, &["force"], line)?;
    admin_database(p, args, &["maintenance_db"], &mut step, line)?;
    let without = [
        "conn_limit",
        "tablespace",
        "comment",
        "icu_locale",
        "locale_provider",
        "session_role",
    ];
    unused(p, args, &without, line)?;
    args.ignore(&["trust_input"]);
    postgres_connection(p, args, &mut step, line)?;
    let words = [("present", "present"), ("absent", "absent")];
    state(p, args, "present", &words, &mut step, line)?;
    for (option, key) in [
        ("owner", "owner"),
        ("encoding", "encoding"),
        ("lc_collate", "collate"),
        ("lc_ctype", "ctype"),
        ("template", "template"),
    ] {
        if let Some(value) = args.get(&[option]).filter(|a| a.literal_text().is_none())
            && p.left_out(&value, &Ty::Str, line)?.is_none()
        {
            let name = p.open_text(&value, line)?;
            if no_name(p, &value, &name) {
                return Err(format!(
                    "{option} of postgresql_db is empty or longer than 63 bytes for one of its values"
                ));
            }
        }
        text(p, args, &[option], key, &mut step, line)?;
    }
    Ok(vec![Op::host(step)])
}

/// How the modules for MySQL and MariaDB connect.
const MYSQL: [&str; 4] = ["server", "port", "login", "optionFile"];

fn mysql_connection(
    p: &mut Play<'_>,
    args: &mut Args,
    step: &mut Step,
    line: usize,
) -> Result<(), Reason> {
    unused(p, args, &["login_password"], line)?;
    only_off(p, args, &["check_implicit_admin"], line)?;
    if opt_bool(p, args, &["sql_log_bin"], line)? == Some(false) {
        return Err(format!(
            "sql_log_bin: no of {} is not converted",
            args.module
        ));
    }
    args.ignore(&["connect_timeout"]);
    if args.has(&["login_unix_socket"]) {
        args.ignore(&["login_unix_socket"]);
        p.note(
            line,
            "login_unix_socket is left out: the client knows the socket of the machine, or reads it from its option file".into(),
        );
    }
    if let Some(a) = args.get(&["login_host"])
        && !matches!(a.literal_text(), Some("" | "localhost"))
    {
        step.prop("server", p.optional(&a, &Ty::Str, line, Play::string)?);
    }
    number(p, args, &["login_port"], "port", step, line)?;
    text(p, args, &["login_user"], "login", step, line)?;
    if let Some(a) = args.get(&["config_file"])
        // The client reads this file by itself.
        && a.literal_text() != Some("~/.my.cnf")
    {
        step.prop("optionFile", p.optional(&a, &Ty::Str, line, Play::path)?);
    }
    Ok(())
}

/// `mysql_user`: `mysql.user`, and `mysql.password` for a password.
pub fn mysql_user(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let name = crate::modules::required(p, args, &["name", "user"], line)?;
    let alias = p.import("std/mysql");
    let mut step = Step::new(&format!("{alias}.user"), Some(name));
    if opt_bool(p, args, &["append_privs"], line)? == Some(true) {
        return Err("append_privs of mysql_user is not converted: mysql.user gives exactly the rights that the step names for an object, so name all of them".into());
    }
    let off = ["host_all", "subtract_privs", "encrypted", "force_context"];
    only_off(p, args, &off, line)?;
    let without = [
        "plugin",
        "plugin_hash_string",
        "plugin_auth_string",
        "salt",
        "tls_requires",
        "resource_limits",
        "attributes",
        "session_vars",
        "password_expire",
        "locked",
        "password_expire_interval",
    ];
    unused(p, args, &without, line)?;
    args.ignore(&["column_case_sensitive"]);
    if let Some(a) = args.get(&["host"])
        && a.literal_text() != Some("localhost")
    {
        step.prop("host", p.string(&a, line)?);
    }
    mysql_connection(p, args, &mut step, line)?;
    let words = [("present", "present"), ("absent", "absent")];
    state(p, args, "present", &words, &mut step, line)?;
    let removes = removes(args);
    match args.get(&["priv"]) {
        Some(a) if !removes => {
            let grants = grants(p, &a, line)?;
            step.props.push(Prop {
                key: "grants".into(),
                value: Value::Block(grants),
            });
            p.note(
                line,
                "mysql_user takes away the rights on every object that priv does not name, and mysql.user only those on the whole server".into(),
            );
        }
        _ => {}
    }
    let update = match args.get(&["update_password"]) {
        Some(a) => p.text_of(&a, line)?.known,
        None => Some("always".into()),
    };
    let shared = [&MYSQL[..], &["host"]].concat();
    let head = format!("{alias}.password");
    let password = password(p, args, head, &step, &shared, line)?;
    if password.is_some() && update.as_deref() != Some("always") {
        return Err("update_password of mysql_user is converted only with always: mysql.password sets the password whenever it is another one".into());
    }
    Ok(steps(step, password))
}

/// Stands for an insertion while the text around it is taken apart.
const INSERTED: char = '\u{e000}';

/// The rights of `priv`: `db.table:RIGHT,RIGHT/db.table:RIGHT`, or a mapping
/// with the same parts.
fn grants(p: &mut Play<'_>, a: &Arg, line: usize) -> Result<Vec<Prop>, Reason> {
    const VARIABLE: &str =
        "priv of mysql_user that a variable decides is not converted: write the rights in the task";
    let mut found: Vec<(String, String)> = Vec::new();
    let mut inserted = Vec::new();
    // Braces can hold any of the characters that part the text.
    let mut hide = |text: &str| -> Result<String, Reason> {
        let (mut out, mut rest) = (String::new(), text);
        while let Some((before, after)) = rest.split_once("{{") {
            let (inside, tail) = after.split_once("}}").ok_or(VARIABLE)?;
            out.push_str(before);
            out.push(INSERTED);
            inserted.push(format!("{{{{{inside}}}}}"));
            rest = tail;
        }
        out.push_str(rest);
        Ok(out)
    };
    match a {
        Arg::Map(entries) => {
            for (key, value) in entries {
                let rights = value.raw().ok_or("the rights of priv are not a text")?;
                found.push((hide(&key.text)?, hide(rights)?));
            }
        }
        Arg::Scalar { raw, .. } => {
            for part in hide(raw.trim())?.split('/') {
                let (object, rights) =
                    part.trim()
                        .rsplit_once(':')
                        .ok_or(if part.contains(INSERTED) {
                            VARIABLE.to_owned()
                        } else {
                            format!("the part {part:?} of priv names no rights")
                        })?;
                found.push((object.to_owned(), rights.to_owned()));
            }
        }
        Arg::List(_) => return Err("priv of mysql_user is a text or a mapping".into()),
    }
    let mut inserted = inserted.into_iter();
    let mut out: Vec<Prop> = Vec::new();
    let mut global = false;
    for (object, rights) in found {
        if rights.contains(INSERTED) {
            return Err(VARIABLE.into());
        }
        let object = object_of(&object)?;
        global |= object == "*.*";
        let mut shown = String::new();
        for c in object.chars() {
            match c {
                INSERTED => shown.push_str(&inserted.next().unwrap_or_default()),
                c => shown.push(c),
            }
        }
        let key = p.string(&Arg::string(&shown), line)?;
        if !key.starts_with(['"', '\'']) {
            return Err(VARIABLE.into());
        }
        let value = format!("[{}]", rights_of(&rights)?.join(", "));
        // The last one counts, as in a dictionary.
        out.retain(|prop| prop.key != key);
        out.push(Prop::expr(&key, value));
    }
    if !global {
        out.push(Prop::expr("\"*.*\"", "[]"));
    }
    Ok(out)
}

/// The object of a part of `priv`, as `mysql.user` names it.
fn object_of(object: &str) -> Result<String, Reason> {
    let not = |why: &str| format!("the object {object:?} of priv is not converted: {why}");
    if object.starts_with("FUNCTION ") || object.starts_with("PROCEDURE ") {
        return Err(not("mysql.user gives no rights on routines"));
    }
    let (database, table) = object
        .rsplit_once('.')
        .ok_or_else(|| not("it has no dot"))?;
    let (database, table) = (database.trim_matches('`'), table.trim_matches('`'));
    // With a backslash, these characters stand for themselves. Without one,
    // _ is a pattern too, and hardly anybody means it.
    let whole = table == "*";
    let bare = database.replace("\\_", "_").replace("\\%", "");
    if whole && bare.contains('%') {
        return Err(not("% stands for any text"));
    }
    if bare.contains('.') {
        return Err(not("the name of the database has a dot"));
    }
    let database = if whole {
        database.replace("\\_", "_").replace("\\%", "%")
    } else {
        database.to_owned()
    };
    Ok(format!("{database}.{table}"))
}

/// The rights of a part of `priv`, as strings of the source.
fn rights_of(rights: &str) -> Result<Vec<String>, Reason> {
    if rights.contains('(') {
        return Err("rights on columns in priv are not converted".into());
    }
    let mut out = Vec::new();
    for right in rights.to_ascii_uppercase().split(',').map(str::trim) {
        match right {
            "" | "USAGE" => {}
            "GRANT" => out.push(source::string("GRANT OPTION")),
            "REQUIRESSL" => return Err("REQUIRESSL in priv is not converted".into()),
            right => out.push(source::string(right)),
        }
    }
    Ok(out)
}

/// `mysql_db`: `mysql.database` for each name.
pub fn mysql_db(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let names = match args.get(&["name", "db"]).ok_or("mysql_db needs name")? {
        Arg::List(items) => items,
        a => match a.literal_text() {
            // A name under !unsafe stays one, also with braces in it.
            Some(text) => text
                .split(',')
                .map(|n| a.clone().reshaped(|_| n.trim().to_owned()))
                .collect(),
            None => vec![a],
        },
    };
    let alias = p.import("std/mysql");
    let mut step = Step::new(&format!("{alias}.database"), None);
    args.ignore(&["config_overrides_defaults"]);
    mysql_connection(p, args, &mut step, line)?;
    let words = [("present", "present"), ("absent", "absent")];
    state(p, args, "present", &words, &mut step, line)?;
    unused(p, args, &["target"], line)?;
    for (option, key) in [("encoding", "characterSet"), ("collation", "collation")] {
        let Some(a) = args.get(&[option]) else {
            continue;
        };
        if a.literal_text() == Some("") {
            continue;
        }
        let code = match p.left_out(&a, &Ty::Str, line)? {
            // The field of some items is missing.
            Some(t) if t.given.texts.iter().any(|text| old_name(text)) => format!(
                "{} if {} has value else null",
                new_name(&t.code),
                t.at(level::SUM)
            ),
            Some(t) => t.code,
            None => character_set(p, &a, line)?,
        };
        step.prop(key, code);
    }
    if !removes(args)
        && ["characterSet", "collation"]
            .iter()
            .any(|k| step.get(k).is_some())
    {
        p.note(
            line,
            "mysql_db gives encoding and collation only to a new database, and mysql.database changes them for one that exists".into(),
        );
    }
    let mut ops = Vec::new();
    for name in &names {
        let mut step = step.clone();
        step.primary = Some(p.string(name, line)?);
        ops.push(Op {
            counts: true,
            ..Op::host(step)
        });
    }
    if let Some(last) = ops.last_mut() {
        last.counts = false;
    }
    Ok(ops)
}

/// Whether a character set or a collation is one of `utf8`. The servers read
/// it as `utf8mb3`, and `mysql.database` wants the name that says so.
fn old_name(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text == "utf8" || text.starts_with("utf8_")
}

/// The expression that gives the new name for the text of `code`.
fn new_name(code: &str) -> String {
    format!("regex.replace({code}, '(?i)^utf8(_|$)', 'utf8mb3$1')")
}

/// A character set or a collation.
fn character_set(p: &mut Play<'_>, a: &Arg, line: usize) -> Result<String, Reason> {
    if let Some(text) = a.literal_text() {
        return Ok(source::string(&if old_name(text) {
            format!("utf8mb3{}", &text[4..])
        } else {
            text.to_owned()
        }));
    }
    let t = p.open_text(a, line)?;
    // The default of the expression, or a text that the input gives.
    let written = matches!(a.scalar(), Some(Scalar::Template(_)))
        && a.raw()
            .is_some_and(|raw| raw.split(['\'', '"']).any(old_name));
    if written || t.given.texts.iter().any(|text| old_name(text)) {
        return Ok(new_name(&t.code));
    }
    Ok(t.code)
}
