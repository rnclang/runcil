//! How the expressions of a play read its variables: the defaults that they
//! give, the tests for `defined`, and the types that the places need. A
//! variable that nothing in the input defines becomes a parameter, and this
//! decides what the parameter looks like.

use std::collections::HashMap;

use crate::jinja::{self, Args, Expr, Op, Piece};
use crate::play::{LOOPS, dict_items};
use crate::sources::each_item;
use crate::tree::{self, Node as Block};
use crate::typed::{Field, Ty};
use crate::yaml::{Kind, Node};

/// How the play reads one variable.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Uses {
    /// The different defaults of the filter `default`.
    pub defaults: Vec<Expr>,
    /// An expression tests whether the variable is defined.
    pub tested: bool,
    /// An option is left out without the variable: `default(omit)`.
    pub omitted: bool,
    /// The type that a use needs.
    pub ty: Option<Ty>,
    /// A condition reads the variable. Every value counts as true or false.
    pub truth: bool,
    /// The variable stands in a text or a list.
    pub shown: bool,
    /// The filter `combine` joins the variable with other mappings, so the
    /// values of all of them have one type.
    pub combined: bool,
    /// The list filter also accepts a mapping and returns its keys.
    pub listed: bool,
}

impl Uses {
    /// The type that the uses show. A variable that only conditions read is a
    /// Boolean.
    pub fn kind(&self) -> Option<Ty> {
        let guess = if self.shown { Ty::Str } else { Ty::Bool };
        self.ty.clone().or(self.truth.then_some(guess))
    }

    /// Adds what another part of the input says about the variable.
    fn merge(&mut self, other: Uses) {
        self.ty = match (self.ty.take(), other.ty) {
            (Some(a @ Ty::List(_)), Some(b @ Ty::List(_))) => Some(joined(&a, &b)),
            (Some(a), Some(b)) if self.defaults.is_empty() == other.defaults.is_empty() => {
                Some(joined(&a, &b))
            }
            // The type of a default wins over that of another use.
            (Some(_), Some(b)) if self.defaults.is_empty() => Some(b),
            (a, b) => a.or(b),
        };
        self.tested |= other.tested;
        self.truth |= other.truth;
        self.shown |= other.shown;
        self.combined |= other.combined;
        self.listed |= other.listed;
        self.omitted |= other.omitted;
        for d in other.defaults {
            if !self.defaults.contains(&d) {
                self.defaults.push(d);
            }
        }
    }
}

/// The type `a` with the fields that only `b` has. A field that one of them
/// needs is needed.
pub fn joined(a: &Ty, b: &Ty) -> Ty {
    match (a, b) {
        (Ty::List(a), Ty::List(b)) => Ty::List(Box::new(joined(a, b))),
        (Ty::Str, r @ (Ty::Record(_) | Ty::Map(_))) => r.clone(),
        (Ty::Map(a), Ty::Map(b)) => Ty::Map(Box::new(joined(a, b))),
        // A use that knows the values says more than one that does not.
        (Ty::Any, b) => b.clone(),
        // A loop over the entries says that the keys can be others.
        (Ty::Record(_) | Ty::Bool, m @ Ty::Map(_)) => m.clone(),
        (Ty::Record(a), Ty::Record(b)) => {
            let mut out: Vec<Field> = a
                .iter()
                .map(|f| match b.iter().find(|g| g.name == f.name) {
                    Some(g) => Field {
                        name: f.name.clone(),
                        ty: joined(&f.ty, &g.ty),
                        optional: f.optional || g.optional,
                    },
                    None => f.clone(),
                })
                .collect();
            let more = b.iter().filter(|g| a.iter().all(|f| f.name != g.name));
            out.extend(more.cloned());
            Ty::Record(out)
        }
        _ => a.clone(),
    }
}

/// The type `a` with the fields that only `b` has and that can be missing.
/// They are the ones that a role reads and its own default does not show.
pub fn with_optional(a: &Ty, b: &Ty) -> Ty {
    match (a, b) {
        (Ty::List(a), Ty::List(b)) => Ty::List(Box::new(with_optional(a, b))),
        (Ty::Record(a), Ty::Record(b)) => {
            let twin = |f: &Field| b.iter().find(|g| g.name == f.name);
            let mut out: Vec<Field> = a
                .iter()
                .map(|f| Field {
                    ty: twin(f).map_or_else(|| f.ty.clone(), |g| with_optional(&f.ty, &g.ty)),
                    ..f.clone()
                })
                .collect();
            let more = b
                .iter()
                .filter(|g| g.optional && a.iter().all(|f| f.name != g.name));
            out.extend(more.cloned());
            Ty::Record(out)
        }
        _ => a.clone(),
    }
}

