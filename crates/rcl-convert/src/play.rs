//! The conversion of one play into one scenario file: its variables,
//! handlers and tasks, and the keywords of tasks and blocks.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::args::{Arg, Args};
use crate::modules::{self, Op};
use crate::source::{self, File, Group, Handler, Item, Param, Prop, Step, Value};
use crate::value::{self, Scalar};
use crate::yaml::Node;
use crate::{Kind, Line};

/// Why something was not converted.
pub type Reason = String;

/// The reason of a value that reads a variable of the play that is not
/// converted yet.
const WAIT: &str = "\u{0}wait";

/// The type of a name of the scenario, as far as the converter knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Ty {
    /// `string`.
    Str,
    /// `int`.
    Int,
    /// `bool`.
    Bool,
    /// `float`.
    Float,
    /// `list[string]`.
    ListStr,
    /// A list of other elements.
    List,
    /// A record.
    Record,
    /// The result of an operation.
    Result,
}

impl Ty {
    fn text(self) -> &'static str {
        match self {
            Ty::Str => "string",
            Ty::Int => "int",
            Ty::Bool => "bool",
            Ty::Float => "float",
            Ty::ListStr => "list[string]",
            Ty::List | Ty::Record | Ty::Result => "any",
        }
    }

    fn is_scalar(self) -> bool {
        matches!(self, Ty::Str | Ty::Int | Ty::Bool | Ty::Float)
    }
}

#[derive(Debug, Clone)]
struct Binding {
    ident: String,
    ty: Ty,
    /// `register` or `set_fact` gave the name. Ansible prefers it to the
    /// `vars` of a task or a block.
    fact: bool,
}

/// What a name means where it is read.
enum Found {
    /// A variable whose value is put in: one of the task or of a block around
    /// it, or one of the play that reads a variable with another value here.
    Value(Arg),
    /// A name of the scenario.
    Bound(Binding),
    /// A name that a group around another step keeps, with the line of the
    /// block.
    Hidden(usize),
}

/// A part of a text.
enum Piece {
    /// Text that the input gives.
    Text(String),
    /// An expression of a scalar type whose text in an insertion is the one
    /// that Ansible writes.
    Expr(String, Ty),
}

/// The state that a task changes. A task that is not converted leaves it
/// as it was.
#[derive(Debug, Clone, Default)]
pub struct State {
    /// The declarations of the file.
    pub file: File,
    /// The report lines of the play.
    pub lines: Vec<Line>,
    /// Resource files to write: the path below the output and the bytes.
    pub resources: Vec<(PathBuf, Vec<u8>)>,
    scopes: Vec<HashMap<String, Binding>>,
    hidden: HashMap<String, usize>,
    used: HashSet<String>,
    vars: Vec<(String, Arg)>,
    item: Option<(String, Binding)>,
    tags: HashMap<String, String>,
    /// The text of the values of the play that the input gives as a string,
    /// by the name of the scenario.
    literals: HashMap<String, String>,
    /// The values of the play that read other variables, by the name of the
    /// scenario. Ansible evaluates such a value where it is used.
    lazy: HashMap<String, Lazy>,
    /// Variables of the play that are not converted yet: a value that reads
    /// one waits for it.
    pending: HashSet<String>,
    /// A repository of APT was added since the index of the packages was read.
    /// `apt_repository` refreshes the index itself, and `apt.repository`
    /// leaves that to `package`.
    pub stale_index: bool,
    /// How often the task has put in the value of a variable: a cycle of
    /// variables ends at the limit.
    expansions: usize,
}

/// A value of the play that reads other variables.
#[derive(Debug, Clone)]
struct Lazy {
    value: Arg,
    /// The variables that it reads, and the names of the scenario that they
    /// had where the value was converted.
    reads: Vec<(String, String)>,
}

/// The keywords that a block or a task gives to the tasks inside it.
#[derive(Debug, Clone, Default)]
struct Inherit {
    when: Vec<String>,
    /// The names that the conditions in `when` read, also through the values
    /// of other variables. Ansible evaluates the condition of a block for
    /// each task, with the variables of the task.
    reads: Vec<String>,
    elevate: Option<bool>,
    as_user: Option<Arg>,
    ignore_errors: bool,
    tags: Vec<String>,
    env: Vec<(String, Arg)>,
    /// A block around the task gives an environment.
    block_env: bool,
    vars: Vec<(String, Arg)>,
}

/// The keywords of a task that are converted.
const TASK_KEYS: [&str; 21] = [
    "name",
    "when",
    "loop",
    "with_items",
    "with_list",
    "register",
    "notify",
    "become",
    "become_user",
    "become_method",
    "ignore_errors",
    "failed_when",
    "changed_when",
    "retries",
    "delay",
    "until",
    "tags",
    "vars",
    "environment",
    "args",
    "delegate_to",
];

/// The other keywords of a task, block or play of Ansible: they are
/// reported where they stand.
const OTHER_KEYS: [&str; 34] = [
    "action",
    "any_errors_fatal",
    "async",
    "become_exe",
    "become_flags",
    "check_mode",
    "collections",
    "connection",
    "debugger",
    "delegate_facts",
    "diff",
    "ignore_unreachable",
    "local_action",
    "loop_control",
    "module_defaults",
    "no_log",
    "poll",
    "port",
    "remote_user",
    "run_once",
    "throttle",
    "timeout",
    "listen",
    "max_fail_percentage",
    "serial",
    "strategy",
    "order",
    "force_handlers",
    "vars_files",
    "vars_prompt",
    "gather_subset",
    "gather_timeout",
    "fact_path",
    "roles",
];

/// Why a keyword is not converted, where the language has nothing like it.
fn keyword_reason(key: &str) -> String {
    match key {
        "async" | "poll" => {
            "async and poll are not converted: Runcil has no tasks in the background".into()
        }
        "run_once" => {
            "run_once is not converted: a run over an inventory runs every step on every host; \
             move the step into a scenario of its own and run it with --limit on one host"
                .into()
        }
        "serial"
        | "strategy"
        | "order"
        | "throttle"
        | "max_fail_percentage"
        | "any_errors_fatal" => {
            format!(
                "{key} is not converted: --forks and --max-failures of the run choose how hosts run"
            )
        }
        "delegate_to" => "delegate_to another host than localhost is not converted: declare an \
                          ssh session for that host and write the step on it"
            .into(),
        "local_action" => {
            "local_action is not converted: write the step with the session local".into()
        }
        "loop_control" => "loop_control is not converted".into(),
        "no_log" => "no_log is not converted: declare the values as secrets".into(),
        "vars_files" => "vars_files is not converted: give the values as parameters".into(),
        "vars_prompt" => "vars_prompt is not converted: give the values as parameters".into(),
        "roles" => "roles are not converted yet".into(),
        k if k.starts_with("with_") => format!("the loop {k} is not converted"),
        k => format!("the keyword {k} is not converted"),
    }
}

/// The variables that Ansible gives and a scenario has not.
fn magic(name: &str) -> bool {
    name.starts_with("ansible_")
        || matches!(
            name,
            "inventory_hostname"
                | "inventory_hostname_short"
                | "inventory_dir"
                | "inventory_file"
                | "hostvars"
                | "groups"
                | "group_names"
                | "play_hosts"
                | "playbook_dir"
                | "role_name"
                | "role_path"
                | "omit"
                | "environment"
                | "lookup"
                | "query"
                | "item"
        )
}

/// Words that a scenario cannot use as names of values, parameters,
/// handlers or sessions.
const RESERVED: [&str; 70] = [
    "true",
    "false",
    "null",
    "as",
    "not",
    "and",
    "or",
    "if",
    "else",
    "is",
    "has",
    "in",
    "missing",
    "present",
    "match",
    "new",
    "when",
    "for",
    "each",
    "collect",
    "import",
    "primary",
    "param",
    "params",
    "secret",
    "session",
    "type",
    "values",
    "resources",
    "sessions",
    "defaults",
    "handler",
    "template",
    "test",
    "group",
    "embed",
    "output",
    "outputs",
    "include",
    "slot",
    "fill",
    "trait",
    "use",
    "args",
    "target",
    "local",
    "sudo",
    "ssh",
    "result",
    "help",
    "version",
    "args_file",
    "events",
    "verbose",
    "secret_env",
    "secret_file",
    "secret_fd",
    "dry_run",
    "exit_code",
    "inventory",
    "limit",
    "forks",
    "max_failures",
    "run_handlers",
    "tags",
    "skip_tags",
    "list_tags",
    "history",
    "no_history",
    "steps",
];

/// An identifier for `name`: letters, digits and single underscores, not
/// at the ends, and no reserved word.
fn ident(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let mut out = out.trim_matches('_').to_owned();
    if out.is_empty() {
        out = "value".to_owned();
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert_str(0, "v_");
    }
    out
}

/// One play being converted.
pub struct Play<'a> {
    /// The path of the input, as the report names it.
    pub path: &'a str,
    /// The directory of the playbook, where `files/` is.
    pub dir: &'a Path,
    /// The lines of the input, for the comments of what is not converted.
    pub source: &'a [&'a str],
    /// The state.
    pub st: State,
    handlers: Vec<(String, Vec<String>, String)>,
}

