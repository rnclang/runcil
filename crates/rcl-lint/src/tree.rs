//! The rules that need the syntax alone (language.md, section 40.7): they
//! read the tree of a selected file.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use rcl_check::Notes;
use rcl_contract::manifest;
use rcl_contract::{Contract, Operation};
use rcl_diag::{Code, Source, Span};
use rcl_syntax::ast::{
    ArgValue, Binding, Decl, Defaults, Expr, Fields, File, Group, GroupPart, Handler, Ident,
    Invoke, Item, Key, MatchStep, ParamEntry, Property, TemplatePart,
};

use crate::visit::{Part, each, roots};
use crate::words::{self, Word};
use crate::{Finding, Unit};

/// A selected file, or the block of an operation that it declares, as the
/// rules of the syntax read it. A block sees no value, session or `defaults`
/// of its file (language.md, section 13.17), so it is a tree of its own.
pub(crate) struct Tree<'a> {
    pub file: &'a File,
    pub source: &'a Source,
    /// The contracts that name the operations. Only the rules that need
    /// the check read them.
    pub contracts: &'a [Contract],
    /// What the check found out, if it passed.
    pub notes: Option<&'a Notes>,
    /// The aliases of the imports of local modules, each with the path of
    /// the import, and the operations that the file declares, without one.
    /// `defaults` does not reach their invocations.
    modules: HashMap<&'a str, Option<String>>,
    /// The primary parameters of these modules, by their aliases.
    primaries: HashMap<&'a str, &'a str>,
    /// The primary parameters of the operations that these modules declare,
    /// by the alias and the name.
    exported: HashMap<(&'a str, &'a str), &'a str>,
    /// Imported package aliases. Only standard packages have a standard name.
    packages: HashMap<&'a str, Option<String>>,
    /// The aliases of the imports of the prelude (section 28.8).
    prelude: HashSet<&'a str>,
    /// The record types that the file declares, which its operations see.
    pub types: HashSet<&'a str>,
    /// The sessions that a head can start with, each with the group that
    /// declares it, or `None` for one of the whole file.
    sessions: Vec<(&'a str, Option<Span>)>,
    /// The blocks of the operations that the file declares.
    pub operations: Vec<Tree<'a>>,
}