/// The type of the elements of a list by the uses of the loop variable
/// `name`: a record if something reads a field of it. The uses of the
/// variable are removed.
fn element(name: &str, out: &mut HashMap<String, Uses>) -> Ty {
    let prefix = format!("{name}.");
    let mut fields = Vec::new();
    let mut names: Vec<String> = out
        .keys()
        .filter_map(|k| k.strip_prefix(&prefix))
        .filter(|k| !k.contains('.'))
        .map(str::to_owned)
        .collect();
    names.sort();
    for field in names {
        let path = format!("{prefix}{field}");
        let uses = out.get(&path).cloned().unwrap_or_default();
        let ty = match element(&path, out) {
            Ty::Str => uses.kind().unwrap_or(Ty::Str),
            record => record,
        };
        fields.push(Field {
            name: field,
            ty,
            optional: uses.tested || uses.omitted || !uses.defaults.is_empty(),
        });
        out.remove(&path);
    }
    let whole = out.remove(name);
    // The element itself is used too, so it is no mapping.
    let text = whole.is_some_and(|u| u.ty.is_some());
    if fields.is_empty() || text {
        return Ty::Str;
    }
    Ty::Record(fields)
}

/// The type of a variable whose fields the uses read, and that nothing reads
/// as a whole text.
pub fn record(name: &str, uses: &HashMap<String, Uses>) -> Option<Ty> {
    let prefix = format!("{name}.");
    let mut own: HashMap<String, Uses> = uses
        .iter()
        .filter(|(k, _)| k.as_str() == name || k.starts_with(&prefix))
        .map(|(k, u)| (k.clone(), u.clone()))
        .collect();
    Some(element(name, &mut own)).filter(|ty| matches!(ty, Ty::Record(_)))
}

/// Whether the type is that of a mapping that holds no other mapping. `merge`
/// takes maps of one type, and two records have two types.
pub fn flat(ty: &Ty) -> bool {
    matches!(ty, Ty::Map(t) if flat_value(t))
}

/// A value that can occur in a flat mapping.
pub fn flat_value(ty: &Ty) -> bool {
    match ty {
        Ty::List(t) => flat_value(t),
        ty => ty.is_scalar() || matches!(ty, Ty::Any | Ty::Empty),
    }
}

/// Finds the mappings that the input reads only as a whole, and gives their type
/// to the variables that stand in their values, such as those of the filter
/// `combine`. `vars` has the variables that the input sets.
pub fn flow(vars: &[&Node], known: &Known, out: &mut HashMap<String, Uses>) {
    let entries = vars.iter().filter_map(|v| v.entries()).flatten();
    let entries: Vec<(&str, &Node)> = entries.filter_map(|(k, v)| Some((k.text()?, v))).collect();
    let values: Vec<(&str, Expr)> = entries
        .iter()
        .filter_map(|(name, v)| {
            let pieces = jinja::pieces(v.text()?).ok()?;
            match <[Piece; 1]>::try_from(pieces).ok()? {
                [Piece::Insert(e)] => Some((*name, e)),
                _ => None,
            }
        })
        .collect();
    let whole = |out: &HashMap<String, Uses>, name: &str| {
        let prefix = format!("{name}.");
        !out.keys().any(|k| k.starts_with(&prefix))
    };
    // An empty mapping, or a combined one, whose values nothing reads.
    let empty = |e: &Expr| matches!(e, Expr::Dict(entries) if entries.is_empty());
    let mut open: Vec<String> = Vec::new();
    for (name, v) in &entries {
        if v.entries().is_some_and(<[_]>::is_empty) {
            open.push((*name).to_owned());
        }
    }
    for (name, e) in &values {
        if empty(e) || matches!(e, Expr::Filter(_, filter, _) if filter == "combine") {
            open.push((*name).to_owned());
        }
    }
    let defaults = out
        .iter()
        .filter(|(_, u)| u.combined || u.defaults.iter().any(empty));
    open.extend(defaults.map(|(name, _)| name.clone()));
    for name in open {
        if !name.contains('.') && whole(out, &name) {
            let uses = out.entry(name).or_default();
            // An empty mapping or a merge is stronger evidence than the
            // list filter, which would otherwise suggest a list of texts.
            if uses.listed && matches!(uses.ty, Some(Ty::List(_))) {
                uses.ty = None;
            }
            uses.ty.get_or_insert_with(|| Ty::Map(Box::new(Ty::Any)));
        }
    }
    let mut done: HashMap<&str, (Ty, bool)> = HashMap::new();
    // One round for each step of a chain of variables.
    for _ in 0..10 {
        let mut more = false;
        for (name, e) in &values {
            let Some(uses) = out.get(*name) else {
                continue;
            };
            let Some(ty) = uses.ty.clone().filter(flat) else {
                continue;
            };
            let combined = uses.combined;
            if done
                .get(name)
                .is_some_and(|(t, c)| *t == ty && *c == combined)
            {
                continue;
            }
            // A field of a mapping needs a record.
            let mut read = HashMap::new();
            walk(e, Some(&ty), known, &mut read);
            if read.keys().all(|n| whole(out, n)) {
                walk(e, Some(&ty), known, out);
                // A name alone is the same mapping.
                if let Expr::Name(n) = e
                    && combined
                {
                    out.entry(n.clone()).or_default().combined = true;
                }
                more = true;
            }
            done.insert(name, (ty, combined));
        }
        if !more {
            break;
        }
    }
}

