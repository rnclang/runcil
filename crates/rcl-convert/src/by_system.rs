//! Files that the system chooses: a name with facts in it, such as
//! `{{ ansible_os_family }}.yml`, or a list of names of which Ansible takes
//! the first file that exists. The files are in the input, so each of them
//! gets a condition on the facts instead.

use std::path::{Path, PathBuf};

use crate::args::Arg;
use crate::disk;
use crate::expr::{DISTRIBUTIONS, FAMILIES, foreign_name};
use crate::jinja::{self, Expr, Op, Piece};
use crate::play::{LOOPS, Reason, names_in};
use crate::value::Scalar;
use crate::yaml::{self, Kind, Node};

/// A fact that can stand in the name of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fact {
    Family,
    Distribution,
    Major,
    Version,
    Release,
}

/// The variables with these facts.
pub(crate) const FACTS: [&str; 5] = [
    "ansible_os_family",
    "ansible_distribution",
    "ansible_distribution_major_version",
    "ansible_distribution_version",
    "ansible_distribution_release",
];

impl Fact {
    fn of(name: &str) -> Option<Fact> {
        let name = name
            .strip_prefix("ansible_facts.")
            .or(name.strip_prefix("ansible_"))?;
        Some(match name {
            "os_family" => Fact::Family,
            "distribution" => Fact::Distribution,
            "distribution_major_version" => Fact::Major,
            "distribution_version" => Fact::Version,
            "distribution_release" => Fact::Release,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Fact::Family => "ansible_os_family",
            Fact::Distribution => "ansible_distribution",
            Fact::Major => "ansible_distribution_major_version",
            Fact::Version => "ansible_distribution_version",
            Fact::Release => "ansible_distribution_release",
        }
    }
}

/// A part of the name of a file.
#[derive(Debug, Clone, PartialEq)]
enum Part {
    Text(String),
    /// A fact and the filter behind it.
    Fact(Fact, Case),
}

/// A filter that changes the letters of a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Case {
    Kept,
    Lower,
    /// A capital letter only at the start of each word.
    Title,
}

impl Case {
    fn of(self, name: &str) -> String {
        match self {
            Case::Kept => name.to_owned(),
            Case::Lower => name.to_ascii_lowercase(),
            Case::Title => {
                let mut start = true;
                let letter = |c: char| {
                    let first = std::mem::replace(&mut start, matches!(c, ' ' | '-'));
                    if first {
                        c.to_ascii_uppercase()
                    } else {
                        c.to_ascii_lowercase()
                    }
                };
                name.chars().map(letter).collect()
            }
        }
    }
}

/// The name of a file.
#[derive(Debug, Clone, PartialEq)]
struct Pattern(Vec<Part>);

/// What a fact is for a file.
type Test = (Fact, String);

/// What the facts are where the name is that of an existing file.
type Tests = Vec<Test>;

impl Pattern {
    fn of(name: &Arg) -> Option<Pattern> {
        if let Some(text) = name.literal_text() {
            return Some(Pattern(vec![Part::Text(text.trim().to_owned())]));
        }
        let Some(Scalar::Template(text)) = name.scalar() else {
            return None;
        };
        let mut out = Vec::new();
        for piece in jinja::pieces(text.trim()).ok()? {
            match piece {
                Piece::Text(text) => out.push(Part::Text(text)),
                Piece::Insert(e) => parts(&e, &mut out)?,
                _ => return None,
            }
        }
        Some(Pattern(out))
    }

    /// The directories in front of the name.
    fn dir(&self) -> &str {
        match self.0.first() {
            Some(Part::Text(text)) => text.rfind('/').map_or("", |at| &text[..at]),
            _ => "",
        }
    }

    /// How many directories of the name have a fact in them, or stand behind
    /// one that has.
    fn depth(&self) -> usize {
        let slashes = |text: &str| text.matches('/').count();
        let of = |p: &Part| match p {
            Part::Text(text) => slashes(text),
            Part::Fact(..) => 0,
        };
        let all: usize = self.0.iter().map(of).sum();
        all - slashes(self.dir()) - usize::from(!self.dir().is_empty())
    }

    /// What the facts are where the name is `file`.
    fn tests(&self, file: &str) -> Option<Tests> {
        let mut out = Vec::new();
        fits(&self.0, file, &mut out).then_some(out)
    }

    /// Whether `file` looks like a name for some system.
    fn like(&self, file: &str) -> bool {
        self.0.iter().any(|p| matches!(p, Part::Fact(..))) && can_name(&self.0, file)
    }
}

/// Adds the parts of an expression that gives a text of facts.
fn parts(e: &Expr, out: &mut Vec<Part>) -> Option<()> {
    match e {
        Expr::Str(text) => out.push(Part::Text(text.clone())),
        Expr::Op(Op::Add | Op::Concat, a, b) => {
            parts(a, out)?;
            parts(b, out)?;
        }
        Expr::Filter(e, filter, _) if matches!(filter.as_str(), "lower" | "title") => {
            let case = if filter == "lower" {
                Case::Lower
            } else {
                Case::Title
            };
            out.push(Part::Fact(Fact::of(&crate::uses::name(e)?)?, case));
        }
        // The part of the version before the first point.
        Expr::Index(e, first) if **first == Expr::Int(0) => match e.as_ref() {
            Expr::Call(f, args) if args.list == [Expr::Str(".".into())] => match f.as_ref() {
                Expr::Attr(version, method) if method == "split" => {
                    let fact = Fact::of(&crate::uses::name(version)?)?;
                    if fact != Fact::Version {
                        return None;
                    }
                    out.push(Part::Fact(Fact::Major, Case::Kept));
                }
                _ => return None,
            },
            _ => return None,
        },
        e => out.push(Part::Fact(Fact::of(&crate::uses::name(e)?)?, Case::Kept)),
    }
    Some(())
}