impl<'a> Play<'a> {
    /// A play of the file `path`.
    pub fn new(path: &'a str, dir: &'a Path, source: &'a [&'a str]) -> Play<'a> {
        let st = State {
            scopes: vec![HashMap::new()],
            ..State::default()
        };
        Play {
            path,
            dir,
            source,
            st,
            handlers: Vec::new(),
        }
    }

    pub fn note(&mut self, line: usize, text: String) {
        self.st.lines.push(Line {
            file: self.path.to_owned(),
            line,
            kind: Kind::Note,
            text,
        });
    }

    fn report(&mut self, line: usize, text: String) {
        self.st.lines.push(Line {
            file: self.path.to_owned(),
            line,
            kind: Kind::NotConverted,
            text,
        });
    }

    /// A new identifier of the file for `name`.
    pub fn fresh(&mut self, name: &str, line: usize, what: &str) -> String {
        let base = ident(name);
        let mut candidate = base.clone();
        let mut n = 1;
        while RESERVED.contains(&candidate.as_str()) || self.st.used.contains(&candidate) {
            n += 1;
            candidate = if RESERVED.contains(&base.as_str()) && n == 2 {
                format!("{base}_var")
            } else {
                format!("{base}_{n}")
            };
        }
        self.st.used.insert(candidate.clone());
        if candidate != name {
            self.note(line, format!("the {what} {name} is named {candidate}"));
        }
        candidate
    }

    fn bind(&mut self, name: &str, ident: String, ty: Ty, fact: bool) {
        let scope = self.st.scopes.last_mut().expect("a scope");
        scope.insert(name.to_owned(), Binding { ident, ty, fact });
        self.st.hidden.remove(name);
    }

    /// What `name` means here, in the order of precedence of Ansible: the
    /// loop variable, what `register` and `set_fact` gave, the `vars` of the
    /// task and its blocks, and the variables of the play.
    fn lookup(&self, name: &str) -> Option<Found> {
        if let Some((n, b)) = &self.st.item
            && n == name
        {
            return Some(Found::Bound(b.clone()));
        }
        if let Some(line) = self.st.hidden.get(name) {
            return Some(Found::Hidden(*line));
        }
        let bound = self.st.scopes.iter().rev().find_map(|s| s.get(name));
        if let Some(b) = bound.filter(|b| b.fact) {
            return Some(Found::Bound(b.clone()));
        }
        if let Some((_, v)) = self.st.vars.iter().rev().find(|(k, _)| k == name) {
            return Some(Found::Value(v.clone()));
        }
        let b = bound?;
        Some(match self.st.lazy.get(&b.ident) {
            Some(lazy) if self.moved(&b.ident) => Found::Value(lazy.value.clone()),
            _ => Found::Bound(b.clone()),
        })
    }

    /// Whether a value of the play reads, directly or through other values, a
    /// variable that means something else here than where the value was
    /// converted.
    fn moved(&self, ident: &str) -> bool {
        let mut seen = HashSet::new();
        let mut todo = vec![ident];
        while let Some(ident) = todo.pop() {
            let Some(lazy) = self.st.lazy.get(ident).filter(|_| seen.insert(ident)) else {
                continue;
            };
            for (name, was) in &lazy.reads {
                let fact = |s: &HashMap<String, Binding>| s.get(name).is_some_and(|b| b.fact);
                if self.st.hidden.contains_key(name)
                    || self.st.vars.iter().any(|(k, _)| k == name)
                    || self.st.item.as_ref().is_some_and(|(n, _)| n == name)
                    || self.st.scopes.iter().any(fact)
                {
                    return true;
                }
                todo.push(was);
            }
        }
        false
    }

    /// `names` and every name that their values read, directly or through
    /// other values.
    fn reached(&self, names: Vec<String>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut todo = names;
        while let Some(name) = todo.pop() {
            if out.contains(&name) {
                continue;
            }
            match self.lookup(&name) {
                Some(Found::Value(v)) => todo.extend(names_read(&v)),
                Some(Found::Bound(b)) => {
                    if let Some(lazy) = self.st.lazy.get(&b.ident) {
                        todo.extend(lazy.reads.iter().map(|(n, _)| n.clone()));
                    }
                }
                Some(Found::Hidden(_)) | None => {}
            }
            out.push(name);
        }
        out
    }

    /// The text of `name` if it is a string that the input gives literally.
    pub fn known_text(&self, name: &str) -> Option<String> {
        match self.lookup(name)? {
            Found::Value(arg) => match arg.scalar() {
                Some(Scalar::Str(s)) => Some(s.clone()),
                _ => None,
            },
            Found::Bound(b) => self.st.literals.get(&b.ident).cloned(),
            Found::Hidden(_) => None,
        }
    }

    /// The name of the scenario that `name` reads, declared as a parameter
    /// of the type `want` if nothing defines it.
    fn var(&mut self, name: &str, want: Ty, line: usize) -> Result<Found, Reason> {
        match self.lookup(name) {
            Some(Found::Value(v)) => {
                self.st.expansions += 1;
                if self.st.expansions > 1000 {
                    return Err("the variables of the task refer to each other in a cycle".into());
                }
                return Ok(Found::Value(v));
            }
            Some(Found::Hidden(at)) => {
                return Err(format!(
                    "{name} is set inside the block at line {at}, and a group keeps its names"
                ));
            }
            Some(found) => return Ok(found),
            None => {}
        }
        if self.st.pending.contains(name) {
            return Err(WAIT.into());
        }
        if magic(name) {
            return Err(format!("the variable {name} of Ansible is not converted"));
        }
        let ident = self.fresh(name, line, "variable");
        self.st.file.params.push(Param {
            doc: Vec::new(),
            name: ident.clone(),
            ty: want.text().to_owned(),
            default: None,
            secret: false,
        });
        self.st.scopes[0].insert(
            name.to_owned(),
            Binding {
                ident: ident.clone(),
                ty: want,
                fact: false,
            },
        );
        self.note(
            line,
            format!("the variable {name} became the parameter {ident}"),
        );
        Ok(Found::Bound(Binding {
            ident,
            ty: want,
            fact: false,
        }))
    }

    fn jinja(text: &str) -> Reason {
        if text.contains("lookup(") || text.contains("query(") || text.contains("q(") {
            return format!(
                "a lookup is not converted: give the value as a parameter or a resource: {text:?}"
            );
        }
        format!("the expression {text:?} is not converted yet")
    }

    /// The reason for an expression that is not converted.
    pub fn expression(text: &str) -> Reason {
        Self::jinja(text)
    }

    /// The parts of a text: what the input gives, and expressions.
    fn pieces(&mut self, a: &Arg, line: usize) -> Result<Vec<Piece>, Reason> {
        if let Some(text) = a.literal_text() {
            return Ok(vec![Piece::Text(text.to_owned())]);
        }
        match a {
            Arg::Scalar { value, .. } => match value {
                Scalar::Template(t) => {
                    let parts = value::parts(t).ok_or_else(|| Self::jinja(t))?;
                    self.joined(&parts, line)
                }
                Scalar::Vault => Err("a value under !vault is not converted".into()),
                Scalar::Other(reason) => Err(reason.clone()),
                _ => Err("a value is empty".into()),
            },
            Arg::List(_) => Err("a list stands where a string is expected".into()),
            Arg::Map(_) => Err("a mapping stands where a string is expected".into()),
        }
    }

    /// The parts of a template, with the values of its names.
    fn joined(&mut self, parts: &[value::Part], line: usize) -> Result<Vec<Piece>, Reason> {
        let mut out = Vec::new();
        for part in parts {
            match part {
                value::Part::Text(t) => out.push(Piece::Text(t.clone())),
                value::Part::Name(name) => out.extend(self.inserted(name, line)?),
            }
        }
        // Ansible ends the result with the line breaks of the template, but
        // it adds only those that the last value does not bring.
        if let [.., value::Part::Name(_), value::Part::Text(end)] = parts
            && end.bytes().all(|b| b == b'\n')
            && let [before @ .., Piece::Text(_)] = out.as_slice()
        {
            let value = self.shown(before);
            let brought = value.len() - value.trim_end_matches('\n').len();
            let missing = end.len().saturating_sub(brought);
            out.pop();
            out.push(Piece::Text("\n".repeat(missing)));
        }
        out.retain(|p| !matches!(p, Piece::Text(t) if t.is_empty()));
        Ok(out)
    }

    /// The parts of a command line. Ansible splits the line after it puts the
    /// values in, so a value whose text would split is put in here: the text
    /// that the input gives is split, and what a parameter brings stays one
    /// word.
    pub fn command_parts(&self, parts: &[value::Part]) -> Result<Vec<value::Part>, Reason> {
        let mut out = Vec::new();
        self.expand(parts, 0, &mut out)?;
        Ok(out)
    }

    fn expand(
        &self,
        parts: &[value::Part],
        depth: usize,
        out: &mut Vec<value::Part>,
    ) -> Result<(), Reason> {
        if depth > 32 || out.len() > 1000 {
            return Err("the variables of the command are too deep to be converted".into());
        }
        let splits = |p: &value::Part| {
            matches!(p, value::Part::Text(t)
                if t.contains(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '\\')))
        };
        for part in parts {
            let inner = match part {
                value::Part::Text(_) => None,
                value::Part::Name(name) => match self.lookup(name) {
                    _ if self.known_text(name).is_some() => {
                        self.known_text(name).map(|t| vec![value::Part::Text(t)])
                    }
                    Some(Found::Value(v)) => template_parts(&v),
                    Some(Found::Bound(b)) => {
                        let lazy = self.st.lazy.get(&b.ident);
                        lazy.and_then(|l| template_parts(&l.value))
                    }
                    _ => None,
                },
            };
            let mut value = Vec::new();
            if let Some(inner) = inner {
                self.expand(&inner, depth + 1, &mut value)?;
            }
            if value.iter().any(splits) {
                out.append(&mut value);
            } else {
                out.push(part.clone());
            }
        }
        Ok(())
    }

    /// The parts of the value of `name` in a text.
    fn inserted(&mut self, name: &str, line: usize) -> Result<Vec<Piece>, Reason> {
        match self.var(name, Ty::Str, line)? {
            Found::Value(v) => self.pieces(&v, line),
            // Python writes a Boolean as True or False.
            Found::Bound(b) if b.ty == Ty::Bool => Ok(vec![Piece::Expr(
                format!("\"True\" if {} else \"False\"", b.ident),
                Ty::Str,
            )]),
            Found::Bound(b) if b.ty.is_scalar() => Ok(vec![Piece::Expr(b.ident, b.ty)]),
            _ => Err(format!("{name} is not a string")),
        }
    }

    /// The expression of the type `string` with these parts.
    fn quoted(pieces: Vec<Piece>) -> String {
        if let [Piece::Expr(e, Ty::Str)] = pieces.as_slice() {
            return e.clone();
        }
        let mut text = String::new();
        let mut inside = String::new();
        let mut inserts = false;
        for piece in pieces {
            match piece {
                Piece::Text(t) => {
                    inside.push_str(&source::escape(&t));
                    text.push_str(&t);
                }
                Piece::Expr(e, _) => {
                    inside.push_str(&format!("$({e})"));
                    inserts = true;
                }
            }
        }
        if inserts {
            format!("\"{inside}\"")
        } else {
            source::string(&text)
        }
    }

    /// The text of `pieces` with U+2026, an ellipsis, in the place of what the
    /// input does not give.
    fn shown(&self, pieces: &[Piece]) -> String {
        let known = |e: &String| self.st.literals.get(e).map_or("\u{2026}", String::as_str);
        pieces
            .iter()
            .map(|p| match p {
                Piece::Text(t) => t.as_str(),
                Piece::Expr(e, _) => known(e),
            })
            .collect()
    }

    /// An expression of the type `string`.
    pub fn string(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        self.pieces(a, line).map(Self::quoted)
    }

    /// The path of a file or a directory. Ansible puts the home directory in
    /// for `~` and the environment for `$NAME`, and reads a relative path
    /// from the directory where the module runs.
    pub fn path(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        let pieces = self.pieces(a, line)?;
        let shown = self.shown(&pieces);
        if let Some(reason) = expanded(&shown) {
            return Err(format!("the path {shown} is not converted: {reason}"));
        }
        if !shown.starts_with(['/', '\u{2026}']) && !shown.is_empty() {
            return Err(format!(
                "the relative path {shown} is not converted: write the whole path"
            ));
        }
        Ok(Self::quoted(pieces))
    }

    /// What a link points to. A relative path stays as it is.
    pub fn link_target(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        let pieces = self.pieces(a, line)?;
        if let Some(reason) = expanded(&self.shown(&pieces)) {
            return Err(format!("the source of the link is not converted: {reason}"));
        }
        Ok(Self::quoted(pieces))
    }

    /// The path of `creates` or `removes`, which is a pattern in Ansible.
    pub fn plain_path(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        let pieces = self.pieces(a, line)?;
        let shown = self.shown(&pieces);
        if shown.contains(['*', '?', '[']) {
            return Err(format!(
                "the pattern {shown} is not converted: name one file, or test the pattern in a script of sh"
            ));
        }
        self.path(a, line)
    }

    /// A word of a command.
    pub fn word(&mut self, parts: &[value::Part], line: usize) -> Result<String, Reason> {
        let pieces = self.joined(parts, line)?;
        let shown = self.shown(&pieces);
        if let Some(reason) = expanded(&shown) {
            return Err(format!(
                "the word {shown} of the command is not converted: {reason}, or write the command as a script of sh"
            ));
        }
        Ok(Self::quoted(pieces))
    }

    /// The text of an insertion of `name` in a string in double quotes.
    pub fn insertion(&mut self, name: &str, line: usize) -> Result<String, Reason> {
        Ok(self
            .inserted(name, line)?
            .into_iter()
            .map(|p| match p {
                Piece::Text(t) => source::escape(&t),
                Piece::Expr(e, _) => format!("$({e})"),
            })
            .collect())
    }

    /// A value for text: a block literal for a literal of several lines.
    pub fn text(&mut self, a: &Arg, line: usize) -> Result<Value, Reason> {
        match a {
            Arg::Scalar {
                value: Scalar::Str(s),
                ..
            } => Ok(source::text_value(s)),
            _ => self.string(a, line).map(Value::Expr),
        }
    }

    /// An expression of the type `bool`.
    pub fn boolean(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        let literal = match a.scalar() {
            Some(Scalar::Bool(b)) => Some(*b),
            Some(Scalar::Int(1)) => Some(true),
            Some(Scalar::Int(0)) => Some(false),
            Some(Scalar::Str(s)) => match s.to_ascii_lowercase().as_str() {
                "yes" | "true" | "on" | "1" | "y" => Some(true),
                "no" | "false" | "off" | "0" | "n" => Some(false),
                _ => return Err(format!("{s:?} is not a Boolean")),
            },
            _ => None,
        };
        if let Some(b) = literal {
            return Ok(b.to_string());
        }
        match a.scalar() {
            Some(Scalar::Template(t)) => {
                let name = value::single_name(t).ok_or_else(|| Self::jinja(t))?;
                match self.var(name, Ty::Bool, line)? {
                    Found::Value(v) => self.boolean(&v, line),
                    Found::Bound(b) if b.ty == Ty::Bool => Ok(b.ident),
                    _ => Err(format!("{name} is not a Boolean")),
                }
            }
            _ => Err("a Boolean is expected".into()),
        }
    }

    /// An expression of the type `int`.
    pub fn int(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        match a.scalar() {
            Some(Scalar::Int(n)) => Ok(n.to_string()),
            Some(Scalar::Str(s)) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => {
                Ok(s.trim_start_matches('0').to_owned())
                    .map(|t| if t.is_empty() { "0".into() } else { t })
            }
            Some(Scalar::Template(t)) => {
                let name = value::single_name(t).ok_or_else(|| Self::jinja(t))?;
                match self.var(name, Ty::Int, line)? {
                    Found::Value(v) => self.int(&v, line),
                    Found::Bound(b) if b.ty == Ty::Int => Ok(b.ident),
                    _ => Err(format!("{name} is not an integer")),
                }
            }
            _ => Err("an integer is expected".into()),
        }
    }

    /// A mode of a file: an octal number as Ansible reads it.
    pub fn mode(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        match a.scalar() {
            Some(Scalar::Int(n)) => {
                let Arg::Scalar { raw, .. } = a else {
                    return Err("a mode is expected".into());
                };
                if !raw.starts_with('0') && *n != 0 {
                    return Err(format!(
                        "the mode {raw} is a decimal number; write it as \"0{raw}\""
                    ));
                }
                Ok(format!("0o{n:o}"))
            }
            Some(Scalar::Str(s))
                if !s.is_empty() && s.bytes().all(|b| (b'0'..=b'7').contains(&b)) =>
            {
                let n =
                    i64::from_str_radix(s, 8).map_err(|_| format!("the mode {s} is too large"))?;
                Ok(format!("0o{n:o}"))
            }
            Some(Scalar::Str(s)) => Err(format!("the mode {s:?} is not converted")),
            Some(Scalar::Template(t)) => {
                let name = value::single_name(t).ok_or_else(|| Self::jinja(t))?;
                match self.var(name, Ty::Int, line)? {
                    Found::Value(v) => self.mode(&v, line),
                    Found::Bound(b) if b.ty == Ty::Int => Ok(b.ident),
                    _ => Err(format!("{name} is not a mode")),
                }
            }
            _ => Err("a mode is expected".into()),
        }
    }

    /// An expression of the type `list[string]`. A string with commas is a
    /// list where `commas` says so, as the package modules read it.
    pub fn list(&mut self, a: &Arg, line: usize, commas: bool) -> Result<String, Reason> {
        match a {
            Arg::List(items) => {
                let mut parts = Vec::new();
                for item in items {
                    parts.push(self.string(item, line)?);
                }
                Ok(format!("[{}]", parts.join(", ")))
            }
            Arg::Scalar {
                value: Scalar::Str(s),
                ..
            } if commas && (s.is_empty() || s.contains(',')) => {
                let parts: Vec<String> = s
                    .split(',')
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(source::string)
                    .collect();
                Ok(format!("[{}]", parts.join(", ")))
            }
            Arg::Scalar {
                value: Scalar::Template(t),
                ..
            } => {
                let name = value::single_name(t).ok_or_else(|| Self::jinja(t))?;
                match self.var(name, Ty::ListStr, line)? {
                    Found::Value(v) => self.list(&v, line, commas),
                    Found::Bound(b) if b.ty == Ty::ListStr => Ok(b.ident),
                    Found::Bound(b) if b.ty == Ty::Str => Ok(format!("[{}]", b.ident)),
                    _ => Err(format!("{name} is not a list of strings")),
                }
            }
            _ => Ok(format!("[{}]", self.string(a, line)?)),
        }
    }

    /// A condition of `when`, `failed_when`, `changed_when` or `until`.
    pub fn cond(&mut self, a: &Arg, line: usize) -> Result<String, Reason> {
        match a {
            Arg::List(items) => {
                let mut parts = Vec::new();
                for item in items {
                    parts.push(self.cond(item, line)?);
                }
                Ok(join_and(&parts))
            }
            Arg::Scalar {
                value: Scalar::Bool(b),
                ..
            } => Ok(b.to_string()),
            Arg::Scalar {
                value: Scalar::Str(s),
                ..
            } if value::is_name(s.trim()) => self.cond_name(s.trim(), line),
            Arg::Scalar {
                value: Scalar::Template(t),
                ..
            } if value::single_name(t).is_some() => {
                let name = value::single_name(t).unwrap_or_default().to_owned();
                self.cond_name(&name, line)
            }
            Arg::Scalar { raw, .. } => Err(format!("the condition {raw:?} is not converted yet")),
            Arg::Map(_) => Err("a condition is a mapping".into()),
        }
    }

    fn cond_name(&mut self, name: &str, line: usize) -> Result<String, Reason> {
        match self.var(name, Ty::Bool, line)? {
            // Every text that is not empty is true for Jinja2, also "no".
            Found::Value(v) => match v.scalar() {
                Some(Scalar::Str(s)) => Err(format!(
                    "the condition reads {name}, which is the text {s:?} and no Boolean"
                )),
                Some(Scalar::Template(_)) => self.cond(&v, line),
                _ => self.boolean(&v, line),
            },
            Found::Bound(b) if b.ty == Ty::Bool => Ok(b.ident),
            _ => Err(format!("{name} is not a Boolean")),
        }
    }

    /// The value of a variable of a play or of `set_fact`, and its type.
    fn value(&mut self, a: &Arg, line: usize) -> Result<(Value, Ty), Reason> {
        match a {
            Arg::Scalar { value, raw, .. } => match value {
                Scalar::Str(s) => Ok((source::text_value(s), Ty::Str)),
                Scalar::Int(n) => Ok((Value::Expr(n.to_string()), Ty::Int)),
                Scalar::Float(f) if *f == 0.0 || (1e-4..1e16).contains(&f.abs()) => {
                    Ok((Value::Expr(format!("{f:?}")), Ty::Float))
                }
                Scalar::Float(_) => Err(format!(
                    "the number {raw} is not converted: Ansible and Runcil write it differently"
                )),
                Scalar::Other(reason) => Err(reason.clone()),
                Scalar::Bool(b) => Ok((Value::Expr(b.to_string()), Ty::Bool)),
                Scalar::Null => Err("the value is null".into()),
                Scalar::Vault => Err("a value under !vault is not converted".into()),
                Scalar::Template(t) => {
                    let Some(name) = value::single_name(t) else {
                        return Ok((Value::Expr(self.string(a, line)?), Ty::Str));
                    };
                    match self.var(name, Ty::Str, line)? {
                        Found::Value(v) => self.value(&v, line),
                        Found::Bound(b) => Ok((Value::Expr(b.ident), b.ty)),
                        Found::Hidden(_) => Err(format!("{name} has no value here")),
                    }
                }
            },
            Arg::List(items) => {
                let mut parts = Vec::new();
                let mut all_strings = true;
                for item in items {
                    let (v, ty) = self.value(item, line)?;
                    all_strings &= ty == Ty::Str;
                    parts.push(inline(v));
                }
                let ty = if all_strings { Ty::ListStr } else { Ty::List };
                Ok((Value::Expr(format!("[{}]", parts.join(", "))), ty))
            }
            Arg::Map(entries) => {
                let mut parts = Vec::new();
                for (k, v) in entries {
                    if !value::is_name(k) || RESERVED.contains(&k.as_str()) {
                        return Err(format!("the key {k:?} of a mapping is not converted"));
                    }
                    let (v, _) = self.value(v, line)?;
                    parts.push(format!("{k}: {}", inline(v)));
                }
                Ok((Value::Expr(format!("{{{}}}", parts.join(", "))), Ty::Record))
            }
        }
    }

    /// The text of the input from `node` to the next node at its level, as
    /// comment lines.
    fn quote(&self, node: &Node, end: usize) -> Vec<String> {
        let start = node.line.saturating_sub(1);
        let end = end
            .saturating_sub(1)
            .clamp(start + 1, self.source.len().max(start + 1));
        let mut lines: Vec<&str> = self
            .source
            .get(start..end.min(self.source.len()))
            .unwrap_or_default()
            .to_vec();
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        let margin = node.column.saturating_sub(1);
        let mut out = Vec::new();
        for (i, l) in lines.iter().enumerate() {
            let cut = if i == 0 {
                // The first line starts with "- " before the node.
                margin.saturating_sub(2)
            } else {
                l.len() - l.trim_start().len()
            }
            .min(margin.saturating_sub(2))
            .min(l.len());
            out.push(l.get(cut..).unwrap_or(l).to_owned());
        }
        out
    }

    /// A step `fail` for a task that is not converted, with the task as
    /// comments above it.
    fn not_converted(&mut self, node: &Node, end: usize, reason: Reason) -> Item {
        self.report(node.line, reason.clone());
        let mut step = Step::new(
            "fail",
            Some(source::string(&format!(
                "Not converted: {reason} ({}:{})",
                self.path, node.line
            ))),
        );
        step.comments = self.quote(node, end);
        Item::Step(step)
    }

    /// The `fail` step of a task that is not converted, under the guard of
    /// the task: its `when`, the conditions of its tags and those of the
    /// blocks around it. A task with the tag `never` does not run by default,
    /// so its step gets `when: false`.
    fn guarded(&mut self, mut item: Item, node: &Node, inh: &Inherit) -> Item {
        let Item::Step(step) = &mut item else {
            return item;
        };
        let mut when = inh.when.clone();
        let mut tags = inh.tags.clone();
        if let Some(list) = node.get("tags").and_then(|t| tags_of(t).ok()) {
            if list.iter().any(|t| t == "never") {
                step.props.push(Prop::expr("when", "false"));
                return item;
            }
            for tag in list {
                if tag != "always" && !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
        }
        when.extend(self.tag_conditions(&tags, node.line));
        if let Some(w) = node.get("when") {
            let before = self.st.clone();
            self.st.vars.clone_from(&inh.vars);
            if let Some(v) = node.get("vars").and_then(|v| vars_of(v).ok()) {
                self.st.vars.extend(v);
            }
            match self.cond(&Arg::of(w), node.line) {
                Ok(c) => when.push(c),
                // The condition itself is what was not converted.
                Err(_) => self.st = before,
            }
        }
        if !when.is_empty() {
            step.props.push(Prop::expr("when", join_and(&when)));
        }
        item
    }

    /// Converts a list of tasks.
    fn tasks(&mut self, list: Option<&Node>, end: usize, inh: &Inherit) -> Vec<Item> {
        let Some(list) = list else {
            return Vec::new();
        };
        let Some(items) = list.items() else {
            if list.is_null() {
                return Vec::new();
            }
            return vec![self.not_converted(
                list,
                list.line + 1,
                "the tasks are not a list".into(),
            )];
        };
        let mut out = Vec::new();
        for (i, node) in items.iter().enumerate() {
            let next = items.get(i + 1).map_or(end, |n| n.line);
            let before = self.st.clone();
            match self.task(node, next, inh) {
                Ok(items) => out.extend(items),
                Err(reason) => {
                    self.st = before;
                    let item = self.not_converted(node, next, reason);
                    out.push(self.guarded(item, node, inh));
                }
            }
        }
        out
    }

    fn task(&mut self, node: &Node, end: usize, inh: &Inherit) -> Result<Vec<Item>, Reason> {
        self.st.expansions = 0;
        let Some(entries) = node.entries() else {
            return Err("the task is not a mapping".into());
        };
        if node.get("block").is_some() {
            return self.block(node, end, inh);
        }
        let mut module = None;
        for (k, _) in entries {
            let key = k.text().unwrap_or_default();
            if TASK_KEYS.contains(&key) {
                continue;
            }
            if OTHER_KEYS.contains(&key)
                || key.starts_with("with_")
                || matches!(key, "rescue" | "always")
            {
                return Err(keyword_reason(key));
            }
            if let Some(m) = module {
                return Err(format!("the task has two modules, {m} and {key}"));
            }
            module = Some(key);
        }
        let Some(module) = module else {
            return Err("the task has no module".into());
        };
        let short = modules::short_name(module).ok_or_else(|| modules::unknown(module))?;
        let mut inh = inh.clone();
        if let Some(v) = node.get("vars") {
            inh.vars.extend(own_vars(v, &inh.reads)?);
        }
        if let Some(r) = node.get("register").and_then(Node::text) {
            not_read("register sets", r, &inh.reads)?;
        }
        self.st.vars = inh.vars.clone();
        self.keywords(node, &mut inh)?;
        let delegate = match node.get("delegate_to").map(Arg::of) {
            None => None,
            Some(a) => match a.literal_text() {
                Some("localhost" | "127.0.0.1") => Some("local".to_owned()),
                _ => return Err(keyword_reason("delegate_to")),
            },
        };
        let title = match node.get("name") {
            Some(n) => Some(self.title(n)?),
            None => None,
        };
        let mut args = Args::of(
            short,
            node.get(module).unwrap_or(node),
            modules::form(short),
        )?;
        if let Some(extra) = node.get("args") {
            args.extend(extra)?;
        }

        // The loop binds item while the arguments are converted.
        let each = match node
            .get("loop")
            .or(node.get("with_items"))
            .or(node.get("with_list"))
        {
            Some(l) => Some(self.each(l, node.get("with_items").is_some())?),
            None => None,
        };
        let out = modules::call(self, short, &mut args, node.line)?;
        args.finish()?;
        let ops = match out {
            modules::Out::Values(entries) => {
                return self.set_fact(node, entries, &inh, each.is_some());
            }
            modules::Out::Ops(ops) => ops,
        };
        let always = node.get("when").is_none() && inh.when.is_empty() && each.is_none();
        if always && matches!(short, "apt" | "package") {
            self.st.stale_index = false;
        }
        // item stays bound for when and environment.
        let items = self.finish_steps(node, ops, &inh, title, each, delegate);
        self.st.item = None;
        items
    }

    /// Reads the keywords that a task or a block passes on.
    fn keywords(&mut self, node: &Node, inh: &mut Inherit) -> Result<(), Reason> {
        if let Some(m) = node.get("become_method").map(Arg::of)
            && m.literal_text() != Some("sudo")
        {
            return Err("become_method other than sudo is not converted".into());
        }
        if let Some(b) = node.get("become").map(Arg::of) {
            let text = self.boolean(&b, node.line)?;
            match text.as_str() {
                "true" => inh.elevate = Some(true),
                "false" => inh.elevate = Some(false),
                _ => return Err("a become that a variable decides is not converted".into()),
            }
        }
        if let Some(u) = node.get("become_user") {
            inh.as_user = Some(Arg::of(u));
        }
        if let Some(i) = node.get("ignore_errors").map(Arg::of) {
            match self.boolean(&i, node.line)?.as_str() {
                "true" => inh.ignore_errors = true,
                "false" => inh.ignore_errors = false,
                _ => return Err("an ignore_errors that a variable decides is not converted".into()),
            }
        }
        if let Some(t) = node.get("tags") {
            for tag in tags_of(t)? {
                if tag == "never" {
                    return Err(
                        "the tag never is not converted: Ansible runs the task only when a \
                         run selects one of its tags"
                            .into(),
                    );
                }
                if tag != "always" && !inh.tags.contains(&tag) {
                    inh.tags.push(tag);
                }
            }
        }
        if let Some(e) = node.get("environment") {
            match Arg::of(e) {
                Arg::Map(entries) => {
                    inh.env.extend(entries);
                    inh.block_env = true;
                }
                _ => return Err("an environment that is not a mapping is not converted".into()),
            }
        }
        Ok(())
    }

    fn title(&mut self, name: &Node) -> Result<String, Reason> {
        let raw = name.text().ok_or("the name is not a text")?;
        Ok(source::string(raw))
    }

    /// The property `each` of a loop, with `item` bound.
    fn each(&mut self, l: &Node, flatten: bool) -> Result<String, Reason> {
        let arg = Arg::of(l);
        let (source, ty) = match &arg {
            Arg::List(items) => {
                let mut flat = Vec::new();
                for item in items {
                    match item {
                        Arg::List(inner) if flatten => flat.extend(inner.iter().cloned()),
                        other => flat.push(other.clone()),
                    }
                }
                let mut parts = Vec::new();
                let mut types = HashSet::new();
                for item in &flat {
                    let (v, ty) = self.value(item, l.line)?;
                    types.insert(ty);
                    parts.push(inline(v));
                }
                let ty = if types.len() == 1 {
                    types.into_iter().next().unwrap_or(Ty::Str)
                } else if types.is_empty() {
                    Ty::Str
                } else {
                    return Err("the elements of the loop have different types".into());
                };
                (format!("[{}]", parts.join(", ")), ty)
            }
            Arg::Scalar {
                value: Scalar::Template(t),
                ..
            } => {
                let name = value::single_name(t).ok_or_else(|| Self::jinja(t))?;
                match self.var(name, Ty::ListStr, l.line)? {
                    Found::Value(v) => {
                        let node_text = self.value(&v, l.line)?;
                        match node_text {
                            (Value::Expr(e), Ty::ListStr) => (e, Ty::Str),
                            _ => return Err(format!("the loop over {name} is not converted")),
                        }
                    }
                    Found::Bound(b) if b.ty == Ty::ListStr => (b.ident, Ty::Str),
                    _ => return Err(format!("the loop over {name} is not converted")),
                }
            }
            _ => return Err("the loop is not a list".into()),
        };
        let ident = self.fresh("item", l.line, "loop variable");
        self.st.used.remove(&ident);
        self.st.item = Some((
            "item".to_owned(),
            Binding {
                ident: ident.clone(),
                ty,
                fact: false,
            },
        ));
        Ok(format!("{ident} in {source}"))
    }

    /// Puts the keywords of a task on its steps.
    fn finish_steps(
        &mut self,
        node: &Node,
        ops: Vec<Op>,
        inh: &Inherit,
        title: Option<String>,
        each: Option<String>,
        delegate: Option<String>,
    ) -> Result<Vec<Item>, Reason> {
        let line = node.line;
        let mut when = inh.when.clone();
        when.extend(self.tag_conditions(&inh.tags, line));
        if let Some(w) = node.get("when") {
            let c = self.cond(&Arg::of(w), line)?;
            when.push(c);
        }
        let notify = match node.get("notify") {
            Some(n) => self.notify(n)?,
            None => Vec::new(),
        };
        let session = match delegate {
            Some(local) => {
                if inh.elevate == Some(true) {
                    return Err("delegate_to localhost with become is not converted".into());
                }
                Some(local)
            }
            None => self.session(inh, line)?,
        };
        let mut policy = Vec::new();
        if inh.ignore_errors {
            policy.push(Prop::expr("allowFail", "true"));
        }
        let until = node.get("until").map(Arg::of);
        let retries = node.get("retries").map(Arg::of);
        if until.is_some() || retries.is_some() {
            let tries = match &retries {
                Some(r) => match r.scalar() {
                    Some(Scalar::Int(n)) if *n >= 0 => n
                        .checked_add(1)
                        .ok_or("retries is too large to be converted")?,
                    _ => return Err("retries that is not a literal number is not converted".into()),
                },
                None => 4,
            };
            policy.push(Prop::expr("attempts", tries.to_string()));
            let delay = match node.get("delay").map(Arg::of) {
                Some(d) => match d.scalar() {
                    Some(Scalar::Int(n)) if *n >= 0 => *n,
                    _ => return Err("delay that is not a literal number is not converted".into()),
                },
                None => 5,
            };
            policy.push(Prop::expr("delay", format!("{delay}s")));
        } else if node.get("delay").is_some() {
            // Ansible waits only between the tries of retries.
        }
        let register = node
            .get("register")
            .map(|r| r.text().unwrap_or_default().to_owned());
        let alias_of_task = register.as_deref().map(str::to_owned);
        if let Some(u) = &until {
            let c = self.result_cond(u, alias_of_task.as_deref(), line)?;
            let failed = node.get("failed_when");
            if failed.is_some() {
                return Err("until together with failed_when is not converted".into());
            }
            policy.push(Prop::expr("failedWhen", format!("not ({c})")));
        }
        if let Some(f) = node.get("failed_when") {
            let c = self.result_cond(&Arg::of(f), alias_of_task.as_deref(), line)?;
            policy.push(Prop::expr("failedWhen", c));
        }
        let changed_when = match node.get("changed_when") {
            Some(c) => Some(self.result_cond(&Arg::of(c), alias_of_task.as_deref(), line)?),
            None => None,
        };
        let count = ops.len();
        let mut items = Vec::new();
        for (i, op) in ops.into_iter().enumerate() {
            let Op {
                mut step,
                host,
                process,
                env,
            } = op;
            if host {
                step.session.clone_from(&session);
            }
            let mut props = Vec::new();
            if let Some(t) = &title {
                props.push(Prop::expr("title", t.clone()));
            }
            if !when.is_empty() {
                props.push(Prop::expr("when", join_and(&when)));
            }
            if let Some(e) = &each {
                props.push(Prop::expr("each", e.clone()));
            }
            props.append(&mut step.props);
            if env {
                let entries = self.env(&inh.env, node)?;
                if !entries.is_empty() {
                    props.push(Prop {
                        key: "env".into(),
                        value: Value::Block(entries),
                    });
                }
            } else if node.get("environment").is_some() || (host && inh.block_env) {
                return Err(format!(
                    "{} takes no environment: configure it on the machine, or run the program with exec and env",
                    step.head
                ));
            }
            let mut policy = policy.clone();
            if host || process {
                if let Some(c) = &changed_when {
                    policy.push(Prop::expr("changedWhen", c.clone()));
                } else if process && (!notify.is_empty() || register.is_some()) {
                    // command and shell always change something in Ansible.
                    policy.push(Prop::expr("changedWhen", "true"));
                }
            } else if changed_when.is_some() || !policy.is_empty() {
                return Err(format!("the policies of {} are not converted", step.head));
            }
            if !policy.is_empty() {
                props.push(Prop {
                    key: "policy".into(),
                    value: Value::Block(policy),
                });
            }
            if !notify.is_empty() {
                // changed is null after an upgrade, which notifies nothing.
                let latest = Prop::expr("state", source::string("latest"));
                if step.head == "package" && props.contains(&latest) {
                    return Err("state: latest with notify is not converted: package cannot tell whether it upgraded something, and then notifies nothing; package.upgrade can tell".into());
                }
                if !host {
                    return Err(format!("{} cannot notify a handler", step.head));
                }
                let list = if notify.len() == 1 {
                    notify[0].clone()
                } else {
                    format!("[{}]", notify.join(", "))
                };
                props.push(Prop::expr("notify", list));
            }
            step.props = props;
            if i + 1 == count
                && let Some(name) = &register
            {
                let alias = self.fresh(name, line, "result");
                self.bind(name, alias.clone(), Ty::Result, true);
                step.alias = Some(alias);
            }
            items.push(Item::Step(step));
        }
        Ok(items)
    }

    /// A condition after a try: the register name of the task is `result`.
    fn result_cond(
        &mut self,
        a: &Arg,
        register: Option<&str>,
        line: usize,
    ) -> Result<String, Reason> {
        if let (Some(r), Some(Scalar::Str(s))) = (register, a.scalar())
            && s.trim() == r
        {
            return Err(format!("the condition {s:?} is not converted yet"));
        }
        self.cond(a, line)
    }

    fn env(&mut self, entries: &[(String, Arg)], node: &Node) -> Result<Vec<Prop>, Reason> {
        let mut out: Vec<Prop> = Vec::new();
        for (k, v) in entries {
            let value = self.string(v, node.line)?;
            let key = source::string(k);
            out.retain(|p| p.key != key);
            out.push(Prop::expr(&key, value));
        }
        Ok(out)
    }

    /// The session of the steps of `inh` on a host: `sudo`, a declared
    /// `sudo` session for another user, or none.
    fn session(&mut self, inh: &Inherit, line: usize) -> Result<Option<String>, Reason> {
        if inh.elevate != Some(true) {
            return Ok(None);
        }
        let user = match &inh.as_user {
            None => return Ok(Some("sudo".into())),
            Some(u) => u
                .literal_text()
                .ok_or("a become_user that is not literal is not converted")?,
        };
        if user == "root" {
            return Ok(Some("sudo".into()));
        }
        if let Some((name, _)) = self.st.file.sessions.iter().find(|(_, u)| u == user) {
            return Ok(Some(name.clone()));
        }
        let name = self.fresh(&format!("become_{user}"), line, "session");
        self.st.file.sessions.push((name.clone(), user.to_owned()));
        Ok(Some(name))
    }

    fn tag_conditions(&mut self, tags: &[String], line: usize) -> Vec<String> {
        let mut out = Vec::new();
        for tag in tags {
            if let Some(ident) = self.st.tags.get(tag) {
                out.push(ident.clone());
                continue;
            }
            let ident = self.fresh(&format!("tag_{tag}"), line, "parameter of the tag");
            self.st.file.params.push(Param {
                doc: vec![format!(
                    "Runs the tasks with the tag {tag}. --{}=false skips them.",
                    ident.replace('_', "-")
                )],
                name: ident.clone(),
                ty: "bool".into(),
                default: Some("true".into()),
                secret: false,
            });
            self.st.tags.insert(tag.clone(), ident.clone());
            out.push(ident);
        }
        out
    }

    fn notify(&mut self, n: &Node) -> Result<Vec<String>, Reason> {
        let names: Vec<String> = match Arg::of(n) {
            Arg::List(items) => items
                .iter()
                .map(|i| {
                    i.literal_text()
                        .map(str::to_owned)
                        .ok_or("a notify is not literal")
                })
                .collect::<Result<_, _>>()?,
            a => vec![
                a.literal_text()
                    .ok_or("a notify is not literal")?
                    .to_owned(),
            ],
        };
        let mut out = Vec::new();
        for name in names {
            // Of several handlers with one name, the last one counts.
            let named = self.handlers.iter().rposition(|(n, _, _)| *n == name);
            let found: Vec<String> = self
                .handlers
                .iter()
                .enumerate()
                .filter(|(i, (_, listen, _))| Some(*i) == named || listen.contains(&name))
                .map(|(_, (_, _, ident))| ident.clone())
                .collect();
            if found.is_empty() {
                return Err(format!("no handler of the play has the name {name:?}"));
            }
            for f in found {
                if !out.contains(&f) {
                    out.push(f);
                }
            }
        }
        Ok(out)
    }

    fn set_fact(
        &mut self,
        node: &Node,
        entries: Vec<(String, Arg)>,
        inh: &Inherit,
        looped: bool,
    ) -> Result<Vec<Item>, Reason> {
        if looped || node.get("when").is_some() || !inh.when.is_empty() || !inh.tags.is_empty() {
            return Err(
                "set_fact with a condition, a tag or a loop is not converted: write the \
                        value as an expression with if and else"
                    .into(),
            );
        }
        for key in [
            "register",
            "notify",
            "failed_when",
            "changed_when",
            "until",
            "retries",
        ] {
            if node.get(key).is_some() {
                return Err(format!("set_fact with {key} is not converted"));
            }
        }
        let mut out = Vec::new();
        let mut converted = Vec::new();
        for (k, v) in &entries {
            if !value::is_name(k) {
                return Err(format!("{k:?} is not a name of a variable"));
            }
            not_read("set_fact sets", k, &inh.reads)?;
            let (value, ty) = self.value(v, node.line)?;
            converted.push((k.clone(), value, ty));
        }
        for (k, value, ty) in converted {
            let ident = self.fresh(&k, node.line, "variable");
            self.bind(&k, ident.clone(), ty, true);
            out.push((ident, value));
        }
        let comments = node
            .get("name")
            .and_then(Node::text)
            .map(|n| vec![n.to_owned()])
            .unwrap_or_default();
        Ok(vec![Item::Values(comments, out)])
    }

    fn block(&mut self, node: &Node, end: usize, inh: &Inherit) -> Result<Vec<Item>, Reason> {
        const BLOCK_KEYS: [&str; 13] = [
            "block",
            "rescue",
            "always",
            "name",
            "when",
            "become",
            "become_user",
            "become_method",
            "ignore_errors",
            "tags",
            "vars",
            "environment",
            "notify",
        ];
        for (k, _) in node.entries().unwrap_or_default() {
            let key = k.text().unwrap_or_default();
            if !BLOCK_KEYS.contains(&key) || key == "notify" {
                return Err(keyword_reason(key));
            }
        }
        let mut inner = inh.clone();
        if let Some(v) = node.get("vars") {
            inner.vars.extend(own_vars(v, &inner.reads)?);
        }
        self.st.vars = inner.vars.clone();
        self.keywords(node, &mut inner)?;
        if let Some(w) = node.get("when") {
            let c = self.cond(&Arg::of(w), node.line)?;
            inner.when.push(c);
            let mut words = Vec::new();
            condition_words(&Arg::of(w), &mut words);
            inner.reads.extend(self.reached(words));
        }
        let name = node.get("name").and_then(Node::text).map(str::to_owned);
        let rescue = node.get("rescue");
        let always = node.get("always");
        let block_end = list_end(node, "block", end);
        if rescue.is_none() && always.is_none() {
            let mut out = Vec::new();
            if let Some(n) = name {
                out.push(Item::Comment(vec![n]));
            }
            out.extend(self.tasks(node.get("block"), block_end, &inner));
            return Ok(out);
        }
        let mut group = Group {
            title: source::string(
                &name.unwrap_or_else(|| format!("Block at {}:{}", self.path, node.line)),
            ),
            ..Group::default()
        };
        let mut when = inner.when.clone();
        when.extend(self.tag_conditions(&inner.tags, node.line));
        if !when.is_empty() {
            group.props.push(Prop::expr("when", join_and(&when)));
        }
        if rescue.is_some() {
            group.props.push(Prop {
                key: "policy".into(),
                value: Value::Block(vec![Prop::expr("allowFail", "true")]),
            });
        }
        inner.when.clear();
        inner.tags.clear();
        // The steps, on failure and always are sequences of their own: a name
        // that one of them sets is hidden from the others and after the group.
        let rescue_end = list_end(node, "rescue", end);
        for (part, list, part_end) in [
            (0, node.get("block"), block_end),
            (1, rescue, rescue_end),
            (2, always, list_end(node, "always", end)),
        ] {
            self.st.scopes.push(HashMap::new());
            let items = self.tasks(list, part_end, &inner);
            match part {
                0 => group.steps = items,
                1 => group.on_failure = items,
                _ => group.always = items,
            }
            let scope = self.st.scopes.pop().unwrap_or_default();
            for name in scope.into_keys() {
                self.st.hidden.insert(name, node.line);
            }
        }
        if group.steps.is_empty() {
            return Err("the block has no tasks".into());
        }
        Ok(vec![Item::Group(group)])
    }

    /// Converts the play `node` into a file.
    pub fn play(&mut self, node: &Node, end: usize) -> Option<File> {
        let entries = node.entries()?;
        if let Some(p) = node.get("import_playbook").or(node.get("include")) {
            self.report(
                node.line,
                format!(
                    "import_playbook {} is not converted yet: convert that playbook too",
                    p.text().unwrap_or_default()
                ),
            );
            return None;
        }
        const PLAY_KEYS: [&str; 15] = [
            "name",
            "hosts",
            "become",
            "become_user",
            "become_method",
            "vars",
            "tasks",
            "pre_tasks",
            "post_tasks",
            "handlers",
            "tags",
            "environment",
            "gather_facts",
            "ignore_errors",
            "connection",
        ];
        const CONNECTION_KEYS: [&str; 6] = [
            "remote_user",
            "port",
            "gather_subset",
            "gather_timeout",
            "fact_path",
            "debugger",
        ];
        let mut file = File::default();
        let name = node.get("name").and_then(Node::text);
        file.doc
            .push(name.map_or_else(|| format!("A play of {}", self.path), str::to_owned));
        file.doc.push(String::new());
        let mut about = format!("Converted from {}:{}.", self.path, node.line);
        if let Some(hosts) = node.get("hosts") {
            let hosts = match Arg::of(hosts) {
                Arg::List(items) => items
                    .iter()
                    .filter_map(|i| i.literal_text().map(str::to_owned))
                    .collect::<Vec<_>>()
                    .join(", "),
                a => a.literal_text().unwrap_or_default().to_owned(),
            };
            about.push_str(&format!(" Ansible ran the play on the hosts {hosts}."));
        }
        file.doc.push(about);
        let mut first = Vec::new();
        for (k, v) in entries {
            let key = k.text().unwrap_or_default();
            if PLAY_KEYS.contains(&key) {
                continue;
            }
            if key == "strategy" {
                // Only the order of the hosts changes; every step still runs.
                self.report(k.line, keyword_reason(key));
                continue;
            }
            if CONNECTION_KEYS.contains(&key) {
                self.report(
                    k.line,
                    format!("{key} is not converted: the inventory and the sessions say how to reach a host"),
                );
                continue;
            }
            let reason = keyword_reason(key);
            first.push(self.not_converted(k, (v.line + 1).max(k.line + 1), reason));
        }
        if let Some(c) = node.get("connection").map(Arg::of) {
            match c.literal_text() {
                Some("local") => self.note(
                    node.line,
                    "connection local: run the scenario with runcil run on the machine itself"
                        .into(),
                ),
                Some("ssh" | "smart" | "paramiko") => {}
                _ => self.report(
                    node.line,
                    "the connection of the play is not converted".into(),
                ),
            }
        }
        let mut inh = Inherit::default();
        let mut values = Vec::new();
        let before = self.st.clone();
        if let Err(reason) = self.keywords(node, &mut inh) {
            self.st = before;
            first.push(self.not_converted(node, node.line + 1, reason));
            inh = Inherit::default();
        }
        inh.block_env = false;
        if let Some(v) = node.get("ignore_errors").map(Arg::of)
            && v.scalar() == Some(&Scalar::Bool(true))
        {
            inh.ignore_errors = true;
        }
        if let Some(vars) = node.get("vars") {
            values = self.play_vars(vars);
        }
        if node.get("environment").is_some() {
            self.note(
                node.line,
                "the environment of the play is given to exec and sh only".into(),
            );
        }
        // Handlers are named before the tasks, which notify them.
        let handler_nodes: Vec<Node> = node
            .get("handlers")
            .and_then(Node::items)
            .map(<[Node]>::to_vec)
            .unwrap_or_default();
        for h in &handler_nodes {
            let name = h.get("name").and_then(Node::text).map(str::to_owned);
            let listen: Vec<String> = h
                .get("listen")
                .map(|l| tags_of(l).unwrap_or_default())
                .unwrap_or_default();
            let label = name
                .clone()
                .or_else(|| listen.first().cloned())
                .unwrap_or_else(|| "handler".into());
            let ident = self.handler_ident(&label);
            self.handlers
                .push((name.unwrap_or_default(), listen, ident));
        }
        let mut steps = first;
        if !values.is_empty() {
            steps.push(Item::Values(Vec::new(), values));
        }
        let sections = ["pre_tasks", "roles", "tasks", "post_tasks"];
        for (i, key) in sections.iter().enumerate() {
            let next = sections[i + 1..]
                .iter()
                .filter_map(|k| node.get(k).map(|n| n.line))
                .chain(node.get("handlers").map(|n| n.line))
                .filter(|&l| l > node.get(key).map_or(0, |n| n.line))
                .min()
                .unwrap_or(end);
            if *key == "roles" {
                if let Some(r) = node.get("roles") {
                    let (k, _) = entries
                        .iter()
                        .find(|(k, _)| k.text() == Some("roles"))
                        .expect("the key roles");
                    steps.push(self.not_converted(
                        k,
                        next.max(r.line + 1),
                        keyword_reason("roles"),
                    ));
                }
                continue;
            }
            // Ansible runs the notified handlers at the end of each section,
            // the scenario once at its end.
            let later = sections[i + 1..].iter().any(|k| {
                node.get(k)
                    .and_then(Node::items)
                    .is_some_and(|l| !l.is_empty())
            });
            if later
                && node.get("handlers").is_some()
                && node.get(key).is_some_and(notifies)
                && let Some((k, _)) = entries.iter().find(|(k, _)| k.text() == Some(key))
            {
                self.report(
                    k.line,
                    format!(
                        "Ansible runs the notified handlers at the end of {key}, and the scenario only at its end: \
                         the steps after {key} run before the handlers"
                    ),
                );
            }
            let list = self.tasks(node.get(key), next, &inh);
            steps.extend(list);
        }
        if !self.st.tags.is_empty() {
            let mut idents: Vec<&String> = self.st.tags.values().collect();
            idents.sort();
            let list = idents
                .iter()
                .map(|i| i.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let option = idents[0].replace('_', "-");
            self.note(
                node.line,
                format!(
                    "the tags became the parameters {list}: --{option}=false skips the tasks of \
                     a tag, and a task with two tags runs only if both are true; nothing \
                     corresponds to --tags of Ansible, which runs only the tasks of the tags \
                     that it names"
                ),
            );
        }
        let mut handlers = Vec::new();
        // The handlers end where the next key of the play starts.
        let handlers_line = node.get("handlers").map_or(0, |n| n.line);
        let handlers_end = entries
            .iter()
            .map(|(k, _)| k.line)
            .filter(|&l| l > handlers_line)
            .min()
            .unwrap_or(end);
        for (i, h) in handler_nodes.iter().enumerate() {
            let next = handler_nodes.get(i + 1).map_or(handlers_end, |n| n.line);
            let ident = self.handlers[i].2.clone();
            let before = self.st.clone();
            // listen names the handler; it is no keyword of the task.
            let mut task = h.clone();
            if let crate::yaml::Kind::Map(list) = &mut task.kind {
                list.retain(|(k, _)| k.text() != Some("listen"));
            }
            self.st.scopes.push(HashMap::new());
            let body = match self.task(&task, next, &inh) {
                Ok(items) => {
                    let scope = self.st.scopes.pop().unwrap_or_default();
                    for name in scope.into_keys() {
                        self.st.hidden.insert(name, h.line);
                    }
                    items
                }
                Err(reason) => {
                    self.st = before;
                    let item = self.not_converted(h, next, reason);
                    vec![self.guarded(item, h, &inh)]
                }
            };
            handlers.push(Handler {
                comments: Vec::new(),
                name: ident,
                steps: body,
            });
        }
        file.imports = std::mem::take(&mut self.st.file.imports);
        file.params = std::mem::take(&mut self.st.file.params);
        file.resources = std::mem::take(&mut self.st.file.resources);
        file.sessions = std::mem::take(&mut self.st.file.sessions);
        file.handlers = handlers;
        file.steps = steps;
        Some(file)
    }

    fn handler_ident(&mut self, label: &str) -> String {
        let base = ident(&label.to_lowercase());
        let mut candidate = base.clone();
        let mut n = 1;
        while RESERVED.contains(&candidate.as_str())
            || self.handlers.iter().any(|(_, _, i)| *i == candidate)
        {
            n += 1;
            candidate = format!("{base}_{n}");
        }
        candidate
    }

    fn play_vars(&mut self, vars: &Node) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        let Some(entries) = vars.entries() else {
            self.report(vars.line, "the vars of the play are not a mapping".into());
            return out;
        };
        let mut waiting = Vec::new();
        for (k, v) in entries {
            let name = k.text().unwrap_or_default().to_owned();
            if !value::is_name(&name) {
                self.report(k.line, format!("{name:?} is not a name of a variable"));
                continue;
            }
            let arg = Arg::of(v);
            if arg.scalar() == Some(&Scalar::Vault) {
                let ident = self.fresh(&name, k.line, "variable");
                self.report(
                    k.line,
                    format!("the value of {name} is under !vault and is not converted: give it as the secret {ident}"),
                );
                self.st.file.params.push(Param {
                    doc: Vec::new(),
                    name: ident.clone(),
                    ty: "string".into(),
                    default: None,
                    secret: true,
                });
                self.bind(&name, ident, Ty::Str, false);
                continue;
            }
            waiting.push((k.line, name, arg));
        }
        // A value can read a variable that the play declares later: it waits
        // until that one is converted. What still waits at the end reads in a
        // cycle and is converted as it is.
        self.st.pending = waiting.iter().map(|(_, n, _)| n.clone()).collect();
        loop {
            let mut progress = false;
            let mut rest = Vec::new();
            for (line, name, arg) in waiting {
                if self.play_var(line, &name, &arg, &mut out, false) {
                    progress = true;
                } else {
                    rest.push((line, name, arg));
                }
            }
            waiting = rest;
            if !progress || waiting.is_empty() {
                break;
            }
        }
        self.st.pending.clear();
        for (line, name, arg) in waiting {
            self.play_var(line, &name, &arg, &mut out, true);
        }
        out
    }

    /// Converts one variable of the play. Unless `last`, a value that reads a
    /// variable that waits is left for later, and the result is `false`.
    fn play_var(
        &mut self,
        line: usize,
        name: &str,
        arg: &Arg,
        out: &mut Vec<(String, Value)>,
        last: bool,
    ) -> bool {
        let before = self.st.clone();
        match self.value(arg, line) {
            Ok((value, ty)) => {
                self.st.pending.remove(name);
                let ident = self.fresh(name, line, "variable");
                if ty == Ty::Str
                    && let Ok(pieces) = self.pieces(arg, line)
                {
                    let text = self.shown(&pieces);
                    if !text.contains('\u{2026}') {
                        self.st.literals.insert(ident.clone(), text);
                    }
                }
                let reads: Vec<(String, String)> = names_read(arg)
                    .into_iter()
                    .filter_map(|n| match self.lookup(&n)? {
                        Found::Bound(b) => Some((n, b.ident)),
                        _ => None,
                    })
                    .collect();
                if !reads.is_empty() {
                    let value = arg.clone();
                    self.st.lazy.insert(ident.clone(), Lazy { value, reads });
                }
                self.bind(name, ident.clone(), ty, false);
                out.push((ident, value));
                true
            }
            Err(reason) if reason == WAIT && !last => {
                self.st = before;
                false
            }
            Err(reason) => {
                self.st = before;
                self.st.pending.remove(name);
                let ident = self.fresh(name, line, "variable");
                self.report(
                    line,
                    format!("the value of {name} is not converted ({reason}): give it as the parameter {ident}"),
                );
                self.st.file.params.push(Param {
                    doc: Vec::new(),
                    name: ident.clone(),
                    ty: "string".into(),
                    default: None,
                    secret: false,
                });
                self.bind(name, ident, Ty::Str, false);
                true
            }
        }
    }

    /// Declares the import of a standard package and gives its alias, which
    /// no other name of the file has.
    pub fn import(&mut self, package: &str) -> String {
        if let Some((_, alias)) = self.st.file.imports.iter().find(|(p, _)| p == package) {
            return alias.clone();
        }
        let base = package.trim_start_matches("std/");
        let mut alias = base.to_owned();
        let mut n = 1;
        while self.st.used.contains(&alias) || RESERVED.contains(&alias.as_str()) {
            n += 1;
            alias = format!("{base}_{n}");
        }
        self.st.used.insert(alias.clone());
        self.st
            .file
            .imports
            .push((package.to_owned(), alias.clone()));
        alias
    }

    /// The resource for the file `src` of a playbook: the name in
    /// `resources`, after the file was read from `files/` or the directory
    /// of the playbook.
    pub fn resource(&mut self, src: &str) -> Result<String, Reason> {
        let rel = Path::new(src);
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            || src.ends_with('/')
        {
            return Err(format!("the source {src} is not a file below the playbook"));
        }
        let found = [self.dir.join("files").join(rel), self.dir.join(rel)]
            .into_iter()
            .find(|p| p.is_file())
            .ok_or_else(|| format!("the file {src} is not in files/ next to the playbook"))?;
        let bytes =
            std::fs::read(&found).map_err(|e| format!("the file {src} cannot be read: {e}"))?;
        let out = PathBuf::from("files").join(rel);
        let path = format!("./{}", out.to_string_lossy().replace('\\', "/"));
        if let Some((name, _, _)) = self.st.file.resources.iter().find(|(_, _, p)| *p == path) {
            return Ok(format!("resources.{name}"));
        }
        let kind = if std::str::from_utf8(&bytes).is_ok() {
            "text"
        } else {
            "bytes"
        };
        let stem = rel
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let base = ident(&stem);
        let mut name = base.clone();
        let mut n = 1;
        while self.st.file.resources.iter().any(|(r, _, _)| *r == name) {
            n += 1;
            name = format!("{base}_{n}");
        }
        self.st
            .file
            .resources
            .push((name.clone(), kind.into(), path));
        if !self.st.resources.iter().any(|(p, _)| *p == out) {
            self.st.resources.push((out, bytes));
        }
        Ok(format!("resources.{name}"))
    }
}

