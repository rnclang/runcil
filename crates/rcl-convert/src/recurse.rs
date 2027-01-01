//! `recurse` of `file`, and the symbolic modes that change only a part of the
//! permissions. A `find` looks for what differs, and the steps behind it run
//! only if something does.

use crate::args::{Arg, Args};
use crate::modules::{self, Op};
use crate::play::{Play, Reason};
use crate::source::{self, Step};
use crate::typed::{Ty, Typed, level};

/// The permissions that an object has to have and those that it must not have.
#[derive(Clone, Copy, Default, PartialEq)]
struct Bits {
    on: u32,
    off: u32,
}

/// A symbolic mode: for a directory or a file that somebody can execute, and
/// for any other file. They differ only with `X`.
pub(crate) struct Symbolic {
    executable: Bits,
    other: Bits,
}

/// Reads a mode such as `u=rwX,go-w`. Special bits, copies of another class
/// and a clause without a class need the old mode or the umask.
fn symbolic(text: &str) -> Option<Symbolic> {
    let mut all = Symbolic {
        executable: Bits::default(),
        other: Bits::default(),
    };
    let mut fixed = false;
    for clause in text.split(',') {
        let at = clause.find(['=', '+', '-'])?;
        let (classes, rest) = clause.split_at(at);
        let (sign, permissions) = rest.split_at(1);
        if classes.is_empty() {
            return None;
        }
        let who = classes.chars().try_fold(0, |all, class| {
            Some(
                all | match class {
                    'u' => 0o700,
                    'g' => 0o070,
                    'o' => 0o007,
                    'a' => 0o777,
                    _ => return None,
                },
            )
        })?;
        // `X` asks whether somebody can execute the file, which a clause
        // before it can change: it gives `x` to a file that has none, or it
        // takes the last one away.
        if permissions.contains('X') && fixed {
            return None;
        }
        fixed |= permissions.contains('x')
            || match sign {
                "=" => !permissions.contains('X'),
                "-" => permissions.contains('X'),
                _ => false,
            };
        for (bits, execute) in [(&mut all.executable, true), (&mut all.other, false)] {
            let named = permissions.chars().try_fold(0, |all, permission| {
                Some(
                    all | match permission {
                        'r' => 0o444,
                        'w' => 0o222,
                        'x' => 0o111,
                        'X' if execute => 0o111,
                        'X' => 0,
                        _ => return None,
                    },
                )
            })? & who;
            // `=` also takes the special bit of the class away.
            let special = (who & 0o100) << 5 | (who & 0o010) << 7 | (who & 0o001) << 9;
            let (on, off) = match sign {
                "=" => (named, who & !named | special),
                "+" => (named, 0),
                _ => (0, named),
            };
            bits.on = bits.on & !off | on;
            bits.off = bits.off & !on | off;
        }
    }
    Some(all)
}

/// The words of `find` for an object without these permissions.
fn without(bits: Bits) -> Vec<String> {
    let mut tests = Vec::new();
    if bits.on != 0 {
        tests.push(vec![
            "!".to_owned(),
            "-perm".into(),
            format!("-{:04o}", bits.on),
        ]);
    }
    for bit in (0..12).map(|n| 1 << n).filter(|bit| bits.off & bit != 0) {
        tests.push(vec!["-perm".to_owned(), format!("-{bit:04o}")]);
    }
    any(tests)
}

/// One of the tests holds.
fn any(tests: Vec<Vec<String>>) -> Vec<String> {
    let mut out = vec!["(".to_owned()];
    for (i, test) in tests.into_iter().enumerate() {
        if i > 0 {
            out.push("-o".into());
        }
        out.extend(test);
    }
    out.push(")".into());
    out
}

fn words(text: &str) -> Vec<String> {
    text.split(' ').map(str::to_owned).collect()
}

impl Symbolic {
    /// The words of `find` for an object that the mode would change.
    fn differs(&self) -> Option<Vec<String>> {
        let empty = Bits::default();
        if self.executable == self.other {
            return (self.other != empty).then(|| without(self.other));
        }
        let execute = "-perm -0100 -o -perm -0010 -o -perm -0001";
        let mut tests = vec![
            [
                words(&format!("( -type d -o {execute} )")),
                without(self.executable),
            ]
            .concat(),
        ];
        if self.other != empty {
            let plain = words(&format!("! -type d ! ( {execute} )"));
            tests.push([plain, without(self.other)].concat());
        }
        Some(any(tests))
    }
}