/// Whether an expression gives a text with facts in it.
pub(crate) fn has_facts(e: &Expr) -> bool {
    let mut out = Vec::new();
    parts(e, &mut out).is_some() && out.iter().any(|p| matches!(p, Part::Fact(..)))
}

/// Whether the parts can give `file`. Adds what the facts are then to `out`.
fn fits(parts: &[Part], file: &str, out: &mut Tests) -> bool {
    let Some((first, rest)) = parts.split_first() else {
        return file.is_empty();
    };
    let (fact, case) = match first {
        Part::Text(text) => {
            return file.strip_prefix(text).is_some_and(|f| fits(rest, f, out));
        }
        Part::Fact(fact, case) => (*fact, *case),
    };
    // A fact has one value at all of its places.
    let mut is = |value: &str, file: &str| {
        let known = out.iter().find(|(f, _)| *f == fact);
        if let Some((_, known)) = known {
            return known == value && fits(rest, file, out);
        }
        out.push((fact, value.to_owned()));
        let fits = fits(rest, file, out);
        if !fits {
            out.pop();
        }
        fits
    };
    let names: Vec<&str> = match fact {
        Fact::Family => FAMILIES.iter().map(|(name, _)| *name).collect(),
        Fact::Distribution => DISTRIBUTIONS.iter().map(|(name, _)| *name).collect(),
        Fact::Major | Fact::Version | Fact::Release => {
            let part = |c: char| match fact {
                Fact::Release => c.is_ascii_lowercase(),
                Fact::Major => c.is_ascii_digit(),
                _ => c.is_ascii_digit() || c == '.',
            };
            // All these characters have one byte. The text after the fact can
            // start with one of them, so a shorter value can fit.
            let end = file.find(|c| !part(c)).unwrap_or(file.len());
            return (1..=end).rev().any(|end| {
                let value = &file[..end];
                !value.ends_with('.') && is(value, &file[end..])
            });
        }
    };
    for name in names {
        let shown = case.of(name);
        if let Some(file) = file.strip_prefix(&shown)
            && is(name, file)
        {
            return true;
        }
    }
    false
}

/// A distribution of Ansible and its family. The name is empty for a system
/// of the family that the converter does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct System {
    distribution: &'static str,
    family: &'static str,
}

/// The systems that have a file.
fn systems() -> impl Iterator<Item = System> {
    let known = DISTRIBUTIONS.iter().map(|(name, _)| System {
        distribution: name,
        family: family(name),
    });
    known.chain(FAMILIES.iter().map(|(family, _)| System {
        distribution: "",
        family,
    }))
}

/// The family of a distribution.
fn family(name: &str) -> &'static str {
    match name {
        "Debian" | "Ubuntu" | "Raspbian" => "Debian",
        "SLES" | "openSUSE Leap" => "Suse",
        "Alpine" => "Alpine",
        "Archlinux" => "Archlinux",
        _ => "RedHat",
    }
}

/// Whether the condition holds on the system. `None` if it reads
/// something else too.
fn holds(e: &Expr, system: System) -> Option<bool> {
    let value = |e: &Expr| match Fact::of(&crate::uses::name(e)?)? {
        Fact::Family => Some(system.family),
        Fact::Distribution => Some(system.distribution),
        _ => None,
    };
    match e {
        Expr::Bool(b) => Some(*b),
        Expr::Not(a) => holds(a, system).map(|b| !b),
        Expr::And(a, b) => match (holds(a, system), holds(b, system)) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), other) | (other, Some(true)) => other,
            _ => None,
        },
        Expr::Or(a, b) => match (holds(a, system), holds(b, system)) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), other) | (other, Some(false)) => other,
            _ => None,
        },
        Expr::Op(op @ (Op::Eq | Op::Ne), a, b) => {
            let (fact, text) = match (a.as_ref(), b.as_ref()) {
                (fact, Expr::Str(text)) | (Expr::Str(text), fact) => (fact, text),
                _ => return None,
            };
            Some((value(fact)? == text) == (*op == Op::Eq))
        }
        Expr::Op(op @ (Op::In | Op::NotIn), a, list) => {
            let Expr::List(items) = list.as_ref() else {
                return None;
            };
            let is = value(a)?;
            let mut found = false;
            for item in items {
                let Expr::Str(text) = item else { return None };
                found |= text == is;
            }
            Some(found == (*op == Op::In))
        }
        _ => None,
    }
}

