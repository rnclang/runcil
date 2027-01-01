//! The options of `user` that need commands beside the step: `remove` and
//! `password`.

use crate::args::{Arg, Args};
use crate::modules::{self, Op};
use crate::options::joined_and;
use crate::play::{Play, Reason};
use crate::source::{self, Prop, Step, Value};
use crate::template::string_code;
use crate::typed::{Part, Ty, Typed, level};

/// Says whether the account `$1` needs the hash that stands in the input. Like
/// Ansible, it ignores the `!` of a locked account. A colon or another line
/// would change other fields, and an empty text lets everybody in.
const DIFFERS: &str = "new=$(cat; echo .); new=${new%.}
case $new in
    '' | *:* | *'
'*) echo 'the password is empty or no hash' >&2; exit 3 ;;
esac
bare() { while [ \"${1#!}\" != \"$1\" ]; do set -- \"${1#!}\"; done; printf %s \"$1\"; }
old=
while IFS=: read -r user field rest; do
    [ \"$user\" != \"$1\" ] || old=$field
done < /etc/shadow || exit
[ \"$(bare \"$old\")\" = \"$(bare \"$new\")\" ] || echo differs
";

/// The condition `code`, and `not` for its contrary.
fn test(code: String, not: String) -> Typed {
    Typed::test(code, level::TEST, not, level::TEST)
}

/// A step that only looks, with a name for its result.
fn look(mut step: Step, alias: &str, when: Vec<Typed>) -> Op {
    step.alias = Some(alias.to_owned());
    Op {
        looks: true,
        when: all(when),
        ..Op::host(step)
    }
}

/// A command that changes the account whenever it runs.
fn change(step: Step, when: Vec<Typed>) -> Op {
    Op {
        when: all(when),
        changed: Some("true".into()),
        ..Op::host(step)
    }
}

fn all(conditions: Vec<Typed>) -> Option<Typed> {
    (!conditions.is_empty()).then(|| joined_and(&conditions))
}

/// The steps of a task `user`, whose options without `remove`, `password` and
/// their company stand in `step`.
pub(crate) fn steps(
    p: &mut Play<'_>,
    args: &mut Args,
    step: Step,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let absent = modules::removes(args);
    let state = step.get("state").filter(|_| !absent);
    let state = state.map(|state| match state.contains(' ') {
        true => format!("({state})"),
        false => state.to_owned(),
    });
    let name = step.primary.clone().unwrap_or_default();
    let remove = modules::opt_bool(p, args, &["remove"], line)? == Some(true);
    let force = modules::opt_bool(p, args, &["force"], line)? == Some(true);
    let once = match args.get(&["update_password"]) {
        None => false,
        Some(a) => match a.literal_text() {
            Some("always") => false,
            Some("on_create") => true,
            _ => return Err("the update_password of user is not converted".into()),
        },
    };
    if modules::opt_bool(p, args, &["generate_ssh_key"], line)? == Some(true) {
        return Err("generate_ssh_key is not converted: run ssh-keygen with creates, as the user that needs the key".into());
    }
    // Ansible reads the first two only for an account that it removes, and the
    // password only for one that it keeps.
    let flags: Vec<&str> = [("--force", force), ("--remove", remove)]
        .into_iter()
        .filter_map(|(flag, given)| given.then_some(flag))
        .collect();
    let removal = !flags.is_empty() && (absent || state.is_some());
    let password = match args.get(&["password"]) {
        Some(a) if !absent => hash(p, &a, line)?,
        _ => None,
    };
    let known = removal || (password.is_some() && once);
    let account = known.then(|| p.free_ident("account"));
    let mut ops = Vec::new();
    if let Some(account) = &account {
        let mut step = Step::new(
            "exec.read",
            Some(format!("[\"getent\", \"passwd\", {name}]")),
        );
        step.prop("okCodes", "[0, 2]");
        ops.push(look(step, account, Vec::new()));
    }
    // A condition of the task can leave out the step that looks. Then the
    // account counts neither as there nor as missing.
    let there = |yes: bool| {
        let account = account.as_deref().unwrap_or_default();
        let (is, not, code) = match yes {
            true => ("==", "!=", 2),
            false => ("!=", "==", 0),
        };
        test(
            format!("({account}.exitCode ?? {code}) {is} 0"),
            format!("({account}.exitCode ?? {code}) {not} 0"),
        )
    };
    let state_is = |yes: bool| {
        let (is, not) = if yes { ("==", "!=") } else { ("!=", "==") };
        state.as_ref().map(|state| {
            test(
                format!("{state} {is} \"absent\""),
                format!("{state} {not} \"absent\""),
            )
        })
    };
    if removal {
        let flags: Vec<String> = flags.iter().map(|flag| source::string(flag)).collect();
        let step = Step::new(
            "exec",
            Some(format!(
                "[\"userdel\", {}, \"--\", {name}]",
                flags.join(", ")
            )),
        );
        let when = state_is(true).into_iter().chain([there(true)]).collect();
        ops.push(Op {
            counts: !absent,
            ..change(step, when)
        });
        if absent {
            return Ok(ops);
        }
    }
    let account = Op {
        counts: password.is_some(),
        ..Op::host(step)
    };
    let Some((hash, given)) = password else {
        ops.push(account);
        return Ok(ops);
    };
    if once {
        p.note(
            line,
            "the password is set in a step behind the one that makes the account: if the run stops between the two, a later run finds the account and leaves it without a password".into(),
        );
    }
    // A preview has not made the account, and a new one has no password.
    let mut when: Vec<Typed> = state_is(false).into_iter().chain(given).collect();
    if once {
        when.push(there(false));
    }
    let different = p.free_ident("different");
    let words = ["sh", "-c", DIFFERS, "sh"].map(source::string).join(", ");
    let mut probe = Step::new("exec.read", Some(format!("[{words}, {name}]")));
    probe.prop("stdin", hash.code.clone());
    // A text that is no hash fails before the account is there.
    ops.push(Op {
        required: true,
        ..look(probe, &different, when)
    });
    ops.push(account);
    let mut set = Step::new("exec", Some("[\"chpasswd\", \"-e\"]".into()));
    let literal = name.strip_prefix('"').and_then(|n| n.strip_suffix('"'));
    let record = match literal.filter(|n| !n.contains(['\\', '$'])) {
        Some(name) => vec![Part::Text(format!("{name}:"))],
        None => vec![
            Part::Code(string_code(name, level::IF)),
            Part::Text(":".into()),
        ],
    };
    let hash = match hash.known {
        Some(text) => Part::Text(text),
        None => Part::Code(string_code(hash.code, level::IF)),
    };
    let record = Typed::joined([record, vec![hash]].concat());
    set.props.push(Prop {
        key: "stdin".into(),
        value: Value::Expr(record.code),
    });
    let found = test(
        format!("({different}.text ?? \"\") != \"\""),
        format!("({different}.text ?? \"\") == \"\""),
    );
    ops.push(change(set, vec![found]));
    Ok(ops)
}

/// The hash of a password, and the condition that the task gives one.
fn hash(p: &mut Play<'_>, a: &Arg, line: usize) -> Result<Option<(Typed, Option<Typed>)>, Reason> {
    if a.literal_text() == Some("") {
        return Err("an empty password of user is not converted".into());
    }
    Ok(match p.left_out(a, &Ty::Str, line)? {
        Some(t) if t.code == "null" => None,
        Some(t) => {
            let given = test(
                format!("{} has value", t.at(level::SUM)),
                format!("{} is null", t.at(level::SUM)),
            );
            let code = format!("{} ?? \"\"", t.at(level::SUM));
            Some((Typed::new(code, Ty::Str, level::IF), Some(given)))
        }
        None => {
            if a.literal_text()
                .is_some_and(|text| !text.contains(['$', '!', '*']))
            {
                p.note(line, "the password is no hash, so nobody can log in with it. Ansible warns about it and sets it too".into());
            }
            let mut hash = Typed::new(p.protected(a, line)?, Ty::Str, level::IF);
            hash.known = a.literal_text().map(str::to_owned);
            Some((hash, None))
        }
    })
}