/// The files that a playbook or a role names.
pub struct Files<'a> {
    /// The texts of the templates that the value of `src` can name.
    pub template: &'a dyn Fn(&str) -> Vec<String>,
    /// The text of a file that a template includes.
    pub part: tree::Files<'a>,
    /// The tasks of a file by the name in `include_tasks`.
    pub tasks: &'a dyn Fn(&str) -> Option<Node>,
    /// The types of the variables that the playbook or the role sets.
    pub known: &'a Known,
}

pub type Known = HashMap<String, Ty>;

/// The type that an option of a module needs, for the options that say more
/// than a string and mean the same in every module.
fn option_type(name: &str) -> Option<Ty> {
    Some(match name {
        "append" | "backup" | "create_home" | "createhome" | "daemon_reload" | "enabled"
        | "force" | "generate_ssh_key" | "move_home" | "recurse" | "remote_src" | "remove"
        | "system" | "update_cache" => Ty::Bool,
        "gid" | "uid" => Ty::Int,
        _ => return None,
    })
}

/// The keywords whose strings are expressions without marks.
const CONDITIONS: [&str; 4] = ["when", "until", "failed_when", "changed_when"];

/// Collects the uses of variables below a node of the playbook.
pub fn collect(node: &Node, files: &Files<'_>, out: &mut HashMap<String, Uses>) {
    below(node, None, files, 0, out);
}

fn below(
    node: &Node,
    want: Option<&Ty>,
    files: &Files<'_>,
    depth: usize,
    out: &mut HashMap<String, Uses>,
) {
    match &node.kind {
        Kind::Scalar(s) if s.quiet || s.tag.is_some() => {}
        Kind::Scalar(s) => text(&s.text, want, files.known, out),
        Kind::Seq(items) => items.iter().for_each(|n| below(n, None, files, depth, out)),
        Kind::Map(entries) => {
            let looped = entries
                .iter()
                .find(|(k, _)| k.text().is_some_and(|k| LOOPS.contains(&k)));
            let Some((keyword, list)) = looped else {
                keys(entries, files, depth, false, out);
                return;
            };
            // Each literal item can name a template of its own.
            let names = [
                "template",
                "ansible.builtin.template",
                "ansible.legacy.template",
            ];
            if let Some(tasks) = names.into_iter().find_map(|key| each_item(node, key)) {
                tasks.iter().for_each(|t| below(t, None, files, depth, out));
                return;
            }
            // What the task does with an element tells what the list holds.
            let mut inner = HashMap::new();
            keys(entries, files, depth, true, &mut inner);
            let name = node
                .get("loop_control")
                .and_then(|c| c.get("loop_var"))
                .and_then(Node::text)
                .unwrap_or("item");
            let ty = Ty::List(Box::new(element(name, &mut inner)));
            for (name, uses) in inner {
                out.entry(name).or_default().merge(uses);
            }
            if keyword.text() == Some("with_dict")
                && let Ok(items) = dict_items(list)
            {
                walk(&items, Some(&ty), files.known, out);
                shown(&items, out);
                return;
            }
            match list.text() {
                Some(t) => text(t, Some(&ty), files.known, out),
                None => below(list, None, files, depth, out),
            }
        }
    }
}

/// The uses in the entries of a mapping. `looped` says that they belong to a
/// task with a loop, whose list is read apart.
fn keys(
    entries: &[(Node, Node)],
    files: &Files<'_>,
    depth: usize,
    looped: bool,
    out: &mut HashMap<String, Uses>,
) {
    for (k, v) in entries {
        let key = k.text().unwrap_or_default();
        let short = crate::modules::builtin_name(key);
        if let ("assert", Some(args)) = (short, v.entries()) {
            for (k, v) in args {
                if k.text() == Some("that") {
                    assertions(v, files.known, out);
                } else {
                    below(v, None, files, depth, out);
                }
            }
        } else if CONDITIONS.contains(&key) {
            conditions(v, files.known, out);
        } else if !(looped && (LOOPS.contains(&key) || key == "loop_control")) {
            below(v, option_type(key).as_ref(), files, depth, out);
        }
        if short == "template"
            && let Some(src) = v.get("src").and_then(Node::text)
        {
            for template in (files.template)(src) {
                let read = jinja::template(&template, jinja::Blocks::default());
                if let Ok((blocks, pieces)) = read {
                    let blocks = tree::outline(pieces, blocks, files.part);
                    in_blocks(&blocks, None, files.known, out);
                }
            }
        }
        // A file that no loop reaches is read for itself.
        if (looped || depth > 0)
            && matches!(short, "include_tasks" | "import_tasks")
            && depth < 10
            && let Some(name) = v.text().or(v.get("file").and_then(Node::text))
            && let Some(tasks) = (files.tasks)(name)
        {
            below(&tasks, None, files, depth + 1, out);
        }
    }
}