/// A construct that the walk over the steps of a file visits.
#[derive(Clone, Copy)]
pub(crate) enum Node<'a> {
    Invoke(&'a Invoke),
    Group(&'a Group),
    Match(&'a MatchStep),
    Binding(&'a Binding),
    Handler(&'a Handler),
}

impl<'a> Tree<'a> {
    pub(crate) fn new(unit: &Unit<'a>) -> Self {
        let file = &unit.parsed.file;
        let mut modules = HashMap::new();
        let mut primaries = unit.primaries.clone();
        let mut bodies = Vec::new();
        let mut packages = HashMap::new();
        let mut prelude = HashSet::new();
        let mut types = HashSet::new();
        for decl in &file.declarations {
            match decl {
                Decl::Import(import) => {
                    let path = import.path.literal();
                    if path.as_deref() == Some("std/prelude") {
                        prelude.insert(import.alias.name.as_str());
                    } else if path.as_ref().is_some_and(|p| p.starts_with('.')) {
                        modules.insert(import.alias.name.as_str(), path);
                    } else {
                        let name = path.and_then(|p| p.strip_prefix("std/").map(str::to_owned));
                        packages.insert(import.alias.name.as_str(), name);
                    }
                }
                Decl::Operation(operation) => {
                    let name = operation.name.name.as_str();
                    modules.insert(name, None);
                    if let Some(primary) = operation.body.params().find(|p| p.primary.is_some()) {
                        primaries.insert(name, primary.name.name.as_str());
                    }
                    bodies.push(&operation.body);
                }
                Decl::Record(record) => {
                    types.insert(record.name.name.as_str());
                }
                _ => {}
            }
        }
        let tree = |file: &'a File| {
            Self {
                file,
                source: &unit.parsed.source,
                contracts: unit.contracts,
                notes: unit.notes,
                modules: modules.clone(),
                primaries: primaries.clone(),
                exported: unit.exported.clone(),
                packages: packages.clone(),
                prelude: prelude.clone(),
                types: types.clone(),
                sessions: Vec::new(),
                operations: Vec::new(),
            }
            .with_sessions()
        };
        Self {
            operations: bodies.into_iter().map(tree).collect(),
            ..tree(file)
        }
    }

    /// Adds the sessions that a head in the file or in the block can start
    /// with.
    fn with_sessions(mut self) -> Self {
        let mut sessions = vec![("local", None), ("target", None)];
        for decl in &self.file.declarations {
            match decl {
                Decl::Session(session) => sessions.push((session.name.name.as_str(), None)),
                Decl::Sessions(_, list) => {
                    sessions.extend(list.iter().map(|s| (s.name.name.as_str(), None)));
                }
                _ => {}
            }
        }
        // An alias of the file comes before the session of the prelude
        // (section 25.12).
        if !self.modules.contains_key("sudo") && !self.prelude.contains("sudo") {
            sessions.push(("sudo", None));
        }
        self.sessions = sessions;
        let mut groups = Vec::new();
        self.walk(&mut |node, _| {
            if let Node::Group(group) = node {
                groups.push(group);
            }
        });
        for group in groups {
            for part in &group.parts {
                if let GroupPart::Sessions(_, list) = part {
                    let names = list
                        .iter()
                        .map(|s| (s.name.name.as_str(), Some(group.span)));
                    self.sessions.extend(names);
                }
            }
        }
        self
    }

    /// The tree of the file and those of its operations.
    pub(crate) fn all(&self) -> impl Iterator<Item = &Tree<'a>> {
        std::iter::once(self).chain(&self.operations)
    }

    /// A finding of `code` at `at`, about the owner that starts at `owner`.
    pub(crate) fn finding(
        &self,
        code: Code,
        at: u32,
        message: String,
        owner: Option<u32>,
        property: Option<&str>,
    ) -> Finding {
        Finding {
            rule: code.rule().expect("an advice code names its rule").into(),
            at: self.source.position(at),
            message,
            owner,
            property: property.map(str::to_owned),
            fix: None,
        }
    }

    /// Visits every step, binding and handler of the file, at any depth,
    /// with the `defaults` of its scope from the outside in. The blocks of
    /// declared operations are trees of their own.
    pub(crate) fn walk(&self, visit: &mut dyn FnMut(Node<'a>, &[&'a Defaults])) {
        let mut scope: Vec<&'a Defaults> = self
            .file
            .declarations
            .iter()
            .filter_map(|decl| match decl {
                Decl::Defaults(defaults) => Some(defaults),
                _ => None,
            })
            .collect();
        for decl in &self.file.declarations {
            if let Decl::Handler(handler) = decl {
                visit(Node::Handler(handler), &scope);
                walk_items(&handler.body.items, &mut scope, visit);
            }
        }
        walk_items(&self.file.items, &mut scope, visit);
    }

    /// Whether a head can start with the session `name` at `at`.
    pub(crate) fn session(&self, name: &str, at: u32) -> bool {
        self.sessions.iter().any(|(session, group)| {
            *session == name && group.is_none_or(|span| (span.start..span.end).contains(&at))
        })
    }

    /// The head of an invocation without a session before it.
    pub(crate) fn head<'i>(&self, invoke: &'i Invoke) -> &'i [Ident] {
        let head = invoke.operation_head();
        match head {
            [session, rest @ ..]
                if !rest.is_empty() && self.session(&session.name, session.span.start) =>
            {
                rest
            }
            _ => head,
        }
    }

    /// The name of an operation in the parts of a head without a session.
    /// The alias of the prelude is no part of it.
    fn name(&self, head: &[Ident]) -> String {
        let head = match head {
            [alias, rest @ ..]
                if !rest.is_empty() && self.prelude.contains(alias.name.as_str()) =>
            {
                rest
            }
            _ => head,
        };
        let parts: Vec<&str> = head.iter().map(|id| id.name.as_str()).collect();
        parts.join(".")
    }

    /// The operation that an invocation names, without a session and
    /// without the alias of the prelude before it: `exec`, `exec.read`,
    /// `apt.repository`. Empty for the invocation of a module, whose alias
    /// can hide the name of an operation.
    pub(crate) fn operation(&self, invoke: &Invoke) -> String {
        if self.module(invoke) {
            return String::new();
        }
        self.name(self.head(invoke))
    }

    /// Whether an invocation invokes a local module or an operation that the
    /// file or such a module declares, also through a session.
    fn module(&self, invoke: &Invoke) -> bool {
        self.head(invoke)
            .first()
            .is_some_and(|id| self.modules.contains_key(id.name.as_str()))
    }

    /// The path in the import of the local module that an invocation
    /// invokes, such as `./key.rcl`.
    pub(crate) fn imported(&self, invoke: &Invoke) -> Option<String> {
        let alias = self.head(invoke).first()?.name.as_str();
        self.modules.get(alias)?.clone()
    }

    /// The operation of the contracts that an invocation names, as the
    /// check resolves it: `exec.read` is `exec` (short form S12). `None`
    /// for a module.
    pub(crate) fn contracted(&self, invoke: &Invoke) -> Option<&'a Operation> {
        if self.module(invoke) {
            return None;
        }
        let name = self.operation(invoke);
        let find = |name: &str| self.contracts.iter().find_map(|c| c.operation(name));
        find(&name).or_else(|| (name == "exec.read").then(|| find("exec")).flatten())
    }

    /// The name of the parameter that the primary argument of an invocation
    /// binds.
    pub(crate) fn primary(&self, invoke: &Invoke) -> Option<&str> {
        let head = self.head(invoke);
        if self.module(invoke) {
            let first = head.first()?.name.as_str();
            return match head.get(1) {
                // An operation that the imported module declares.
                Some(name) => self.exported.get(&(first, name.name.as_str())).copied(),
                None => self.primaries.get(first).copied(),
            };
        }
        if let Some(op) = self.contracted(invoke) {
            return op.primary.as_deref();
        }
        self.standard(invoke)?.primary.as_deref()
    }

    /// The operation of the prelude or of a standard package that an
    /// invocation names, if it is a module (section 13.16).
    pub(crate) fn standard(&self, invoke: &Invoke) -> Option<&'static Standard> {
        if self.module(invoke) || self.contracted(invoke).is_some() {
            return None;
        }
        STD.get(&self.standard_name(self.head(invoke))?)
    }

    /// The qualified name in the standard library, also for a head in
    /// `defaults for`, where the first part can never be a session.
    pub(crate) fn standard_name(&self, head: &[Ident]) -> Option<String> {
        let alias = head.first()?.name.as_str();
        if self.modules.contains_key(alias) {
            return None;
        }
        if let Some(package) = self.packages.get(alias) {
            let package = package.as_deref()?;
            let op = head[1..]
                .iter()
                .map(|id| id.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            return Some(format!("{package}/{op}"));
        }
        Some(format!("prelude/{}", self.name(head)))
    }

    /// The value that the `defaults` of `scope` give an invocation for the
    /// canonical path `path`, the inner one first. `defaults` reaches no
    /// invocation of a local module.
    pub(crate) fn defaulted(
        &self,
        invoke: &Invoke,
        scope: &[&'a Defaults],
        path: &str,
    ) -> Option<&'a Expr> {
        if self.module(invoke) {
            return None;
        }
        let operation = self.operation(invoke);
        let name = if operation == "exec.read" {
            "exec"
        } else {
            operation.as_str()
        };
        scope.iter().rev().find_map(|defaults| {
            let named = defaults.operations.is_empty()
                || defaults.operations.iter().any(|op| self.name(op) == name);
            if named {
                value(&defaults.entries, path)
            } else {
                None
            }
        })
    }
}