/// The systems for which the conditions of a task can hold.
fn possible(when: Option<&Node>) -> Vec<System> {
    let conditions: Vec<Expr> = match when.map(|w| (w.items(), w.text())) {
        Some((Some(items), _)) => items.iter().filter_map(Node::text).collect(),
        Some((None, Some(text))) => vec![text],
        _ => Vec::new(),
    }
    .into_iter()
    .filter_map(|text| jinja::parse(text).ok())
    .collect();
    let fits = |s: &System| conditions.iter().all(|c| holds(c, *s) != Some(false));
    systems().filter(fits).collect()
}

/// A file with the condition for it. The condition is empty where the file
/// is the one for every other system.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Rule {
    /// The name of the file, as the task could write it.
    pub file: String,
    tests: Tests,
    /// The place of its name in the list.
    pub place: usize,
}

impl Rule {
    /// The rule for a file that every system has.
    pub fn always(file: &str) -> Rule {
        Rule {
            file: file.to_owned(),
            tests: Vec::new(),
            place: 0,
        }
    }

    /// The systems that the names in the tests allow.
    fn systems(&self) -> Vec<System> {
        let fits = |s: &System| {
            self.tests.iter().all(|(fact, value)| match fact {
                Fact::Family => s.family == value,
                Fact::Distribution => s.distribution == value,
                _ => true,
            })
        };
        systems().filter(fits).collect()
    }

    /// Whether each system with the file of `other` has this one too.
    fn covers(&self, other: &Rule) -> bool {
        let mut versions = self.tests.iter();
        versions
            .all(|t| matches!(t.0, Fact::Family | Fact::Distribution) || other.tests.contains(t))
            && other.systems().iter().all(|s| self.systems().contains(s))
    }

    /// Whether the file is the one for every other system.
    pub fn whole(&self) -> bool {
        self.tests.is_empty()
    }

    /// The condition in the language of Ansible.
    pub fn condition(&self) -> String {
        condition(&[self])
    }
}

/// The condition under which the system has one of the files, in the language
/// of Ansible. It is empty if every system has one.
pub(crate) fn condition(rules: &[&Rule]) -> String {
    if rules.iter().any(|r| r.whole()) {
        return String::new();
    }
    // A file for a family makes one for a distribution of it superfluous.
    let left = |(i, rule): &(usize, &&Rule)| {
        let mut others = rules.iter().enumerate();
        !others.any(|(j, o)| *i != j && o.covers(rule) && (!rule.covers(o) || j < *i))
    };
    let rules = rules.iter().enumerate().filter(left).map(|(_, rule)| rule);
    // Files that differ only in the value of the last fact share a list.
    let mut groups: Vec<(&[Test], Fact, Vec<&str>)> = Vec::new();
    for rule in rules {
        let Some(((fact, value), before)) = rule.tests.split_last() else {
            continue;
        };
        match groups
            .iter_mut()
            .find(|(b, f, _)| b == &before && f == fact)
        {
            Some((_, _, values)) if values.contains(&value.as_str()) => {}
            Some((_, _, values)) => values.push(value),
            None => groups.push((before, *fact, vec![value])),
        }
    }
    let test = |fact: Fact, values: &[&str]| match values {
        [value] => format!("{} == '{value}'", fact.name()),
        _ => format!("{} in ['{}']", fact.name(), values.join("', '")),
    };
    let groups = groups.iter().map(|(before, fact, values)| {
        let mut values = values.clone();
        // 9 stands before 10.
        if *fact == Fact::Major {
            values.sort_by_key(|v| v.parse::<u64>().unwrap_or(u64::MAX));
        }
        let before = before.iter().map(|(f, v)| test(*f, &[v]));
        let tests: Vec<String> = before.chain([test(*fact, &values)]).collect();
        tests.join(" and ")
    });
    groups.collect::<Vec<_>>().join(" or ")
}

/// The names of the files that a task chooses from.
pub(crate) struct Names {
    patterns: Vec<Pattern>,
    /// The task does nothing where no file exists.
    pub skip: bool,
}

impl Names {
    /// Whether the task has one pattern, and no other file to fall back on.
    pub fn one(&self) -> bool {
        self.patterns.len() == 1
    }

    /// The names in the task `node`, whose module has the argument `file`.
    /// `None` if the task names one file, or no fact decides which one.
    pub fn of(node: &Node, file: &Arg) -> Option<Result<Names, Reason>> {
        let list = match first_found(node, file) {
            Some(Ok(list)) => list,
            Some(Err(reason)) => return Some(Err(reason)),
            None => {
                let pattern = Pattern::of(file)?;
                let one = matches!(pattern.0.as_slice(), [Part::Text(_)]);
                return (!one).then_some(Ok(Names {
                    patterns: vec![pattern],
                    skip: false,
                }));
            }
        };
        // The lookup has no value where no file exists, so the task fails in
        // Ansible, with skip too.
        let skips = loops(node, file);
        Some(Names::listed(&list).map(|names| Names {
            skip: names.skip && skips,
            ..names
        }))
    }