/// Whether a task of the list, or of a block in it, notifies a handler.
fn notifies(list: &Node) -> bool {
    list.items().unwrap_or_default().iter().any(|task| {
        task.get("notify").is_some()
            || ["block", "rescue", "always"]
                .iter()
                .any(|k| task.get(k).is_some_and(notifies))
    })
}

/// Where the list under `key` of a block ends: at the next key of the block,
/// or at `end`.
fn list_end(node: &Node, key: &str, end: usize) -> usize {
    let entries = node.entries().unwrap_or_default();
    let Some(at) = entries
        .iter()
        .find(|(k, _)| k.text() == Some(key))
        .map(|(k, _)| k.line)
    else {
        return end;
    };
    entries
        .iter()
        .map(|(k, _)| k.line)
        .filter(|l| *l > at)
        .min()
        .unwrap_or(end)
}

/// The parts of a value that is a template of names.
fn template_parts(a: &Arg) -> Option<Vec<value::Part>> {
    match a.scalar() {
        Some(Scalar::Template(t)) => value::parts(t),
        _ => None,
    }
}

/// Why the text of a path or of a word of a command is not converted: Ansible
/// puts a home directory in for `~` at its start, and the value of a variable
/// of the environment for `$NAME`.
fn expanded(text: &str) -> Option<String> {
    if text.starts_with('~') {
        return Some(
            "Ansible puts a home directory in the place of ~; write that directory, or read it with facts.user"
                .into(),
        );
    }
    let name = text.split('$').skip(1).find_map(|rest| {
        let name = match rest.strip_prefix('{') {
            Some(braced) => braced.split_once('}')?.0,
            None => {
                let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                &rest[..end.unwrap_or(rest.len())]
            }
        };
        value::is_name(name).then_some(name)
    })?;
    Some(format!(
        "Ansible puts the variable {name} of the environment in the place of ${name}; write its value"
    ))
}