/// An operation of `std/` that is a module.
pub(crate) struct Standard {
    /// The module, by its path below `std/`, such as `apt/repository.rcl`.
    pub(crate) file: String,
    /// The name of the primary parameter.
    primary: Option<String>,
}

/// The operations of `std/` that are modules, by their packages and names,
/// such as `apt/repository`.
static STD: LazyLock<HashMap<String, Standard>> = LazyLock::new(|| {
    let mut operations = HashMap::new();
    for (package, manifest) in manifest::std() {
        for op in &manifest.operations {
            let file = format!("{package}/{}", op.module);
            let text = manifest::std_file(&file).unwrap_or_default();
            let parsed = rcl_syntax::parse(&op.module, text.as_bytes());
            let primary = parsed.file.params().find(|p| p.primary.is_some());
            let primary = primary.map(|param| param.name.name.clone());
            operations.insert(format!("{package}/{}", op.name), Standard { file, primary });
        }
    }
    operations
});

fn walk_items<'a>(
    items: &'a [Item],
    scope: &mut Vec<&'a Defaults>,
    visit: &mut dyn FnMut(Node<'a>, &[&'a Defaults]),
) {
    for item in items {
        match item {
            Item::Values(values) => {
                for binding in &values.bindings {
                    visit(Node::Binding(binding), scope);
                }
            }
            Item::Invoke(invoke) => {
                visit(Node::Invoke(invoke), scope);
                for property in properties(invoke) {
                    if let Property::Hook { body, .. } = property {
                        walk_items(&body.items, scope, visit);
                    }
                }
            }
            Item::Group(group) => {
                visit(Node::Group(group), scope);
                let outer = scope.len();
                scope.extend(group.parts.iter().filter_map(|part| match part {
                    GroupPart::Defaults(defaults) => Some(defaults),
                    _ => None,
                }));
                for prefix in &group.prefixes {
                    if let Property::Hook { body, .. } = &prefix.property {
                        walk_items(&body.items, scope, visit);
                    }
                }
                for part in &group.parts {
                    match part {
                        GroupPart::Property(property) => {
                            if let Property::Hook { body, .. } = property.as_ref() {
                                walk_items(&body.items, scope, visit);
                            }
                        }
                        GroupPart::Values(values) => {
                            for binding in &values.bindings {
                                visit(Node::Binding(binding), scope);
                            }
                        }
                        GroupPart::Handler(handler) => {
                            visit(Node::Handler(handler), scope);
                            walk_items(&handler.body.items, scope, visit);
                        }
                        GroupPart::Steps(steps) => walk_items(&steps.items, scope, visit),
                        GroupPart::Defaults(_) | GroupPart::Sessions(..) | GroupPart::On(_) => {}
                    }
                }
                scope.truncate(outer);
            }
            Item::Match(step) => {
                visit(Node::Match(step), scope);
                for case in &step.cases {
                    walk_items(&case.items, scope, visit);
                }
            }
        }
    }
}