    fn listed(list: &Node) -> Result<Names, Reason> {
        let other = "the list of first_found is converted only with names of files that have facts of the system in them";
        let mut out = Names {
            patterns: Vec::new(),
            skip: false,
        };
        let one = [list.clone()];
        for item in list.items().unwrap_or(&one) {
            let files = match item.entries() {
                None => item.clone(),
                Some(entries) => {
                    let mut files = None;
                    for (k, v) in entries {
                        let vars = |n: &Node| {
                            let dir = n.text().unwrap_or_default().trim_end_matches('/');
                            matches!(dir, "vars" | "../vars" | "{{ role_path }}/vars")
                        };
                        match k.text().unwrap_or_default() {
                            "files" => files = Some(v.clone()),
                            "skip" if v.text().is_some_and(truth) => out.skip = true,
                            "skip" => {}
                            "paths"
                                if v.items().map_or_else(|| vars(v), |l| l.iter().all(vars)) => {}
                            key => {
                                return Err(format!("{key} of first_found is not converted"));
                            }
                        }
                    }
                    files.ok_or("first_found without files is not converted")?
                }
            };
            let one = [files.clone()];
            for name in files.items().unwrap_or(&one) {
                for name in split(name)? {
                    out.patterns
                        .push(Pattern::of(&Arg::of(&name)).ok_or(other)?);
                }
            }
        }
        Ok(out)
    }

    /// The files that exist, in the order in which Ansible looks for them,
    /// and those that are for no system that Runcil knows. `dirs` are the
    /// directories where the names start.
    pub fn rules(
        &self,
        dirs: &[PathBuf],
        when: Option<&Node>,
    ) -> Result<(Vec<Rule>, Vec<String>), Reason> {
        let possible = possible(when);
        let mut out: Vec<Rule> = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        'names: for (place, pattern) in self.patterns.iter().enumerate() {
            for file in files(dirs, pattern.dir(), pattern.depth()) {
                let Some(mut tests) = pattern.tests(&file) else {
                    if pattern.like(&file) {
                        unknown.push(file);
                    }
                    continue;
                };
                if !reachable(&tests, &file)? {
                    unknown.push(file);
                    continue;
                }
                let mut rule = Rule {
                    file,
                    tests: tests.clone(),
                    place,
                };
                let systems = rule.systems();
                if !possible.iter().any(|d| systems.contains(d)) {
                    continue;
                }
                // The condition of the task says it already.
                if when.is_some() && possible.iter().all(|d| systems.contains(d)) {
                    tests.retain(|(fact, _)| !matches!(fact, Fact::Family | Fact::Distribution));
                    rule.tests = tests;
                }
                let whole = rule.whole();
                out.push(rule);
                if whole {
                    break 'names;
                }
            }
        }
        unknown.sort();
        unknown.dedup();
        unknown.retain(|f| out.iter().all(|r| r.file != *f));
        Ok((out, unknown))
    }
}

/// Whether a system can have these facts. It is an error if Ansible and
/// Runcil can write the version of the system in different ways.
fn reachable(tests: &Tests, file: &str) -> Result<bool, Reason> {
    let find = |fact: Fact| tests.iter().find(|(f, _)| *f == fact).map(|(_, v)| v);
    let Some(version) = find(Fact::Version) else {
        return Ok(true);
    };
    let differs = Err(format!(
        "Ansible and Runcil can have different versions for {file}: Ansible reads the minor version of some systems, such as Debian 12.5, and os-release does not have it. Write the name with ansible_distribution_major_version"
    ));
    let major: Option<u64> = version.parse().ok();
    match (find(Fact::Distribution).map(String::as_str), major) {
        (Some("Debian" | "Raspbian"), Some(_)) => Ok(false),
        // CentOS Linux has a minor version, and CentOS Stream has none.
        (Some("CentOS"), Some(major)) if major != 8 => Ok(major > 8),
        (None | Some("Debian" | "Raspbian" | "CentOS"), _) => differs,
        _ => Ok(true),
    }
}

/// Whether `value` is the name of a system that the converter knows, alone or
/// with something behind it as in `Debian-12`.
pub(crate) fn known_system(value: &str) -> bool {
    FAMILIES.iter().chain(&DISTRIBUTIONS).any(|(name, _)| {
        value.is_char_boundary(name.len())
            && value[..name.len()].eq_ignore_ascii_case(name)
            && (value.len() == name.len() || value[name.len()..].starts_with(['-', '_', '.']))
    })
}

/// Whether the facts in `parts` can be `key` for some system. The name of a
/// system that the converter knows, with something behind it as in
/// `Debian-12`, is not the name of another system.
fn can_name(parts: &[Part], key: &str) -> bool {
    let (first, rest) = match parts.split_first() {
        None => return key.is_empty(),
        Some((Part::Text(text), rest)) => {
            return key.strip_prefix(text).is_some_and(|k| can_name(rest, k));
        }
        Some((Part::Fact(fact, case), rest)) => ((*fact, *case), rest),
    };
    let system = matches!(first.0, Fact::Family | Fact::Distribution);
    // Debian alone can be followed by the next part.
    let own = |value: &str| {
        let names = match first.0 {
            Fact::Family => &FAMILIES[..],
            _ => &DISTRIBUTIONS[..],
        };
        names
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(value))
    };
    let ends = key.char_indices().map(|(at, c)| at + c.len_utf8());
    ends.into_iter().any(|end| {
        let value = &key[..end];
        // The names of Ansible start with a capital letter, mostly.
        let fits = match first.1 {
            Case::Lower => !system || foreign_name(value),
            Case::Kept | Case::Title => !system || value.starts_with(char::is_uppercase),
        };
        fits && !(system && known_system(value) && !own(value)) && can_name(rest, &key[end..])
    })
}