fn conditions(node: &Node, known: &Known, out: &mut HashMap<String, Uses>) {
    if let Some(items) = node.items() {
        items.iter().for_each(|n| conditions(n, known, out));
    } else if let Some(t) = node.text() {
        if t.contains("{{") {
            file_text(t, Some(&Ty::Bool), known, out);
        } else if let Ok(e) = jinja::parse(t) {
            truth(&e, known, out);
        }
    }
}

/// The uses in the conditions of `assert`. A test for `defined` says there
/// that the variable is needed, and one for a type what it holds.
fn assertions(node: &Node, known: &Known, out: &mut HashMap<String, Uses>) {
    fn holds(e: &Expr, known: &Known, out: &mut HashMap<String, Uses>) {
        match e {
            Expr::And(a, b) => {
                holds(a, known, out);
                holds(b, known, out);
            }
            Expr::Not(test) => match test.as_ref() {
                Expr::Test(a, test, _) if matches!(test.as_str(), "none" | "undefined") => {
                    walk(a, None, known, out);
                }
                _ => walk(e, Some(&Ty::Bool), known, out),
            },
            Expr::Test(a, test, _) => {
                let ty = match test.as_str() {
                    "string" => Some(Ty::Str),
                    "boolean" => Some(Ty::Bool),
                    "number" | "integer" => Some(Ty::Int),
                    "float" => Some(Ty::Float),
                    "defined" | "mapping" | "iterable" | "sequence" => None,
                    _ => return walk(e, Some(&Ty::Bool), known, out),
                };
                walk(a, ty.as_ref(), known, out);
            }
            e => walk(e, Some(&Ty::Bool), known, out),
        }
    }
    if let Some(items) = node.items() {
        items.iter().for_each(|n| assertions(n, known, out));
    } else if let Some(t) = node.text() {
        let e = match jinja::file_pieces(t).as_deref() {
            Ok([Piece::Insert(e)]) => Some(e.clone()),
            _ => jinja::parse(t).ok(),
        };
        if let Some(e) = e {
            holds(&e, known, out);
        }
    }
}

/// Collect the variables a template reads. Literal text, field names and
/// strings in expressions are not references to task results.
pub(crate) fn inputs(template: &str, names: &mut Vec<String>) {
    let mut used = HashMap::new();
    text(template, None, &Known::new(), &mut used);
    // A field read records its base as well as the dotted path.
    names.extend(used.into_keys().filter(|name| !name.contains('.')));
}

/// The uses in a string of a playbook.
fn text(text: &str, want: Option<&Ty>, known: &Known, out: &mut HashMap<String, Uses>) {
    if let Ok(pieces) = jinja::pieces(text) {
        in_pieces(pieces, want, known, out);
    }
}

/// The uses in a template file or a condition, where a string reads its
/// escapes.
fn file_text(text: &str, want: Option<&Ty>, known: &Known, out: &mut HashMap<String, Uses>) {
    if let Ok(pieces) = jinja::file_pieces(text) {
        in_pieces(pieces, want, known, out);
    }
}

fn in_pieces(
    pieces: Vec<Piece>,
    want: Option<&Ty>,
    known: &Known,
    out: &mut HashMap<String, Uses>,
) {
    let want = want.filter(|_| pieces.len() == 1);
    let pieces: Vec<_> = pieces.into_iter().map(|piece| (piece, 1)).collect();
    let blocks = tree::outline(pieces, jinja::Blocks::default(), &|_| None);
    in_blocks(&blocks, want, known, out);
}

/// The uses in a template, in which the value of each `set` stands in place of
/// its name.
fn in_blocks(blocks: &[Block], want: Option<&Ty>, known: &Known, out: &mut HashMap<String, Uses>) {
    for block in blocks {
        match block {
            Block::Text(..) => {}
            Block::Insert(e, _) => {
                walk(e, want, known, out);
                shown(e, out);
            }
            Block::If(branches, _) => {
                for (test, body) in branches {
                    if let Some(test) = test {
                        truth(test, known, out);
                    }
                    in_blocks(body, None, known, out);
                }
            }
            Block::For {
                name,
                key,
                list,
                test,
                body,
                ..
            } => {
                let mut inner = HashMap::new();
                if let Some(test) = test {
                    truth(test, known, &mut inner);
                }
                in_blocks(body, None, known, &mut inner);
                let used = inner.get(name).and_then(|u| u.ty.clone());
                let one = Box::new(match element(name, &mut inner) {
                    Ty::Str if key.is_some() => used.unwrap_or(Ty::Str),
                    ty => ty,
                });
                let ty = match key {
                    Some((key, _)) => {
                        element(key, &mut inner);
                        Ty::Map(one)
                    }
                    None => Ty::List(one),
                };
                for (name, uses) in inner {
                    out.entry(name).or_default().merge(uses);
                }
                walk(list, Some(&ty), known, out);
            }
        }
    }
}