/// The properties of an invocation as written: its prefix properties, then
/// the properties of its line or block.
pub(crate) fn properties(invoke: &Invoke) -> impl Iterator<Item = &Property> {
    invoke
        .prefixes
        .iter()
        .map(|prefix| &prefix.property)
        .chain(&invoke.props)
}

/// The value of the property with the canonical path `path`, such as
/// `policy.attempts`, in any layout. The name of an argument also finds its
/// entry in `args` (language.md, section 12.9).
pub(crate) fn value<'p>(
    properties: impl IntoIterator<Item = &'p Property>,
    path: &str,
) -> Option<&'p Expr> {
    let (first, rest) = path
        .split_once('.')
        .map_or((path, None), |(a, b)| (a, Some(b)));
    properties.into_iter().find_map(|property| match property {
        Property::Arg { name, value } if name.name == "args" && rest.is_none() => {
            field(value.fields()?, path)
        }
        Property::Fields { name, fields, .. } if name.name == "args" && rest.is_none() => {
            field(fields, path)
        }
        Property::Arg { name, value } if name.name == first => match (value, rest) {
            (ArgValue::Expr(expr), None) => Some(expr),
            (ArgValue::Expr(Expr::Fields(fields)), Some(rest)) => field(fields, rest),
            // `defaults` can have the fields between braces too.
            (value, Some(rest)) => field(value.fields()?, rest),
            (ArgValue::Fields(_), None) => None,
        },
        Property::Fields { name, fields, .. } if name.name == first => field(fields, rest?),
        _ => None,
    })
}