/// An error if a task sets a variable that the condition of an enclosing
/// block reads. Ansible evaluates that condition again for every task, and
/// the scenario evaluates it once, for the block.
fn not_read(what: &str, name: &str, reads: &[String]) -> Result<(), Reason> {
    if !reads.iter().any(|r| r == name) {
        return Ok(());
    }
    Err(format!(
        "{what} {name}, which the condition of an enclosing block reads: write the condition on the tasks"
    ))
}

/// The vars of a task or a block, none of which the condition of an enclosing
/// block reads.
fn own_vars(node: &Node, reads: &[String]) -> Result<Vec<(String, Arg)>, Reason> {
    let vars = vars_of(node)?;
    for (name, _) in &vars {
        not_read("the vars set", name, reads)?;
    }
    Ok(vars)
}

/// The words of the conditions in `a` that can be names of variables.
fn condition_words(a: &Arg, out: &mut Vec<String>) {
    match a {
        Arg::Scalar { raw, .. } => names_in(raw, out),
        Arg::List(items) => items.iter().for_each(|i| condition_words(i, out)),
        Arg::Map(_) => {}
    }
}

/// The names that the templates in `a` read, and other words in them.
fn names_read(a: &Arg) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![a];
    while let Some(a) = todo.pop() {
        match a {
            Arg::Scalar {
                value: Scalar::Template(t),
                ..
            } => names_in(t, &mut out),
            Arg::Scalar { .. } => {}
            Arg::List(items) => todo.extend(items),
            Arg::Map(entries) => todo.extend(entries.iter().map(|(_, v)| v)),
        }
    }
    out
}