/// Whether the condition `when` holds only if the loop input is defined.
pub fn tests(when: &Node, input: &Expr) -> bool {
    fn all(e: &Expr, path: &str) -> bool {
        match e {
            Expr::And(a, b) => all(a, path) || all(b, path),
            Expr::Test(a, test, _) => test == "defined" && name(a).as_deref() == Some(path),
            _ => false,
        }
    }
    let Some(path) = name(input) else {
        return false;
    };
    let holds = |n: &Node| {
        let e = n.text().and_then(|t| jinja::parse(t).ok());
        e.is_some_and(|e| all(&e, &path))
    };
    match when.items() {
        Some(items) => items.iter().any(holds),
        None => holds(when),
    }
}

/// The name of a variable, or the path of a field, such as `item.name`.
pub(crate) fn name(e: &Expr) -> Option<String> {
    match e {
        Expr::Name(n) => Some(n.clone()),
        Expr::Attr(a, field) => Some(format!("{}.{field}", name(a)?)),
        Expr::Index(a, i) => match i.as_ref() {
            Expr::Str(field) if !field.contains('.') => Some(format!("{}.{field}", name(a)?)),
            _ => None,
        },
        _ => None,
    }
}

/// The type of a literal.
fn literal(e: &Expr) -> Option<Ty> {
    Some(match e {
        Expr::Str(_) => Ty::Str,
        Expr::Int(_) => Ty::Int,
        Expr::Float(_) => Ty::Float,
        Expr::Bool(_) => Ty::Bool,
        Expr::List(items) => match items.first().and_then(literal) {
            Some(t) => Ty::List(Box::new(t)),
            None => Ty::strings(),
        },
        _ => return None,
    })
}

/// The type that an operand of `and` or `or` shows, which is the type of the
/// other operand too.
pub(crate) fn operand_type(e: &Expr) -> Option<Ty> {
    match e {
        Expr::And(_, b) => operand_type(b),
        Expr::Or(a, b) => operand_type(b).or_else(|| operand_type(a)),
        Expr::Not(_) | Expr::Test(..) => Some(Ty::Bool),
        Expr::Op(op, ..) => matches!(
            op,
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge | Op::In | Op::NotIn
        )
        .then_some(Ty::Bool),
        e => literal(e),
    }
}

/// The uses in a condition, where a value counts as true or false.
fn truth(e: &Expr, known: &Known, out: &mut HashMap<String, Uses>) {
    match e {
        Expr::And(a, b) | Expr::Or(a, b) => {
            truth(a, known, out);
            truth(b, known, out);
        }
        Expr::Not(a) => truth(a, known, out),
        e => match name(e) {
            Some(path) => {
                walk(e, None, known, out);
                out.entry(path).or_default().truth = true;
            }
            None => walk(e, Some(&Ty::Bool), known, out),
        },
    }
}

/// The variables that stand in a text or a list as they are.
fn shown(e: &Expr, out: &mut HashMap<String, Uses>) {
    match e {
        Expr::List(items) => items.iter().for_each(|e| shown(e, out)),
        Expr::If(a, _, b) => {
            shown(a, out);
            if let Some(b) = b {
                shown(b, out);
            }
        }
        Expr::Op(Op::Concat | Op::Add, a, b) => {
            shown(a, out);
            shown(b, out);
        }
        e => {
            if let Some(path) = name(e) {
                out.entry(path).or_default().shown = true;
            }
        }
    }
}