fn field<'p>(fields: &'p Fields, path: &str) -> Option<&'p Expr> {
    let (first, rest) = path
        .split_once('.')
        .map_or((path, None), |(a, b)| (a, Some(b)));
    fields.fields.iter().find_map(|f| {
        let same = match &f.key {
            Key::Name(id) => id.name == first,
            Key::Str(s) => s.literal().as_deref() == Some(first),
        };
        match (&f.value, rest) {
            _ if !same => None,
            (value, None) => Some(value),
            (Expr::Fields(fields), Some(rest)) => field(fields, rest),
            _ => None,
        }
    })
}

/// The value of an argument of an invocation: the primary argument if it
/// binds `name`, or the property `name`.
pub(crate) fn argument<'p>(invoke: &'p Invoke, name: &str, primary: bool) -> Option<&'p Expr> {
    invoke
        .primary
        .as_ref()
        .filter(|_| primary)
        .or_else(|| value(properties(invoke), name))
}

/// The command of an invocation of `exec`, by its words.
pub(crate) fn exec_command(tree: &Tree<'_>, invoke: &Invoke) -> Option<Vec<Word>> {
    match tree.operation(invoke).as_str() {
        "exec" | "exec.read" => words::command(argument(invoke, "cmd", true)?),
        _ => None,
    }
}

/// The script of an invocation of `sh`, if it is a literal.
fn sh_script<'p>(tree: &Tree<'_>, invoke: &'p Invoke) -> Option<&'p rcl_syntax::ast::Str> {
    if tree.operation(invoke) != "sh" {
        return None;
    }
    match argument(invoke, "script", true)? {
        Expr::Str(s) => Some(s),
        _ => None,
    }
}

/// `RCL7002`: `exec` runs `sh -c` or `bash -c`.
pub(crate) fn shell_in_exec(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    tree.walk(&mut |node, _| {
        let Node::Invoke(invoke) = node else { return };
        let Some(words) = exec_command(tree, invoke) else {
            return;
        };
        if let [Some(shell), Some(c), ..] = words.as_slice()
            && matches!(words::program(shell), "sh" | "bash")
            && c == "-c"
        {
            let start = invoke.head[0].span.start;
            out.push(tree.finding(
                Code::ShellInExec,
                start,
                format!("exec runs {shell} -c: the operation sh runs a script"),
                Some(start),
                None,
            ));
        }
    });
}

/// The reserved words, special built-ins and intrinsic utilities of the
/// POSIX shell. `[[`, `]]`, `function` and `select` are reserved in some
/// shells.
const SHELL_WORDS: &[&str] = &[
    "!", "{", "}", "case", "do", "done", "elif", "else", "esac", "fi", "for", "if", "in", "then",
    "until", "while", "[[", "]]", "function", "select", "break", ":", "continue", ".", "eval",
    "exec", "exit", "export", "readonly", "return", "set", "shift", "times", "trap", "unset",
    "alias", "bg", "cd", "command", "fc", "fg", "getopts", "hash", "jobs", "kill", "read", "type",
    "ulimit", "umask", "unalias", "wait",
];

