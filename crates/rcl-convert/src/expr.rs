//! The translation of the expressions of Jinja2 into those of Runcil
//! (design/ansible.md, section 3, of rnclang/rnclang). docs/convert.md lists
//! what is translated and how; every other expression has a reason.

use std::collections::HashMap;

use rcl_value::func::regex::{Pattern, PatternError};

use crate::args::Arg;
use crate::by_system;
use crate::jinja::{self, Args, Expr, Op, Piece};
use crate::modules::{ONLY_ASCII, WRITES_NOTHING};
use crate::play::{FactSource, Found, Play, Reason};
use crate::roles::{Give, Take};
use crate::source;
use crate::template::string_code;
use crate::typed::{Absent, Field, Given, Kind, Part, Ty, Typed, level};
use crate::uses::operand_type;
use crate::value::{Scalar, is_name};

/// POSIX splitext ignores leading dots and dots in parent directories.
/// Check just the part that the input uses, as the generated regex does.
fn path_piece(path: &str, extension: bool) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    let at = match name.rsplit_once('.') {
        Some((stem, ext)) if stem.bytes().any(|b| b != b'.') => path.len() - ext.len() - 1,
        _ => path.len(),
    };
    if extension { &path[at..] } else { &path[..at] }
}

/// Only consume the pair where the source asks for the parts as strings.
fn split_path(e: &Expr) -> Option<&Expr> {
    if let Expr::Filter(path, filter, args) = e
        && filter == "splitext"
        && args.list.is_empty()
        && args.named.is_empty()
    {
        Some(path)
    } else {
        None
    }
}

/// Ansible requires the final result of a task condition to be Boolean.
/// Jinja's and/or return the selected operand. An intermediate operand
/// must therefore be Boolean only on a branch that returns it.
#[derive(Clone, Copy)]
struct Outcome {
    when_true: bool,
    when_false: bool,
}

impl Outcome {
    const CONDITION: Self = Self {
        when_true: true,
        when_false: true,
    };
    const TEST: Self = Self {
        when_true: false,
        when_false: false,
    };

    fn decoded(self, value: Typed) -> Result<Typed, Reason> {
        if value.secret {
            return Err("a condition on a protected document is not converted".into());
        }
        // A missing field without an explicit default must fail. Use a
        // string in the conversion so it can never turn into a Boolean.
        let (raw, present) = match &value.absent {
            Absent::Never => (value.code.clone(), None),
            Absent::Skipped(_) => (
                format!("default({}, \"\")", value.code),
                Some(format!("{} is present", value.at(level::SUM))),
            ),
            _ => (value.clone().present()?.code, None),
        };
        let boolean = format!("convert[bool]({raw})");
        // JSON and YAML under any have exactly these falsy values. Integer
        // and floating-point zero have distinct dynamic types.
        let empty = r#"json.decode[list[any]]('[false,null,0,0.0,"",[],{}]')"#;
        let truth = format!("{raw} not in {empty}");
        let guarded = |test: String| match &present {
            Some(p) => format!("{p} and {test}"),
            None => test,
        };
        let (code, prec) = match (self.when_true, self.when_false) {
            (true, true) => (boolean, level::ATOM),
            (false, true) => (format!("{} or {boolean}", guarded(truth)), level::OR),
            (true, false) => (
                format!(
                    "not ({}) and {boolean}",
                    guarded(format!("{raw} in {empty}"))
                ),
                level::AND,
            ),
            (false, false) => match present {
                Some(p) => (format!("{truth} if {p} else {boolean}"), level::ELSE),
                None => (truth, level::TEST),
            },
        };
        Ok(Typed {
            secret: value.secret,
            ..Typed::new(code, Ty::Bool, prec)
        })
    }
}

/// The tests that ask how a task ended.
pub(crate) const OF_RESULTS: [&str; 9] = [
    "changed",
    "change",
    "failed",
    "failure",
    "succeeded",
    "success",
    "successful",
    "skipped",
    "skip",
];

/// The names of distributions in Ansible, and their `ID` in os-release.
pub(crate) const DISTRIBUTIONS: [(&str, &str); 14] = [
    ("Debian", "debian"),
    ("Ubuntu", "ubuntu"),
    ("RedHat", "rhel"),
    ("CentOS", "centos"),
    ("Fedora", "fedora"),
    ("Rocky", "rocky"),
    ("AlmaLinux", "almalinux"),
    ("OracleLinux", "ol"),
    ("Amazon", "amzn"),
    ("Alpine", "alpine"),
    ("SLES", "sles"),
    ("openSUSE Leap", "opensuse-leap"),
    ("Archlinux", "arch"),
    ("Raspbian", "raspbian"),
];

/// The families of systems in Ansible, and those of `facts`.
pub(crate) const FAMILIES: [(&str, &str); 5] = [
    ("Debian", "debian"),
    ("RedHat", "redhat"),
    ("Suse", "suse"),
    ("Alpine", "alpine"),
    ("Archlinux", "arch"),
];

/// Distributions of Ansible that no system has on which Runcil runs. Ansible
/// calls `Red Hat Enterprise Linux` by the name `RedHat`.
const FOREIGN_DISTRIBUTIONS: [&str; 13] = [
    "FreeBSD",
    "OpenBSD",
    "NetBSD",
    "DragonFlyBSD",
    "TrueOS",
    "Solaris",
    "OmniOS",
    "OpenIndiana",
    "SmartOS",
    "Nexenta",
    "AIX",
    "HPUX",
    "Red Hat Enterprise Linux",
];

/// The same for families.
const FOREIGN_FAMILIES: [&str; 7] = [
    "FreeBSD",
    "OpenBSD",
    "NetBSD",
    "DragonFly",
    "Solaris",
    "AIX",
    "HP-UX",
];

/// `ansible_os_family | lower` for the source `fact` of the family: Runcil has
/// another name for Arch Linux, and the names of Ansible in lower case for the
/// other families.
fn lowered(fact: &str) -> Typed {
    let code = format!("\"archlinux\" if {fact} == \"arch\" else {fact}");
    Typed::new(code, Ty::Str, level::IF)
}

/// The source of the family in a value of [`lowered`].
fn lowered_family(t: &Typed) -> Option<String> {
    let (_, fact) = t.code.rsplit_once(" else ")?;
    (t.ty == Ty::Str && lowered(fact).code == t.code).then(|| fact.to_owned())
}

/// Makes a comparison of `ansible_os_family | lower` with literals one of the
/// fact itself. The names of other systems are no families, and equal to those
/// of the fact in lower case.
fn family_names(value: &mut Typed, others: &mut [Typed]) {
    let Some(fact) = lowered_family(value) else {
        return;
    };
    let name = |t: &Typed| {
        let known = t.known.as_deref()?;
        let mut names = FAMILIES.iter().map(|(name, _)| *name);
        let mut names = names.by_ref().chain(FOREIGN_FAMILIES);
        names.find(|n| n.to_ascii_lowercase() == known)
    };
    if others.iter().all(|t| name(t).is_some()) {
        *value = Typed::new(fact, Ty::Family, level::ATOM);
        for other in others {
            if let Some(name) = name(other) {
                *other = Typed::text(name);
            }
        }
        return;
    }
    let arch = |t: &Typed| matches!(t.known.as_deref(), None | Some("arch" | "archlinux"));
    if !others.iter().any(arch) {
        *value = Typed::new(fact, Ty::Str, level::ATOM);
    }
}

/// Whether `name` is a system on which Runcil does not run, in lower case.
pub(crate) fn foreign_name(name: &str) -> bool {
    let mut names = FOREIGN_DISTRIBUTIONS.iter().chain(&FOREIGN_FAMILIES);
    names.any(|n| n.to_ascii_lowercase() == name)
}

/// These names normally read the host. A caller can supply a value instead.
pub(crate) fn host_variable(name: &str) -> bool {
    matches!(
        name,
        "inventory_hostname" | "inventory_hostname_short" | "group_names"
    )
}

/// The two ends of a literal inventory group. The boolean selects the last.
fn group_end(e: &Expr) -> Option<(&str, bool)> {
    let (list, last) = match e {
        Expr::Index(list, index) => match index.as_ref() {
            Expr::Int(0) => (list, false),
            Expr::Int(-1) => (list, true),
            _ => return None,
        },
        Expr::Filter(list, filter, args)
            if args == &Args::default() && matches!(filter.as_str(), "first" | "last") =>
        {
            (list, filter == "last")
        }
        _ => return None,
    };
    let Expr::Attr(groups, name) = list.as_ref() else {
        return None;
    };
    matches!(groups.as_ref(), Expr::Name(n) if n == "groups").then_some((name, last))
}

/// Whether the name of a variable is that of a fact that expressions read.
pub(crate) fn is_fact(name: &str) -> bool {
    matches!(
        name.strip_prefix("ansible_"),
        Some(
            "pkg_mgr"
                | "kernel"
                | "distribution"
                | "os_family"
                | "distribution_major_version"
                | "distribution_version"
                | "distribution_release"
                | "nodename"
                | "hostname"
                | "architecture"
                | "machine"
                | "system"
                | "service_mgr"
        )
    )
}

/// The variable whose binding can shadow a gathered machine fact.
fn machine_fact(e: &Expr) -> Option<&str> {
    match e {
        Expr::Name(n) if matches!(n.as_str(), "ansible_architecture" | "ansible_machine") => {
            Some(n)
        }
        _ => match crate::uses::name(e).as_deref()? {
            "ansible_facts.architecture" | "ansible_facts.machine" => Some("ansible_facts"),
            _ => None,
        },
    }
}

/// The reason for something of Jinja2 or Python that is not in the list.
fn unknown(what: impl std::fmt::Display) -> Reason {
    format!("{what} is not converted")
}

/// A list filter with no arguments leaves a list literal unchanged.
/// Stop at any other filter or expression so a computed list still
/// needs the usual checks for a platform comparison.
fn list_literal(mut e: &Expr) -> Option<&[Expr]> {
    while let Expr::Filter(inner, name, args) = e
        && name == "list"
        && args == &Args::default()
    {
        e = inner;
    }
    match e {
        Expr::List(items) => Some(items),
        _ => None,
    }
}

/// The value of a literal expression in the text of the input.
fn literal(e: &Expr) -> bool {
    match e {
        Expr::Str(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) => true,
        Expr::List(items) => items.iter().all(literal),
        Expr::Dict(entries) => entries.is_empty(),
        _ => false,
    }
}

/// A repeated string key keeps its first position and gets its last value.
/// Never erase an expression that could fail or reorder a computed key.
fn dictionary(entries: &[(Expr, Expr)]) -> Result<Vec<(&Expr, &Expr)>, Reason> {
    let mut positions = HashMap::new();
    let mut out: Vec<(&Expr, &Expr)> = Vec::with_capacity(entries.len());
    let fixed = entries.iter().all(|(key, _)| matches!(key, Expr::Str(_)));
    for (key, value) in entries {
        if let Expr::Str(name) = key {
            let i = *positions.entry(name).or_insert(out.len());
            if let Some((_, previous)) = out.get_mut(i) {
                if !fixed || !literal(previous) {
                    return Err("a repeated key with a computed key or an earlier expression is not converted".into());
                }
                *previous = value;
                continue;
            }
        }
        out.push((key, value));
    }
    Ok(out)
}

/// A number with a fraction. Python writes a very small and a very large one
/// with an exponent, which Runcil does not.
fn float(f: f64, raw: &str) -> Result<Typed, Reason> {
    if f != 0.0 && !(1e-4..1e16).contains(&f.abs()) {
        return Err(format!(
            "the number {raw} is not converted: Ansible and Runcil write it differently"
        ));
    }
    Ok(Typed::new(format!("{f:?}"), Ty::Float, level::ATOM))
}

/// Split a single decimal placeholder from its literal surroundings.
/// A pair of percent signs is text and consumes no argument.
fn decimal_field(mut pattern: &str) -> Option<(String, usize, String)> {
    let mut field = None;
    let mut text = String::new();
    while let Some((before, after)) = pattern.split_once('%') {
        text.push_str(before);
        if let Some(rest) = after.strip_prefix('%') {
            text.push('%');
            pattern = rest;
            continue;
        }
        if field.is_some() {
            return None;
        }
        let (flags, rest) = after.split_once('d')?;
        let width = if flags.is_empty() {
            1
        } else {
            let digits = flags.strip_prefix('0')?;
            if !digits.bytes().all(|b| b.is_ascii_digit()) || digits.starts_with('0') {
                return None;
            }
            digits
                .parse::<usize>()
                .ok()
                .filter(|w| (1..=20).contains(w))?
        };
        field = Some((std::mem::take(&mut text), width));
        pattern = rest;
    }
    text.push_str(pattern);
    let (prefix, width) = field?;
    Some((prefix, width, text))
}