fn walk(e: &Expr, want: Option<&Ty>, known: &Known, out: &mut HashMap<String, Uses>) {
    match e {
        Expr::Name(n) => {
            let uses = out.entry(n.clone()).or_default();
            uses.merge(Uses {
                ty: want.cloned(),
                ..Uses::default()
            });
        }
        Expr::Attr(a, _) | Expr::Index(a, _) if let Some(path) = name(e) => {
            walk(a, None, known, out);
            let uses = out.entry(path).or_default();
            uses.merge(Uses {
                ty: want.cloned(),
                ..Uses::default()
            });
        }
        Expr::Str(_) | Expr::Int(_) | Expr::Float(_) | Expr::Bool(_) | Expr::None => {}
        Expr::List(items) => items.iter().for_each(|i| walk(i, None, known, out)),
        Expr::Dict(entries) => {
            let want = match want {
                Some(Ty::Map(t)) => Some(t.as_ref()),
                _ => None,
            };
            for (key, value) in entries {
                walk(key, Some(&Ty::Str), known, out);
                walk(value, want, known, out);
            }
        }
        Expr::Attr(a, _) | Expr::Neg(a) => walk(a, None, known, out),
        Expr::Index(a, b) => {
            walk(a, None, known, out);
            walk(b, None, known, out);
        }
        Expr::Not(a) => truth(a, known, out),
        // The value is one of the operands, which have one type. The left side of `and` before an `or` is a condition.
        Expr::Or(a, b) => {
            let (left, right) = (operand_type(a), operand_type(b));
            match a.as_ref() {
                Expr::And(test, a) => {
                    truth(test, known, out);
                    walk(a, right.as_ref().or(want), known, out);
                }
                a => walk(a, right.as_ref().or(want), known, out),
            }
            walk(b, left.as_ref().or(want), known, out);
        }
        Expr::And(a, b) => {
            let (left, right) = (operand_type(a), operand_type(b));
            walk(a, right.as_ref().or(want), known, out);
            walk(b, left.as_ref().or(want), known, out);
        }
        Expr::If(a, test, b) => {
            walk(a, want, known, out);
            truth(test, known, out);
            if let Some(b) = b {
                walk(b, want, known, out);
            }
        }
        Expr::Op(op, a, b) => {
            // A variable that the input sets says what the other side is.
            let given = |e: &Expr| match e {
                Expr::Name(n) => known.get(n).cloned(),
                e => literal(e),
            };
            let other = |e: &Expr| match op {
                // A name in a list of literals is one of them.
                Op::In | Op::NotIn => match given(e) {
                    Some(Ty::List(t)) => Some(*t),
                    _ => None,
                },
                Op::Concat => Some(Ty::Str),
                Op::Div | Op::Mul | Op::Sub => Some(literal(e).unwrap_or(Ty::Int)),
                _ => given(e).filter(Ty::is_scalar),
            };
            walk(a, other(b).as_ref(), known, out);
            let right = match op {
                Op::In | Op::NotIn => given(a)
                    .filter(Ty::is_scalar)
                    .map(|t| Ty::List(Box::new(t))),
                _ => other(a),
            };
            walk(b, right.as_ref(), known, out);
        }
        // The other value is the whole mapping, so the field is always read.
        Expr::Filter(a, filter, args) if stands_for(a, filter, args) => {
            walk(a, want.or(Some(&Ty::Str)), known, out);
        }
        // The mappings have the type of the result.
        Expr::Filter(a, filter, args) if filter == "combine" => {
            let want = want.filter(|t| matches!(t, Ty::Map(_)));
            for e in std::iter::once(a.as_ref()).chain(&args.list) {
                walk(e, want, known, out);
                let e = match e {
                    Expr::Filter(e, filter, _) if matches!(filter.as_str(), "default" | "d") => e,
                    e => e,
                };
                if let Expr::Name(n) = e {
                    out.entry(n.clone()).or_default().combined = true;
                }
            }
        }
        Expr::Filter(a, filter, args) => {
            if filter == "list"
                && args == &Args::default()
                && let Expr::Name(n) = a.as_ref()
            {
                out.entry(n.clone()).or_default().listed = true;
            }
            let want = filter_type(filter, args, want);
            if matches!(filter.as_str(), "default" | "d")
                && let Some(n) = name(a)
            {
                let default = crate::sets::fallback(args)
                    .cloned()
                    .unwrap_or(Expr::Str(String::new()));
                if !matches!(**a, Expr::Name(_)) {
                    walk(a, None, known, out);
                }
                let uses = out.entry(n).or_default();
                // The type of the default wins over that of another use.
                let typed = match &default {
                    Expr::Name(n) => known.get(n).cloned(),
                    e => literal(e),
                };
                if let Some(ty) = typed
                    && uses.defaults.is_empty()
                {
                    let known = matches!(&default, Expr::List(items) if items.is_empty());
                    if !known || uses.ty.is_none() {
                        uses.ty = Some(ty);
                    }
                }
                if let Some(list @ (Ty::List(_) | Ty::Map(_))) = &want {
                    let ty = uses.ty.take();
                    uses.ty = Some(ty.map_or_else(|| list.clone(), |t| joined(&t, list)));
                }
                let omit = matches!(&default, Expr::Name(n) if n == "omit");
                uses.omitted |= omit;
                if uses.ty.is_none() {
                    uses.ty = want.filter(|_| omit);
                }
                if !omit && !uses.defaults.contains(&default) {
                    uses.defaults.push(default);
                }
            } else {
                walk(a, want.as_ref(), known, out);
            }
            for arg in args.list.iter().chain(args.named.iter().map(|(_, v)| v)) {
                if *arg != Expr::Name("omit".into()) {
                    walk(arg, None, known, out);
                }
            }
        }
        Expr::Test(a, test, _) => match (name(a), test.as_str()) {
            (Some(n), "defined" | "undefined" | "none") => {
                if !matches!(**a, Expr::Name(_)) {
                    walk(a, None, known, out);
                }
                out.entry(n).or_default().tested = true;
            }
            _ => walk(a, None, known, out),
        },
        Expr::Call(f, args) => {
            // The name before the parentheses is a method and no field.
            match f.as_ref() {
                Expr::Attr(a, _) => walk(a, None, known, out),
                f => walk(f, None, known, out),
            }
            args.list.iter().for_each(|a| walk(a, None, known, out));
        }
    }
}