/// The words of `text` that can be names.
fn names_in(text: &str, out: &mut Vec<String>) {
    let words = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    out.extend(words.filter(|w| value::is_name(w)).map(str::to_owned));
}

fn vars_of(node: &Node) -> Result<Vec<(String, Arg)>, Reason> {
    match Arg::of(node) {
        Arg::Map(entries) => Ok(entries),
        _ => Err("vars is not a mapping".into()),
    }
}

/// The tags of a task, a block or a play.
fn tags_of(node: &Node) -> Result<Vec<String>, Reason> {
    match Arg::of(node) {
        Arg::List(items) => items
            .iter()
            .map(|i| {
                i.literal_text()
                    .map(str::to_owned)
                    .ok_or_else(|| "a tag is not literal".to_owned())
            })
            .collect(),
        a => {
            let text = a.literal_text().ok_or("a tag is not literal")?;
            Ok(text
                .split(',')
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .collect())
        }
    }
}

fn inline(v: Value) -> String {
    match v {
        Value::Expr(e) => e,
        Value::Text(t) => source::string(&t),
        Value::Block(_) => String::new(),
    }
}

fn join_and(parts: &[String]) -> String {
    if parts.is_empty() {
        return "true".into();
    }
    if parts.len() == 1 {
        return parts[0].clone();
    }
    parts
        .iter()
        .map(|p| {
            if p.contains(' ') {
                format!("({p})")
            } else {
                p.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" and ")
}