/// `RCL7003`: a script of `sh` uses nothing of a shell.
pub(crate) fn needless_shell(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    tree.walk(&mut |node, _| {
        let Node::Invoke(invoke) = node else { return };
        let Some(literal) = sh_script(tree, invoke) else {
            return;
        };
        let script = words::script(literal);
        // A first word with an insertion can be anything, so it gets no
        // advice.
        let Some(Some(first)) = script.words.first() else {
            return;
        };
        if script.plain && !first.contains('=') && !SHELL_WORDS.contains(&first.as_str()) {
            let start = invoke.head[0].span.start;
            out.push(tree.finding(
                Code::NeedlessShell,
                start,
                "the script uses nothing of a shell: exec runs the same command line".into(),
                Some(start),
                None,
            ));
        }
    });
}

/// The operation that does the work of a program, by the program and its
/// first argument.
fn operation_for(program: &str, first: Option<&str>) -> Option<&'static str> {
    Some(match (program, first) {
        ("systemctl", Some("restart" | "try-restart" | "reload-or-restart")) => "service.restart",
        ("systemctl", Some("reload")) => "service.reload",
        ("systemctl", Some("daemon-reload")) => "systemd.reload of std/systemd",
        ("systemctl", _) => "service",
        ("apt" | "apt-get" | "dnf" | "yum" | "apk" | "zypper" | "pacman", _) => "package",
        ("mkdir", _) => "directory",
        ("chown" | "chmod", _) => "file or directory, with owner, group and mode",
        ("ln", _) => "link",
        ("rm", _) => "file or directory, with state: absent",
        ("useradd" | "usermod", _) => "user",
        _ => return None,
    })
}

/// `RCL7004`: a process does the work of an operation.
pub(crate) fn process_for_operation(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    tree.walk(&mut |node, _| {
        let Node::Invoke(invoke) = node else { return };
        let (words, appends) = match (exec_command(tree, invoke), sh_script(tree, invoke)) {
            (Some(words), _) => (words, false),
            (None, Some(literal)) => {
                let script = words::script(literal);
                (script.words, script.appends)
            }
            (None, None) => return,
        };
        let Some(Some(first)) = words.first() else {
            return;
        };
        let program = words::program(first);
        let known = |test: &dyn Fn(&str) -> bool| words.iter().flatten().any(|w| test(w));
        let arg = words.get(1).cloned().flatten();
        let operation = match program {
            "curl" if known(&|w| w == "-o" || w == "--output") => "net.download",
            "sed" if known(&|w| w.starts_with("-i") || w == "--in-place") => "file.line",
            "echo" | "printf" if appends => "file.line or file.block",
            _ => match operation_for(program, arg.as_deref()) {
                Some(operation) => operation,
                None => return,
            },
        };
        let start = invoke.head[0].span.start;
        out.push(tree.finding(
            Code::ProcessForOperation,
            start,
            format!("{program} does the work of the operation {operation}"),
            Some(start),
            None,
        ));
    });
}

/// The value of an integer literal.
fn integer(source: &Source, span: Span) -> Option<i64> {
    let text = &source.text()[span.start as usize..span.end as usize];
    match text.strip_prefix("0o") {
        Some(octal) => i64::from_str_radix(octal, 8).ok(),
        None => text.parse().ok(),
    }
}

/// `RCL7011`: `attempts` above 1 without `delay`.
pub(crate) fn attempts_without_delay(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    tree.walk(&mut |node, scope| {
        // The defaults of a scope are for operations, and not for groups.
        let (written, step, defaulted) = match node {
            Node::Invoke(invoke) => (
                properties(invoke).cloned().collect(),
                invoke.head[0].span.start,
                tree.defaulted(invoke, scope, "policy.delay").is_some(),
            ),
            Node::Group(group) => (group.properties(), group.header.start, false),
            _ => return,
        };
        let Some(Expr::Int(span)) = value(&written, "policy.attempts") else {
            return;
        };
        let once = integer(tree.source, *span).is_none_or(|n| n <= 1);
        if once || defaulted || value(&written, "policy.delay").is_some() {
            return;
        }
        out.push(tree.finding(
            Code::TriesWithoutDelay,
            span.start,
            "attempts is above 1, and the step has no delay between its tries".into(),
            Some(step),
            Some("policy.attempts"),
        ));
    });
}