/// The rules for names that facts choose, and the names that are for no system
/// that Runcil knows.
pub(crate) type Chosen = (Vec<Rule>, Vec<String>);

/// The keys of a mapping that the facts in `index` choose, each as a rule,
/// and those that are for no system that Runcil knows. `None` if other
/// variables than facts are in it.
pub(crate) fn keys(index: &Expr, keys: &[&str]) -> Option<Result<Chosen, Reason>> {
    let mut name = Vec::new();
    parts(index, &mut name)?;
    if !name.iter().any(|p| matches!(p, Part::Fact(..))) {
        return None;
    }
    let pattern = Pattern(name);
    let mut out = Vec::new();
    let mut unknown = Vec::new();
    for &key in keys {
        let tests = match pattern.tests(key) {
            Some(tests) => match reachable(&tests, key) {
                Ok(true) => tests,
                Ok(false) => {
                    unknown.push(key.to_owned());
                    continue;
                }
                Err(reason) => return Some(Err(reason)),
            },
            None => {
                if key != "default" && can_name(&pattern.0, key) {
                    unknown.push(key.to_owned());
                }
                continue;
            }
        };
        out.push(Rule {
            file: key.to_owned(),
            tests,
            place: 0,
        });
    }
    Some(Ok((out, unknown)))
}

/// The note about files for other systems.
pub(crate) fn left_out(names: &[String]) -> String {
    format!(
        "these files are for no system that the converter knows, and are left out: {}",
        names.join(", ")
    )
}

/// The names in one text of `first_found`: Ansible splits it at a comma and at
/// a semicolon.
fn split(name: &Node) -> Result<Vec<Node>, Reason> {
    let Some(text) = name.text().filter(|t| t.contains([',', ';'])) else {
        return Ok(vec![name.clone()]);
    };
    let whole = |part: &str| {
        part.trim() == part && part.matches("{{").count() == part.matches("}}").count()
    };
    let parts: Vec<&str> = text.split([',', ';']).collect();
    if !parts.iter().all(|p| whole(p)) {
        return Err("a text with commas in first_found is not converted: write a list".into());
    }
    Ok(parts.into_iter().map(|p| scalar(name, p)).collect())
}

fn truth(text: &str) -> bool {
    matches!(text.to_ascii_lowercase().as_str(), "true" | "yes" | "on")
}