/// Whether the filter is that of `item.name | default(item)`: an element of the
/// list is a mapping with a name, or the name alone.
pub fn stands_for(e: &Expr, filter: &str, args: &Args) -> bool {
    matches!(filter, "default" | "d")
        && matches!((e, args.list.as_slice()), (Expr::Attr(base, _), [other]) if **base == *other)
        && args.named.is_empty()
}

/// The list that a filter for the elements of a list needs before it, where
/// `want` is the type that is needed after it.
fn list_type(filter: &str, args: &Args, want: Option<&Ty>) -> Ty {
    let of = |name: &str, ty: Ty, optional: bool| {
        let name = name.to_owned();
        Ty::List(Box::new(Ty::Record(vec![Field { name, ty, optional }])))
    };
    let first = args.list.first();
    let plain = |s: &&String| !s.contains('.');
    let field = match (filter, first) {
        ("map", None) => {
            let named = |name: &str| args.named.iter().find(|(n, _)| n == name).map(|(_, v)| v);
            let Some(Expr::Str(name)) = named("attribute") else {
                return Ty::strings();
            };
            let ty = named("default").and_then(literal).unwrap_or(Ty::Str);
            return if plain(&name) {
                of(name, ty, named("default").is_some())
            } else {
                Ty::strings()
            };
        }
        ("map", _) => return Ty::strings(),
        ("selectattr" | "rejectattr", Some(Expr::Str(name))) if plain(&name) => {
            let (ty, optional) = match args.list.get(1..).unwrap_or_default() {
                [] => (Ty::Bool, false),
                [Expr::Str(test), ..] if matches!(test.as_str(), "defined" | "undefined") => {
                    (Ty::Str, true)
                }
                [_, other] => match literal(other) {
                    Some(Ty::List(ty)) => (*ty, false),
                    ty => (ty.unwrap_or(Ty::Str), false),
                },
                _ => (Ty::Str, false),
            };
            Some(of(name, ty, optional))
        }
        _ => None,
    };
    let after = want.filter(|t| matches!(t, Ty::List(_)));
    match (field, after) {
        (Some(field), Some(after)) => joined(&field, after),
        (Some(ty), None) => ty,
        (None, Some(ty)) => ty.clone(),
        (None, None) => Ty::strings(),
    }
}