/// The digits of a mode that is an expression of the type `int`.
fn octal(code: &str) -> String {
    if let Some(digits) = code.strip_prefix("0o") {
        return source::string(&format!("{digits:0>4}"));
    }
    let digit = |by: u32| format!("$(({code}) / {by} % 8)");
    format!("\"{}{}{}$(({code}) % 8)\"", digit(512), digit(64), digit(8))
}

/// One attribute: the test for an object without it, and the command that
/// sets it, as expressions.
struct Attribute {
    differs: Vec<String>,
    command: [String; 2],
}

fn literal(words: Vec<String>) -> Vec<String> {
    words.iter().map(|word| source::string(word)).collect()
}

/// The steps behind `first`, which makes the directory or the file `path`.
/// Without it the path has to be there. `file` says that it must not be a
/// directory.
fn steps(
    p: &mut Play<'_>,
    first: Option<Step>,
    path: &str,
    attributes: Vec<Attribute>,
    below: bool,
    file: bool,
) -> Vec<Op> {
    // A link that leads nowhere has no permissions.
    let scope = match below {
        true => literal(words("! -type l")),
        false => literal(words("-prune")),
    };
    let all = attributes.iter().map(|a| a.differs.clone()).collect();
    let list = |words: Vec<String>| format!("[{}]", words.join(", "));
    // A preview has not made the directory.
    let mut script =
        String::from("case $1 in /*) ;; *) echo 'the path is not absolute' >&2; exit 1 ;; esac; ");
    if file {
        script.push_str("[ ! -d \"$1\" ] || { echo 'the path is a directory' >&2; exit 1; }; ");
    }
    if first.is_some() {
        script.push_str("[ -e \"$1\" ] || exit 0; ");
    }
    script.push_str("exec find -L \"$@\" -print -quit");
    let look = [
        literal(vec!["sh".into(), "-c".into(), script, "sh".into()]),
        vec![path.to_owned()],
        scope.clone(),
        any(all).into_iter().map(|word| quoted(&word)).collect(),
    ];
    let alias = p.free_ident("different");
    let mut probe = Step::new("exec.read", Some(list(look.concat())));
    probe.alias = Some(alias.clone());
    let found = |yes: bool| {
        format!(
            "({alias}.text ?? \"\") {} \"\"",
            if yes { "!=" } else { "==" }
        )
    };
    let first = first.map(|step| Op {
        counts: true,
        ..Op::host(step)
    });
    let mut ops: Vec<Op> = first.into_iter().collect();
    ops.push(Op {
        looks: true,
        ..Op::host(probe)
    });
    let count = attributes.len();
    for (i, attribute) in attributes.into_iter().enumerate() {
        let apply = [
            literal(vec!["find".into(), "-L".into()]),
            vec![path.to_owned()],
            scope.clone(),
            attribute.differs.iter().map(|word| quoted(word)).collect(),
            literal(vec!["-exec".into()]),
            attribute.command.to_vec(),
            literal(words("{} +")),
        ];
        let step = Step::new("exec", Some(list(apply.concat())));
        ops.push(Op {
            when: Some(Typed::test(
                found(true),
                level::TEST,
                found(false),
                level::TEST,
            )),
            changed: Some("true".into()),
            counts: i + 1 < count,
            ..Op::host(step)
        });
    }
    ops
}

/// A word of `find`, or an expression with a mark in front of it.
fn quoted(word: &str) -> String {
    match word.strip_prefix(CODE) {
        Some(code) => code.to_owned(),
        None => source::string(word),
    }
}

/// Stands in front of an expression among the words.
const CODE: char = '\u{2}';

/// An option that names a user or a group.
fn owned(
    p: &mut Play<'_>,
    args: &mut Args,
    option: &str,
    line: usize,
) -> Result<Option<Attribute>, Reason> {
    let Some(arg) = args.get(&[option]) else {
        return Ok(None);
    };
    if p.left_out(&arg, &Ty::Str, line)?.is_some() {
        return Err(format!(
            "{option} with default(omit) is not converted together with recurse"
        ));
    }
    let code = p.string(&arg, line)?;
    let (test, command) = match option {
        "owner" => ("-user", "chown"),
        _ => ("-group", "chgrp"),
    };
    let differs = vec!["!".to_owned(), test.into(), format!("{CODE}{code}")];
    Ok(Some(Attribute {
        differs,
        command: [source::string(command), code],
    }))
}