/// The files in the directory `sub` of `dirs`, or `depth` directories below
/// it, with `sub` in front.
fn files(dirs: &[PathBuf], sub: &str, depth: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for dir in dirs {
        let dir = Path::new(".").join(dir).join(sub);
        let entries = disk::read_dir(dir).into_iter().flatten();
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let name = if sub.is_empty() {
                name
            } else {
                format!("{sub}/{name}")
            };
            if depth > 0 && entry.path().is_dir() {
                out.extend(files(dirs, &name, depth - 1));
            } else if depth == 0 && entry.path().is_file() {
                out.push(name);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// The name that a task gives the variable of its loop.
fn loop_name(node: &Node) -> Option<&str> {
    node.get("loop_control")?.get("loop_var")?.text()
}

/// Whether `file` is what the loop `with_first_found` of the task finds.
pub(crate) fn loops(node: &Node, file: &Arg) -> bool {
    let found = node.get("with_first_found").is_some();
    let lookup = |text: &str| text.contains("first_found");
    let text = file.scalar().and_then(|s| match s {
        Scalar::Template(text) => Some(text.as_str()),
        _ => None,
    });
    found && !text.is_some_and(lookup) && first_found(node, file).is_some()
}

/// The list of `first_found` in a task: that of `with_first_found`, or the
/// one that the lookup names.
fn first_found(node: &Node, file: &Arg) -> Option<Result<Node, Reason>> {
    let Some(Scalar::Template(text)) = file.scalar() else {
        return None;
    };
    let pieces = jinja::pieces(text.trim()).ok()?;
    let [Piece::Insert(e)] = pieces.as_slice() else {
        return None;
    };
    match e {
        Expr::Name(name) => {
            let list = node.get("with_first_found")?;
            (name == loop_name(node).unwrap_or("item")).then(|| Ok(list.clone()))
        }
        Expr::Call(f, args) if matches!(f.as_ref(), Expr::Name(n) if n == "lookup") => {
            match args.list.as_slice() {
                [Expr::Str(plugin), Expr::Name(list)] if plugin.ends_with("first_found") => {
                    let list = node.get("vars").and_then(|v| v.get(list));
                    Some(list.cloned().ok_or_else(|| {
                        "first_found is converted only with a list in the vars of the task"
                            .to_owned()
                    }))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// The lists of tasks in a play. A handler keeps its one name, so an include
/// among the handlers is not spread.
const LISTS: [&str; 3] = ["pre_tasks", "tasks", "post_tasks"];

/// The lists of tasks in a block.
const BLOCKS: [&str; 3] = ["block", "rescue", "always"];

/// Puts a task for each file in the place of a task that includes the tasks
/// of a file which the system chooses. `node` is a playbook or a file of
/// tasks, and `dirs` are the directories where Ansible looks for the files.
/// `notes` gets the line of a task and what the report says about it.
pub(crate) fn spread(node: &mut Node, dirs: &[PathBuf], notes: &mut Vec<(usize, String)>) {
    let Kind::Seq(items) = &mut node.kind else {
        return;
    };
    for mut item in std::mem::take(items) {
        if let Some((new, texts)) = tasks(&item, dirs) {
            notes.extend(texts.into_iter().map(|text| (item.line, text)));
            items.extend(new);
            continue;
        }
        let inner: &[&str] = if item.get("hosts").is_some() {
            &LISTS
        } else {
            &BLOCKS
        };
        if let Kind::Map(entries) = &mut item.kind {
            for (key, value) in entries {
                if key.text().is_some_and(|k| inner.contains(&k)) {
                    spread(value, dirs, notes);
                }
            }
        }
        items.push(item);
    }
}

/// Writes `import_playbook` in the place of its other names between the plays
/// of a playbook. `include` is the one of old versions.
pub(crate) fn rename_imports(node: &mut Node) {
    let Kind::Seq(items) = &mut node.kind else {
        return;
    };
    for item in items {
        let Kind::Map(entries) = &mut item.kind else {
            continue;
        };
        for (key, _) in entries {
            let name = key.text().unwrap_or_default();
            let name = name.strip_prefix("ansible.builtin.").unwrap_or(name);
            if matches!(name, "include" | "import_playbook") {
                *key = scalar(key, "import_playbook");
            }
        }
    }
}

/// Writes `import_tasks` in the place of `include`, which Ansible before 2.16
/// has: with a literal file and without a loop it is the same. `node` is a
/// playbook or a list of tasks, and `lines` gets the lines of these tasks.
pub(crate) fn rename_include(node: &mut Node, lines: &mut Vec<usize>) {
    let Kind::Seq(items) = &mut node.kind else {
        return;
    };
    for item in items {
        let looped = |(k, _): &(Node, Node)| {
            let key = k.text().unwrap_or_default();
            key == "loop" || key.starts_with("with_")
        };
        let looped = item.entries().unwrap_or_default().iter().any(looped);
        let line = item.line;
        let Kind::Map(entries) = &mut item.kind else {
            continue;
        };
        for (key, value) in entries {
            let name = key.text().unwrap_or_default();
            if BLOCKS.contains(&name) || LISTS.contains(&name) {
                rename_include(value, lines);
            }
            // A value behind the name is a variable of the file.
            let literal = value
                .text()
                .is_some_and(|t| !t.contains("{{") && !t.contains('='));
            let include = matches!(key.text(), Some("include" | "ansible.builtin.include"));
            if include && literal && !looped {
                *key = scalar(key, "import_tasks");
                lines.push(line);
            }
        }
    }
}

/// The tasks for the files of `node`, and what the report says about them.
/// `None` if it is another task.
fn tasks(node: &Node, dirs: &[PathBuf]) -> Option<(Vec<Node>, Vec<String>)> {
    let (key, value) = node.entries()?.iter().find(|(k, _)| {
        let key = k.text().unwrap_or_default();
        crate::modules::builtin_name(key) == "include_tasks"
    })?;
    let name = value.get("file").unwrap_or(value);
    let file = Arg::of(name);
    // Another loop than the one over the names is not converted.
    if node.get("with_first_found").is_some() && !loops(node, &file) {
        return None;
    }
    let names = Names::of(node, &file)?.ok()?;
    let (rules, unknown) = names.rules(dirs, node.get("when")).ok()?;
    let mut texts = Vec::new();
    if !unknown.is_empty() {
        texts.push(left_out(&unknown));
    }
    if rules.is_empty() {
        // A condition for a system that the converter does not know says
        // nothing about the files for it.
        let known = !possible(node.get("when")).is_empty();
        return (names.skip && known).then_some((Vec::new(), texts));
    }
    if !names.skip && !rules.iter().any(Rule::whole) && ends(node, false).is_err() {
        return None;
    }
    // first_found looks into files/ of a role before tasks/.
    let role = |d: &PathBuf| d.parent().map(|p| p.join("files"));
    let first = |rule: &Rule| {
        let mut files = dirs.iter().filter_map(role).map(|d| d.join(&rule.file));
        files.any(disk::is_file)
    };
    if loops(node, &file) && rules.iter().any(first) {
        return None;
    }
    // The tasks of the file can read the name of the file.
    if let Some(chosen) = loop_name(node).filter(|_| loops(node, &file)) {
        let reads = |rule: &Rule| {
            let paths = dirs.iter().map(|d| d.join(&rule.file));
            let text = paths.filter_map(disk::words).next();
            let mut words = Vec::new();
            names_in(&text.unwrap_or_default(), &mut words);
            words.iter().any(|w| w == chosen)
        };
        if rules.iter().any(reads) {
            return None;
        }
    }
    let put = |task: &mut Node, file: &str| {
        let mut file = scalar(name, file);
        if value.entries().is_some() {
            let mut with = value.clone();
            set(&mut with, "file", file);
            file = with;
        }
        if let Some(key) = key.text() {
            set(task, key, file);
        }
    };
    let out = per_file(node, &rules, names.skip, "include_tasks", put);
    if looks_first(node, &file, &names, dirs) {
        texts.push(LOOKS_FIRST.to_owned());
    }
    Some((out, texts))
}

/// The note for `looks_first`.
pub(crate) const LOOKS_FIRST: &str = "Ansible looks for the file before it evaluates the when, so it fails on each system without a file: the scenario goes on where the when is false";

/// Whether Ansible fails on a system without a file, though `when` is false
/// there.
pub(crate) fn looks_first(node: &Node, file: &Arg, names: &Names, dirs: &[PathBuf]) -> bool {
    let every = || match names.rules(dirs, None) {
        Ok((rules, _)) => rules.iter().any(Rule::whole),
        Err(_) => false,
    };
    !names.skip && node.get("when").is_some() && loops(node, file) && !every()
}

/// The task `node` for each file of `rules`, under the condition of the file.
/// `put` writes the name of the file into the task. Without `skip` a system
/// that has no file ends the run.
pub(crate) fn per_file(
    node: &Node,
    rules: &[Rule],
    skip: bool,
    module: &str,
    put: impl Fn(&mut Node, &str),
) -> Vec<Node> {
    let mut out = Vec::new();
    for (i, rule) in rules.iter().enumerate() {
        let mut conditions: Vec<String> = Vec::new();
        if !rule.whole() {
            conditions.push(rule.condition());
        }
        // A name before this one in the list wins.
        let systems = rule.systems();
        let mut earlier: Vec<&Rule> = rules[..i].iter().collect();
        earlier.retain(|r| r.place < rule.place && r.systems().iter().any(|s| systems.contains(s)));
        if !earlier.is_empty() {
            conditions.push(format!("not ({})", condition(&earlier)));
        }
        let mut task = under(node, &conditions);
        put(&mut task, &rule.file);
        out.push(task);
    }
    if !skip && let Some(guard) = guard(node, rules, module) {
        out.push(guard);
    }
    out
}

/// The task that ends the run on a system for which no file exists, as
/// Ansible does. `None` if each system has one.
pub(crate) fn guard(node: &Node, rules: &[Rule], module: &str) -> Option<Node> {
    if rules.iter().any(Rule::whole) {
        return None;
    }
    let some = condition(&rules.iter().collect::<Vec<_>>());
    let text = format!("{module} has no file for this system");
    stop(node, &format!("not ({some})"), &text)
}

/// Whether a step `fail` in front of `node` ends the run where Ansible does.
/// Ansible goes on if the task ignores its errors, and if its loop is empty.
pub(crate) fn ends(node: &Node, ignores: bool) -> Result<(), Reason> {
    if ignores || node.get("ignore_errors").is_some() || node.get("failed_when").is_some() {
        return Err("a task with ignore_errors or failed_when is not converted if no file exists on some systems: give it a when for those that have one".into());
    }
    let list = LOOPS.iter().find_map(|k| node.get(k));
    if list.is_some_and(|l| l.items().is_none_or(<[Node]>::is_empty)) {
        return Err("a task with a loop that can be empty is not converted if no file exists on some systems: give it a when for those that have one".into());
    }
    Ok(())
}

/// A task that ends the run with `text` where `node` runs and `condition` is
/// true.
pub(crate) fn stop(node: &Node, condition: &str, text: &str) -> Option<Node> {
    let mut out = under(node, &[condition.to_owned()]);
    let Kind::Map(entries) = &mut out.kind else {
        return None;
    };
    entries.retain(|(k, _)| matches!(k.text(), Some("when" | "tags" | "vars")));
    set(&mut out, "fail", {
        let msg = (scalar(node, "msg"), scalar(node, text));
        Node {
            kind: Kind::Map(vec![msg]),
            ..node.clone()
        }
    });
    Some(out)
}

/// The task with more conditions, and without what chooses the file.
pub(crate) fn under(node: &Node, conditions: &[String]) -> Node {
    let mut out = node.clone();
    if let Kind::Map(entries) = &mut out.kind
        && node.get("with_first_found").is_some()
    {
        entries.retain(|(k, _)| !matches!(k.text(), Some("with_first_found" | "loop_control")));
    }
    if conditions.is_empty() {
        return out;
    }
    let mut when: Vec<Node> = match node.get("when") {
        Some(w) => w.items().map_or_else(|| vec![w.clone()], <[Node]>::to_vec),
        None => Vec::new(),
    };
    when.extend(conditions.iter().map(|c| scalar(node, c)));
    let when = Node {
        kind: Kind::Seq(when),
        ..node.clone()
    };
    set(&mut out, "when", when);
    out
}

/// Gives `key` a value in the mapping `node`.
pub(crate) fn set(node: &mut Node, key: &str, value: Node) {
    let name = scalar(node, key);
    if let Kind::Map(entries) = &mut node.kind {
        match entries.iter_mut().find(|(k, _)| k.text() == Some(key)) {
            Some((_, old)) => *old = value,
            None => entries.push((name, value)),
        }
    }
}

/// A scalar without quotes at the place of `node`.
pub(crate) fn scalar(node: &Node, text: &str) -> Node {
    Node {
        kind: Kind::Scalar(yaml::Scalar {
            text: text.to_owned(),
            plain: true,
            tag: None,
            quiet: false,
        }),
        ..node.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tests(name: &str, file: &str) -> Option<String> {
        let pattern = Pattern::of(&Arg::string(name))?;
        let tests = pattern.tests(file)?;
        let rule = Rule {
            file: file.into(),
            tests,
            place: 0,
        };
        Some(rule.condition())
    }

    #[test]
    fn a_file_tells_what_the_facts_are() {
        let rows = [
            (
                "{{ ansible_os_family }}.yml",
                "Debian.yml",
                "ansible_os_family == 'Debian'",
            ),
            (
                "{{ ansible_facts['distribution'] }}.yml",
                "openSUSE Leap.yml",
                "ansible_distribution == 'openSUSE Leap'",
            ),
            (
                "setup-{{ ansible_os_family | lower }}.yml",
                "setup-redhat.yml",
                "ansible_os_family == 'RedHat'",
            ),
            (
                "{{ ansible_distribution | title }}.yml",
                "Opensuse Leap.yml",
                "ansible_distribution == 'openSUSE Leap'",
            ),
            (
                "{{ ansible_distribution }}-{{ ansible_distribution_major_version }}.yml",
                "Debian-12.yml",
                "ansible_distribution == 'Debian' and ansible_distribution_major_version == '12'",
            ),
            (
                "{{ ansible_distribution }}-{{ ansible_distribution_version.split('.')[0] }}.yml",
                "Rocky-9.yml",
                "ansible_distribution == 'Rocky' and ansible_distribution_major_version == '9'",
            ),
            (
                "{{ ansible_distribution + '-' + ansible_distribution_version }}.yml",
                "Ubuntu-24.04.yml",
                "ansible_distribution == 'Ubuntu' and ansible_distribution_version == '24.04'",
            ),
            (
                "{{ ansible_distribution }}-{{ ansible_distribution_major_version }}1.yml",
                "Debian-121.yml",
                "ansible_distribution == 'Debian' and ansible_distribution_major_version == '12'",
            ),
            (
                "{{ ansible_distribution }}-{{ ansible_distribution_release }}.yml",
                "Ubuntu-noble.yml",
                "ansible_distribution == 'Ubuntu' and ansible_distribution_release == 'noble'",
            ),
        ];
        for (name, file, want) in rows {
            assert_eq!(tests(name, file).as_deref(), Some(want), "{name} {file}");
        }
        for (name, file) in [
            ("{{ ansible_os_family }}.yml", "FreeBSD.yml"),
            ("{{ ansible_os_family }}.yml", "Debian-12.yml"),
            (
                "{{ ansible_distribution }}-{{ ansible_distribution_major_version }}.yml",
                "Ubuntu-24.04.yml",
            ),
            ("{{ other }}.yml", "Debian.yml"),
        ] {
            assert_eq!(tests(name, file), None, "{name} {file}");
        }
    }

    #[test]
    fn files_with_the_same_value_share_a_condition() {
        let name = "{{ ansible_os_family }}-{{ ansible_distribution_major_version }}.yml";
        let pattern = Pattern::of(&Arg::string(name)).expect("a pattern");
        let rules: Vec<Rule> = ["Debian-13.yml", "RedHat-9.yml", "Debian-9.yml"]
            .iter()
            .map(|file| Rule {
                file: (*file).to_owned(),
                tests: pattern.tests(file).expect("a file for a system"),
                place: 0,
            })
            .collect();
        assert_eq!(
            condition(&rules.iter().collect::<Vec<_>>()),
            "ansible_os_family == 'Debian' and ansible_distribution_major_version in ['9', '13'] \
             or ansible_os_family == 'RedHat' and ansible_distribution_major_version == '9'"
        );
        assert_eq!(condition(&[&rules[0], &Rule::always("a.yml")]), "");
        let rule = |fact: Fact, value: &str| Rule {
            file: "a.yml".into(),
            tests: vec![(fact, value.to_owned())],
            place: 1,
        };
        let debian = rule(Fact::Family, "Debian");
        let ubuntu = rule(Fact::Distribution, "Ubuntu");
        for rules in [[&rules[0], &debian], [&debian, &ubuntu], [&debian, &debian]] {
            assert_eq!(condition(&rules), "ansible_os_family == 'Debian'");
        }
    }

    #[test]
    fn a_condition_tells_which_systems_are_possible() {
        let when = |text: &str| {
            let node = yaml::parse(text).expect("yaml");
            let names = possible(Some(&node))
                .into_iter()
                .map(|s| match s.distribution {
                    "" => format!("({})", s.family),
                    name => name.to_owned(),
                });
            names.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(when("ansible_distribution == 'Ubuntu'"), "Ubuntu");
        assert_eq!(
            when("[ansible_os_family == 'Debian', x is defined]"),
            "Debian Ubuntu Raspbian (Debian)"
        );
        assert_eq!(
            when(
                "ansible_distribution in ['Rocky', 'AlmaLinux'] or ansible_facts.os_family == 'Suse'"
            ),
            "Rocky AlmaLinux SLES openSUSE Leap (Suse)"
        );
        assert_eq!(possible(None).len(), 19);
    }
}