/// The type that a filter needs before it.
fn filter_type(filter: &str, args: &Args, want: Option<&Ty>) -> Option<Ty> {
    match filter {
        // The loop over the list says what the values are.
        "dict2items" => match want {
            Some(Ty::List(item)) => match item.as_ref() {
                Ty::Record(fields) => {
                    let value = fields.iter().find(|f| f.name == "value");
                    Some(Ty::Map(Box::new(value.map_or(Ty::Str, |f| f.ty.clone()))))
                }
                _ => None,
            },
            _ => None,
        },
        "ternary" => Some(Ty::Bool),
        filter if crate::lists::FILTERS.contains(&filter) => Some(list_type(filter, args, want)),
        "int" => Some(Ty::Int),
        "bool" => Some(Ty::Bool),
        "list" => match want {
            Some(list @ Ty::List(_)) => Some(list.clone()),
            _ => Some(Ty::strings()),
        },
        "join" | "unique" | "sort" | "first" | "last" => Some(Ty::strings()),
        "default" | "d" => want.cloned(),
        "length" | "count" | "type_debug" => None,
        filter if crate::expr::DATA.contains(&filter) => None,
        _ => Some(Ty::Str),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_template_loop_reads_the_inputs_of_each_file() {
        let files = Files {
            template: &|path| match path {
                "blue.j2" => vec!["{{ listen }}".into()],
                "green.j2" => vec!["{{ address }}".into()],
                _ => Vec::new(),
            },
            part: &|_| None,
            tasks: &|_| None,
            known: &Known::new(),
        };
        let tasks = "- ansible.builtin.template: src={{item}}.j2 dest=/etc/{{item}}\n  with_items: [blue, green]\n";
        let mut out = HashMap::new();
        collect(&crate::yaml::parse(tasks).expect("yaml"), &files, &mut out);
        assert!(out.contains_key("listen") && out.contains_key("address"));
        assert!(!out.contains_key("item"));
    }

    #[test]
    fn a_loop_says_what_a_list_holds() {
        let tasks = "- template: {src: site.j2, dest: '/etc/{{ item.name }}'}\n  \
            loop: '{{ sites }}'\n  when: item.state | default('on') != 'off'\n\
            - include_tasks: user.yml\n  loop: '{{ users | default([]) }}'\n  \
            loop_control: {loop_var: user}\n\
            - command: a {{ item }}\n  with_items: '{{ words }}'\n";
        let template = "{{ item.port }}{% for h in item.hosts %}{{ h.name }}{% endfor %}\
            {% if item.tls is defined %}{{ item.tls.key }}{% endif %}{{ item.name.split('.') }}";
        let user = "- command: a {{ user.name }} {{ user.uid | default(1) }}\n\
            - user: {name: x, shell: '{{ user.shell | default(omit) }}', system: '{{ user.system | default(omit) }}'}\n  \
            when: user.login | default(shells)\n";
        let known = Known::from([("shells".to_owned(), Ty::Bool)]);
        let files = Files {
            template: &|_| vec![template.into()],
            part: &|_| None,
            tasks: &|_| crate::yaml::parse(user).ok(),
            known: &known,
        };
        let mut out = HashMap::new();
        collect(&crate::yaml::parse(tasks).expect("yaml"), &files, &mut out);
        let field = |name: &str, ty, optional| Field {
            name: name.into(),
            ty,
            optional,
        };
        let list = |fields| Some(Ty::List(Box::new(Ty::Record(fields))));
        let name = || field("name", Ty::Str, false);
        let rows = [
            (
                "sites",
                list(vec![
                    field("hosts", Ty::List(Box::new(Ty::Record(vec![name()]))), false),
                    name(),
                    field("port", Ty::Str, false),
                    field("state", Ty::Str, true),
                    field("tls", Ty::Record(vec![field("key", Ty::Str, false)]), true),
                ]),
            ),
            (
                "users",
                list(vec![
                    field("login", Ty::Bool, true),
                    name(),
                    field("shell", Ty::Str, true),
                    field("system", Ty::Bool, true),
                    field("uid", Ty::Int, true),
                ]),
            ),
            ("words", Some(Ty::strings())),
        ];
        for (name, want) in rows {
            assert_eq!(out.get(name).and_then(|u| u.ty.clone()), want, "{name}");
        }
    }

    #[test]
    fn a_use_says_what_a_variable_is() {
        let mut out = HashMap::new();
        let template = "{{ a | default(80) }} {{ b }} {{ c | int + 1 }}{% if d %}x{% endif %}\
            {% for x in e %}{{ x }}{% endfor %}{{ f | default('x') }}{{ f | default('y') }}\
            {{ 'z' if g is defined and h == 'q' else i }}{{ j | default([]) }}\
            {% if k %}{{ k }}{% endif %}{% if l and not m %}{% for x in l %}{{ x }}{% endfor %}\
            {% endif %}{% for n, v in o.items() if v %}{{ n }}{{ v }}{% endfor %}\
            {% for n, v in p | dictsort %}{% for x in v.names %}{{ x }}{% endfor %}{% endfor %}";
        text(template, None, &Known::new(), &mut out);
        let string = |s: &str| Expr::Str(s.into());
        let map = |ty| Some(Ty::Map(Box::new(ty)));
        let names = Field {
            name: "names".into(),
            ty: Ty::strings(),
            optional: false,
        };
        let rows = [
            ("a", vec![Expr::Int(80)], false, Some(Ty::Int)),
            ("b", vec![], false, None),
            ("c", vec![], false, Some(Ty::Int)),
            ("d", vec![], false, Some(Ty::Bool)),
            ("e", vec![], false, Some(Ty::strings())),
            ("f", vec![string("x"), string("y")], false, Some(Ty::Str)),
            ("g", vec![], true, None),
            ("h", vec![], false, Some(Ty::Str)),
            ("j", vec![Expr::List(vec![])], false, Some(Ty::strings())),
            ("k", vec![], false, Some(Ty::Str)),
            ("l", vec![], false, Some(Ty::strings())),
            ("m", vec![], false, Some(Ty::Bool)),
            ("o", vec![], false, map(Ty::Str)),
            ("p", vec![], false, map(Ty::Record(vec![names]))),
        ];
        for (name, defaults, tested, ty) in rows {
            let got = out.get(name).expect(name);
            let got = (&got.defaults, got.tested, got.kind());
            assert_eq!(got, (&defaults, tested, ty), "{name}");
        }
    }
}