impl Play<'_> {
    /// Translates an expression. `want` is the type that its place needs, if
    /// one is known: a variable that nothing defines gets it. What is computed
    /// from a secret is one too, whatever the operation and its type.
    pub(crate) fn expr(
        &mut self,
        e: &Expr,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        let around = std::mem::take(&mut self.st.sensitive);
        let value = self.checked_value(e, |p| p.value_of(e, want, line));
        let read = std::mem::replace(&mut self.st.sensitive, around);
        let mut t = value?;
        t.secret |= read;
        self.st.sensitive |= t.secret;
        // A role normally accepts a scalar where it expects text. That
        // would turn true into "True" before the body reaches the encoder.
        if self.st.in_json_body
            && !t.secret
            && t.ty == Ty::Str
            && let Some(take) = self.st.takes.iter_mut().find(|take| take.ident == t.code)
            && take.checked_type.is_none()
        {
            take.checked_type = Some("str");
        }
        Ok(t)
    }

    fn value_of(&mut self, e: &Expr, want: Option<&Ty>, line: usize) -> Result<Typed, Reason> {
        if let Some(passed) = self.passed(e, want, line) {
            return passed;
        }
        if let Some(home) = self.passwd_home(e, line)? {
            return Ok(home);
        }
        if let Some(member) = self.found_member(e) {
            return member;
        }
        match e {
            Expr::Str(s) => Ok(Typed::text(s)),
            Expr::Int(n) => Ok(Typed::new(n.to_string(), Ty::Int, level::ATOM)),
            Expr::Float(f) => float(*f, &format!("{f:?}")),
            Expr::Bool(b) => Ok(Typed::bool(*b)),
            Expr::None => Err("none is converted only in a comparison".into()),
            Expr::Name(n) => {
                let mut value = self.named(n, want, line)?;
                if value.ty == Ty::Str
                    && self.st.takes.iter().any(|t| t.ident == value.code)
                    && !value.given.string_params.contains(&value.code)
                {
                    value.given.string_params.push(value.code.clone());
                }
                Ok(value)
            }
            Expr::List(items) => {
                let element = match want {
                    Some(Ty::List(t)) => Some(t.as_ref()),
                    _ => None,
                };
                let mut parts = Vec::new();
                for item in items {
                    parts.push(self.expr(item, element, line)?);
                }
                self.list_of(parts, "item")
            }
            Expr::Dict(entries) => {
                let mut fields = Vec::new();
                let element = match want {
                    Some(Ty::Map(t)) => Some(t.as_ref()),
                    _ => None,
                };
                for (k, v) in dictionary(entries)? {
                    let key = match k {
                        Expr::Str(k) => MapKey::Name(k.clone()),
                        _ if element.is_none() => {
                            return Err("a mapping with a computed key is not converted".into());
                        }
                        k => {
                            let key = self.expr(k, Some(&Ty::Str), line)?;
                            if key.ty != Ty::Str {
                                return Err(NON_STRING_KEY.into());
                            }
                            MapKey::Code(crate::typed::quoted(&key.into_parts()?))
                        }
                    };
                    fields.push((key, self.expr(v, element, line)?));
                }
                match element {
                    Some(t) => self.map_of(fields, t),
                    None => record_of(fields.into_iter().map(|(k, v)| (k.name(), v)).collect()),
                }
            }
            Expr::Attr(base, name) => self.attr(base, name, line),
            Expr::Index(base, index) => self.index(base, index, line),
            Expr::Neg(a) => {
                let a = self.expr(a, want, line)?.present()?;
                match a.ty {
                    Ty::Int | Ty::Float => {
                        let code = format!("-{}", a.at(level::ATOM));
                        Ok(Typed::new(code, a.ty, level::PRODUCT))
                    }
                    _ => Err("a minus before a value that is no number is not converted".into()),
                }
            }
            Expr::Not(a) => Ok(self.truth(a, line)?.negated()),
            Expr::And(a, b) => self.and_value(a, b, want, line),
            Expr::Or(..) => self.or_value(&alternatives(e), want, line),
            Expr::If(a, test, b) => {
                let Some(b) = b else {
                    return Err("an if without else is not converted: write the other value".into());
                };
                let test = self.truth(test, line)?;
                match test.constant() {
                    Some(true) => return self.expr(a, want, line)?.present(),
                    Some(false) => return self.expr(b, want, line)?.present(),
                    None => {}
                }
                let then = self
                    .under(&test.yes, |p| p.expr(a, want, line))?
                    .present()?;
                let other = self.under(&test.no, |p| p.expr(b, want, line))?.present()?;
                choice(&test, then, other)
                    .ok_or_else(|| "the two values of an if have different types".into())
            }
            Expr::Op(op, a, b) => self.operator(*op, a, b, want, line),
            Expr::Filter(a, name, args) => self.filter(a, name, args, want, line),
            Expr::Test(a, name, args) => self.is(a, name, args, line),
            Expr::Call(f, args) if matches!(f.as_ref(), Expr::Attr(_, n) if METHODS.contains(&n.as_str())) =>
            {
                let Expr::Attr(e, name) = f.as_ref() else {
                    unreachable!("the guard has the form");
                };
                self.method(e, name, args, line)
            }
            Expr::Call(f, args) => Err(match f.as_ref() {
                Expr::Name(n) if matches!(n.as_str(), "lookup" | "query" | "q") => {
                    let plugin = match args.list.first() {
                        Some(Expr::Str(s)) => format!(" {s}"),
                        _ => String::new(),
                    };
                    format!(
                        "the lookup{plugin} is not converted: give the value as a parameter, or write the file with @embed"
                    )
                }
                Expr::Name(n) => unknown(format!("the function {n} of Jinja2")),
                Expr::Attr(_, n) => {
                    format!("the method {n} of Python is not converted: use a function of Runcil")
                }
                _ => unknown("a call"),
            }),
        }
    }

    /// Runs `f` where every reference of `known` has a value.
    pub(crate) fn under<T>(&mut self, known: &[String], f: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.st.known.len();
        self.st.known.extend_from_slice(known);
        let out = f(self);
        self.st.known.truncate(before);
        out
    }

    fn is_known(&self, code: &str) -> bool {
        self.st.known.iter().any(|k| k == code)
    }

    /// The value of `a and b`, which is one of the operands: `b` where `a`
    /// counts as true, and else `a`.
    fn and_value(
        &mut self,
        a: &Expr,
        b: &Expr,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        let (left, right) = (operand_type(a), operand_type(b));
        let first = self.expr(a, right.as_ref().or(want), line)?.present()?;
        let test = self.truth_of_value(&first)?;
        if first.ty == Ty::Bool && test.constant() == Some(false) {
            return Ok(first);
        }
        let second = self
            .under(&test.yes, |p| p.expr(b, left.as_ref().or(want), line))?
            .present()?;
        if first.ty == Ty::Bool && second.ty == Ty::Bool {
            return Ok(both(first, second));
        }
        // What does not count as true is the empty value of its type.
        let empty = match &first.ty {
            Ty::Str => Typed::text(""),
            Ty::Int => Typed::new("0", Ty::Int, level::ATOM),
            Ty::List(_) => Typed::word("[]", Ty::Empty, level::ATOM),
            _ => first,
        };
        choice(&test, second, empty).ok_or_else(|| operands("and"))
    }

    /// The value of `a or b or c`: the first of them that counts as true, and
    /// else the last one.
    fn or_value(
        &mut self,
        list: &[&Expr],
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        let literal = list.iter().find_map(|e| operand_type(e));
        let want = literal.as_ref().or(want);
        match list {
            [] => Err("an or without operands".into()),
            [last] => self.expr(last, want, line)?.present(),
            [first, rest @ ..] => {
                let (test, value) = self.chosen(first, want, line)?;
                if test.constant() == Some(true) {
                    return Ok(nonempty(value));
                }
                let other = self.under(&test.no, |p| p.or_value(rest, want, line))?;
                if value.ty == Ty::Bool && other.ty == Ty::Bool {
                    return Ok(either(value, other));
                }
                choice(&test, nonempty(value), other).ok_or_else(|| operands("or"))
            }
        }
    }

    /// An operand of `or`: the condition that takes it, and its value there.
    /// `c and x` gives `x`, as in `c and x or y`.
    fn chosen(
        &mut self,
        e: &Expr,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<(Typed, Typed), Reason> {
        if let Expr::And(c, x) = e {
            let c = self.truth(c, line)?;
            let (test, value) = self.under(&c.yes, |p| p.chosen(x, want, line))?;
            let test = both(c, test);
            // A Boolean that is taken is true, and so is the condition.
            let bool = value.ty == Ty::Bool;
            return Ok((test.clone(), if bool { test } else { value }));
        }
        let value = self.expr(e, want, line)?.present()?;
        Ok((self.truth_of_value(&value)?, value))
    }

    /// The variables that the parameters `idents` of this file stand for.
    pub(crate) fn names_of<'s>(&self, idents: impl Iterator<Item = &'s str>) -> Vec<String> {
        idents
            .filter_map(|ident| self.st.takes.iter().find(|take| take.ident == ident))
            .map(|take| take.name.clone())
            .collect()
    }

    /// Whether Jinja2 counts a value as true. A literal says it itself.
    fn truth_of_value(&mut self, t: &Typed) -> Result<Typed, Reason> {
        match &t.known {
            Some(text) if t.parts.is_some() => Ok(Typed::bool(!text.is_empty())),
            _ => self.truth_of(Typed {
                known: None,
                parts: None,
                ..t.clone()
            }),
        }
    }

    /// A Jinja test only needs truthiness. A task guard additionally
    /// checks the type of the operand selected by short-circuit evaluation.
    pub(crate) fn truth(&mut self, e: &Expr, line: usize) -> Result<Typed, Reason> {
        self.truth_in(e, line, Outcome::TEST)
    }

    fn truth_in(&mut self, e: &Expr, line: usize, outcome: Outcome) -> Result<Typed, Reason> {
        if matches!(e, Expr::And(..) | Expr::Or(..)) {
            self.checked_value(e, |p| p.truth_inner(e, line, outcome))
        } else {
            self.truth_inner(e, line, outcome)
        }
    }

    fn truth_inner(&mut self, e: &Expr, line: usize, outcome: Outcome) -> Result<Typed, Reason> {
        match e {
            Expr::And(a, b) => {
                let left = self.truth_in(
                    a,
                    line,
                    Outcome {
                        when_true: false,
                        ..outcome
                    },
                )?;
                // Ansible does not read the right side then.
                if left.constant() == Some(false) {
                    return Ok(left);
                }
                let right = self.under(&left.yes, |p| p.truth_in(b, line, outcome))?;
                Ok(both(left, right))
            }
            Expr::Or(a, b) => {
                let left = self.truth_in(
                    a,
                    line,
                    Outcome {
                        when_false: false,
                        ..outcome
                    },
                )?;
                if left.constant() == Some(true) {
                    return Ok(left);
                }
                let right = self.under(&left.no, |p| p.truth_in(b, line, outcome))?;
                Ok(either(left, right))
            }
            _ => {
                let t = self.expr(e, Some(&Ty::Bool), line)?;
                if t.ty == Ty::Any {
                    outcome.decoded(t)
                } else {
                    self.truth_of(t)
                }
            }
        }
    }

    fn truth_of(&mut self, t: Typed) -> Result<Typed, Reason> {
        if t.ty == Ty::Bool {
            return t.present();
        }
        if let Some(text) = &t.known {
            // Every text that is not empty is true for Jinja2, also "no".
            if matches!(
                text.to_ascii_lowercase().as_str(),
                "yes" | "no" | "true" | "false" | "on" | "off" | "y" | "n" | "0" | "1"
            ) {
                return Err(format!(
                    "a condition on the text {text:?} is not converted: every text but the empty one is true for Jinja2"
                ));
            }
        }
        let ty = t.ty.clone();
        let t = t.present()?;
        let one = |code: String, op: &str, not: &str, other: &str| {
            Typed::test(
                format!("{code} {op} {other}"),
                level::TEST,
                format!("{code} {not} {other}"),
                level::TEST,
            )
        };
        if ty == Ty::Str {
            self.reads_text(&t.given, false)?;
        }
        let out = match ty {
            Ty::Str => one(t.at(level::SUM), "!=", "==", "\"\""),
            Ty::Int => one(t.at(level::SUM), "!=", "==", "0"),
            Ty::Float => one(t.at(level::SUM), "!=", "==", "0.0"),
            Ty::List(_) | Ty::Map(_) => one(format!("len({})", t.code), ">", "==", "0"),
            Ty::Any => {
                return Err("a condition on a value of a decoded document is not converted: compare it with a value".into());
            }
            _ => return Err("a condition on a value that is no Boolean is not converted".into()),
        };
        Ok(Typed {
            secret: t.secret,
            ..out
        })
    }

    /// The value of a name.
    pub(crate) fn named(
        &mut self,
        name: &str,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        // A magic variable belongs to the invocation. A play variable of
        // the same name cannot change the mode that the engine supplies.
        if name == "ansible_check_mode" {
            return Ok(Typed::new("run.dryRun".to_owned(), Ty::Bool, level::ATOM));
        }
        if matches!(
            name,
            "role_name" | "ansible_role_name" | "role_path" | "playbook_dir"
        ) && self
            .outer
            .sources
            .role
            .as_ref()
            .is_some_and(|(called, _)| called == crate::roles::PLAYBOOK_ROLE)
            && self.local_binding(name).is_none()
        {
            self.check_role_directory()?;
            if name != "playbook_dir" {
                return self.named("playbook_dir", want, line);
            }
        }
        if matches!(name, "role_name" | "ansible_role_name")
            && (self.role.is_some() || self.outer.sources.role.is_some())
            && self.local_binding(name).is_none()
        {
            return Ok(Typed::text(&self.role_name(name == "ansible_role_name")));
        }
        let found = self.var(name)?;
        if found.is_none()
            && matches!(name, "ansible_distribution" | "ansible_os_family")
            && self.project.in_inventory(name)
        {
            return Err(format!(
                "the inventory also defines {name}. Use an explicit variable for the intended name"
            ));
        }
        if found.is_none() && name == "ansible_pkg_mgr" && self.project.in_inventory(name) {
            return Err("the inventory also defines ansible_pkg_mgr. Use an explicit variable for the intended package manager".into());
        }
        if found.is_none() && name == "ansible_kernel" && self.project.in_inventory(name) {
            return Err("the inventory also defines ansible_kernel. Use an explicit variable for the intended kernel release".into());
        }
        if found.is_none()
            && let Some(b) = self.hinted(name, line)
        {
            return Ok(self.bound(&b?));
        }
        if let Some(found) = found {
            return match found {
                Found::Value(v) => {
                    // Each value stands in the one before: a cycle of
                    // variables ends here, before the stack does.
                    if self.st.open.len() >= 40 || self.st.open.iter().any(|n| n == name) {
                        return Err(crate::play::CYCLE.into());
                    }
                    self.st.open.push(name.to_owned());
                    let out = self.variable_value(name, &v, want, line);
                    self.st.open.pop();
                    out
                }
                Found::Bound(b) if b.pair => Err(format!(
                    "read {name} at index 0 or 1 instead of the whole subelements pair"
                )),
                Found::Bound(b) if self.st.inside.contains(&b.ident) => Err(format!(
                    "the default of {name} in its role reads a fact, and only the role has the value: set {name} in the vars of the play"
                )),
                Found::Bound(b) if matches!(b.ty, Ty::FileMatch | Ty::Result(Kind::Find)) => {
                    Err("read the path of a find entry or a field of the search result".into())
                }
                Found::Bound(b) => Ok(self.bound(&b)),
                Found::Hidden(reason) => Err(reason),
            };
        }
        if crate::inventory::is_login(name) {
            // The inventory is independent of the transport, sudo and
            // gathered facts. The user of a host can be missing.
            let code = self.login_field(line);
            let absent = if self.st.known.contains(&code) {
                Absent::Never
            } else {
                self.stand_in(name, &Ty::Str)
                    .unwrap_or_else(|| Absent::Undefined(name.to_owned()))
            };
            return Ok(Typed {
                absent,
                ..Typed::new(code, Ty::Str, level::ATOM)
            });
        }
        if let Some(fact) = name.strip_prefix("ansible_") {
            // Another caller of the module can have a variable with the name.
            self.observed.insert(name.to_owned());
            return self.fact(fact, line);
        }
        if host_variable(name) {
            self.observed.insert(name.to_owned());
        }
        match name {
            "inventory_hostname" => Ok(Typed::word(
                format!("{}.name", self.host(line)),
                Ty::Str,
                level::ATOM,
            )),
            "inventory_hostname_short" => Ok(Typed::word(
                format!("split({}.name, \".\")[0]", self.host(line)),
                Ty::Str,
                level::ATOM,
            )),
            "group_names" => {
                let host = self.host(line);
                let code = if self.project.has_all_group() {
                    let g = self.iteration();
                    format!("[{g} for {g} in {host}.groups when {g} != \"all\"]")
                } else {
                    format!("{host}.groups")
                };
                Ok(Typed::new(code, Ty::strings(), level::ATOM))
            }
            "hostvars" | "groups" | "play_hosts" => Err(format!(
                "{name} is not converted: a scenario that reads other hosts has a parameter of the type Inventory"
            )),
            "omit" => Err("omit is converted only as default(omit)".into()),
            "loop" => Err("the variable loop of Jinja2 is not converted".into()),
            "playbook_dir" => {
                // A play of another directory cannot use the same module.
                self.scoped_source = true;
                let book = self.outer.sources.book.clone();
                if let Some(book) = book
                    .as_deref()
                    .filter(|book| self.project.is_elsewhere(book))
                {
                    return Err(format!(
                        "playbook_dir of an imported playbook in another directory is not converted: it is {} there, and the run has one playbook_dir for all plays",
                        book.display()
                    ));
                }
                // A scenario can move after conversion. Only its caller knows
                // which controller tree contains the original playbook.
                let b = self.parameter(name, Ty::Str, None, false, line)?;
                let place = match book.filter(|book| !book.as_os_str().is_empty()) {
                    Some(book) => format!("the playbook, {} here,", book.display()),
                    None => "the entry playbook".to_owned(),
                };
                self.note(
                    line,
                    format!(
                        "give {} the absolute directory of {place} on the controller",
                        b.ident
                    ),
                );
                Ok(self.bound(&b))
            }
            n if crate::play::magic(n) => {
                Err(format!("the variable {name} of Ansible is not converted"))
            }
            _ => {
                let use_ = self.uses.get(name).cloned().unwrap_or_default();
                let ty = match (self.possible_type(name), &use_.kind()) {
                    (Some(Ty::Empty), _) => Ty::strings(),
                    (Some(a), Some(b)) => crate::uses::joined(&a, b),
                    (Some(ty), None) => ty,
                    (None, Some(ty)) => ty.clone(),
                    // A role before this place can say more than a test.
                    (None, None) => crate::uses::record(name, &self.uses)
                        .or_else(|| self.left.get(name).cloned())
                        .unwrap_or_else(|| want.unwrap_or(&Ty::Str).clone()),
                };
                let default = match use_.defaults.as_slice() {
                    [one] if literal(one) && !use_.tested => {
                        Some(self.expr(one, Some(&ty), line)?)
                    }
                    _ => None,
                };
                let nullable = use_.tested || (default.is_none() && !use_.defaults.is_empty());
                // `forward args` would give the role null for its default.
                if nullable && let Some(role) = self.computed_in.get(name) {
                    return Err(format!(
                        "{name} has a default in the role {role} that reads other variables, and this place asks whether it has a value: give {name} a value in the vars of the play"
                    ));
                }
                let ty = match &default {
                    Some(d) if d.ty == Ty::Empty => Ty::strings(),
                    Some(d) => d.ty.clone(),
                    None => ty,
                };
                let given = default.as_ref().map(|d| d.given.clone());
                let given = given.unwrap_or_default().open();
                let assumed = default.is_some() && !nullable;
                let b = self.parameter(name, ty, default.map(|d| d.code), nullable, line)?;
                self.gives(name, given.clone());
                if assumed {
                    self.assume(&b.ident);
                }
                Ok(Typed {
                    given,
                    ..self.bound(&b)
                })
            }
        }
    }

    /// Whether the variable of this parameter has no value in Ansible if the
    /// caller gives none. The parameter has one, for a certain place.
    pub(crate) fn can_miss(&self, ident: &str) -> bool {
        self.st.omitted.contains(ident) || self.st.assumed.contains(ident)
    }

    /// The default of this parameter, the last one, comes from the filter
    /// `default`. For Ansible the variable has no value without a caller, and
    /// `default(omit)` has to know that.
    pub(crate) fn assume(&mut self, ident: &str) {
        self.st.assumed.insert(ident.to_owned());
        if let Some(take) = self.st.takes.last_mut() {
            take.assumed = true;
        }
    }

    /// The user of the host, before any overrides of the login session.
    pub(crate) fn login_field(&mut self, line: usize) -> String {
        self.project.reads_login.set(true);
        format!("{}.user", self.host(line))
    }

    /// The parameter that gives the host of a run over an inventory.
    pub(crate) fn host(&mut self, line: usize) -> String {
        if let Some(ident) = &self.st.host {
            return ident.clone();
        }
        let ident = self.free_ident("host");
        // Without an inventory nothing else gives it.
        let host = self.project.host();
        let default = host.map(|name| format!("{{name: {}}}", source::string(&name)));
        self.st.file.params.push(source::Param {
            doc: vec!["The host of the inventory, in a run over an inventory.".into()],
            name: ident.clone(),
            ty: "Host".into(),
            default: default.clone(),
            secret: false,
        });
        self.st.takes.push(Take {
            name: "inventory_hostname".into(),
            ident: ident.clone(),
            ty: Ty::Any,
            default_yaml_type: None,
            checked_type: None,
            default: None,
            nullable: false,
            constant: false,
            computed: false,
            assumed: false,
            inherited: false,
            origin: None,
            private: false,
            given: Given::word(),
            give: Give::Host,
            doc: Vec::new(),
        });
        if default.is_none() {
            self.note(
                line,
                format!(
                    "the play reads its host: a run with --inventory gives it to the parameter {ident}"
                ),
            );
        }
        self.st.host = Some(ident.clone());
        ident
    }

    /// Read the release from the same observation as the kernel name.
    pub(crate) fn kernel_release(&mut self) -> Result<Typed, Reason> {
        let value = match self.st.gathering {
            FactSource::Observe if self.st.gather_subset => {
                return Err("gather_subset can omit kernel. Use an explicit variable for the kernel release".into());
            }
            FactSource::Observe => format!("{}.kernelRelease", self.facts()),
            FactSource::FromCaller => {
                if let Some(name) = &self.st.kernel_release {
                    name.clone()
                } else {
                    let name = self.free_ident("kernelRelease");
                    self.observed_parameter(
                        "kernel", &name, "The release of the kernel at the start of the play.", Give::KernelRelease,
                    );
                    self.st.kernel_release = Some(name.clone());
                    name
                }
            }
            FactSource::Unavailable => return Err(
                "kernel needs gather_facts at the start of the play. A cached or later observation is not converted".into(),
            ),
        };
        Ok(Typed::word(value, Ty::Str, level::ATOM))
    }

    /// A fact, without `ansible_` before its name.
    fn fact(&mut self, name: &str, line: usize) -> Result<Typed, Reason> {
        match name {
            "pkg_mgr" => return self.package_manager(line),
            "kernel" => return self.kernel_release(),
            "host" => {
                let host = self.host(0);
                let code = format!("{host}.address ?? {host}.name");
                return Ok(Typed::word(code, Ty::Str, level::ELSE));
            }
            "env" | "user_id" | "user_dir" => {
                return Err(format!(
                    "ansible_{name} is not converted: read the user of the session with facts.user"
                ));
            }
            _ => {}
        }
        let (code, ty, level) = match name {
            "distribution" => (".os.id", Ty::Distribution, level::ATOM),
            "os_family" => (".os.family", Ty::Family, level::ATOM),
            "distribution_major_version" => (".os.major ?? 0", Ty::Major, level::ELSE),
            "distribution_version" => (".os.version", Ty::Str, level::ATOM),
            "nodename" => (".hostname", Ty::Str, level::ATOM),
            "architecture" | "machine" => (".machine", Ty::Str, level::ATOM),
            "system" => (".kernel", Ty::Str, level::ATOM),
            // Some systems have no name of a release.
            "distribution_release" => {
                let code = format!("{}.os.codename ?? \"\"", self.facts());
                return Ok(Typed::new(code, Ty::Str, level::ELSE));
            }
            "service_mgr" => {
                let ident = match self.st.systemd.clone() {
                    Some(ident) => ident,
                    None => self.free_ident("systemd"),
                };
                self.st.systemd = Some(ident.clone());
                let code = format!("{ident}.output != null");
                return Ok(Typed::new(code, Ty::ServiceManager, level::TEST));
            }
            "hostname" => {
                let facts = self.facts();
                let code = format!("split({facts}.hostname, \".\")[0]");
                return Ok(Typed::word(code, Ty::Str, level::ATOM));
            }
            _ => {
                return Err(format!(
                    "the fact ansible_{name} is not converted: read it with a step, such as exec.read"
                ));
            }
        };
        Ok(Typed::word(format!("{}{code}", self.facts()), ty, level))
    }

    /// The name of the step `facts`, which stands before every other step.
    pub(crate) fn facts(&mut self) -> String {
        if let Some(ident) = &self.st.facts {
            return ident.clone();
        }
        let ident = self.free_ident("system");
        self.st.facts = Some(ident.clone());
        ident
    }

    /// The value of an argument.
    pub(crate) fn arg(&mut self, a: &Arg, want: Option<&Ty>, line: usize) -> Result<Typed, Reason> {
        match a {
            Arg::Scalar { value, raw, .. } => match value {
                Scalar::Str(s) => Ok(Typed::text(s)),
                Scalar::Int(n) => Ok(Typed::new(n.to_string(), Ty::Int, level::ATOM)),
                Scalar::Bool(b) => Ok(Typed::bool(*b)),
                Scalar::Float(f) => float(*f, raw),
                Scalar::Null => Err("a value is empty".into()),
                Scalar::Vault => Err("a value under !vault is not converted".into()),
                Scalar::Other(reason) => Err(reason.clone()),
                Scalar::Template(t) => self.template(t, want, line),
            },
            Arg::List(items) => {
                let element = match want {
                    Some(Ty::List(t)) => Some(t.as_ref()),
                    _ => None,
                };
                let mut parts = Vec::new();
                for item in items {
                    parts.push(self.arg(item, element, line)?);
                }
                self.list_of(parts, "item")
            }
            Arg::Map(entries) => {
                let mut fields = Vec::new();
                for (k, v) in entries {
                    let want = match want {
                        Some(Ty::Map(t)) => Some(t.as_ref()),
                        _ => None,
                    };
                    fields.push((k.text.clone(), self.arg(v, want, line)?));
                }
                if let Some(Ty::Map(t)) = want {
                    if entries.iter().any(|(key, _)| !key.string) {
                        return Err(NON_STRING_KEY.into());
                    }
                    let named = fields.into_iter().map(|(k, v)| (MapKey::Name(k), v));
                    return self.map_of(named.collect(), t);
                }
                let mut record = record_of(fields)?;
                let others = entries.iter().filter(|(k, _)| !k.string);
                record.given.others = others.map(|(k, _)| k.text.clone()).collect();
                Ok(record)
            }
        }
    }

    /// The value of a string with parts of Jinja2. A string that is one
    /// expression has the type of the expression.
    pub(crate) fn template(
        &mut self,
        text: &str,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        let pieces = jinja::pieces(text).map_err(|e| unread(text, &e))?;
        if let [Piece::Insert(e)] = pieces.as_slice() {
            // A string that is one `{% if %}` without `{% else %}`, or one that
            // stands in a text, where a number is its digits.
            let statement = matches!(e, Expr::If(..)) && jinja::has_statements(text);
            let filled = match statement {
                true if want == Some(&Ty::Str) => Some(closed(e, true)),
                true if open(e) => Some(closed(e, false)),
                _ => None,
            };
            if filled.is_some() && open(e) {
                self.note(line, WRITES_NOTHING.to_owned());
            }
            return self
                .expr(filled.as_ref().unwrap_or(e), want, line)
                .map_err(|r| self.about(text, r));
        }
        self.joined_template(text, &pieces, line, false)
    }

    /// The mixed text of an assertion can show the choices that a condition
    /// rejected. A single expression still keeps its original type.
    pub(crate) fn assertion_message(&mut self, a: &Arg, line: usize) -> Result<Typed, Reason> {
        if let Some(Scalar::Template(text)) = a.scalar() {
            let pieces = jinja::pieces(text).map_err(|e| unread(text, &e))?;
            if pieces.len() > 1 {
                return self.joined_template(text, &pieces, line, true);
            }
        }
        self.text_of(a, line)
    }

    fn joined_template(
        &mut self,
        text: &str,
        pieces: &[Piece],
        line: usize,
        assertion: bool,
    ) -> Result<Typed, Reason> {
        let around = std::mem::take(&mut self.st.sensitive);
        let parts = if !text.contains(['\n', '\r'])
            && let Some(nodes) = crate::tree::repeated_text(pieces)
        {
            self.inline(&nodes, line)
        } else {
            self.text_parts(pieces, line, assertion)
        };
        let secret = std::mem::replace(&mut self.st.sensitive, around);
        self.st.sensitive |= secret;
        Ok(Typed {
            secret,
            ..Typed::joined(parts.map_err(|r| self.about(text, r))?)
        })
    }

    /// A list of strings inside an assertion message. Python prefers single
    /// quotes unless only a double-quoted string avoids escaping a quote.
    /// Remove the JSON delimiters before unescaping embedded double quotes
    /// so that a trailing backslash cannot eat the closing delimiter.
    fn show_choices(&mut self, value: Typed) -> Result<Typed, Reason> {
        self.st.sensitive |= value.secret;
        match &value.ty {
            Ty::Empty => {
                value.present()?;
                return Ok(Typed::text("[]"));
            }
            Ty::List(element) if **element == Ty::Str => {}
            _ => return Ok(value),
        }
        let list = value.present()?;
        let item = self.free_ident("choice");
        let text = format!(r#"regex.replace(json({item}), '^"|"$', "")"#);
        let single = format!(r#""'" + replace(replace({text}, "\\\"", "\""), "'", "\\'") + "'""#);
        let double = format!(r#"contains({item}, "'") and not contains({item}, "\"")"#);
        let one = format!("json({item}) if {double} else {single}");
        let code = format!(
            r#""[" + join([({one}) for {item} in {}], ", ") + "]""#,
            list.at(level::OR)
        );
        Ok(Typed::new(code, Ty::Str, level::SUM))
    }

    /// The parts of a text from its pieces.
    pub(crate) fn text_parts(
        &mut self,
        pieces: &[Piece],
        line: usize,
        assertion: bool,
    ) -> Result<Vec<Part>, Reason> {
        let mut out = Vec::new();
        let mut bare = false;
        for piece in pieces {
            match piece {
                Piece::Text(t) => out.push(Part::Text(t.clone())),
                Piece::Insert(e) => {
                    let value = self.inserted(e, line)?;
                    let value = if assertion {
                        self.show_choices(value)?
                    } else {
                        value
                    };
                    // A command line gives its pieces one by one, and it has
                    // rules of its own for quotes.
                    if pieces.len() > 1 {
                        self.note_quotes(&out, &value.code, line)?;
                    }
                    bare = matches!(value.ty, Ty::Int | Ty::Float | Ty::Bool);
                    out.extend(value.into_parts()?);
                }
                Piece::Tag(tag, _) => {
                    let word = tag.split_whitespace().next().unwrap_or_default();
                    return Err(format!(
                        "{{% {word} %}} in a string is not converted: write the value with if and else, or a template"
                    ));
                }
            }
        }
        if bare && matches!(pieces, [_, Piece::Text(end)] if end.bytes().all(|b| b == b'\n')) {
            self.note(line, "Ansible 2.19 and later write a number or a Boolean without the line break behind it, and the scenario writes the line break".into());
        }
        // Ansible ends the result with the line breaks of the template, but
        // it adds only those that the last value does not bring.
        if let [.., Piece::Insert(_), Piece::Text(end)] = pieces
            && end.bytes().all(|b| b == b'\n')
            && let [before @ .., Part::Text(_)] = out.as_slice()
        {
            let breaks = |text: &str| text.len() - text.trim_end_matches('\n').len();
            let missing = end
                .len()
                .saturating_sub(breaks(&crate::typed::shown(before)));
            // The value of a run can bring one where the input has such a text.
            let part = match before.last() {
                Some(Part::Code(c))
                    if c.known.is_none() && c.given.texts.iter().any(|t| breaks(t) > 0) =>
                {
                    if c.level < level::ATOM || end.len() > 1 {
                        return Err("Ansible adds the line break at the end only where the value before it brings none, and one of its values does: write the line break into the values".into());
                    }
                    Part::Code(string_code(
                        format!("\"\" if endsWith({}, \"\\n\") else \"\\n\"", c.code),
                        level::IF,
                    ))
                }
                _ => Part::Text("\n".repeat(missing)),
            };
            out.pop();
            out.push(part);
        }
        Ok(out)
    }

    /// The reason with the text that it is about, unless it waits for a
    /// variable.
    pub(crate) fn about(&self, text: &str, reason: Reason) -> Reason {
        if reason == crate::play::WAIT
            || reason.contains("{{")
            || reason.starts_with(crate::arithmetic::PREFIX)
        {
            return reason;
        }
        let first = text.lines().next().unwrap_or_default().trim();
        let shown: String = first.chars().take(60).collect();
        let more = if shown.len() < text.trim().len() {
            "..."
        } else {
            ""
        };
        format!("{reason}, in {shown}{more}")
    }

    /// A list of values that have a common type. `hint` names the type of
    /// records whose fields differ.
    pub(crate) fn list_of(&mut self, items: Vec<Typed>, hint: &str) -> Result<Typed, Reason> {
        let mut values = Vec::new();
        for item in items {
            values.push(item.present()?);
        }
        let Some(first) = values.first() else {
            return Ok(Typed::word("[]", Ty::Empty, level::ATOM));
        };
        let mut ty = first.ty.clone();
        for v in &values[1..] {
            ty = ty
                .common(&v.ty)
                .ok_or("the elements of a list have different types")?;
        }
        let mut codes: Vec<String> = values.iter().map(|v| v.code.clone()).collect();
        if let Ty::Record(fields) = &ty
            && (ty.open() || values.iter().any(|v| v.ty != ty))
        {
            // Records with other fields have a common type only by name.
            if codes.iter().any(|c| !c.starts_with('{')) {
                return Err("the mappings of a list have different keys".into());
            }
            // A parameter of a module says the type of the braces.
            if !self.typed {
                let name = self.declare_type(hint, fields)?;
                codes = codes.iter().map(|c| format!("{name} {c}")).collect();
            }
        }
        if !self.typed {
            if ty == Ty::Empty {
                return Err("a list of empty lists is not converted".into());
            }
            ty = ty.closed();
        }
        let secret = values.iter().any(|v| v.secret);
        // Once a list is built, its individual words lose their parts. Carry
        // the alternatives supplied by parameters and loops into its element.
        if ty == Ty::Str {
            for item in &mut values {
                if item.parts.is_some() {
                    item.given.texts = crate::options::shown_texts(item);
                }
            }
        }
        let given = Given::list(values.iter().map(|v| &v.given));
        let long = codes.iter().map(|c| c.len() + 2).sum::<usize>() > 90;
        let several = codes.len() > 1 && matches!(ty, Ty::Record(_));
        let code = if long || several {
            format!("[\n{},\n]", codes.join(",\n"))
        } else {
            format!("[{}]", codes.join(", "))
        };
        Ok(Typed {
            secret,
            given,
            ..Typed::new(code, Ty::List(Box::new(ty)), level::ATOM)
        })
    }

    /// The filter `combine` for mappings whose values have one type.
    fn combined(
        &mut self,
        e: &Expr,
        args: &Args,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        let parts: Vec<&Expr> = std::iter::once(e).chain(&args.list).collect();
        let map = match want {
            Some(ty @ Ty::Map(_)) => Some(ty.clone()),
            _ => parts.iter().find_map(|e| self.map_type(e)).or_else(|| {
                parts
                    .iter()
                    .all(|e| matches!(e, Expr::Dict(_)))
                    .then(|| Ty::Map(Box::new(Ty::Any)))
            }),
        };
        let map = map.filter(crate::uses::flat).ok_or(COMBINED_MAP)?;
        let Ty::Map(value) = &map else {
            return Err(COMBINED_MAP.into());
        };
        for (name, given) in &args.named {
            let plain = match (name.as_str(), given) {
                ("recursive", Expr::Bool(false) | Expr::Int(0)) => true,
                // Only a mapping in a mapping shows the difference.
                ("recursive", Expr::Bool(true) | Expr::Int(1)) => value.is_scalar(),
                _ => false,
            };
            if !plain {
                return Err(format!("the filter combine with {name} is not converted"));
            }
        }
        let mut codes = Vec::new();
        let mut ty = map.clone();
        let mut secret = false;
        for (i, e) in parts.into_iter().enumerate() {
            let texts = std::mem::replace(&mut self.texts, true);
            let part = self.expr(e, Some(&map), line);
            self.texts = texts;
            let part = part?.present()?;
            if !crate::uses::flat(&part.ty) {
                return Err(COMBINED_MAP.into());
            }
            let common = match i {
                0 => Some(part.ty.clone()),
                _ => ty.common(&part.ty),
            };
            ty = common.ok_or("the mappings of combine have values of different types")?;
            secret |= part.secret;
            codes.push(part.code);
        }
        // An empty mapping adds nothing.
        if codes.len() > 1 {
            codes.retain(|code| code != "{}");
        }
        let code = match codes.as_slice() {
            [] => format!("merge[{}]({{}})", self.type_text(value, "item")?),
            codes => format!("{}({})", ty.merge(), codes.join(", ")),
        };
        Ok(Typed {
            secret,
            ..Typed::new(code, ty, level::ATOM)
        })
    }

    /// The type of a mapping whose keys only a run knows, if the uses of the
    /// variable show that it is one.
    fn map_type(&self, e: &Expr) -> Option<Ty> {
        match e {
            Expr::Filter(e, filter, args) if filter == "combine" => {
                let mut parts = std::iter::once(e.as_ref()).chain(&args.list);
                parts.find_map(|e| self.map_type(e))
            }
            Expr::Filter(e, filter, _) if matches!(filter.as_str(), "default" | "d") => {
                self.map_type(e)
            }
            e => {
                let uses = self.uses.get(&crate::uses::name(e)?)?;
                uses.ty.clone().filter(|ty| matches!(ty, Ty::Map(_)))
            }
        }
    }

    /// A map. Its values have one type: where the input has texts, numbers and
    /// Booleans, they are the texts that Ansible writes.
    pub(crate) fn map_of(
        &mut self,
        entries: Vec<(MapKey, Typed)>,
        element: &Ty,
    ) -> Result<Typed, Reason> {
        let mut names = Vec::new();
        let mut values = Vec::new();
        for (name, value) in entries {
            names.push(name);
            values.push(value.present()?);
        }
        if self.texts && values.iter().any(|v| !crate::uses::flat_value(&v.ty)) {
            return Err("a mapping in a combined mapping is not converted".into());
        }
        let mut types = values.iter().map(|v| v.ty.clone());
        let common = match types.next() {
            _ if self.texts && *element == Ty::Str && values.iter().all(|v| v.ty.is_scalar()) => {
                None
            }
            // The values are the parts of a document, each with its own type.
            _ if *element == Ty::Any && values.iter().all(|v| data(&v.ty)) => Some(Ty::Any),
            None => Some(element.clone()),
            Some(first) => types.try_fold(first, |a, b| a.common(&b)),
        };
        let ty = match common {
            Some(ty) => crate::uses::with_optional(&ty, element),
            None if values.iter().all(|v| v.ty.is_scalar()) => {
                values = values
                    .into_iter()
                    .map(|v| Ok(Typed::joined(v.into_parts()?)))
                    .collect::<Result<_, Reason>>()?;
                Ty::Str
            }
            None => return Err("the values of the mapping have different types".into()),
        };
        let secret = values.iter().any(|v| v.secret);
        // A computed key can equal any other key at run time. Jinja keeps
        // the last value. A single map literal would reject the duplicate.
        let mut seen = std::collections::HashSet::new();
        let separate = names.len() > 1
            && names.iter().any(|key| match key {
                MapKey::Code(_) => true,
                MapKey::Name(name) => !seen.insert(name),
            });
        let codes = names.into_iter().zip(&values).map(|(name, v)| {
            let key = match name {
                MapKey::Name(name) if is_name(&name) => name,
                MapKey::Name(name) => source::string(&name),
                MapKey::Code(code) => code,
            };
            format!("{key}: {}", v.code)
        });
        let codes: Vec<String> = codes.collect();
        let ty = Ty::Map(Box::new(ty.closed()));
        let code = if separate {
            format!("{}({{{}}})", ty.merge(), codes.join("}, {"))
        } else {
            format!("{{{}}}", codes.join(", "))
        };
        Ok(Typed {
            secret,
            ..Typed::new(code, ty, level::ATOM)
        })
    }

    /// A mapping with an empty list gets a declared type, because nothing
    /// else says what the elements of the list are.
    pub(crate) fn closed(&mut self, t: Typed, hint: &str) -> Result<Typed, Reason> {
        match &t.ty {
            // A standalone binding has no parameter type to tell the
            // checker that braces stand for a map, especially an empty one.
            Ty::Map(value)
                if !self.defaults && t.code.starts_with('{') && t.level == level::ATOM =>
            {
                let element = self.type_text(value, hint)?;
                Ok(Typed {
                    code: format!("merge[{element}]({})", t.code),
                    ..t
                })
            }
            Ty::Record(fields) if t.ty.open() && t.code.starts_with('{') => {
                let name = self.declare_type(hint, fields)?;
                Ok(Typed {
                    code: format!("{name} {}", t.code),
                    ty: t.ty.closed(),
                    ..t
                })
            }
            _ => Ok(t),
        }
    }

    /// Declares a record type and gives its name.
    fn declare_type(&mut self, hint: &str, fields: &[Field]) -> Result<String, Reason> {
        let mut entries = Vec::new();
        for f in fields {
            if !is_name(&f.name) {
                return Err(format!(
                    "a mapping with the key {:?} is not converted here: a type has only names as fields",
                    f.name
                ));
            }
            entries.push((f.name.clone(), self.type_text(&f.ty, &f.name)?, f.optional));
        }
        let singular = hint.strip_suffix('s').unwrap_or(hint);
        let base: String = singular
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(|w| {
                let (head, tail) = w.split_at(1);
                head.to_ascii_uppercase() + tail
            })
            .collect();
        let base = match base.chars().next() {
            Some(c) if c.is_ascii_alphabetic() => base,
            _ => "Item".to_owned(),
        };
        // The names of the prelude stay free, and one declaration serves
        // every list with the same fields.
        let mut name = base.clone();
        let mut n = 1;
        loop {
            match self.st.file.types.iter().find(|(t, _)| *t == name) {
                Some((_, same)) if *same == entries => return Ok(name),
                None if !matches!(
                    name.as_str(),
                    "Host" | "Inventory" | "HostFacts" | "OsRelease"
                ) =>
                {
                    break;
                }
                _ => {
                    n += 1;
                    name = format!("{base}{n}");
                }
            }
        }
        self.st.file.types.push((name.clone(), entries));
        Ok(name)
    }

    /// The source of a type.
    pub(crate) fn type_text(&mut self, ty: &Ty, hint: &str) -> Result<String, Reason> {
        Ok(match ty {
            Ty::Str => "string".into(),
            Ty::Int => "int".into(),
            Ty::Bool => "bool".into(),
            Ty::Float => "float".into(),
            Ty::Any => "any".into(),
            Ty::Empty => "list[string]".into(),
            Ty::List(t) => format!("list[{}]", self.type_text(t, hint)?),
            Ty::Record(fields) => self.declare_type(hint, fields)?,
            Ty::Decision => {
                let changed = Field {
                    name: "changed".into(),
                    ty: Ty::Bool,
                    optional: false,
                };
                self.declare_type(hint, &[changed])?
            }
            Ty::Map(t) => format!("map[{}]", self.type_text(t, hint)?),
            _ => return Err("a value of this type is not converted".into()),
        })
    }

    /// Select a field of an already converted record. A loop can use this
    /// once per field without translating the whole record each time.
    pub(crate) fn record_field(&self, b: &Typed, field: &Field) -> Result<Typed, Reason> {
        let name = &field.name;
        if b.given.others.iter().any(|o| o == name) {
            return Err(format!(
                "the key {name} of the mapping is not a string, and Ansible does not find it with one"
            ));
        }
        let code = if is_name(name) {
            format!("{}.{name}", b.at(level::ATOM))
        } else {
            format!("{}[{}]", b.at(level::ATOM), source::string(name))
        };
        let absent = if field.optional && !self.is_known(&code) {
            Absent::Undefined(format!("the key {name}"))
        } else {
            Absent::Never
        };
        Ok(Typed {
            absent,
            secret: b.secret,
            given: b.given.field(name),
            ..Typed::new(code, field.ty.clone(), level::ATOM)
        })
    }

    fn attr(&mut self, base: &Expr, name: &str, line: usize) -> Result<Typed, Reason> {
        if name == "changed" {
            self.wants_decision(base);
        }
        if let Expr::Name(n) = base {
            match n.as_str() {
                "ansible_facts"
                    if matches!(
                        name,
                        "pkg_mgr"
                            | "ansible_pkg_mgr"
                            | "kernel"
                            | "ansible_kernel"
                            | "distribution"
                            | "ansible_distribution"
                            | "os_family"
                            | "ansible_os_family"
                    ) =>
                {
                    let field = name.strip_prefix("ansible_").unwrap_or(name);
                    if self.project.in_inventory(n) {
                        return Err(format!(
                            "the inventory defines ansible_facts. Use an explicit variable for the intended value of {field}"
                        ));
                    }
                    // A play or task variable can replace the whole dictionary.
                    // In the gathered dictionary only the unprefixed key exists.
                    if self.st.pending.contains(n) {
                        return Err(crate::play::WAIT.into());
                    }
                    if self.lookup(n).is_none() && self.hint(n).is_none() {
                        if field != name {
                            return Err(format!("the gathered dictionary has {field}, not {name}"));
                        }
                        self.observed.insert(n.to_owned());
                        return self.fact(field, line);
                    }
                }
                "ansible_facts" => {
                    return self.fact(name.strip_prefix("ansible_").unwrap_or(name), line);
                }
                "hostvars" | "groups" => return self.named(n, None, line),
                _ => {}
            }
        }
        if let Expr::Attr(facts, fact) = base
            && matches!(facts.as_ref(), Expr::Name(n) if n == "ansible_facts")
        {
            return Err(format!(
                "the fact ansible_facts.{fact}.{name} is not converted: read it with a step, such as exec.read"
            ));
        }
        let b = self.expr(base, None, line)?;
        match b.ty.clone() {
            Ty::Record(fields) => {
                let b = b.present()?;
                let Some(field) = fields.iter().find(|f| f.name == name) else {
                    return Ok(Typed::nothing(&format!("the key {name}")));
                };
                self.record_field(&b, field)
            }
            Ty::Map(ty) => {
                let b = b.present()?;
                let key = source::string(name);
                let code = format!("{}[{key}]", b.at(level::ATOM));
                let known = self.is_known(&code);
                Ok(Typed {
                    absent: if known {
                        Absent::Never
                    } else {
                        Absent::Undefined(format!("the key {name}"))
                    },
                    secret: b.secret,
                    ..Typed::new(code, *ty, level::ATOM)
                })
            }
            Ty::Any => {
                let code = if is_name(name) {
                    format!("{}.{name}", b.at(level::ATOM))
                } else {
                    format!("{}[{}]", b.at(level::ATOM), source::string(name))
                };
                Ok(Typed {
                    absent: Absent::Skipped("\"\""),
                    ..Typed::new(code, Ty::Any, level::ATOM)
                })
            }
            Ty::Result(_) if let Some(element) = self.origin(&b.code, name) => Ok(element),
            Ty::Result(kind) => {
                let output = name.starts_with("stdout") || name.starts_with("stderr");
                let secret = output && self.st.protected.contains(&b.code)
                    || !matches!(name, "changed" | "failed" | "skipped")
                        && self.st.private.contains(&b.code);
                let field = self.result_field(&b, kind, name)?;
                Ok(Typed { secret, ..field })
            }
            Ty::Decision if name == "changed" => Ok(Typed::new(
                format!("{}.changed", b.at(level::ATOM)),
                Ty::Bool,
                level::ATOM,
            )),
            // A default would hide that the value is another one here.
            Ty::Decision => Err(format!(
                "a module gives only changed of the result of a task, and {name} is read here"
            )),
            Ty::Stat => Ok(Typed {
                secret: b.secret,
                ..self.stat_field(&b, name)?
            }),
            _ => Err(format!(
                "the field {name} of a value that has no fields is not converted"
            )),
        }
    }

    /// The value of a field of a result where the step can be skipped: `rc`
    /// is the code of a step that `creates` or `removes` skips.
    pub(crate) fn result_field(
        &mut self,
        r: &Typed,
        kind: Kind,
        name: &str,
    ) -> Result<Typed, Reason> {
        if let Some(field) = self.registered(r, name)? {
            return Ok(field);
        }
        let code = r.code.as_str();
        let done = r.absent == Absent::Never || self.is_known(&format!("{code}.succeeded"));
        let other = |absent: &'static str| {
            if done {
                Absent::Never
            } else {
                Absent::Skipped(absent)
            }
        };
        let field = |field: &str, ty: Ty, absent: Absent| {
            let value = Typed {
                absent,
                ..Typed::new(format!("{code}.{field}"), ty, level::ATOM)
            };
            if !done
                && kind == Kind::Process
                && let Some(task) = self.st.registered.get(code)
            {
                return Ok(task.command_field(field, value));
            }
            Ok(value)
        };
        let state = |field: &str| Ok(Typed::new(format!("{code}.{field}"), Ty::Bool, level::ATOM));
        match (kind, name) {
            // A result cannot always tell whether it changed something.
            (_, "changed") => Ok(Typed::test(
                format!("{code}.changed == true"),
                level::TEST,
                format!("{code}.changed != true"),
                level::TEST,
            )),
            (_, "failed") => state("failed"),
            (_, "skipped") => state("skipped"),
            (Kind::Process, "stdout") => field("text", Ty::Str, other("\"\"")),
            (Kind::Process, "stderr") => {
                let inner = field("stderr", Ty::Str, other("\"\""))?.present()?;
                Ok(Typed::new(format!("trim({})", inner.code), Ty::Str, level::ATOM))
            }
            (Kind::Process, "stdout_lines" | "stderr_lines") => {
                let from = if name == "stdout_lines" { "text" } else { "stderr" };
                let inner = field(from, Ty::Str, other("\"\""))?.present()?;
                Ok(Typed::new(format!("lines({})", inner.code), Ty::strings(), level::ATOM))
            }
            (Kind::Process, "rc") => {
                let absent = match &r.absent {
                    _ if done => Absent::Null("-1"),
                    Absent::Skipped(rc) => Absent::Skipped(rc),
                    _ => Absent::Skipped("-1"),
                };
                field("exitCode", Ty::Int, absent)
            }
            (Kind::Stat, "stat") => Ok(Typed {
                absent: r.absent.clone(),
                ..Typed::new(code, Ty::Stat, level::ATOM)
            }),
            (Kind::Read, "content") => field("output", Ty::Encoded, other("\"\"")),
            (Kind::Http, "status") => field("statusCode", Ty::Int, other("-1")),
            (Kind::Http, "content") => field("body", Ty::Str, other("\"\"")),
            (Kind::Http, "json") => {
                let body = field("body", Ty::Str, other("\"{}\""))?.present()?;
                Ok(Typed::new(format!("json.decode({})", body.code), Ty::Any, level::ATOM))
            }
            (Kind::Loop, "results") => Err(
                "the results of a loop are not converted: use an output in the step, and items of its result".into(),
            ),
            _ => Err(format!("the field {name} of the result is not converted")),
        }
    }

    /// A field of `r.stat` of the module `stat`.
    fn stat_field(&mut self, r: &Typed, name: &str) -> Result<Typed, Reason> {
        let output = format!("{}.output", r.code);
        // The checker wants the other form for an item of a loop's result.
        let plain = r.absent == Absent::Never && !self.st.origins.contains_key(&r.code);
        let exists = if plain {
            Typed::test(
                format!("{output} has value"),
                level::TEST,
                format!("{output} is null"),
                level::TEST,
            )
        } else {
            Typed::test(
                format!("{output} has value"),
                level::TEST,
                format!("not {output} has value"),
                level::NOT,
            )
        };
        let exists = Typed {
            yes: vec![output.clone()],
            ..exists
        };
        let known = self.is_known(&output);
        if let Some(value) = self.linux_field(&r.code, name, &exists, known)? {
            return Ok(value);
        }
        let kind = match name {
            "exists" => return Ok(if known { Typed::bool(true) } else { exists }),
            "isdir" => "directory",
            "isreg" => "file",
            "islnk" => "link",
            "size" if known => {
                return Ok(Typed::new(format!("{output}.size"), Ty::Int, level::ATOM));
            }
            "mode" if known => {
                let code = format!("{output}.permissions");
                return Ok(Typed::new(code, Ty::Mode, level::ATOM));
            }
            "size" | "mode" => {
                return Err(format!(
                    "stat.{name} is converted only after a test of stat.exists in the same condition"
                ));
            }
            _ => return Err(format!("the field stat.{name} is not converted")),
        };
        let test = Typed::test(
            format!("{output}.kind == \"{kind}\""),
            level::TEST,
            format!("{output}.kind != \"{kind}\""),
            level::TEST,
        );
        Ok(if known { test } else { both(exists, test) })
    }

    /// Keep the record for literal reads and iteration in input order.
    /// A map view allows a run-time key without nesting a branch for every
    /// architecture. A present empty string must stay distinct from absence.
    fn machine_lookup(&mut self, base: &Expr, root: &str, line: usize) -> Result<Typed, Reason> {
        if self.lookup(root).is_some()
            || self.hint(root).is_some()
            || self.project.in_inventory(root)
        {
            return Err(crate::system_vars::FACT_IS_SET.into());
        }
        self.observed.insert(root.to_owned());
        let table = self.expr(base, None, line)?.present()?;
        let Ty::Record(fields) = &table.ty else {
            return Err("a machine lookup needs a record with fixed string keys".into());
        };
        if !is_name(&table.code)
            || table.given.keys().is_none()
            || fields.iter().any(|f| f.optional || f.ty != Ty::Str)
        {
            return Err(
                "a machine lookup needs a named mapping with fixed string keys and string values"
                    .into(),
            );
        }
        let entries = fields
            .iter()
            .map(|field| {
                let name = &field.name;
                if is_name(name) {
                    format!("{name}: {}.{name}", table.code)
                } else {
                    let key = source::string(name);
                    format!("{key}: {}[{key}]", table.code)
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let machine = self.facts();
        let code = format!("(map[string] {{{entries}}})[{machine}.machine]");
        Ok(Typed {
            secret: table.secret,
            absent: Absent::Undefined("the key for this machine".into()),
            ..Typed::new(code, Ty::Str, level::ATOM)
        })
    }

    /// The field of the mapping `base` that facts of the system choose, as in
    /// `packages[ansible_os_family]`, and `other` where the mapping has none
    /// for the system. `None` if the index has no facts.
    fn by_fact(
        &mut self,
        base: &Expr,
        index: &Expr,
        other: Typed,
        line: usize,
    ) -> Result<Option<Typed>, Reason> {
        if !by_system::has_facts(index) {
            return Ok(None);
        }
        let b = self.expr(base, None, line)?;
        let Ty::Record(fields) = &b.ty else {
            return Ok(None);
        };
        let (others, names): (Vec<&str>, Vec<&str>) = fields
            .iter()
            .map(|f| f.name.as_str())
            .partition(|name| b.given.others.iter().any(|o| o == name));
        let Some(rules) = by_system::keys(index, &names) else {
            return Ok(None);
        };
        if !others.is_empty() {
            let text = format!(
                "these keys are left out, because they are not strings and a fact is one, so Ansible does not find them: {}",
                others.join(", ")
            );
            self.note(line, text);
        }
        if by_system::FACTS.iter().any(|f| self.lookup(f).is_some()) {
            return Err(crate::system_vars::FACT_IS_SET.into());
        }
        let (rules, unknown) = rules?;
        if !unknown.is_empty() {
            let text = format!(
                "these keys are for no system that the converter knows, and are left out: {}",
                unknown.join(", ")
            );
            self.note(line, text);
        }
        let mut out = other;
        for rule in rules.iter().rev() {
            let test = self.condition(&Arg::string(&rule.condition()), line)?;
            let value = self.attr(base, &rule.file, line)?;
            out = crate::system_vars::chosen(&test, value, out)
                .ok_or("a default with another type than the value is not converted")?;
        }
        Ok(Some(out))
    }

    /// An element of a list, or no value where the list is shorter.
    fn element(&mut self, base: &Expr, index: &Expr, line: usize) -> Result<Typed, Reason> {
        let list = self.expr(base, None, line)?;
        let (Ty::List(t), Absent::Never, Expr::Int(n)) = (&list.ty, &list.absent, index) else {
            return element_at(list, index);
        };
        let at = match n.checked_neg().filter(|n| *n > 0) {
            Some(_) if !is_name(&list.code) => return element_at(list, index),
            Some(distance) => format!("len({}) - {distance}", list.code),
            None => n.to_string(),
        };
        Ok(Typed {
            absent: Absent::Undefined(format!("the element {n}")),
            given: list.given.element(),
            ..Typed::new(
                format!("at({}, {at})", list.code),
                (**t).clone(),
                level::ATOM,
            )
        })
    }

    /// The filter `first` or `last` before `default`: the list can be empty.
    fn end_of(&mut self, base: &Expr, name: &str, line: usize) -> Result<Typed, Reason> {
        let list = self.expr(base, None, line)?;
        let (Ty::List(t), Absent::Never) = (&list.ty, &list.absent) else {
            return self.filter(base, name, &Args::default(), None, line);
        };
        Ok(Typed {
            absent: Absent::Undefined(format!("the {name} element")),
            given: list.given.element(),
            ..Typed::new(format!("{name}({})", list.code), (**t).clone(), level::ATOM)
        })
    }

    /// The value `t` as one of the record type `to`, which has more fields.
    pub(crate) fn widened(&mut self, t: &Typed, to: &Ty, hint: &str) -> Result<String, Reason> {
        const OTHER: &str =
            "mappings with different keys are not converted here: give all of them the same keys";
        if t.ty == *to {
            return Ok(t.code.clone());
        }
        let (Ty::Record(own), Ty::Record(all)) = (&t.ty, to) else {
            return Err(OTHER.into());
        };
        let name = self.declare_type(hint, all)?;
        let mut fields = Vec::new();
        for field in own {
            let wanted = all.iter().find(|f| f.name == field.name).ok_or(OTHER)?;
            // An optional field of the value would need its own test.
            if field.optional {
                return Err(OTHER.into());
            }
            let value = Typed::new(
                format!("{}.{}", t.at(level::ATOM), field.name),
                field.ty.clone(),
                level::ATOM,
            );
            let code = self.widened(&value, &wanted.ty, &field.name)?;
            fields.push(format!("{}: {code}", field.name));
        }
        Ok(format!("{name} {{{}}}", fields.join(", ")))
    }

    /// A POSIX extension starts at the last dot after a non-dot in
    /// the last component. Dots in a directory and leading dots stay put.
    fn path_part(&mut self, input: &Expr, field: &str, line: usize) -> Result<Typed, Reason> {
        let path = self.required_string(input, line, "splitext needs a string")?;
        let text = &path.code;
        let root = || format!(r"regex.replace({text}, '([^./][^/]*)(\.[^./]*)$', '$1')");
        let ext = || format!(r#"(regex.find({text}, '[^./][^/]*(\.[^./]*)$') ?? ["", ""])[1]"#);
        let texts = crate::options::shown_texts(&path);
        let project = |extension| {
            let mut given = Given::default();
            given.all = path.given.all;
            given.texts = texts
                .iter()
                .map(|s| path_piece(s, extension).to_owned())
                .collect();
            given
        };
        let (code, ty, given, known) = match field {
            "first" | "last" => {
                let extension = field == "last";
                let known = path
                    .known
                    .as_ref()
                    .map(|s| path_piece(s, extension).to_owned());
                (
                    if extension { ext() } else { root() },
                    Ty::Str,
                    project(extension),
                    known,
                )
            }
            _ => (
                format!("[{}, {}]", root(), ext()),
                Ty::strings(),
                Given::list([&project(false), &project(true)]),
                None,
            ),
        };
        Ok(Typed {
            secret: path.secret,
            given,
            known,
            ..Typed::new(code, ty, level::ATOM)
        })
    }

    fn index(&mut self, base: &Expr, index: &Expr, line: usize) -> Result<Typed, Reason> {
        if let Some(input) = split_path(base) {
            let field = match index {
                Expr::Int(0 | -2) => "first",
                Expr::Int(1 | -1) => "last",
                _ => return Err("splitext has only a root and an extension".into()),
            };
            return self.path_part(input, field, line);
        }
        if let Some(value) = self.capture_or(base, index, line)? {
            return Ok(value);
        }
        if let Some(value) = self.pair_member(base, index) {
            return value;
        }
        if let Some(root) = machine_fact(index) {
            return self.machine_lookup(base, root, line);
        }
        let missing = Typed::nothing("the key for this system");
        if let Some(t) = self.by_fact(base, index, missing, line)? {
            return Ok(t);
        }
        if let Some(item) = self.at_position(base, index, line)? {
            return Ok(item);
        }
        element_at(self.expr(base, None, line)?, index)
    }

    fn operator(
        &mut self,
        op: Op,
        a: &Expr,
        b: &Expr,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        match op {
            Op::Concat => {
                let mut parts = Vec::new();
                for e in [a, b] {
                    let t = self.expr(e, Some(&Ty::Str), line)?;
                    parts.extend(t.into_parts()?);
                }
                let mut text = Typed::joined(parts);
                // It is a text, whatever type the caller gives to a part.
                text.given.string_params.clear();
                return Ok(text);
            }
            Op::FloorDiv | Op::Mod | Op::Pow => {
                return Err(unknown(format!("the operator {}", op.text())));
            }
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                return self.compare(op, a, b, line);
            }
            Op::In => return self.contains(a, b, line),
            Op::NotIn => return Ok(self.contains(a, b, line)?.negated()),
            Op::Add | Op::Sub | Op::Mul | Op::Div => {}
        }
        let number = Some(want.filter(|w| matches!(w, Ty::Float)).unwrap_or(&Ty::Int));
        // A literal says what the other operand is.
        let hint = |e: &Expr| match e {
            Expr::Str(_) => Some(Ty::Str),
            Expr::Float(_) => Some(Ty::Float),
            Expr::List(_) => Some(Ty::strings()),
            _ => None,
        };
        let hint = hint(a).or(hint(b));
        let place = hint.as_ref().or(number);
        let a = self.expr(a, place, line)?.present()?;
        let b = self.expr(b, place, line)?.present()?;
        let (sign, level) = match op {
            Op::Add => ("+", level::SUM),
            Op::Sub => ("-", level::SUM),
            Op::Mul => ("*", level::PRODUCT),
            _ => ("/", level::PRODUCT),
        };
        let join =
            |a: String, b: String, ty: Ty| Ok(Typed::new(format!("{a} {sign} {b}"), ty, level));
        match (&a.ty, &b.ty) {
            (Ty::Str, Ty::Str) if op == Op::Add => {
                // Two numbers give a sum.
                self.reads_text(&a.given, true)?;
                self.reads_text(&b.given, true)?;
                let mut parts = a.into_parts()?;
                parts.extend(b.into_parts()?);
                Ok(Typed::joined(parts))
            }
            (Ty::List(_) | Ty::Empty, Ty::List(_) | Ty::Empty) if op == Op::Add => {
                let ty =
                    a.ty.same(&b.ty)
                        .ok_or("two lists with elements of different types are not joined")?;
                Ok(Typed {
                    given: a.given.clone().or(b.given.clone()),
                    ..Typed::new(format!("concat({}, {})", a.code, b.code), ty, level::ATOM)
                })
            }
            (Ty::Int, Ty::Int) if op != Op::Div => join(a.at(level), b.at(level + 1), Ty::Int),
            // The division of Python gives a float.
            (Ty::Int | Ty::Float, Ty::Int | Ty::Float) => {
                let float = |t: &Typed, level: u8, literal: bool| match t.ty {
                    Ty::Float => t.at(level),
                    _ if literal && t.code.bytes().all(|b| b.is_ascii_digit()) => t.code.clone(),
                    _ => format!("convert[float]({})", t.code),
                };
                join(
                    float(&a, level, false),
                    float(&b, level + 1, true),
                    Ty::Float,
                )
            }
            _ => Err(format!(
                "{sign} is converted only between two numbers, two texts or two lists"
            )),
        }
    }

    fn inventory_names(&self) -> Result<(), Reason> {
        for name in ["inventory_hostname", "groups"] {
            if self.local_binding(name).is_some() {
                return Err(format!("a loop variable hides {name} in the group test"));
            }
        }
        Ok(())
    }

    fn compare(&mut self, op: Op, a: &Expr, b: &Expr, line: usize) -> Result<Typed, Reason> {
        let (sign, opposite) = match op {
            Op::Eq => ("==", "!="),
            Op::Ne => ("!=", "=="),
            Op::Lt => ("<", ">="),
            Op::Le => ("<=", ">"),
            Op::Gt => (">", "<="),
            _ => (">=", "<"),
        };
        let equality = matches!(op, Op::Eq | Op::Ne);
        for (side, other) in [(a, b), (b, a)] {
            if equality
                && matches!(side, Expr::Name(name) if name == "inventory_hostname")
                && let Some((group, last)) = group_end(other)
            {
                self.inventory_names()?;
                let host = self.project.order.get()
                    .and_then(|order| order.names(group))
                    .and_then(|names| if last { names.last() } else { names.first() })
                    .ok_or_else(|| format!(
                        "the position in group {group} needs a nonempty flat group in the paired Ansible inventory with a known order"
                    ))?;
                let host = Expr::Str(host.clone());
                self.note(line, format!(
                    "the comparison uses the original group order of {group} before --limit. Convert again if the membership or order changes"
                ));
                return self.compare(op, side, &host, line);
            }
            // Only a text such as "5" or "true" can also be a number or a
            // Boolean with the same letters.
            let plain = matches!(other, Expr::Str(text) if !reads_as_value(text));
            if let Expr::Name(name) = side
                && !plain
            {
                self.compared.insert(name.clone());
            }
        }
        for (value, other) in [(a, b), (b, a)] {
            if equality && self.other_connection(value, std::slice::from_ref(other), line) {
                return Ok(Typed::bool(op == Op::Ne));
            }
            // Assertions often ask whether a default has a specific type.
            if equality
                && matches!(value, Expr::Filter(_, name, _) if name == "type_debug")
                && let Expr::Str(want) = other
                && let Some(actual) = self.expr(value, None, line)?.known
            {
                return Ok(Typed::bool((actual == *want) == (op == Op::Eq)));
            }
            if *value == Expr::None {
                if !equality {
                    return Err("none is converted only with == and !=".into());
                }
                let test = self.is(other, "none", &Args::default(), line)?;
                return Ok(if op == Op::Eq { test } else { test.negated() });
            }
            // An empty mapping says nothing about the values of the other one.
            if equality && matches!(value, Expr::Dict(entries) if entries.is_empty()) {
                let map = self.expr(other, None, line)?.present()?;
                if !matches!(map.ty, Ty::Map(_)) {
                    return Err("an empty mapping is not converted".into());
                }
                let test = |sign: &str| format!("len({}) {sign} 0", map.code);
                let test = Typed::test(test("=="), level::TEST, test(">"), level::TEST);
                return Ok(if op == Op::Eq { test } else { test.negated() });
            }
        }
        let hint = |e: &Expr| match e {
            Expr::Str(_) => Some(Ty::Str),
            Expr::Int(_) => Some(Ty::Int),
            Expr::Float(_) => Some(Ty::Float),
            Expr::Bool(_) => Some(Ty::Bool),
            _ => None,
        };
        let (ha, hb) = (hint(a), hint(b));
        let mut left = self.expr(a, hb.as_ref(), line)?;
        let mut right = self.expr(b, ha.as_ref(), line)?;
        for (value, other) in [(&left, &right), (&right, &left)] {
            if other.known.as_deref().is_none_or(reads_as_value) {
                self.reads_text(&value.given, true)?;
            }
        }
        if equality {
            family_names(&mut left, std::slice::from_mut(&mut right));
            family_names(&mut right, std::slice::from_mut(&mut left));
        }
        for (fact, other) in [(&left, &right), (&right, &left)] {
            if fact.ty == Ty::ServiceManager {
                if !equality || other.known.as_deref() != Some("systemd") {
                    return Err(crate::typed::SERVICE_MANAGER.into());
                }
                self.note(line, "systemd manages the services if /run/systemd/system exists; Ansible also says systemd in a container that has it and does not run it".into());
                let runs = fact.code.clone();
                let not = runs.replace("!=", "==");
                let test = Typed::test(runs, level::TEST, not, level::TEST);
                return Ok(if op == Op::Eq { test } else { test.negated() });
            }
            if equality && self.unsupported(fact, other, line) {
                return Ok(Typed::bool(op == Op::Ne));
            }
        }
        if let Some((a, b)) = self
            .translated(&left, &right)?
            .or(self.translated(&right, &left)?.map(|(b, a)| (a, b)))
        {
            let names = |t: &Typed| matches!(t.ty, Ty::Distribution | Ty::Family);
            if !equality && (names(&left) || names(&right)) {
                return Err(format!("{sign} between names of systems is not converted"));
            }
            if !equality && (left.ty == Ty::Major || right.ty == Ty::Major) {
                self.note(
                    line,
                    "the major version is compared as a number: Ansible compares two texts, where '10' is less than '8'".into(),
                );
            }
            return Ok(Typed::test(
                format!("{a} {sign} {b}"),
                level::TEST,
                format!("{a} {opposite} {b}"),
                level::TEST,
            ));
        }
        let (a, b) = (left, right);
        if equality {
            // x == true is x.
            for (value, other) in [(&a, &b), (&b, &a)] {
                if let Some(constant) = other.constant()
                    && value.ty == Ty::Bool
                {
                    let value = value.clone().present()?;
                    return Ok(if constant == (op == Op::Eq) {
                        value
                    } else {
                        value.negated()
                    });
                }
            }
        }
        let raw = |t: &Typed| equality && matches!(t.absent, Absent::Null(_));
        let a = if raw(&a) { a } else { a.present()? };
        let b = if raw(&b) { b } else { b.present()? };
        let fits = match (&a.ty, &b.ty) {
            (Ty::Any, t) | (t, Ty::Any) => equality && t.is_scalar(),
            (Ty::Int, Ty::Float) => a.code.bytes().all(|b| b.is_ascii_digit()),
            (Ty::Float, Ty::Int) => b.code.bytes().all(|b| b.is_ascii_digit()),
            (a, b) if a.common(b).is_some() => {
                equality || matches!(a, Ty::Int | Ty::Float | Ty::Str)
            }
            _ => {
                return Err("a comparison of two values with different types is not converted: Python never counts a text and a number as equal".into());
            }
        };
        if !fits {
            return Err(format!("{sign} between these values is not converted"));
        }
        let (x, y) = (a.at(level::SUM), b.at(level::SUM));
        // A length is never below 0.
        let opposite = if op == Op::Gt && y == "0" && x.starts_with("len(") {
            "=="
        } else {
            opposite
        };
        Ok(Typed {
            secret: a.secret || b.secret,
            ..Typed::test(
                format!("{x} {sign} {y}"),
                level::TEST,
                format!("{x} {opposite} {y}"),
                level::TEST,
            )
        })
    }

    /// Whether `e` is `ansible_connection` and the names are those of other
    /// connections than `ssh` and `local`. A note says so.
    fn other_connection(&mut self, e: &Expr, names: &[Expr], line: usize) -> bool {
        let own = |name: &str| {
            let short = name.rsplit('.').next().unwrap_or(name);
            matches!(
                short,
                "local" | "ssh" | "smart" | "paramiko" | "paramiko_ssh"
            )
        };
        let other = |e: &Expr| matches!(e, Expr::Str(name) if !own(name));
        let connection = matches!(e, Expr::Name(n) if n == "ansible_connection");
        if !connection
            || names.is_empty()
            || !names.iter().all(other)
            || self.lookup("ansible_connection").is_some()
        {
            return false;
        }
        self.st.foreign = true;
        self.note(line, "Runcil works over ssh or on the machine itself, so a comparison of ansible_connection with another connection is left out".into());
        true
    }

    /// Whether `other` is a name that `fact` has on no system where Runcil
    /// runs. A note says so.
    fn unsupported(&mut self, fact: &Typed, other: &Typed, line: usize) -> bool {
        let names = match fact.ty {
            Ty::Distribution => &FOREIGN_DISTRIBUTIONS[..],
            Ty::Family => &FOREIGN_FAMILIES[..],
            _ => return false,
        };
        let Some(name) = other.known.as_deref().filter(|n| names.contains(n)) else {
            return false;
        };
        self.st.foreign = true;
        let text = format!(
            "Runcil runs on no system that Ansible calls {name}, so the comparison with this name is left out"
        );
        self.note(line, text);
        true
    }

    /// The sides of a comparison of a fact with a literal of Ansible, in the
    /// values of Runcil.
    fn translated(&self, fact: &Typed, other: &Typed) -> Result<Option<(String, String)>, Reason> {
        let names: &[(&str, &str)] = match fact.ty {
            Ty::Distribution => &DISTRIBUTIONS,
            Ty::Family => &FAMILIES,
            Ty::Major => {
                let Some(text) = &other.known else {
                    return Err("the major version is compared only with a literal".into());
                };
                let n: i64 = text
                    .parse()
                    .map_err(|_| format!("the major version {text:?} is no number"))?;
                return Ok(Some((fact.at(level::SUM), n.to_string())));
            }
            Ty::Mode => {
                let mode = other
                    .known
                    .as_deref()
                    .and_then(|t| i64::from_str_radix(t, 8).ok());
                let Some(mode) = mode else {
                    return Err("a mode is compared only with a literal such as \"0644\"".into());
                };
                return Ok(Some((fact.at(level::SUM), format!("0o{mode:o}"))));
            }
            _ => return Ok(None),
        };
        let Some(text) = &other.known else {
            return Err(format!("{} is compared only with a literal", fact.code));
        };
        match names.iter().find(|(a, _)| a == text) {
            Some((_, id)) => Ok(Some((fact.at(level::SUM), source::string(id)))),
            None => Err(format!(
                "{text} is no name that the converter knows: compare {} with its value on that system",
                fact.code
            )),
        }
    }

    /// Only a built-in value can be replaced by a field of the current
    /// host. A role can receive the same name from its caller.
    fn host_field(&mut self, name: &str) -> Result<bool, Reason> {
        if self.var(name)?.is_some() || self.hint(name).is_some() || self.project.is_vaulted(name) {
            return Ok(false);
        }
        self.observed.insert(name.to_owned());
        Ok(true)
    }

    /// Templates cannot read the host parameter of their scenario.
    /// Keep a test distinct from any input named like its parameter.
    fn in_host_group(
        &mut self,
        group: &str,
        a: &Expr,
        b: &Expr,
        line: usize,
    ) -> Result<Typed, Reason> {
        let group = source::string(group);
        let host = self.host(line);
        let test = Typed::test(
            format!("{group} in {host}.groups"),
            level::TEST,
            format!("{group} not in {host}.groups"),
            level::TEST,
        );
        if self.st.render.is_some() {
            let expr = Expr::Op(Op::In, Box::new(a.clone()), Box::new(b.clone()));
            return self.pass(&expr, test);
        }
        Ok(test)
    }

    fn contains(&mut self, a: &Expr, b: &Expr, line: usize) -> Result<Typed, Reason> {
        if let Some(range) = self.integers(b)? {
            return range.contains(self.expr(a, Some(&Ty::Int), line)?.present()?);
        }
        if let Expr::List(names) = b
            && self.other_connection(a, names, line)
        {
            return Ok(Typed::bool(false));
        }
        // inventory_hostname in groups['web'] asks for a group of the host.
        if let (Expr::Name(n), Expr::Attr(groups, group)) = (a, b)
            && n == "inventory_hostname"
            && matches!(groups.as_ref(), Expr::Name(g) if g == "groups")
        {
            self.inventory_names()?;
            if !self.host_field(n)? {
                return Err("the group test needs the current host name, but a variable overrides inventory_hostname".into());
            }
            if self.project.host().is_some() && !matches!(group.as_str(), "all" | "ungrouped") {
                return Err(format!(
                    "a local run without an inventory has no group {group}"
                ));
            }
            if let Some(known) = self.project.inventory_groups.get()
                && !known.contains(group)
            {
                return Err(format!("the paired inventory has no group {group}"));
            }
            return self.in_host_group(group, a, b, line);
        }
        // Only the test for a group needs no list without `all`.
        if let (Expr::Str(group), Expr::Name(n)) = (a, b)
            && n == "group_names"
            && self.project.has_all_group()
            && self.host_field(n)?
        {
            if group == "all" {
                return Ok(Typed::bool(false));
            }
            return self.in_host_group(group, a, b, line);
        }
        let member = |x: String, list: String| {
            Typed::test(
                format!("{x} in {list}"),
                level::TEST,
                format!("{x} not in {list}"),
                level::TEST,
            )
        };
        let mut left = self.expr(a, None, line)?;
        let mut literals = Vec::new();
        let items = list_literal(b);
        if let Some(items) = items
            && lowered_family(&left).is_some()
        {
            for item in items {
                literals.push(self.expr(item, None, line)?);
            }
            family_names(&mut left, &mut literals);
        }
        if matches!(left.ty, Ty::Distribution | Ty::Family | Ty::Major) {
            let Some(items) = items else {
                return Err(format!("{} is compared only with literals", left.code));
            };
            let mut codes = Vec::new();
            let mut subject = left.at(level::SUM);
            for (i, item) in items.iter().enumerate() {
                let item = match literals.get(i) {
                    Some(literal) => literal.clone(),
                    None => self.expr(item, None, line)?,
                };
                if self.unsupported(&left, &item, line) {
                    continue;
                }
                if let Some((x, y)) = self.translated(&left, &item)? {
                    subject = x;
                    codes.push(y);
                }
            }
            if codes.is_empty() {
                return Ok(Typed::bool(false));
            }
            return Ok(member(subject, format!("[{}]", codes.join(", "))));
        }
        let left = left.present()?;
        let plain = |e: &Expr| matches!(e, Expr::Str(text) if !reads_as_value(text));
        if items.is_none_or(|items| !items.iter().all(plain)) {
            self.reads_text(&left.given, true)?;
        }
        let place = match &left.ty {
            Ty::Str => None,
            t => Some(Ty::List(Box::new(t.clone()))),
        };
        let right = self.expr(b, place.as_ref(), line)?.present()?;
        if matches!(right.ty, Ty::List(_)) && !plain(a) {
            self.reads_text(&right.given, true)?;
        }
        match (&left.ty, &right.ty) {
            (Ty::Str, Ty::Str) => {
                let code = format!("contains({}, {})", right.code, left.code);
                Ok(Typed::new(code, Ty::Bool, level::ATOM))
            }
            (x, Ty::List(t)) if x.common(t).is_some() => {
                Ok(member(left.at(level::SUM), right.at(level::SUM)))
            }
            _ => {
                Err("in is converted only for a text in a text and for an element of a list".into())
            }
        }
    }

    /// The test `version`, a comparison of two versions.
    fn version(&mut self, a: &Expr, args: &Args, line: usize) -> Result<Typed, Reason> {
        let mut operator = args.list.get(1);
        for (key, value) in &args.named {
            match key.as_str() {
                "operator" => operator = Some(value),
                key => return Err(format!("{key} of the test version is not converted")),
            }
        }
        if args.list.len() > 2 {
            return Err("the test version with strict or a type is not converted".into());
        }
        let operator = match operator {
            None => "==",
            Some(Expr::Str(s)) => s,
            Some(_) => return Err("the test version needs a literal operator".into()),
        };
        // The operator, the function, and whether its answer is the opposite.
        let (sign, function, not) = match operator {
            "<" | "lt" => ("<", "lt", "ge"),
            "<=" | "le" => ("<=", "le", "gt"),
            ">" | "gt" => (">", "gt", "le"),
            ">=" | "ge" => (">=", "ge", "lt"),
            "=" | "==" | "eq" => ("==", "eq", ""),
            "!=" | "<>" | "ne" => ("!=", "", "eq"),
            _ => {
                return Err(format!(
                    "the operator {operator} of the test version is unknown"
                ));
            }
        };
        let other = args.list.first().ok_or("the test version has no version")?;
        let other = self.string_arg(other, line)?;
        let number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        let numbers = |t: &Typed| match &t.known {
            Some(text) if !text.split('.').all(number) => Err(format!(
                "the version {text} is not converted: only numbers with dots between them are compared"
            )),
            _ => Ok(()),
        };
        numbers(&other)?;
        let left = self.expr(a, Some(&Ty::Str), line)?;
        if matches!(left.ty, Ty::Major | Ty::Int)
            && let Some(n) = other.known.as_ref().and_then(|t| t.parse::<i64>().ok())
        {
            let x = left.present()?.at(level::SUM);
            let opposite = match sign {
                "<" => ">=",
                "<=" => ">",
                ">" => "<=",
                ">=" => "<",
                "==" => "!=",
                _ => "==",
            };
            return Ok(Typed::test(
                format!("{x} {sign} {n}"),
                level::TEST,
                format!("{x} {opposite} {n}"),
                level::TEST,
            ));
        }
        let left = self.string_of(left)?;
        numbers(&left)?;
        // The longer one of 1.2 and 1.2.0 is later in Ansible. That changes
        // nothing for x >= 1.2 and x < 1.2.
        let zero = |n: &str| n.bytes().all(|b| b == b'0');
        let zeros = |t: &String| t.rsplit_once('.').is_some_and(|(_, last)| zero(last));
        let zeros = other.known.as_ref().is_none_or(zeros);
        if zeros || !matches!(sign, ">=" | "<") {
            self.note(line, "1.2 and 1.2.0 are one version in the comparison here, and in Ansible 1.2.0 is the later one".into());
        }
        if left.known.is_none() {
            self.note(line, "a version that has other characters than numbers and dots ends the run in a comparison, and Ansible compares it too".into());
        }
        let call = |f: &str| format!("version.{f}({}, {})", left.code, other.code);
        Ok(match (function, not) {
            ("", equal) => Typed::new(call(equal), Ty::Bool, level::ATOM).negated(),
            (_, "") => Typed::new(call(function), Ty::Bool, level::ATOM),
            _ => Typed::test(call(function), level::ATOM, call(not), level::ATOM),
        })
    }

    /// A division of integers, or several in a row, cut to an integer. To cut
    /// each result gives the same as to cut the last one. Above 2^53 a float
    /// of Python has no longer every integer, and the result here is the exact
    /// one.
    fn whole_division(&mut self, e: &Expr, line: usize) -> Result<Option<Typed>, Reason> {
        let Expr::Op(Op::Div, a, b) = e else {
            return Ok(None);
        };
        let a = match self.whole_division(a, line)? {
            Some(a) => a,
            None => self.expr(a, Some(&Ty::Int), line)?.present()?,
        };
        let b = self.expr(b, Some(&Ty::Int), line)?.present()?;
        if a.ty != Ty::Int || b.ty != Ty::Int {
            return Ok(None);
        }
        let code = format!("{} / {}", a.at(level::PRODUCT), b.at(level::PRODUCT + 1));
        Ok(Some(Typed::new(code, Ty::Int, level::PRODUCT)))
    }

    /// Strict Boolean identity also under the spelling `is sameas true`.
    fn same_as(&mut self, a: &Expr, name: &str, want: bool, line: usize) -> Result<Typed, Reason> {
        let t = self.expr(a, None, line)?.present()?;
        match t.ty {
            Ty::Bool if want => Ok(t),
            Ty::Bool => Ok(t.negated()),
            Ty::Str | Ty::Int | Ty::Float => {
                self.reads_text(&t.given, true)?;
                Ok(Typed::bool(false))
            }
            _ => Err(unknown(format!("the test {name} of this value"))),
        }
    }

    pub(crate) fn is(
        &mut self,
        a: &Expr,
        name: &str,
        args: &Args,
        line: usize,
    ) -> Result<Typed, Reason> {
        if matches!(name, "version" | "version_compare") {
            return self.version(a, args, line);
        }
        if matches!(name, "match" | "search" | "regex") {
            return self.matches(a, name, args, line);
        }
        if let ([b], []) = (args.list.as_slice(), args.named.as_slice()) {
            if let Some(op) = crate::lists::operator(name) {
                return self.operator(op, a, b, None, line);
            }
            if name == "contains" {
                return self.operator(Op::In, b, a, None, line);
            }
            if let ("sameas", Expr::Bool(want)) = (name, b) {
                return self.same_as(a, name, *want, line);
            }
        }
        if !args.list.is_empty() || !args.named.is_empty() {
            return Err(unknown(format!("the test {name}")));
        }
        match name {
            "true" | "false" => self.same_as(a, name, name == "true", line),
            "defined" => self.defined(a, line),
            "undefined" => Ok(self.defined(a, line)?.negated()),
            "none" => {
                let t = self.expr(a, None, line)?;
                self.not_unset(a, &t, name)?;
                match &t.absent {
                    Absent::Undefined(_) => {
                        let no = vec![t.code.clone()];
                        let code = t.at(level::SUM);
                        Ok(Typed {
                            no,
                            ..Typed::test(
                                format!("{code} is null"),
                                level::TEST,
                                format!("{code} has value"),
                                level::TEST,
                            )
                        })
                    }
                    Absent::Never if self.st.asserting => Ok(Typed::bool(false)),
                    _ => {
                        Err("a test for none of a value that is never null is not converted".into())
                    }
                }
            }
            _ if OF_RESULTS.contains(&name) => {
                if matches!(name, "changed" | "change") {
                    self.wants_decision(a);
                }
                let t = self.expr(a, None, line)?;
                if matches!(name, "changed" | "change") && t.ty == Ty::Decision {
                    return self.attr(a, "changed", line);
                }
                let Ty::Result(kind) = t.ty else {
                    return Err(format!(
                        "the test {name} of a value that is no result is not converted"
                    ));
                };
                let field = match name {
                    "changed" | "change" => "changed",
                    "skipped" | "skip" => "skipped",
                    _ => "failed",
                };
                if field == "skipped" && t.absent == Absent::Skipped("0") {
                    return Err("skipped of a step with creates or removes is not converted: Ansible does not count it as skipped".into());
                }
                let test = self.result_field(&t, kind, field)?;
                if !matches!(name, "succeeded" | "success" | "successful") {
                    return Ok(test);
                }
                // A skipped task counts as succeeded in Ansible.
                if matches!(t.absent, Absent::Never | Absent::Null(_)) {
                    let code = format!("{}.succeeded", t.code);
                    return Ok(Typed {
                        yes: vec![code.clone()],
                        ..Typed::test(code, level::ATOM, test.code, level::ATOM)
                    });
                }
                Ok(test.negated())
            }
            "string" | "boolean" | "number" | "integer" | "float" | "mapping" | "iterable"
            | "sequence" => {
                let t = self.has_type(a, name, line)?;
                if !self.st.asserting && !t.given.all {
                    self.note(line, format!("the scenario accepts only a value that passes the test {name} there, and stops before the first step with another one"));
                }
                Ok(t)
            }
            n => Err(unknown(format!("the test {n}"))),
        }
    }

    /// `lower` and `upper` change the letters of ASCII, and in Ansible those
    /// of every language.
    fn other_letters(&mut self, t: &Typed, name: &str, line: usize) -> Result<(), Reason> {
        let changes = |c: &char| {
            !c.is_ascii()
                && match name {
                    "lower" => !c.to_lowercase().eq([*c]),
                    _ => !c.to_uppercase().eq([*c]),
                }
        };
        let texts = t.known.iter().chain(&t.given.texts);
        if let Some(c) = texts.flat_map(|text| text.chars()).find(changes) {
            return Err(format!(
                "Ansible changes the letter {c} too, and {name} changes only those of ASCII: write the text as it has to be"
            ));
        }
        if t.known.is_none() && !t.given.all {
            self.note(line, ONLY_ASCII.to_owned());
        }
        Ok(())
    }

    /// A capture without a match is None in Ansible. Here the caller
    /// provides the missing list, so the resulting text has a fixed type.
    fn capture_or(
        &mut self,
        base: &Expr,
        index: &Expr,
        line: usize,
    ) -> Result<Option<Typed>, Reason> {
        let Expr::Or(left, right) = base else {
            return Ok(None);
        };
        let Expr::Filter(text, name, args) = left.as_ref() else {
            return Ok(None);
        };
        if name != "regex_search" || !matches!(index, Expr::Int(0)) || !args.named.is_empty() {
            return Ok(None);
        }
        let [pattern, Expr::Str(group)] = args.list.as_slice() else {
            return Ok(None);
        };
        let Expr::List(items) = right.as_ref() else {
            return Ok(None);
        };
        let [Expr::Str(fallback)] = items.as_slice() else {
            return Ok(None);
        };
        let (p, groups) = self.pattern(pattern, line, false)?;
        let n = group
            .strip_prefix('\\')
            .filter(|s| {
                s.len() <= 2 && !s.starts_with('0') && s.bytes().all(|c| c.is_ascii_digit())
            })
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| *n <= groups)
            .ok_or("regex_search needs a numbered capture in the pattern")?;
        // Runcil gives an empty string for a group that did not participate.
        // Python gives None. Do not lose that difference behind a fallback.
        if ["|", ")?", ")*", "){0"]
            .iter()
            .any(|token| p.contains(token))
        {
            return Err("regex_search with a capture that can be skipped is not converted".into());
        }
        let t = self.string_arg(text, line)?;
        let missing = format!("{}{}", r#""", "#.repeat(n), source::string(fallback));
        let code = format!(
            "(regex.find({}, {}) ?? [{missing}])[{n}]",
            t.code,
            source::string(&p)
        );
        Ok(Some(Typed::new(code, Ty::Str, level::ATOM)))
    }

    /// A pattern of Python as one of Runcil, and the number of its groups.
    fn pattern(
        &mut self,
        e: &Expr,
        line: usize,
        multiline: bool,
    ) -> Result<(String, usize), Reason> {
        let Expr::Str(s) = e else {
            return Err("a computed regular expression is not converted".into());
        };
        let out = checked_pattern(s)?;
        if !multiline && s.replace("\\\\", "").replace("\\$", "").contains('$') {
            self.note(line, "$ in a pattern is the end of the text, and in Ansible also the place in front of a line break at the end".into());
        }
        let plain = s.replace("\\\\", "");
        if ["\\w", "\\W", "\\b", "\\B"]
            .iter()
            .any(|c| plain.contains(c))
        {
            self.note(line, "\\w and \\b in a pattern know the letters of ASCII, and in Ansible those of every language".into());
        }
        Ok(out)
    }

    /// The tests `match`, `search` and `regex`: a pattern in a text, at its
    /// start for `match`.
    fn matches(&mut self, a: &Expr, name: &str, args: &Args, line: usize) -> Result<Typed, Reason> {
        let mut any_case = false;
        let mut multiline = false;
        for (option, value) in &args.named {
            match (option.as_str(), value) {
                ("ignorecase", Expr::Bool(on)) => any_case = *on,
                ("multiline", Expr::Bool(on)) if !*on || name != "match" => multiline = *on,
                _ => return Err(format!("{option} of the test {name} is not converted")),
            }
        }
        let [p] = args.list.as_slice() else {
            return Err(unknown(format!("the test {name} with these arguments")));
        };
        let t = self.string_arg(a, line)?;
        let (p, _) = self.pattern(p, line, multiline)?;
        // Flags stand in front of everything else.
        let own = p.strip_prefix("(?").and_then(|r| r.split_once(')'));
        let own = own.filter(|(f, _)| !f.is_empty() && f.bytes().all(|b| b.is_ascii_alphabetic()));
        let (mut flags, p) = own.map_or((String::new(), p.as_str()), |(f, p)| (f.to_owned(), p));
        if name == "match" && flags.contains('m') {
            return Err("the test match with the flag m is not converted".into());
        }
        if any_case && !flags.contains('i') {
            flags.push('i');
        }
        if multiline && !flags.contains('m') {
            flags.push('m');
        }
        if !flags.is_empty() {
            flags = format!("(?{flags})");
        }
        let p = match name {
            "match" if p.contains('|') => format!("{flags}^(?:{p})"),
            "match" if !p.starts_with('^') => format!("{flags}^{p}"),
            _ => format!("{flags}{p}"),
        };
        checked_pattern(&p)?;
        let code = format!("regex.matches({}, {})", t.code, source::string(&p));
        Ok(Typed::new(code, Ty::Bool, level::ATOM))
    }

    /// An error if `t`, the value of `a`, comes from a `set_fact` that has a
    /// condition. Where it is false the variable is undefined, which is not
    /// none, and Ansible 2.19 and later fail in these tests.
    fn not_unset(&self, a: &Expr, t: &Typed, test: &str) -> Result<(), Reason> {
        match a {
            Expr::Name(n)
                if matches!(t.absent, Absent::Undefined(_))
                    && matches!(self.lookup(n), Some(Found::Bound(b)) if b.fact) =>
            {
                Err(format!(
                    "the test {test} of {n}, which can be undefined there, is not converted: test with is defined first"
                ))
            }
            _ => Ok(()),
        }
    }

    /// Whether a value has the type that a test wants. The type of the
    /// value answers that: a run stops before its first step if it gets a
    /// value of another type.
    fn has_type(&mut self, a: &Expr, name: &str, line: usize) -> Result<Typed, Reason> {
        let t = self.expr(a, None, line)?;
        self.not_unset(a, &t, name)?;
        let fits = match name {
            "string" => t.ty == Ty::Str,
            "boolean" => t.ty == Ty::Bool,
            "number" => matches!(t.ty, Ty::Int | Ty::Float),
            "integer" => t.ty == Ty::Int,
            "float" => t.ty == Ty::Float,
            "mapping" => matches!(t.ty, Ty::Record(_) | Ty::Map(_)),
            // A text and a mapping can be iterated too.
            _ => matches!(
                t.ty,
                Ty::Str | Ty::Empty | Ty::List(_) | Ty::Record(_) | Ty::Map(_)
            ),
        };
        if !fits {
            return Err(format!(
                "the test {name} of {}, which has another type here, is not converted",
                t.code
            ));
        }
        if t.ty == Ty::Str {
            self.reads_text(&t.given, true)?;
        }
        // A caller can supply another type before its arguments are adapted.
        // Keep the requirement even if this assertion was the only task.
        if matches!(name, "string" | "boolean" | "integer" | "float" | "mapping")
            && let Expr::Name(n) = a
            && let Some(bound @ Found::Bound(_)) = self.lookup(n)
        {
            self.checked_yaml_type(bound, line)?;
        }
        match t.absent {
            Absent::Never => Ok(Typed {
                given: t.given,
                ..Typed::bool(true)
            }),
            // An undefined variable has none of these types.
            Absent::Undefined(_) if !matches!(name, "iterable" | "sequence") => {
                self.defined(a, line)
            }
            _ => Err(format!(
                "the test {name} of a value that can be missing is not converted"
            )),
        }
    }

    /// The value that the caller gives to a parameter for `default(omit)`, or
    /// none. The parameter itself has a value that nothing may read where the
    /// caller gives none. The same holds if its default comes from another
    /// filter `default` than one with the value `usual`. `None` for every
    /// other name.
    fn given(&mut self, name: &str, usual: Option<&str>) -> Option<Result<Typed, Reason>> {
        let local = self.st.render.as_ref();
        if local.is_some_and(|render| render.locals.iter().any(|l| l == name)) {
            return None;
        }
        self.asked.insert(name.to_owned());
        let Some(Found::Bound(b)) = self.lookup(name) else {
            return None;
        };
        let mut takes = self.st.takes.iter();
        let same = |take: &Take| take.ident == b.ident && take.default.as_deref() == usual;
        let own = usual.is_some() && !self.st.omitted.contains(&b.ident) && takes.any(same);
        if own || !self.can_miss(&b.ident) {
            return None;
        }
        if let Some(reason) = self.unsure.get(&b.ident) {
            return Some(Err(reason.clone()));
        }
        if self
            .st
            .takes
            .iter()
            .any(|t| t.ident == b.ident && t.private)
        {
            self.guarded.insert(name.to_owned());
        }
        let t = Typed {
            absent: Absent::Undefined(name.to_owned()),
            secret: b.secret,
            ..Typed::new(format!("args.{}", b.ident), b.ty.clone(), level::ATOM)
        };
        if self.st.render.is_none() {
            return Some(Ok(t));
        }
        // A template has no args, so it gets a parameter that can be null.
        let e = Expr::Name(name.to_owned());
        let e = Expr::Test(Box::new(e), "given".into(), Args::default());
        Some(self.pass(&e, t))
    }

    /// Whether `e` reads the result of a task that has not run yet. Nobody
    /// can give it, so it has no value.
    fn not_registered(&mut self, e: &Expr) -> Result<bool, Reason> {
        let mut root = e;
        while let Expr::Attr(base, _) | Expr::Index(base, _) = root {
            root = base;
        }
        let Expr::Name(name) = root else {
            return Ok(false);
        };
        self.not_repeated(name)?;
        let local = self.st.render.as_ref();
        let other = local.is_some_and(|render| render.locals.contains(name))
            || self.in_handler
            || self.has_outside(name)
            || self.project.in_inventory(name);
        let early = !other && self.st.result_names.contains(name);
        if early {
            // In a loop over the file, the next item has one.
            let name = name.clone();
            self.read_early(&name);
            // A caller that has the result needs another module.
            self.observed.insert(name);
        }
        Ok(early)
    }

    /// An error for the result of the loop that the task runs now: in Ansible
    /// an item sees that of the item before it.
    pub(crate) fn not_repeated(&self, name: &str) -> Result<(), Reason> {
        let repeated = self.st.repeated.as_deref() == Some(name);
        if repeated && !self.is_local(name) {
            return Err(format!(
                "the loop reads {name}, and it registers that result itself: each item sees the one before it in Ansible"
            ));
        }
        Ok(())
    }

    /// Whether `name` is the variable of a loop, here or in the template.
    fn is_local(&self, name: &str) -> bool {
        let render = self.st.render.as_ref();
        render.is_some_and(|render| render.locals.iter().any(|local| local == name))
            || self.st.item.as_ref().is_some_and(|(item, _)| item == name)
            || self.has_local(name)
    }

    /// Whether the input shows that a variable is a list with an element `n`.
    /// `None` if the input does not show the size.
    fn has_element(&self, list: &Expr, n: i64) -> Option<bool> {
        let Expr::Name(name) = list else {
            return None;
        };
        let size = match self.lookup(name) {
            Some(Found::Value(Arg::List(items))) => Some(items.len()),
            Some(Found::Bound(b)) => self.st.sizes.get(&b.ident).copied(),
            _ => None,
        };
        size.map(|size| usize::try_from(n).is_ok_and(|n| n < size))
    }

    /// Whether a name or a field is defined.
    fn defined(&mut self, e: &Expr, line: usize) -> Result<Typed, Reason> {
        if self.not_registered(e)? {
            return Ok(Typed::bool(false));
        }
        let t = match e {
            Expr::Name(name) if let Some(given) = self.given(name, None) => given?,
            Expr::Name(_) | Expr::Attr(..) => self.expr(e, None, line)?,
            _ => return Err("defined is converted only for a name and a field".into()),
        };
        if t.is_nothing() {
            return Ok(Typed::bool(false));
        }
        let code = t.at(level::SUM);
        let (yes, no) = match &t.absent {
            // A parameter that is not given is null, and so is the parameter
            // of a template that gets a missing field.
            Absent::Undefined(name)
                if t.code.starts_with("args.")
                    || crate::inventory::is_login(name) && !is_name(&t.code) =>
            {
                ("is present", "is missing")
            }
            Absent::Undefined(_) if matches!(e, Expr::Name(_)) || is_name(&t.code) => {
                ("has value", "is null")
            }
            Absent::Undefined(_) | Absent::Skipped(_) => ("is present", "is missing"),
            _ => return Ok(Typed::bool(true)),
        };
        Ok(Typed {
            yes: vec![t.code.clone()],
            ..Typed::test(
                format!("{code} {yes}"),
                level::TEST,
                format!("{code} {no}"),
                level::TEST,
            )
        })
    }

    /// Materialize a list of mapping keys only where a list is requested.
    /// A keys view on its own and the characters of a text stay reported.
    fn as_list(&mut self, e: &Expr, want: Option<&Ty>, line: usize) -> Result<Typed, Reason> {
        if let Some(range) = self.integers(e)? {
            return range.list();
        }
        let keys = if let Expr::Call(f, args) = e
            && let Expr::Attr(base, name) = f.as_ref()
            && name == "keys"
            && args == &Args::default()
        {
            Some(base.as_ref())
        } else {
            None
        };
        let value = match keys {
            // A caller can supply a mapping whose values the play never
            // reads. Keep the order of a literal by leaving its type open.
            Some(base @ Expr::Name(_)) => {
                self.expr(base, Some(&Ty::Map(Box::new(Ty::Any))), line)?
            }
            Some(base) => self.expr(base, None, line)?,
            None => self.expr(e, want, line)?,
        }
        .present()?;
        match &value.ty {
            Ty::List(_) | Ty::Empty if keys.is_none() => Ok(value),
            Ty::Map(_) => Ok(Typed {
                secret: value.secret,
                ..Typed::new(
                    self.map_keys(&value, None, line),
                    Ty::strings(),
                    level::ATOM,
                )
            }),
            Ty::Record(fields) => {
                if !value.given.others.is_empty() {
                    return Err(NON_STRING_KEY.into());
                }
                let names = value
                    .given
                    .keys()
                    .ok_or("the order of the mapping keys can vary")?;
                if fields.iter().any(|f| f.optional) {
                    return Err("the keys of the mapping can vary".into());
                }
                // Overwriting an existing key keeps its first position.
                let mut seen = std::collections::HashSet::new();
                let names = names.filter(|name| seen.insert(*name));
                let mut list = self.list_of(names.map(Typed::text).collect(), "key")?;
                list.secret = value.secret;
                Ok(list)
            }
            _ if keys.is_some() => Err("keys() needs a mapping".into()),
            _ => Err("the filter list is converted only for a list or a mapping".into()),
        }
    }

    /// A guessed parameter type says nothing about the original value.
    /// Folding an arbitrary expression could also hide a failed evaluation.
    fn type_debug(&mut self, e: &Expr, line: usize) -> Result<Typed, Reason> {
        let name = match e {
            Expr::Str(_) => Some("str"),
            Expr::Int(_) => Some("int"),
            Expr::Float(_) => Some("float"),
            Expr::Bool(_) => Some("bool"),
            Expr::None => Some("NoneType"),
            Expr::Name(n) => match self.var(n)? {
                Some(found) => self.checked_yaml_type(found, line)?,
                None => None,
            },
            _ => None,
        };
        name.map(Typed::text).ok_or_else(|| {
            "the filter type_debug needs a scalar literal or a variable with a plain YAML value"
                .into()
        })
    }

    /// Remember the type requirement on each parameter that supplies the value,
    /// including a parameter passed on to another role.
    pub(crate) fn checked_yaml_type(
        &mut self,
        found: Found,
        line: usize,
    ) -> Result<Option<&'static str>, Reason> {
        let b = match found {
            Found::Value(a) => return Ok(a.yaml_type()),
            Found::Hidden(reason) => return Err(reason),
            Found::Bound(b) => b,
        };
        if b.secret || b.absent != Absent::Never {
            return Ok(None);
        }
        if let Some(ty) = b.yaml_type
            && let Some(take) = self.st.takes.iter_mut().find(|t| t.ident == b.ident)
            && take.checked_type.is_none()
        {
            take.checked_type = Some(ty);
            let name = &take.name;
            let text = format!(
                "the type check of {name} assumes {ty}: the parameter {} accepts only this type",
                b.ident
            );
            self.note(line, text);
        }
        Ok(b.yaml_type)
    }

    pub(crate) fn filter(
        &mut self,
        e: &Expr,
        name: &str,
        args: &Args,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        if let Some(paths) = self.found_filter(e, name, args) {
            return paths;
        }
        if matches!(name, "default" | "d") {
            return self.default(e, args, want, line);
        }
        if name == "format" {
            return self.decimal_text(e, args, line);
        }
        if name == "comment" {
            let t = self.expr(e, Some(&Ty::Str), line)?;
            let t = self.string_of(t)?;
            let text = t
                .known
                .ok_or("the filter comment is converted only for a text that the input gives")?;
            return Ok(Typed::text(&crate::comment::comment(&text, args)?));
        }
        if name == "indent" {
            return self.indent(e, args, line);
        }
        if crate::lists::FILTERS.contains(&name) {
            if name == "map"
                && let Some(projection) = self.loop_projection(e, args)?
            {
                return Ok(projection);
            }
            return self.list_filter(e, name, args, line);
        }
        if name == "split" {
            return self.method(e, name, args, line);
        }
        if name == "combine" {
            return self.combined(e, args, want, line);
        }
        if DATA.contains(&name) {
            return self.data_text(e, name, args, line);
        }
        if !args.named.is_empty() {
            return Err(unknown(format!("the filter {name} with named arguments")));
        }
        let count = args.list.len();
        if count == 0
            && matches!(name, "list" | "first" | "last")
            && let Some(input) = split_path(e)
        {
            return self.path_part(input, name, line);
        }
        let text = Some(&Ty::Str);
        let list = Some(Ty::strings());
        let list = list.as_ref();
        let call = |code: String, ty: Ty| Ok(Typed::new(code, ty, level::ATOM));
        match (name, count) {
            ("type_debug", 0) => self.type_debug(e, line),
            ("lower" | "upper" | "trim", 0) => {
                let local = self.st.facts.is_some();
                let t = self.expr(e, text, line)?;
                if t.ty == Ty::Family && name == "lower" {
                    return Ok(lowered(&t.code));
                }
                let t = self.system_value(t, line, local)?;
                let t = self.string_of(t)?;
                let code = format!("{name}({})", t.code);
                if name != "trim" {
                    self.other_letters(&t, name, line)?;
                }
                // A command splits the filtered text. Do not copy secret
                // alternatives into a diagnostic about its words.
                let given = match name {
                    _ if t.secret => Given::default(),
                    "lower" => t.given.map_text(str::to_ascii_lowercase),
                    "upper" => t.given.map_text(str::to_ascii_uppercase),
                    _ => t.given.map_text(|s| s.trim().to_owned()),
                };
                Ok(Typed {
                    given,
                    ..Typed::new(code, Ty::Str, level::ATOM)
                })
            }
            ("replace", 2) => {
                let t = self.expr(e, text, line)?;
                let t = self.string_of(t)?;
                let old = self.string_arg(&args.list[0], line)?;
                let new = self.string_arg(&args.list[1], line)?;
                call(
                    format!("replace({}, {}, {})", t.code, old.code, new.code),
                    Ty::Str,
                )
            }
            ("ternary", 2) => {
                let test = self.truth(e, line)?;
                let then = self.expr(&args.list[0], want, line)?.present()?;
                let other = self.expr(&args.list[1], want, line)?.present()?;
                choice(&test, then, other)
                    .ok_or_else(|| "the two values of ternary have different types".into())
            }
            ("list", 0) => self.as_list(e, want.or(list), line),
            ("join", 0 | 1) => {
                let t = self.expr(e, list, line)?.present()?;
                let separator = match args.list.first() {
                    Some(s) => self.string_arg(s, line)?.code,
                    None => "\"\"".to_owned(),
                };
                let items = match &t.ty {
                    Ty::List(e) if **e == Ty::Str => t.code,
                    Ty::List(e) if **e == Ty::Int => {
                        let n = self.free_ident("n");
                        self.st.used.remove(&n);
                        format!("[\"${n}\" for {n} in {}]", t.at(level::ELSE))
                    }
                    _ => {
                        return Err("join is converted only for a list of texts or integers".into());
                    }
                };
                call(format!("join({items}, {separator})"), Ty::Str)
            }
            ("split", 1) => {
                let t = self.string_arg(e, line)?;
                let separator = self.string_arg(&args.list[0], line)?;
                call(
                    format!("split({}, {})", t.code, separator.code),
                    Ty::strings(),
                )
            }
            ("length" | "count", 0) => {
                let t = self.expr(e, list, line)?.present()?;
                if t.ty == Ty::Str {
                    // A Boolean and a number have no length.
                    self.reads_text(&t.given, true)?;
                }
                match t.ty {
                    Ty::Str | Ty::List(_) | Ty::Map(_) => call(format!("len({})", t.code), Ty::Int),
                    Ty::Empty => call("0".into(), Ty::Int),
                    _ => Err("length is converted only for a text and a list".into()),
                }
            }
            ("first" | "last", 0) => {
                let t = self.expr(e, list, line)?.present()?;
                let Ty::List(element) = t.ty.clone() else {
                    return Err(format!("{name} is converted only for a list"));
                };
                let given = t.given.element();
                let of = |code: String, ty: Ty| {
                    Ok(Typed {
                        given: given.clone(),
                        ..Typed::new(code, ty, level::ATOM)
                    })
                };
                if name == "first" {
                    return of(format!("{}[0]", t.at(level::ATOM)), *element);
                }
                // split gives at least one element.
                let parts = match e {
                    Expr::Filter(_, name, args) => name == "split" && !args.list.is_empty(),
                    Expr::Call(function, args) => {
                        matches!(&**function, Expr::Attr(_, name) if name == "split")
                            && !args.list.is_empty()
                    }
                    _ => false,
                };
                if *element == Ty::Str && parts {
                    return Ok(Typed::new(
                        format!("last({}) ?? \"\"", t.code),
                        Ty::Str,
                        level::ELSE,
                    ));
                }
                of(
                    format!("{}[len({}) - 1]", t.at(level::ATOM), t.code),
                    *element,
                )
            }
            ("int", 0) => {
                // The division of Python, cut to an integer, is the one of
                // Runcil.
                if let Some(t) = self.whole_division(e, line)? {
                    return Ok(t);
                }
                let version = match e {
                    Expr::Name(name) => name == "ansible_distribution_version",
                    Expr::Attr(facts, name) => {
                        matches!(facts.as_ref(), Expr::Name(n) if n == "ansible_facts")
                            && name.trim_start_matches("ansible_") == "distribution_version"
                    }
                    _ => false,
                };
                // Python reads 24.04 as 24.
                let major = Expr::Name("ansible_distribution_major_version".into());
                let fact = version && self.lookup("ansible_distribution_version").is_none();
                let e = if fact { &major } else { e };
                let t = self.expr(e, Some(&Ty::Int), line)?.present()?;
                match t.ty {
                    Ty::Int => Ok(t),
                    Ty::Major => Ok(Typed { ty: Ty::Int, ..t }),
                    Ty::Str => call(format!("parse[int]({})", t.code), Ty::Int),
                    _ => Err("int is converted only for a text and an integer".into()),
                }
            }
            ("string", 0) => {
                let t = self.expr(e, text, line)?;
                let mut text = self.string_of(t)?;
                text.given.string_params.clear();
                Ok(text)
            }
            ("bool", 0) => {
                let t = self.expr(e, Some(&Ty::Bool), line)?.present()?;
                match t.ty {
                    Ty::Bool => Ok(t),
                    Ty::Str => match t.known.as_deref().map(str::to_lowercase).as_deref() {
                        Some(s) => Ok(Typed::bool(matches!(s, "yes" | "on" | "1" | "true"))),
                        None => Ok(Typed::new(
                            format!("lower({}) in [\"yes\", \"on\", \"1\", \"true\"]", t.code),
                            Ty::Bool,
                            level::TEST,
                        )),
                    },
                    Ty::Int => {
                        let code = t.at(level::SUM);
                        Ok(Typed::test(
                            format!("{code} == 1"),
                            level::TEST,
                            format!("{code} != 1"),
                            level::TEST,
                        ))
                    }
                    _ => Err("bool is converted only for a text and an integer".into()),
                }
            }
            ("quote", 0) => {
                let t = self.expr(e, text, line)?.present()?;
                if t.ty == Ty::Int {
                    return self.string_of(t);
                }
                let t = self.string_of(t)?;
                if let Some(known) = &t.known {
                    return Ok(Typed::text(&quoted(known)));
                }
                let code = format!("quote.sh({})", t.code);
                self.st.quoted.insert(code.clone(), (t.code, t.level));
                call(code, Ty::Str)
            }
            ("from_json" | "from_yaml", 0) => {
                let t = self.string_arg(e, line)?;
                let function = if name == "from_json" { "json" } else { "yaml" };
                call(format!("{function}.decode({})", t.code), Ty::Any)
            }
            ("b64encode", 0) => {
                let t = self.string_arg(e, line)?;
                call(
                    format!("base64.encode(convert[bytes]({}))", t.code),
                    Ty::Str,
                )
            }
            ("b64decode", 0) => {
                let t = self.expr(e, text, line)?;
                if t.ty == Ty::Encoded {
                    return Ok(Typed { ty: Ty::Str, ..t });
                }
                let t = self.string_of(t)?;
                call(
                    format!("convert[string](base64.decode({}))", t.code),
                    Ty::Str,
                )
            }
            ("path_join", 0) => match e {
                Expr::List(parts) if !parts.is_empty() => self.path_join(parts, line),
                _ => Err(
                    "path_join needs a nonempty list or tuple of strings in the expression".into(),
                ),
            },
            ("urlencode", 0) => {
                let t = self.expr(e, text, line)?.present()?;
                if t.ty != Ty::Str {
                    return Err("urlencode is converted only for a text".into());
                }
                // Jinja leaves path separators alone. A literal percent in the input
                // has already become %25, so this cannot decode a supplied %2F.
                call(
                    format!(r#"replace(escape.url({}), "%2F", "/")"#, t.code),
                    Ty::Str,
                )
            }
            ("basename", 0) => {
                let t = self.string_arg(e, line)?;
                call(
                    format!("regex.replace({}, \"^.*/\", \"\")", t.code),
                    Ty::Str,
                )
            }
            ("dirname", 0) => {
                let t = self.string_arg(e, line)?;
                call(
                    format!(
                        "regex.replace({}, '^(?:(.*[^/])/+|(/+)|)[^/]*$', '$1$2')",
                        t.code
                    ),
                    Ty::Str,
                )
            }
            ("unique" | "sort", 0) => {
                let t = self.expr(e, list, line)?.present()?;
                self.reads_text(&t.given, true)?;
                match &t.ty {
                    Ty::List(e) if matches!(**e, Ty::Str | Ty::Int) => {
                        if **e == Ty::Str {
                            let text = if name == "sort" {
                                "sort puts capital letters before small ones, and Jinja2 ignores the case"
                            } else {
                                "unique keeps texts that differ only in capital letters, and Jinja2 keeps the first of them"
                            };
                            self.note(line, text.into());
                        }
                        Ok(Typed {
                            given: t.given.clone(),
                            ..Typed::new(format!("{name}({})", t.code), t.ty.clone(), level::ATOM)
                        })
                    }
                    _ => Err(format!(
                        "{name} is converted only for a list of texts or integers"
                    )),
                }
            }
            ("regex_replace", 1 | 2) => {
                let t = self.string_arg(e, line)?;
                let (pattern, groups) = self.pattern(&args.list[0], line, false)?;
                let start = pattern.starts_with('^') && !pattern.contains('|');
                let ends_empty = !start && crate::modules::found(&pattern, "");
                let new = match args.list.get(1) {
                    Some(Expr::Str(s)) => source::string(&replacement(s, groups)?),
                    Some(expr) => {
                        let value = self.required_string(
                            expr,
                            line,
                            "regex_replace needs a string replacement",
                        )?;
                        if value.secret {
                            return Err(
                                "a secret in a computed replacement is not converted".into()
                            );
                        }
                        if let Some(s) = &value.known {
                            source::string(&replacement(s, groups)?)
                        } else {
                            self.note(line, "a computed replacement of regex_replace must have no backslashes: write a literal for Python escapes or group references".into());
                            // A dollar in Python is plain text. Escape every one before
                            // marking each unsupported backslash as an invalid group
                            // prefix. The runtime validates the replacement even when
                            // the pattern finds nothing, before the step can run.
                            format!(r#"replace(replace({}, '$', '$$'), '\', '$\')"#, value.code)
                        }
                    }
                    None => "\"\"".into(),
                };
                if ends_empty && new != "\"\"" {
                    return Err(format!(
                        "regex_replace with the pattern {pattern:?} is not converted: Python replaces the empty text behind a match once more; write a pattern that finds at least one character"
                    ));
                }
                call(
                    format!(
                        "regex.replace({}, {}, {new})",
                        t.code,
                        source::string(&pattern)
                    ),
                    Ty::Str,
                )
            }
            ("regex_search", 1) => {
                let t = self.string_arg(e, line)?;
                let (pattern, _) = self.pattern(&args.list[0], line, false)?;
                let pattern = source::string(&pattern);
                if want == Some(&Ty::Bool) {
                    return call(format!("regex.matches({}, {pattern})", t.code), Ty::Bool);
                }
                self.note(line, crate::modules::NOTHING_FOUND.to_owned());
                call(
                    format!("(regex.find({}, {pattern}) ?? [\"\"])[0]", t.code),
                    Ty::Str,
                )
            }
            _ if LISTED.contains(&name) => {
                Err(unknown(format!("the filter {name} with these arguments")))
            }
            _ => Err(unknown(format!("the filter {name}"))),
        }
    }

    /// One decimal field. Count the sign but put it before the padding.
    /// Use the signed text once so the most negative integer works too.
    fn decimal_text(&mut self, e: &Expr, args: &Args, line: usize) -> Result<Typed, Reason> {
        let (Expr::Str(pattern), [argument], []) = (e, args.list.as_slice(), args.named.as_slice())
        else {
            return Err("the filter format needs a literal decimal pattern and one integer".into());
        };
        let (prefix, width, suffix) = decimal_field(pattern).ok_or(
            "the filter format needs one %d or zero-padded decimal field with width 1 to 20",
        )?;
        let number = self.expr(argument, Some(&Ty::Int), line)?.present()?;
        if number.ty != Ty::Int {
            return Err("a decimal field of format needs an integer".into());
        }
        let text = if let Expr::Int(n) = argument {
            return Ok(Typed::text(&format!("{prefix}{n:0width$}{suffix}")));
        } else if width <= 1 {
            format!("json({})", number.code)
        } else {
            let digits = self.free_ident("digits");
            self.st.used.remove(&digits);
            let zeros = vec!["\"0\""; width].join(", ");
            format!(
                "[(\"-\" if startsWith({digits}, \"-\") else \"\") + \
                 join(drop([{zeros}], len({digits})), \"\") + \
                 replace({digits}, \"-\", \"\") for {digits} in [json({})]][0]",
                number.code
            )
        };
        let mut parts = vec![Part::Text(prefix)];
        parts.extend(Typed::new(text, Ty::Str, level::ATOM).into_parts()?);
        parts.push(Part::Text(suffix));
        Ok(Typed::joined(parts))
    }

    /// Require strings at role calls, including when a choice or a default
    /// can select a parameter. A conversion to string accepts other types.
    fn required_string(&mut self, e: &Expr, line: usize, reason: &str) -> Result<Typed, Reason> {
        let text = self.expr(e, Some(&Ty::Str), line)?.present()?;
        if text.ty != Ty::Str {
            return Err(reason.into());
        }
        for take in &mut self.st.takes {
            if take.checked_type.is_none() && text.given.string_params.contains(&take.ident) {
                take.checked_type = Some("str");
            }
        }
        Ok(text)
    }

    /// Join a nonempty sequence of POSIX components. Joining is associative,
    /// so splitting in half keeps the generated expression shallow.
    fn path_join(&mut self, parts: &[Expr], line: usize) -> Result<Typed, Reason> {
        if let [part] = parts {
            return self.required_string(part, line, "path_join needs string components");
        }

        let (left, right) = parts.split_at(parts.len().div_ceil(2));
        let base = self.path_join(left, line)?;
        let item = self.path_join(right, line)?;
        if let (Some(a), Some(b)) = (&base.known, &item.known)
            && !base.secret
            && !item.secret
        {
            return Ok(Typed::text(&joined_path(a, b)));
        }
        // Bind both operands once, even when an absolute path replaces the base.
        let pair = self.free_ident("pieces");
        self.st.used.remove(&pair);
        let code = format!(
            "[{pair}.next if startsWith({pair}.next, \"/\") else {pair}.base + \
                 (\"\" if {pair}.base == \"\" or endsWith({pair}.base, \"/\") else \"/\") + \
                 {pair}.next for {pair} in [{{base: {}, next: {}}}]][0]",
            base.code, item.code
        );
        Ok(Typed {
            given: joined_texts(&base, &item),
            secret: base.secret || item.secret,
            ..Typed::new(code, Ty::Str, level::ATOM)
        })
    }

    /// A method of a text of Python.
    fn method(&mut self, e: &Expr, name: &str, args: &Args, line: usize) -> Result<Typed, Reason> {
        if !args.named.is_empty() {
            return Err(format!(
                "the method {name} of Python with named arguments is not converted"
            ));
        }
        let call = |code: String, ty: Ty| Ok(Typed::new(code, ty, level::ATOM));
        match (name, args.list.as_slice()) {
            ("splitlines", []) => {
                let text = self.required_string(e, line, "splitlines needs a string")?;
                // Python treats CRLF as one break. Map the other boundaries
                // to line feeds before dropping a final terminator with lines.
                let breaks = r"\r\n?|[\x0b\x0c\x1c-\x1e\x85\x{2028}\x{2029}]";
                let code = format!(r#"lines(regex.replace({}, '{breaks}', "\n"))"#, text.code);
                call(code, Ty::strings())
            }
            ("split", []) => {
                let t = self.string_arg(e, line)?;
                let w = self.free_ident("w");
                self.st.used.remove(&w);
                let code = format!(
                    "[{w} for {w} in regex.split({}, '\\s+') when {w} != \"\"]",
                    t.code
                );
                call(code, Ty::strings())
            }
            ("split", [separator]) if *separator != Expr::Str(String::new()) => {
                let t = self.string_arg(e, line)?;
                let separator = self.string_arg(separator, line)?;
                call(
                    format!("split({}, {})", t.code, separator.code),
                    Ty::strings(),
                )
            }
            ("strip", []) => self.filter(e, "trim", args, None, line),
            ("lower" | "upper", []) | ("replace", [_, _]) => self.filter(e, name, args, None, line),
            ("startswith" | "endswith", [part]) => {
                let t = self.string_arg(e, line)?;
                let part = self.string_arg(part, line)?;
                let function = if name == "startswith" {
                    "startsWith"
                } else {
                    "endsWith"
                };
                call(format!("{function}({}, {})", t.code, part.code), Ty::Bool)
            }
            _ => Err(format!(
                "the method {name} of Python with these arguments is not converted"
            )),
        }
    }

    /// The filter `indent`: spaces in front of every line but the first one,
    /// and of an empty line only with `blank`.
    fn indent(&mut self, e: &Expr, args: &Args, line: usize) -> Result<Typed, Reason> {
        let (mut width, mut first, mut blank) = (4, false, false);
        let places = ["width", "first", "blank"].into_iter().zip(&args.list);
        let named = args
            .named
            .iter()
            .map(|(name, value)| (name.as_str(), value));
        for given in places.chain(named) {
            match given {
                ("width", Expr::Int(n)) => width = *n,
                ("first", Expr::Bool(b)) => first = *b,
                ("blank", Expr::Bool(b)) => blank = *b,
                (name, _) => return Err(format!("{name} of the filter indent is not converted")),
            }
        }
        let spaces = usize::try_from(width).unwrap_or_default();
        let spaces = " ".repeat(spaces);
        let t = self.string_arg(e, line)?;
        let code = if blank {
            format!("replace({}, \"\\n\", \"\\n{spaces}\")", t.code)
        } else {
            format!(
                "regex.replace({}, '\\n([^\\n])', \"\\n{spaces}$${{1}}\")",
                t.code
            )
        };
        let code = Typed::new(code, Ty::Str, level::ATOM);
        if !first {
            return Ok(code);
        }
        let parts = code.into_parts()?;
        Ok(Typed::joined([vec![Part::Text(spaces)], parts].concat()))
    }

    /// Says that a text has quotes that Ansible leaves out. `before` is what
    /// stands before the value `code`.
    pub(crate) fn note_quotes(
        &mut self,
        before: &[Part],
        code: &str,
        line: usize,
    ) -> Result<(), Reason> {
        if !code.contains("quote.sh(") {
            return Ok(());
        }
        crate::line::between_quotes(before, code)?;
        self.note(line, "quote.sh puts every text between quotes, and the filter quote only one that needs them: a shell reads the same".into());
        Ok(())
    }

    /// The value of `{{ e }}` in a text. An `if` without `else` writes nothing
    /// where its condition is false.
    pub(crate) fn inserted(&mut self, e: &Expr, line: usize) -> Result<Typed, Reason> {
        self.system_text(line, |p| match open(e) {
            true => p.expr(&closed(e, true), Some(&Ty::Str), line),
            false => p.expr(e, Some(&Ty::Str), line),
        })
    }

    /// With body_format json, uri sends a string as it is and encodes data once.
    pub(crate) fn json_body(&mut self, body: &Arg, line: usize) -> Result<String, Reason> {
        if matches!(body, Arg::Map(entries) if entries.is_empty()) {
            return Ok(source::string("{}"));
        }
        let before = std::mem::replace(&mut self.st.in_json_body, true);
        let value = self.arg(body, None, line);
        self.st.in_json_body = before;
        let value = value?.present()?;
        match value.ty {
            Ty::Str => return Ok(value.code),
            Ty::Empty => return Ok(source::string("[]")),
            Ty::Any => return Err("uri needs the type of the JSON body".into()),
            _ if !data(&value.ty) => return Err("uri needs data for a JSON body".into()),
            _ => {}
        }
        if value.given.has_non_string_key() {
            return Err("uri needs literal string keys in a JSON body".into());
        }
        let value = self.closed(value, "body")?;
        self.note(
            line,
            "the JSON body can have different spacing and escapes from Ansible's".into(),
        );
        Ok(format!("json({})", value.code))
    }

    /// A value as JSON or YAML. The options of the filters change only the
    /// layout.
    fn data_text(
        &mut self,
        e: &Expr,
        name: &str,
        args: &Args,
        line: usize,
    ) -> Result<Typed, Reason> {
        let nice = name.contains("nice");
        let is_json = name.ends_with("json");
        let mut indent = nice.then_some(4);
        let mut sorts = nice;
        let first = args.list.iter().map(|e| ("indent", e));
        for (option, value) in first.chain(args.named.iter().map(|(n, e)| (n.as_str(), e))) {
            match (option, value) {
                ("indent", Expr::Int(n @ 1..=16)) => indent = Some(*n),
                ("sort_keys", Expr::Bool(on)) => sorts = *on,
                ("ensure_ascii" | "allow_unicode" | "default_flow_style", Expr::Bool(_))
                | ("width", Expr::Int(_)) => {}
                _ => {
                    return Err(unknown(format!("the option {option} of the filter {name}")));
                }
            }
        }
        if args.list.len() > 1 || !nice && !args.list.is_empty() {
            return Err(unknown(format!("the filter {name} with these arguments")));
        }
        let t = self.expr(e, None, line)?.present()?;
        if !data(&t.ty) {
            return Err(format!("{name} is converted only for data"));
        }
        if t.ty == Ty::Empty {
            let end = if is_json { "" } else { "\n" };
            // The code can be a sum of empty lists.
            return Ok(Typed::text(&format!("[]{end}")));
        }
        let t = self.closed(t, "value")?;
        if !is_json {
            self.note(line, format!(
                "the filter {name} gives the same data as with Ansible in another layout, so a file changes once"
            ));
        } else if sorts && !in_order(&t.ty) {
            self.note(line, format!(
                "the filter {name} sorts the keys in Ansible, and the scenario keeps their order"
            ));
        }
        let code = match (is_json, indent) {
            (false, _) => format!("yaml({})", t.code),
            (true, None) => format!("json({})", t.code),
            (true, Some(n)) => format!("json({}, indent: {n})", t.code),
        };
        Ok(Typed::new(code, Ty::Str, level::ATOM))
    }

    /// The string that Ansible makes of a value.
    fn string_of(&mut self, t: Typed) -> Result<Typed, Reason> {
        let t = t.present()?;
        if t.ty == Ty::Str {
            return Ok(t);
        }
        Ok(Typed::joined(t.into_parts()?))
    }

    fn string_arg(&mut self, e: &Expr, line: usize) -> Result<Typed, Reason> {
        let t = self.expr(e, Some(&Ty::Str), line)?;
        self.string_of(t)
    }

    fn default(
        &mut self,
        e: &Expr,
        args: &Args,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        let mut also_false = false;
        for (name, value) in args
            .named
            .iter()
            .map(|(n, v)| (n.as_str(), v))
            .chain(args.list.get(1).map(|v| ("boolean", v)))
        {
            match (name, value) {
                ("boolean", Expr::Bool(b)) => also_false = *b,
                ("default_value", _) if args.list.is_empty() => {}
                _ => return Err("default with these arguments is not converted".into()),
            }
        }
        // An element is a mapping with this key, or the text that the key has.
        if let Expr::Attr(base, key) = e
            && crate::uses::stands_for(e, "default", args)
        {
            let element = self.expr(base, None, line)?;
            match &element.ty {
                Ty::Str => return element.present(),
                Ty::Record(_) => {
                    self.note(line, format!(
                        "write each element as a mapping, such as {{{key}: ...}}: Ansible also accepts a text in its place"
                    ));
                    return self.expr(e, want, line)?.present();
                }
                _ => {}
            }
        }
        let empty = Expr::Str(String::new());
        let other = crate::sets::fallback(args).unwrap_or(&empty);
        let omit = matches!(other, Expr::Name(n) if n == "omit");
        if omit {
            return self.omitted(e, want, line);
        }
        let map = match other {
            Expr::Dict(entries) if entries.is_empty() => self.map_type(e),
            _ => None,
        };
        let want = want.filter(|t| map.is_none() || matches!(t, Ty::Map(_)));
        let want = want.or(map.as_ref());
        let d = self.expr(other, want, line)?.present()?;
        let hint = if d.ty == Ty::Empty {
            want.cloned().or(Some(Ty::strings()))
        } else {
            Some(d.ty.clone())
        };
        if let Expr::Index(base, index) = e
            && !also_false
            && let Some(t) = self.by_fact(base, index, d.clone(), line)?
        {
            return Ok(t);
        }
        if self.not_registered(e)? {
            return Ok(d);
        }
        // A field of an element: the list can be shorter.
        if let Expr::Attr(element, _) = e
            && let Expr::Index(list, n) = element.as_ref()
            && let Expr::Int(n) = **n
            && n >= 0
            && !also_false
            && let there = self.has_element(list, n)
            && there != Some(true)
        {
            let list = self.expr(list, None, line)?;
            if matches!(list.ty, Ty::List(_)) && list.absent == Absent::Never {
                let value = self.expr(e, hint.as_ref(), line)?;
                let value = match &value.absent {
                    Absent::Never => value,
                    _ => Typed {
                        code: format!("{} ?? {}", value.at(level::OR), d.beside().at(level::ELSE)),
                        level: level::ELSE,
                        absent: Absent::Never,
                        parts: None,
                        ..value
                    },
                };
                let test = Typed::test(
                    format!("len({}) > {n}", list.code),
                    level::TEST,
                    format!("len({}) <= {n}", list.code),
                    level::TEST,
                );
                if let Some(value) = choice(&test, value, d.clone()) {
                    return Ok(value);
                }
                if there == Some(false) {
                    return Err(
                        "a default with another type than the value is not converted".into(),
                    );
                }
                self.note(
                    line,
                    format!(
                        "{} needs an element {n} here: the scenario stops without one, and Ansible takes the default",
                        list.code
                    ),
                );
            }
        }
        // A `stat` that was skipped or failed has no such field, and one of a
        // missing path has only `exists`.
        if let Expr::Attr(stat, name) = e
            && let Some(kind) = match name.as_str() {
                "exists" => Some(None),
                "isdir" => Some(Some("directory")),
                "isreg" => Some(Some("file")),
                "islnk" => Some(Some("link")),
                _ => None,
            }
            && d.constant() == Some(true)
            && !also_false
            && matches!(&**stat, Expr::Attr(_, name) if name == "stat")
        {
            let stat = self.expr(stat, None, line)?;
            let done = format!("{}.succeeded", stat.code);
            let output = format!("{}.output", stat.code);
            let skips = stat.ty == Ty::Stat && stat.absent != Absent::Never;
            if stat.ty == Ty::Stat && (skips || kind.is_some()) {
                let (mut yes, mut no) = (Vec::new(), Vec::new());
                if skips {
                    yes.push(format!("not {done}"));
                    no.push(done);
                }
                match kind {
                    None => {
                        yes.push(format!("{output} has value"));
                        no.push(format!("not {output} has value"));
                    }
                    Some(kind) => {
                        yes.push(format!("not {output} has value"));
                        yes.push(format!("{output}.kind == \"{kind}\""));
                        no.push(format!("{output} has value"));
                        no.push(format!("{output}.kind != \"{kind}\""));
                    }
                }
                let (yes, no) = (yes.join(" or "), no.join(" and "));
                return Ok(Typed::test(yes, level::OR, no, level::AND));
            }
        }
        // The checker does not compare a value with one of another type, so
        // an unknown variable takes the type of its default.
        let t = match e {
            Expr::Name(name) if let Some(given) = self.given(name, Some(&d.code)) => given?,
            Expr::Index(list, n) if matches!(**n, Expr::Int(_)) => self.element(list, n, line)?,
            Expr::Filter(list, name, args)
                if matches!(name.as_str(), "first" | "last")
                    && args.list.is_empty()
                    && args.named.is_empty() =>
            {
                self.end_of(list, name, line)?
            }
            _ => self.expr(e, hint.as_ref(), line)?,
        };
        // A slurp result holds the decoded text. The empty string is its
        // own base64 decoding, so the usual fallback for a skipped read fits.
        if t.ty == Ty::Encoded && matches!(other, Expr::Str(s) if s.is_empty()) && !also_false {
            return t.present();
        }
        let out = match &t.absent {
            Absent::Never | Absent::Omit => t,
            _ if t.is_nothing() => d.clone(),
            _ => {
                let ty =
                    t.ty.common(&d.ty)
                        .or((t.ty == Ty::Any).then_some(Ty::Any))
                        .ok_or("a default with another type than the value is not converted")?;
                Typed {
                    secret: t.secret || d.secret,
                    given: t.given.clone().or(d.given.clone()),
                    ..Typed::new(
                        if ty == Ty::Any {
                            format!("default({}, {})", t.code, d.code)
                        } else {
                            format!("{} ?? {}", t.at(level::OR), d.beside().at(level::ELSE))
                        },
                        ty,
                        level::ELSE,
                    )
                }
            }
        };
        if !also_false {
            return Ok(out);
        }
        if out.ty == Ty::Bool && d.ty == Ty::Bool {
            return Ok(match d.constant() {
                Some(true) => Typed::bool(true),
                Some(false) => out,
                None => Typed::new(
                    format!("{} or {}", out.at(level::OR), d.at(level::AND)),
                    Ty::Bool,
                    level::OR,
                ),
            });
        }
        let test = self.truth_of(Typed {
            known: None,
            parts: None,
            ..out.clone()
        })?;
        choice(&test, nonempty(out), d)
            .ok_or_else(|| "a default with another type than the value is not converted".into())
    }

    /// `x | default(omit)`: the option is left out where `x` has no value.
    fn omitted(&mut self, e: &Expr, want: Option<&Ty>, line: usize) -> Result<Typed, Reason> {
        if let Expr::Name(name) = e
            && self.var(name)?.is_none()
            && self.hint(name).is_none()
            && !crate::play::magic(name)
        {
            let zero = match want.unwrap_or(&Ty::Str) {
                Ty::Str => "\"\"",
                Ty::Int => "0",
                Ty::Bool => "false",
                Ty::List(_) => "[]",
                _ => return Err("default(omit) of this option is not converted".into()),
            };
            let ty = want.cloned().unwrap_or(Ty::Str);
            let b = self.parameter(name, ty, Some(zero.into()), false, line)?;
            if let Some(p) = self.st.file.params.iter_mut().find(|p| p.name == b.ident) {
                p.doc = vec!["Used only where it is given.".into()];
            }
            self.st.omitted.insert(b.ident.clone());
            if let Some(t) = self.st.takes.last_mut() {
                t.give = Give::Omitted;
            }
        }
        let t = self.expr(e, want, line)?;
        if self.can_miss(&t.code) {
            return Ok(Typed {
                code: format!("args.{}", t.code),
                absent: Absent::Omit,
                ..t
            });
        }
        Ok(match t.absent {
            Absent::Undefined(_) if matches!(e, Expr::Attr(..)) => Typed {
                absent: Absent::Omit,
                ..t
            },
            Absent::Never => t,
            _ => return Err("default(omit) of this value is not converted".into()),
        })
    }

    /// The condition of `when`, `failed_when`, `changed_when` or `until`.
    pub(crate) fn condition(&mut self, a: &Arg, line: usize) -> Result<Typed, Reason> {
        match a {
            Arg::List(items) => {
                let mut out = Typed::bool(true);
                for item in items {
                    // Ansible does not read the conditions behind a false one.
                    if out.constant() == Some(false) {
                        break;
                    }
                    let known = out.yes.clone();
                    let next = self.under(&known, |p| p.condition(item, line))?;
                    out = both(out, next);
                }
                Ok(out)
            }
            Arg::Scalar { value, raw, .. } => match value {
                Scalar::Bool(b) => Ok(Typed::bool(*b)),
                Scalar::Str(s) => {
                    let e = jinja::parse(s).map_err(|e| unread(s, &e))?;
                    self.truth_in(&e, line, Outcome::CONDITION)
                        .map_err(|r| self.about(s, r))
                }
                Scalar::Template(t) => {
                    let pieces = jinja::file_pieces(t).map_err(|e| unread(t, &e))?;
                    match pieces.as_slice() {
                        [Piece::Insert(e)] => self
                            .truth_in(e, line, Outcome::CONDITION)
                            .map_err(|r| self.about(t, r)),
                        _ => Err(format!(
                            "the condition {t:?} has marks of Jinja2 inside an expression: write the expression without them"
                        )),
                    }
                }
                _ => Err(format!("the condition {raw:?} is not converted")),
            },
            Arg::Map(_) => Err("a condition is a mapping".into()),
        }
    }
}

/// Whether a number or a Boolean can have this text.
fn reads_as_value(text: &str) -> bool {
    text.parse::<f64>().is_ok() || matches!(text, "True" | "False" | "true" | "false")
}

/// The element of a list at a literal index.
fn element_at(b: Typed, index: &Expr) -> Result<Typed, Reason> {
    match (b.ty.clone(), index) {
        (Ty::List(t), Expr::Int(n)) => {
            let b = b.present()?;
            let code = if *n < 0 {
                if !is_name(&b.code) {
                    return Err("an index from the end is converted only for a name".into());
                }
                let distance = n.checked_neg().ok_or("the index is too far from the end")?;
                format!("{0}[len({0}) - {distance}]", b.code)
            } else {
                format!("{}[{n}]", b.at(level::ATOM))
            };
            Ok(Typed {
                given: b.given.element(),
                ..Typed::new(code, *t, level::ATOM)
            })
        }
        (Ty::Any, Expr::Int(n)) if *n >= 0 => Ok(Typed {
            absent: Absent::Skipped("\"\""),
            ..Typed::new(format!("{}[{n}]", b.at(level::ATOM)), Ty::Any, level::ATOM)
        }),
        _ => Err("a computed index is not converted".into()),
    }
}

/// Check the supplied alternatives together, including an empty base. A
/// component of a loop can have hundreds of values. Avoid an exponential
/// product there by retaining each side with a marker for the other side.
/// A slash separates them unless the base is empty or the suffix absolute.
fn joined_texts(base: &Typed, item: &Typed) -> Given {
    fn alternatives(t: &Typed) -> Vec<&str> {
        if let Some(text) = &t.known {
            return vec![text];
        }
        let mut out: Vec<_> = t.given.texts.iter().map(String::as_str).collect();
        if out.is_empty() || !t.given.all {
            out.push("\0");
        }
        out
    }

    let left = alternatives(base);
    let right = alternatives(item);
    let mut texts = std::collections::BTreeSet::new();
    let mut given = Given::default();
    if left.len().saturating_mul(right.len()) <= 1024 {
        for a in left {
            for b in &right {
                texts.insert(joined_path(a, b));
            }
        }
        if base.given.all && item.given.all {
            given = Given::word();
        }
    } else {
        if right.iter().any(|b| !b.starts_with('/')) {
            for a in &left {
                texts.insert(joined_path(a, "\0"));
            }
        }
        let empty = left.contains(&"");
        for b in right {
            texts.insert(joined_path("\0", b));
            if empty {
                texts.insert(b.to_owned());
            }
        }
    }
    given.texts.extend(texts);
    given
}

/// Joining paths does not resolve dots or collapse repeated separators.
fn joined_path(base: &str, part: &str) -> String {
    if part.starts_with('/') || base.is_empty() {
        part.to_owned()
    } else if base.ends_with('/') {
        format!("{base}{part}")
    } else {
        format!("{base}/{part}")
    }
}

/// The filters of the list in docs/convert.md.
const LISTED: [&str; 29] = [
    "list",
    "lower",
    "upper",
    "trim",
    "replace",
    "join",
    "path_join",
    "split",
    "length",
    "count",
    "first",
    "last",
    "int",
    "string",
    "bool",
    "to_json",
    "to_nice_json",
    "from_json",
    "to_yaml",
    "to_nice_yaml",
    "from_yaml",
    "b64encode",
    "b64decode",
    "quote",
    "urlencode",
    "unique",
    "sort",
    "regex_replace",
    "regex_search",
];

/// The methods of a text in Python that are converted.
const METHODS: [&str; 8] = [
    "split",
    "splitlines",
    "strip",
    "lower",
    "upper",
    "replace",
    "startswith",
    "endswith",
];

/// The operands of a chain of `or`.
fn alternatives(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::Or(a, b) => {
            let mut out = alternatives(a);
            out.extend(alternatives(b));
            out
        }
        e => vec![e],
    }
}

/// The reason for operands of `or` and `and` that have no common type.
fn operands(word: &str) -> Reason {
    format!(
        "{word} gives one of its operands in Jinja2, and these have different types: write the value with if and else"
    )
}

/// A value where it counts as true: it is not empty there.
fn nonempty(mut t: Typed) -> Typed {
    t.given.texts.retain(|t| !t.is_empty());
    t
}

/// `then if test else other`. `None` if the values have no common type.
fn choice(test: &Typed, then: Typed, other: Typed) -> Option<Typed> {
    if let Some(constant) = test.constant() {
        return Some(if constant { then } else { other });
    }
    let ty = then.ty.same(&other.ty)?;
    let code = format!(
        "{} if {} else {}",
        then.beside().at(level::ELSE),
        test.at(level::ELSE),
        other.beside().at(level::IF)
    );
    Some(Typed {
        secret: test.secret || then.secret || other.secret,
        given: then.given.or(other.given),
        ..Typed::new(code, ty, level::IF)
    })
}

/// Whether an `if` in the expression has no `else`.
fn open(e: &Expr) -> bool {
    match e {
        Expr::If(a, _, b) => open(a) || b.as_ref().is_none_or(|b| open(b)),
        _ => false,
    }
}

/// The expression with an empty text for each `else` that is missing. With
/// `texts`, every other value is a text too.
fn closed(e: &Expr, texts: bool) -> Expr {
    let Expr::If(a, test, b) = e else {
        return match (e, texts) {
            (Expr::Str(_), _) | (_, false) => e.clone(),
            _ => Expr::Filter(Box::new(e.clone()), "string".into(), Args::default()),
        };
    };
    let b = match b {
        Some(b) => closed(b, texts),
        None => Expr::Str(String::new()),
    };
    Expr::If(Box::new(closed(a, texts)), test.clone(), Some(Box::new(b)))
}

/// `then` where `test` is true, and else the value from before.
pub(crate) fn replaced(test: &Typed, then: Typed, before: Typed) -> Option<Typed> {
    let absent = match before.absent.clone() {
        Absent::Never => {
            // `x if x is null else x` is the operator for a default.
            let null = format!("{} is null", before.at(level::SUM));
            if test.code == null {
                let ty = then.ty.common(&before.ty)?;
                let code = format!("{} ?? {}", before.at(level::OR), then.at(level::ELSE));
                return Some(Typed {
                    secret: then.secret || before.secret,
                    given: before.given.or(then.given),
                    ..Typed::new(code, ty, level::ELSE)
                });
            }
            Absent::Never
        }
        absent @ Absent::Undefined(_) => absent,
        _ => return None,
    };
    if before.code == "null" {
        let code = format!(
            "{} if {} else null",
            then.at(level::ELSE),
            test.at(level::ELSE)
        );
        return Some(Typed {
            absent,
            secret: test.secret || then.secret,
            ..Typed::new(code, then.ty, level::IF)
        });
    }
    choice(test, then, before).map(|t| Typed { absent, ..t })
}

/// `a and b`.
pub(crate) fn both(a: Typed, b: Typed) -> Typed {
    if a.code == b.code {
        return a;
    }
    let code = match (a.constant(), b.constant()) {
        // The left operand can fail even when the right fixes the result.
        (Some(false), _) => return Typed::bool(false),
        (Some(true), _) => return b,
        (_, Some(true)) => return a,
        _ => format!("{} and {}", a.at(level::AND), b.at(level::NOT)),
    };
    let not = opposite(&a, &b, "or", level::OR);
    let mut yes = a.yes;
    yes.extend(b.yes);
    Typed {
        yes,
        not,
        secret: a.secret || b.secret,
        ..Typed::new(code, Ty::Bool, level::AND)
    }
}

/// The opposites of two conditions with the other word between them, if both
/// have one that is as short: `not (a == 1 and b)` is no better than
/// `a != 1 or not b`.
fn opposite(a: &Typed, b: &Typed, word: &str, at: u8) -> Option<(String, u8)> {
    let side = |t: &Typed, least: u8| {
        t.not.as_ref().map(|(code, level)| {
            if *level >= least {
                code.clone()
            } else {
                format!("({code})")
            }
        })
    };
    let (a, b) = (side(a, at)?, side(b, at + 1)?);
    Some((format!("{a} {word} {b}"), at))
}

/// `a or b`.
pub(crate) fn either(a: Typed, b: Typed) -> Typed {
    // a or b is not (not a and not b).
    let code = match (a.constant(), b.constant()) {
        // The left operand can fail even when the right fixes the result.
        (Some(true), _) => return Typed::bool(true),
        (Some(false), _) => return b,
        (_, Some(false)) => return a,
        _ => format!("{} or {}", a.at(level::OR), b.at(level::AND)),
    };
    let not = opposite(&a, &b, "and", level::AND);
    let mut no = a.no;
    no.extend(b.no);
    Typed {
        no,
        not,
        secret: a.secret || b.secret,
        ..Typed::new(code, Ty::Bool, level::OR)
    }
}

/// Whether a value of the type can be written as JSON.
/// Whether the keys of each mapping stand in the order of their names.
fn in_order(ty: &Ty) -> bool {
    match ty {
        Ty::List(t) | Ty::Map(t) => in_order(t),
        Ty::Record(fields) => {
            fields.is_sorted_by(|a, b| a.name <= b.name) && fields.iter().all(|f| in_order(&f.ty))
        }
        _ => true,
    }
}

/// The text as one word of a shell, as `shlex.quote` of Python writes it.
fn quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

/// The filters that write data as a text.
pub(crate) const DATA: [&str; 4] = ["to_json", "to_nice_json", "to_yaml", "to_nice_yaml"];

fn data(ty: &Ty) -> bool {
    match ty {
        Ty::Str | Ty::Int | Ty::Bool | Ty::Float | Ty::Any | Ty::Empty => true,
        Ty::List(t) | Ty::Map(t) => data(t),
        Ty::Record(fields) => fields.iter().all(|f| data(&f.ty)),
        _ => false,
    }
}

/// A combine input or result needs a flat map.
pub(crate) const COMBINED_MAP: &str = "the filter combine is converted only for mappings that are read as a whole, such as by a loop, and that hold no other mappings";

const NON_STRING_KEY: &str = "a mapping with a non-string key is not converted";

/// The key of a mapping.
pub(crate) enum MapKey {
    /// The input gives it.
    Name(String),
    /// A string with insertions.
    Code(String),
}

impl MapKey {
    fn name(self) -> String {
        let (MapKey::Name(name) | MapKey::Code(name)) = self;
        name
    }
}

/// A record between braces.
pub(crate) fn record_of(fields: Vec<(String, Typed)>) -> Result<Typed, Reason> {
    if fields.is_empty() {
        return Err("an empty mapping is not converted".into());
    }
    let mut codes = Vec::new();
    let mut types = Vec::new();
    let mut given = Vec::new();
    let mut secret = false;
    for (name, value) in fields {
        let value = value.present()?;
        given.push((name.clone(), value.given.clone()));
        let key = if is_name(&name) {
            name.clone()
        } else {
            source::string(&name)
        };
        secret |= value.secret;
        codes.push(format!("{key}: {}", value.code));
        types.push(Field {
            name,
            ty: value.ty,
            optional: false,
        });
    }
    Ok(Typed {
        secret,
        given: Given::record(given),
        ..Typed::new(
            format!("{{{}}}", codes.join(", ")),
            Ty::Record(types),
            level::ATOM,
        )
    })
}

pub(crate) fn unread(text: &str, e: &jinja::Error) -> Reason {
    format!("the expression {text:?} is not converted: {e}")
}

/// The pattern, if it is one of Runcil, with the number of its groups.
pub(crate) fn checked_pattern(s: &str) -> Result<(String, usize), Reason> {
    let p = Pattern::new(s).map_err(|e| {
        let (PatternError::Invalid(why) | PatternError::TooLarge(why)) = e;
        format!(
            "the regular expression {s:?} is not converted: Runcil has a subset of RE2, and {why}"
        )
    })?;
    Ok((s.to_owned(), p.groups()))
}

/// The replacement of `re.sub` in the form of `regex.replace`.
pub(crate) fn replacement(s: &str, groups: usize) -> Result<String, Reason> {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '$' => out.push_str("$$"),
            '\\' => {
                let number = match chars.next() {
                    Some('\\') => {
                        out.push('\\');
                        continue;
                    }
                    Some('n') => {
                        out.push('\n');
                        continue;
                    }
                    Some(d @ '1'..='9') => {
                        let mut digits = d.to_string();
                        if let Some(next) = chars.next_if(char::is_ascii_digit) {
                            // Python reads three octal digits as a character, not a group.
                            if d <= '7' && next <= '7' && matches!(chars.peek(), Some('0'..='7')) {
                                return Err(format!("the replacement {s:?} is not converted"));
                            }
                            digits.push(next);
                        }
                        digits
                    }
                    Some('g') if chars.next() == Some('<') => {
                        let mut digits = String::new();
                        while let Some(d) = chars.next_if(char::is_ascii_digit) {
                            digits.push(d);
                        }
                        if digits.is_empty() || chars.next() != Some('>') {
                            return Err(format!("the replacement {s:?} is not converted"));
                        }
                        digits
                    }
                    _ => return Err(format!("the replacement {s:?} is not converted")),
                };
                match number.parse::<usize>() {
                    Ok(n) if n <= groups => {
                        // Choose the spelling here. A later pass over the result
                        // would also shorten literal dollar text such as ${1}.
                        if n < 10 && !chars.peek().is_some_and(char::is_ascii_digit) {
                            out.push_str(&format!("${n}"));
                        } else {
                            out.push_str(&format!("${{{n}}}"));
                        }
                    }
                    _ => {
                        return Err(format!(
                            "the replacement {s:?} names a group that the pattern does not have"
                        ));
                    }
                }
            }
            c => out.push(c),
        }
    }
    Ok(out)
}