/// The mode, and its expression if it is a number.
fn mode(
    p: &mut Play<'_>,
    args: &mut Args,
    line: usize,
) -> Result<Option<(Attribute, Option<String>)>, Reason> {
    let Some(arg) = args.get(&["mode"]) else {
        return Ok(None);
    };
    if let Some(text) = arg.literal_text()
        && let Some(symbolic) = relative(&arg)
    {
        let differs = symbolic
            .differs()
            .ok_or_else(|| format!("the mode {text:?} is not converted"))?;
        // `chmod` keeps the special bits of a directory unless a clause names
        // them.
        let mut clauses = vec![text.to_owned()];
        for (bit, clause) in [(0o4000, "u-s"), (0o2000, "g-s"), (0o1000, "o-t")] {
            if symbolic.executable.off & bit != 0 {
                clauses.push(clause.to_owned());
            }
        }
        let command = [source::string("chmod"), source::string(&clauses.join(","))];
        return Ok(Some((Attribute { differs, command }, None)));
    }
    let (code, text) = match &args.mode_table {
        Some(table) => {
            // The table has every text that the field has.
            let key = p.open_arg(&arg, Some(&Ty::Str), line)?.present()?;
            let digits = |text: &String| text.bytes().all(|b| b.is_ascii_digit());
            if !crate::options::shown_texts(&key).iter().all(digits) {
                return Err(
                    "a symbolic mode in a loop is not converted together with recurse".into(),
                );
            }
            (format!("{table}[{}]", key.code), key.code)
        }
        None if p.left_out(&arg, &Ty::Int, line)?.is_some() => {
            return Err("mode with default(omit) is not converted together with recurse".into());
        }
        None => {
            let code = p.mode(&arg, line)?;
            let text = octal(&code);
            (code, text)
        }
    };
    let differs = vec!["!".to_owned(), "-perm".into(), format!("{CODE}{text}")];
    // With five digits, `chmod` also clears the special bits of a directory.
    let digits = match text.strip_prefix('"') {
        Some(rest) => format!("\"0{rest}"),
        // The text of a list can have three digits or four.
        None => format!("\"00$({text})\""),
    };
    let command = [source::string("chmod"), digits];
    Ok(Some((Attribute { differs, command }, Some(code))))
}

/// A literal symbolic mode that depends on the old permissions or on what the
/// path is.
pub(crate) fn relative(arg: &Arg) -> Option<Symbolic> {
    let text = arg.literal_text()?;
    let digits = text.bytes().all(|b| b.is_ascii_digit());
    if digits
        || arg
            .scalar()
            .is_some_and(|s| !matches!(s, crate::value::Scalar::Str(_)))
    {
        return None;
    }
    let mode = symbolic(text)?;
    let whole = |bits: Bits| (bits.on | bits.off) & 0o777 == 0o777;
    let same = mode.executable == mode.other;
    (!(same && whole(mode.other))).then_some(mode)
}

/// `state: directory` with `recurse: true`.
pub(crate) fn directory(
    p: &mut Play<'_>,
    args: &mut Args,
    path: &str,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let owner = owned(p, args, "owner", line)?;
    let group = owned(p, args, "group", line)?;
    let mode = mode(p, args, line)?;
    let mut step = Step::new("directory", Some(path.to_owned()));
    for (key, attribute) in [("owner", &owner), ("group", &group)] {
        if let Some(attribute) = attribute {
            step.prop(key, attribute.command[1].clone());
        }
    }
    if let Some((_, Some(code))) = &mode {
        step.prop("fullMode", code.clone());
    }
    let mode = mode.map(|(attribute, _)| attribute);
    let attributes: Vec<_> = [owner, group, mode].into_iter().flatten().collect();
    if attributes.is_empty() {
        return Ok(vec![Op::host(step)]);
    }
    p.note(line, modules::FOLLOWS_LINKS.into());
    if modules::reaches_up(path, true) {
        p.note(line, modules::ONLY_THE_LAST.into());
    }
    Ok(steps(p, Some(step), path, attributes, true, false))
}

/// `first` makes the file or the directory `path` without a mode, and a
/// relative mode changes only a part of its permissions.
pub(crate) fn changed(
    p: &mut Play<'_>,
    args: &mut Args,
    first: Step,
    path: &str,
    file: bool,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let Some((mode, None)) = mode(p, args, line)? else {
        return Err("the mode is not converted".into());
    };
    if first.head == "directory" && modules::reaches_up(path, true) {
        p.note(line, modules::ONLY_THE_LAST.into());
    }
    let first = (first.head == "directory" || !first.props.is_empty()).then_some(first);
    Ok(steps(p, first, path, vec![mode], false, file))
}