/// How a name must be written.
#[derive(Clone, Copy)]
enum Case {
    /// `releaseTag`: no `_`, and no uppercase letter first.
    Lower,
    /// `Server`: no `_`, and no lowercase letter first.
    Upper,
}

/// `RCL7013`: a name is not in camel case.
pub(crate) fn camel_case(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    let mut check = |name: &Ident, case: Case, owner: Option<u32>| {
        let first = name.name.chars().next();
        let wrong = name.name.contains('_')
            || match case {
                Case::Lower => first.is_some_and(char::is_uppercase),
                Case::Upper => first.is_some_and(char::is_lowercase),
            };
        if wrong {
            let style = match case {
                Case::Lower => "camel case, as in releaseTag",
                Case::Upper => "camel case with an uppercase letter first, as in Server",
            };
            out.push(tree.finding(
                Code::NotCamelCase,
                name.span.start,
                format!("the name {} is not in {style}", name.name),
                owner,
                None,
            ));
        }
    };
    for decl in &tree.file.declarations {
        match decl {
            Decl::Import(import) => check(&import.alias, Case::Lower, Some(import.span.start)),
            Decl::Operation(operation) => {
                check(&operation.name, Case::Lower, Some(operation.header.start));
            }
            Decl::Params(params) => {
                for entry in &params.entries {
                    if let ParamEntry::Named(param) = entry {
                        check(&param.name, Case::Lower, Some(param.span.start));
                    }
                }
            }
            Decl::Record(record) => {
                check(&record.name, Case::Upper, Some(record.header.start));
            }
            Decl::Template(template) => {
                check(&template.name, Case::Lower, Some(template.header.start));
                for part in &template.parts {
                    match part {
                        TemplatePart::Param(param) => check(&param.name, Case::Lower, None),
                        TemplatePart::Values(values) => {
                            for binding in &values.bindings {
                                let owner = Some(binding.name.span.start);
                                check(&binding.name, Case::Lower, owner);
                            }
                        }
                        TemplatePart::Section(section) => {
                            for part in &section.parts {
                                if let rcl_syntax::ast::SectionPart::Each(each) = part {
                                    for name in &each.names {
                                        check(name, Case::Lower, None);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let mut steps = Vec::new();
    tree.walk(&mut |node, _| steps.push(node));
    for node in steps {
        match node {
            Node::Binding(binding) => {
                check(&binding.name, Case::Lower, Some(binding.name.span.start));
            }
            Node::Handler(handler) => check(&handler.name, Case::Lower, None),
            Node::Match(step) => {
                if let Some(alias) = &step.alias {
                    check(alias, Case::Lower, None);
                }
            }
            Node::Invoke(invoke) => {
                let owner = Some(invoke.head[0].span.start);
                for property in properties(invoke) {
                    if let Property::Each(each) = property {
                        for name in &each.names {
                            check(name, Case::Lower, owner);
                        }
                    }
                }
                if let Some(alias) = &invoke.alias {
                    check(alias, Case::Lower, owner);
                }
            }
            Node::Group(group) => {
                let owner = Some(group.header.start);
                let props = group.prefixes.iter().map(|p| &p.property).chain(
                    group.parts.iter().filter_map(|part| match part {
                        GroupPart::Property(property) => Some(property.as_ref()),
                        _ => None,
                    }),
                );
                for property in props {
                    if let Property::Each(each) = property {
                        for name in &each.names {
                            check(name, Case::Lower, owner);
                        }
                    }
                }
                if let Some(alias) = &group.alias {
                    check(alias, Case::Lower, owner);
                }
            }
        }
    }
    // The variables of `each` in `collect` and in comprehensions, about
    // the owner of the expression.
    roots(tree, &mut |root, place| {
        if let Part::Expr(root) = root {
            each(root, &mut |part| {
                if let Part::Expr(Expr::Collect(collect)) = part {
                    for name in collect.each.iter().flat_map(|e| &e.names) {
                        check(name, Case::Lower, place.owner);
                    }
                }
            });
        }
    });
}
