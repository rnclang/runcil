//! Template files. A template of Jinja2 that has only expressions, `if` and
//! `for` becomes a template of Runcil with an `.rclt` file. Blocks that hold
//! whole lines become sections; every other block becomes an expression in
//! its line. The module `template` of Ansible removes the line break after a
//! tag and keeps the spaces before it, and the converted text keeps both.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::args::Arg;
use crate::disk;
use crate::expr::OF_RESULTS;
use crate::jinja::{self, Args, Expr, Order};
use crate::play::{Binding, Found, Play, Reason, ident, template_file};
use crate::source::{self, Section, Template, Value};
use crate::tree::{Node, tree};
use crate::typed::{Absent, Code, Given, Part, Ty, Typed, inserted, known, level};

/// What the template that is being converted takes from the scenario. A
/// template sees only its parameters.
#[derive(Debug, Clone, Default)]
pub struct Render {
    /// The parameters: the name, the type and the value that the step gives.
    params: Vec<(String, String, String)>,
    /// The expressions that became parameters.
    passed: Vec<(Expr, Typed)>,
    /// The names of the loops around the expression, as Jinja2 has them.
    pub(crate) locals: Vec<String>,
    /// The position in an unfiltered section over a named list.
    position: Option<Position>,
    /// The names that sections and loops of the template have.
    names: HashSet<String>,
    sections: Vec<Section>,
    /// A number or a Boolean is inserted.
    numbers: bool,
    /// The line of the template with the tag that is being converted.
    at: usize,
}

impl Render {
    /// Whether a parameter, section or active loop already has this name.
    pub(crate) fn has_name(&self, name: &str) -> bool {
        self.names.contains(name)
    }
}

/// A section needs a second binding only when its body reads the position.
#[derive(Debug, Clone)]
struct Position {
    list: String,
    index: Option<String>,
}

/// A loop that only prints its value can take a record of different scalar
/// types. Its key is a string in all cases, including in a loop filter.
#[derive(Clone, Copy)]
struct LoopInput<'a> {
    list: &'a Expr,
    print_only: bool,
}

impl<'a> LoopInput<'a> {
    fn new(value: &str, list: &'a Expr, test: Option<&Expr>, body: &[Node]) -> Self {
        let independent = |e: &Expr| crate::sets::reads(e, &|n| n == value).is_none();
        let print_only = test.is_none_or(independent)
            && body.iter().all(|node| match node {
                Node::Text(..) | Node::Insert(Expr::Name(_), _) => true,
                Node::Insert(e, _) => independent(e),
                Node::If(..) | Node::For { .. } => false,
            });
        Self { list, print_only }
    }
}

/// Take a name that no parameter or loop variable already uses.
fn take_name(names: &mut HashSet<String>, base: String) -> String {
    let mut name = base.clone();
    let mut n = 1;
    while names.contains(&name) || crate::play::RESERVED.contains(&name.as_str()) {
        n += 1;
        name = format!("{base}_{n}");
    }
    names.insert(name.clone());
    name
}

/// A line of the converted template, or an insertion of lines.
enum Line {
    /// A line without its line break, and its number in the template.
    Parts(Vec<Part>, usize),
    Insertion(Insertion),
}

/// `$[...]`, which writes nothing or whole lines.
struct Insertion {
    /// The line of the template that it comes from.
    at: usize,
    /// The spaces before it. It puts them before every line that is not empty.
    indent: usize,
    code: String,
    /// Its lines end with one line break and no more, for every value.
    once: bool,
}

/// What nodes write.
#[derive(Default)]
struct Body {
    lines: Vec<Line>,
    /// What stands after the last line break of the template. A value in it can
    /// end with a line break.
    rest: Vec<Part>,
    /// The line of the template where `rest` starts.
    rest_at: usize,
}

impl Body {
    /// Notes the line of the template of the first thing that is no space.
    fn starts(&mut self, at: usize) {
        if indent_of(&self.rest).is_some() {
            self.rest_at = at;
        }
    }

    /// Adds a part that starts in the line `at` of the template.
    fn push(&mut self, part: Part, mut at: usize) {
        let Part::Text(text) = part else {
            self.starts(at);
            self.rest.push(part);
            return;
        };
        let mut rest = text.as_str();
        while let Some((before, after)) = rest.split_once('\n') {
            self.starts(at);
            push_text(&mut self.rest, before);
            let line = std::mem::take(&mut self.rest);
            self.lines.push(Line::Parts(line, self.rest_at));
            at += 1;
            rest = after;
        }
        self.starts(at);
        push_text(&mut self.rest, rest);
    }

    /// The lines of the template from which the lines of the text come.
    fn origins(&self) -> Vec<usize> {
        let lines = self.lines.iter().map(|l| match l {
            Line::Parts(_, at) | Line::Insertion(Insertion { at, .. }) => *at,
        });
        lines.chain([self.rest_at.max(1)]).collect()
    }

    /// The spaces that can go from the text of a section to its insertion.
    fn indent(&self) -> usize {
        let line = |parts: &[Part]| (!parts.is_empty()).then(|| own_indent(parts));
        let lines = self.lines.iter().filter_map(|l| match l {
            Line::Parts(parts, _) => line(parts),
            Line::Insertion(i) => Some(i.indent),
        });
        lines.chain(line(&self.rest)).min().unwrap_or(0)
    }

    /// The text of an `f|` literal or of an `.rclt` file, without the first
    /// `indent` spaces of its lines.
    fn block(&self, indent: usize) -> Result<String, Reason> {
        let line = |parts: &[Part]| {
            let text = inserted(&cut_indent(parts, indent), |t| {
                // A source file has no carriage return.
                let end = format!("$({})", source::string("\r"));
                t.replace('$', "$$").replace('\r', &end)
            });
            if text.contains('\n') {
                return Err("an expression of the template has several lines".to_owned());
            }
            Ok(text)
        };
        let mut out = String::new();
        for l in &self.lines {
            match l {
                Line::Parts(parts, _) => out.push_str(&line(parts)?),
                Line::Insertion(i) => {
                    out.push_str(&" ".repeat(i.indent - indent));
                    out.push_str(&format!("$[{}]", i.code));
                }
            }
            out.push('\n');
        }
        out.push_str(&line(&self.rest)?);
        Ok(out)
    }

    /// The text as parts, if no lines are inserted.
    fn parts(&self, indent: usize) -> Option<Vec<Part>> {
        let mut out = Vec::new();
        for l in &self.lines {
            let Line::Parts(parts, _) = l else {
                return None;
            };
            out.extend(cut_indent(parts, indent));
            push_text(&mut out, "\n");
        }
        out.extend(cut_indent(&self.rest, indent));
        Some(out)
    }

    /// Whether the text ends with one line break and no more, for every value.
    fn ends_once(&self) -> bool {
        self.rest.is_empty() && ends_once(&self.lines)
    }

    fn empty_lines(&mut self, count: usize) {
        self.lines
            .extend((0..count).map(|_| Line::Parts(Vec::new(), 1)));
    }
}

fn ends_once(lines: &[Line]) -> bool {
    match lines.split_last() {
        // Where the last lines are not written, the ones before them count.
        Some((Line::Insertion(i), before)) => i.once && ends_once(before),
        Some((Line::Parts(p, _), _)) => p.iter().any(filled) && !ends_open(p),
        None => false,
    }
}

/// The spaces before a block, if nothing else stands before it on its line.
fn indent_of(line: &[Part]) -> Option<String> {
    match line {
        [] => Some(String::new()),
        [Part::Text(t)] if t.bytes().all(|b| b == b' ') => Some(t.clone()),
        _ => None,
    }
}

/// Whether nodes write a text or a value, whatever the values are. A value can
/// be an empty text.
fn always(nodes: &[Node]) -> bool {
    nodes.iter().any(|node| match node {
        Node::Text(t, _) => !t.is_empty(),
        Node::Insert(..) => true,
        Node::If(branches, _) => {
            branches.last().is_some_and(|(test, _)| test.is_none())
                && branches.iter().all(|(_, body)| always(body))
        }
        Node::For { .. } => false,
    })
}

/// Whether nodes can write values and no text.
fn only_values(nodes: &[Node]) -> bool {
    let text = |n: &Node| matches!(n, Node::Text(t, _) if !t.is_empty());
    !nodes.iter().any(text)
        && nodes.iter().any(|node| match node {
            Node::Text(..) => false,
            Node::Insert(..) => true,
            Node::If(branches, _) => branches.iter().any(|(_, body)| only_values(body)),
            Node::For { body, .. } => only_values(body),
        })
}

/// Whether nodes write nothing, whatever the values are.
fn never(nodes: &[Node]) -> bool {
    nodes.iter().all(|node| match node {
        Node::Text(t, _) => t.is_empty(),
        Node::Insert(..) => false,
        Node::If(branches, _) => branches.iter().all(|(_, body)| never(body)),
        Node::For { body, .. } => never(body),
    })
}

/// A block that writes whole lines.
struct Whole {
    nodes: Vec<Node>,
    /// The block writes lines only where this is true.
    when: Option<Expr>,
}

/// A block as whole lines, or `None`. The spaces `before` its first tag belong
/// to its first line, and the spaces `after` its last line, which stand before
/// the next tag, to what follows it.
fn whole_lines(nodes: &[Node], before: &str, after: &str) -> Option<Whole> {
    let mut out: Vec<Node> = nodes.to_vec();
    match out.last_mut() {
        None => {
            return Some(Whole {
                nodes: out,
                when: None,
            });
        }
        Some(Node::Text(t, _)) => {
            let body = t.strip_suffix(after)?;
            let only_spaces = body.is_empty() && nodes.len() > 1;
            if !body.ends_with('\n') && !(only_spaces && ends_line(&nodes[..nodes.len() - 1])) {
                return None;
            }
            *t = body.to_owned();
        }
        Some(_) => {
            if !after.is_empty() || !ends_line(nodes) {
                return None;
            }
        }
    }
    out.retain(|n| !matches!(n, Node::Text(t, _) if t.is_empty()));
    if never(&out) {
        if !before.is_empty() {
            return None;
        }
        out.clear();
    } else if !always(&out) {
        // Where the lines are missing, the spaces around them are not.
        if !before.is_empty() || !after.is_empty() {
            return None;
        }
        return match out.as_slice() {
            // The condition of the only thing in a block is one of the block.
            [Node::If(branches, _)] if let [(Some(test), body)] = branches.as_slice() => {
                let inner = whole_lines(body, "", "")?;
                let when = match inner.when {
                    Some(e) => Expr::And(Box::new(test.clone()), Box::new(e)),
                    None => test.clone(),
                };
                Some(Whole {
                    nodes: inner.nodes,
                    when: Some(when),
                })
            }
            [
                Node::For {
                    list,
                    test: None,
                    body,
                    ..
                },
            ] if always(body) => {
                let when = Some(list.clone());
                Some(Whole { nodes: out, when })
            }
            _ => None,
        };
    }
    if !before.is_empty() {
        let at = out.first().map_or(1, Node::at);
        out.insert(0, Node::Text(before.to_owned(), at));
    }
    Some(Whole {
        nodes: out,
        when: None,
    })
}

/// The spaces after the last line break of the nodes.
fn tail(nodes: &[Node]) -> &str {
    match nodes.last() {
        Some(Node::Text(t, _)) => {
            let last = t.rsplit('\n').next().unwrap_or_default();
            if last.bytes().all(|b| b == b' ') {
                last
            } else {
                ""
            }
        }
        _ => "",
    }
}

/// The branches of an `if` as whole lines, and the spaces that stand before
/// the text after it. The spaces before the `if` go into the branch that is
/// written, so without an `else` the ones after it have to be the same.
fn whole_branches<'a>(
    branches: &'a [(Option<Expr>, Vec<Node>)],
    before: &str,
) -> Option<(Vec<Branch<'a>>, String)> {
    let complete = branches.last().is_some_and(|(test, _)| test.is_none())
        && branches.iter().all(|(_, body)| !body.is_empty());
    let after = if complete {
        tail(&branches[0].1)
    } else {
        before
    };
    let whole = branches
        .iter()
        .map(|(test, body)| Some((test, whole_lines(body, before, after)?)))
        .collect::<Option<Vec<_>>>()?;
    Some((whole, after.to_owned()))
}

type Branch<'a> = (&'a Option<Expr>, Whole);

/// Whether the text of the nodes ends with a line break wherever it is not
/// empty.
fn ends_line(nodes: &[Node]) -> bool {
    match nodes.last() {
        None => true,
        Some(Node::Text(t, _)) => t.ends_with('\n'),
        Some(Node::Insert(..)) => false,
        Some(Node::If(branches, _)) => {
            branches.iter().all(|(_, b)| ends_line(b)) && ends_line(&nodes[..nodes.len() - 1])
        }
        Some(Node::For { body, .. }) => ends_line(body) && ends_line(&nodes[..nodes.len() - 1]),
    }
}

/// The name at the start of a chain of fields.
fn root(e: &Expr) -> Option<&str> {
    match e {
        Expr::Name(n) => Some(n),
        Expr::Attr(b, _) => root(b),
        Expr::Index(b, i) if matches!(**i, Expr::Int(_)) => root(b),
        Expr::Filter(b, filter, _) if filter == "dict2items" => root(b),
        // A template cannot have a result, so it gets the answer.
        Expr::Test(b, test, _) if OF_RESULTS.contains(&test.as_str()) => root(b),
        _ => None,
    }
}

/// A name for the parameter that holds the value of a chain of fields.
fn param_name(e: &Expr) -> String {
    match e {
        Expr::Name(n) => n.strip_prefix("ansible_").unwrap_or(n).to_owned(),
        Expr::Attr(b, n) if matches!(b.as_ref(), Expr::Name(f) if f == "ansible_facts") => {
            n.clone()
        }
        Expr::Attr(b, n) => format!("{}_{n}", param_name(b)),
        Expr::Index(b, _) => format!("{}_item", param_name(b)),
        Expr::Filter(b, _, _) => format!("{}_items", param_name(b)),
        Expr::Test(b, test, _) => format!("{}_{test}", param_name(b)),
        Expr::Op(jinja::Op::In, a, b) => match (a.as_ref(), b.as_ref()) {
            (Expr::Str(group), _) | (_, Expr::Attr(_, group)) => format!("in_{group}"),
            _ => "member".into(),
        },
        _ => "value".into(),
    }
}

impl Play<'_> {
    /// The value of an expression that a template reads from the scenario: a
    /// parameter of the template. `None` if the expression is not one.
    pub(crate) fn passed(
        &mut self,
        e: &Expr,
        want: Option<&Ty>,
        line: usize,
    ) -> Option<Result<Typed, Reason>> {
        // Capture the element together with its index expression. Passing
        // just the list would leave the task's element outside the template.
        let name = match e {
            Expr::Index(base, at) if self.position_binding(base, at).is_some() => root(base)?,
            _ if let Some(search) = self.searched(e) => search,
            _ if crate::passwd::home(e).is_some() => "ansible_facts",
            _ => root(e)?,
        };
        let render = self.st.render.as_mut()?;
        if render.locals.iter().any(|l| l == name) {
            return None;
        }
        // The account of a preceding task is not that of a name in here.
        let account = crate::passwd::home(e);
        if let Some(key) = account.as_ref().and_then(root)
            && render.locals.iter().any(|l| l == key)
        {
            return Some(Err(
                "the home directory needs the key of the preceding getent passwd task, and here a name of the template has it".into(),
            ));
        }
        // A nested loop has its own position. Its comprehension has no
        // index binding, so it must never read the index of the section.
        if name == "loop"
            && render.locals.len() == 1
            && let Some(position) = &mut render.position
            && let Expr::Attr(base, field) = e
            && matches!(base.as_ref(), Expr::Name(_))
            && matches!(field.as_str(), "index" | "last")
        {
            let index = position
                .index
                .get_or_insert_with(|| take_name(&mut render.names, "loop_index".into()));
            let one_based = format!("{index} + 1");
            return Some(Ok(if field == "index" {
                Typed::new(one_based, Ty::Int, level::SUM)
            } else {
                Typed::new(
                    format!("{one_based} == len({})", position.list),
                    Ty::Bool,
                    level::TEST,
                )
            }));
        }
        if name == "ansible_managed" {
            return Some(Ok(Typed::text("Ansible managed")));
        }
        if let Some((_, t)) = render.passed.iter().find(|(p, _)| p == e) {
            let mut t = t.clone();
            if self.st.known.contains(&t.code) {
                t.absent = Absent::Never;
            }
            return Some(Ok(t));
        }
        let render = self.st.render.take();
        let known = std::mem::take(&mut self.st.known);
        let value = self.expr(e, want, line);
        self.st.known = known;
        self.st.render = render;
        Some(value.and_then(|t| self.pass(e, t)))
    }

    /// Makes a value of the scenario a parameter of the template.
    pub(crate) fn pass(&mut self, e: &Expr, t: Typed) -> Result<Typed, Reason> {
        let render = self.st.render.as_ref();
        if let Some((_, t)) = render.and_then(|r| r.passed.iter().find(|(p, _)| p == e)) {
            return Ok(t.clone());
        }
        if t.is_nothing() {
            return Ok(t);
        }
        // A literal needs no parameter.
        let number = t.code.bytes().all(|b| b.is_ascii_digit());
        let text = |parts: &Vec<Part>| parts.iter().all(|p| matches!(p, Part::Text(_)));
        let literal = t.known.is_some() && t.parts.as_ref().is_some_and(text);
        if t.constant().is_some() || number || literal {
            return Ok(t);
        }
        let ty = match t.ty {
            Ty::Distribution | Ty::Family | Ty::Encoded => "string".to_owned(),
            Ty::Major | Ty::Mode => "int".to_owned(),
            _ => self.type_text(&t.ty, &param_name(e))?,
        };
        let undefined = matches!(t.absent, Absent::Undefined(_));
        let value = match (&t.absent, e) {
            (Absent::Undefined(name), Expr::Name(_)) if !crate::inventory::is_login(name) => {
                t.code.clone()
            }
            (Absent::Undefined(_), _) => format!("{} ?? null", t.at(level::OR)),
            _ => t.clone().present()?.code,
        };
        let base = ident(&param_name(e));
        let render = self.st.render.as_mut().ok_or("no template")?;
        let name = take_name(&mut render.names, base);
        let ty = if undefined { format!("{ty}?") } else { ty };
        render.params.push((name.clone(), ty, value));
        let out = Typed {
            absent: if undefined { t.absent } else { Absent::Never },
            known: t.known,
            given: t.given,
            secret: t.secret,
            ..Typed::new(name, t.ty, level::ATOM)
        };
        render.passed.push((e.clone(), out.clone()));
        Ok(out)
    }

    /// Runs `f` where the name of a loop is bound, and gives the name that it
    /// has in the converted template or string.
    pub(crate) fn with_local<T>(
        &mut self,
        name: &str,
        (ty, given): (Ty, Given),
        f: impl FnOnce(&mut Self, &str) -> Result<T, Reason>,
    ) -> Result<T, Reason> {
        let own = self.loop_name(name);
        self.push_local(name, &own, ty, given);
        if let Some(render) = self.st.render.as_mut() {
            render.locals.push(name.to_owned());
        }
        let out = f(self, &own);
        self.pop_local();
        if let Some(render) = self.st.render.as_mut() {
            render.locals.pop();
            render.names.remove(&own);
        } else if name == crate::lists::ELEMENT {
            self.st.used.remove(&own);
        }
        // Keep a comprehension name reserved in the scenario. A later
        // insertion can declare a parameter even after this scope ends.
        out
    }

    /// Reserve a loop variable in the template or in the surrounding scenario.
    fn loop_name(&mut self, name: &str) -> String {
        let base = if name == crate::lists::ELEMENT {
            "x".to_owned()
        } else {
            ident(name)
        };
        match self.st.render.as_mut() {
            Some(render) => take_name(&mut render.names, base),
            None => self.free_ident(&base),
        }
    }

    /// Runs `f` where the names of a loop are bound. It gets what stands
    /// behind `each`, or `inline` behind the `for` of an expression, which has
    /// one name. For a list it also gets the source of the list.
    /// `guard` is the condition around a section, which its list does not see.
    fn over<T>(
        &mut self,
        (name, key): (&str, Option<&(String, Order)>),
        input: LoopInput<'_>,
        guard: Option<&Typed>,
        inline: bool,
        line: usize,
        f: impl FnOnce(&mut Self, String, Option<&str>) -> Result<T, Reason>,
    ) -> Result<T, Reason> {
        let list = input.list;
        let Some((key, order)) = key else {
            let (mut items, ty) = self.loop_list(list, line)?;
            outside(&mut items, guard, "[]");
            return self.with_local(name, ty, |p, own| {
                f(p, format!("{own} in {}", items.code), Some(&items.code))
            });
        };
        // Pass the entries as a unit. A record with punctuation in a
        // key cannot be a template parameter. Asking for a map of strings
        // first would also turn false in a task variable into "False",
        // which would pass a truth test.
        if let Expr::Name(var) = list
            && match self.lookup(var) {
                Some(Found::Value(Arg::Map(fields))) => {
                    !fields.is_empty() && fields.iter().all(|(k, _)| k.string)
                }
                Some(Found::Bound(b)) => matches!(b.ty, Ty::Record(_)),
                _ => false,
            }
        {
            return self.over_known((name, key), *order, input, guard, line, |p, each| {
                f(p, each, None)
            });
        }
        let want = Ty::Map(Box::new(Ty::Str));
        let before = self.st.clone();
        let seen = self.expr(list, Some(&want), line)?;
        let value = match seen.ty {
            Ty::Map(value) if seen.given.keys().is_none() => value,
            _ => {
                self.st = before;
                return self.over_known((name, key), *order, input, guard, line, |p, each| {
                    f(p, each, None)
                });
            }
        };
        self.st = before;
        if self.st.render.is_none() {
            return Err(
                "a loop over a mapping in a string needs fixed keys in a known order".into(),
            );
        }
        let mut map = self.expr(list, Some(&want), line)?.present()?;
        outside(&mut map, guard, "{}");
        match order {
            Order::Input => self.note(line, format!("the entries of {} come in the order of their keys, and Ansible keeps the order of the input", map.code)),
            Order::Folded => self.note(line, "the keys with capital letters come before the others, and dictsort ignores the case".into()),
            Order::Sorted => {}
        }
        let own_key = self.loop_name(key);
        let (own, value) = if inline {
            let other = value.stand_in().ok_or(
                "a loop over a mapping of mappings is converted only for whole lines that stand in no other loop",
            )?;
            let binding = Binding {
                absent: Absent::Null(other),
                ..Binding::new(format!("{}[{own_key}]", map.at(level::ATOM)), *value)
            };
            (None, binding)
        } else {
            let own = self.loop_name(name);
            (Some(own.clone()), Binding::new(own, *value))
        };
        let each = match &own {
            Some(own) => format!("{own_key}, {own} in {}", map.code),
            None => format!("{own_key} in keys({})", map.code),
        };
        let bound = [
            (key.as_str(), Binding::new(own_key.clone(), Ty::Str)),
            (name, value),
        ];
        let out = self.with_bound(bound, |p| f(p, each, None));
        if let Some(render) = self.st.render.as_mut() {
            render.names.remove(&own_key);
            own.iter().for_each(|own| {
                render.names.remove(own);
            });
        }
        out
    }

    /// A loop over a mapping whose keys the input gives: over a list of its
    /// entries.
    fn over_known<T>(
        &mut self,
        (name, key): (&str, &str),
        order: Order,
        input: LoopInput<'_>,
        guard: Option<&Typed>,
        line: usize,
        f: impl FnOnce(&mut Self, String) -> Result<T, Reason>,
    ) -> Result<T, Reason> {
        let mut args = Args::default();
        if input.print_only {
            args.named
                .push((crate::lists::PRINT_VALUES.into(), Expr::Bool(true)));
        }
        if order != Order::Input {
            args.named.push((
                crate::lists::FOLDED.into(),
                Expr::Bool(order == Order::Folded),
            ));
        }
        let items = Expr::Filter(Box::new(input.list.clone()), "dict2items".into(), args);
        let (mut items, (ty, _)) = self.loop_list(&items, line)?;
        outside(&mut items, guard, "[]");
        let Ty::Record(fields) = ty else {
            return Err("the entries of the mapping are not converted".into());
        };
        let own = self.loop_name("item");
        let field = |of: &str| {
            let ty = fields.iter().find(|f| f.name == of).map(|f| f.ty.clone());
            Binding::new(format!("{own}.{of}"), ty.unwrap_or(Ty::Str))
        };
        let bound = [(key, field("key")), (name, field("value"))];
        let each = format!("{own} in {}", items.code);
        let out = self.with_bound(bound, |p| f(p, each));
        if let Some(render) = self.st.render.as_mut() {
            render.names.remove(&own);
        }
        out
    }

    /// Runs `f` where the names of a loop over a mapping are bound.
    fn with_bound<T>(
        &mut self,
        bound: [(&str, Binding); 2],
        f: impl FnOnce(&mut Self) -> Result<T, Reason>,
    ) -> Result<T, Reason> {
        let count = bound.len();
        for (name, binding) in bound {
            self.push_binding(name, binding);
            if let Some(render) = self.st.render.as_mut() {
                render.locals.push(name.to_owned());
            }
        }
        let out = f(self);
        for _ in 0..count {
            self.pop_local();
            if let Some(render) = self.st.render.as_mut() {
                render.locals.pop();
            }
        }
        out
    }

    /// The list of a loop, and the type and the texts of its elements.
    fn loop_list(&mut self, list: &Expr, line: usize) -> Result<(Typed, (Ty, Given)), Reason> {
        let list = self.expr(list, Some(&Ty::strings()), line)?.present()?;
        let given = list.given.element();
        match list.ty.clone() {
            Ty::List(t) => Ok((list, (*t, given))),
            _ => Err("a for over a value that is no list is not converted".into()),
        }
    }

    /// The text of the nodes as parts of one line.
    pub(crate) fn inline(&mut self, nodes: &[Node], line: usize) -> Result<Vec<Part>, Reason> {
        let mut out = Vec::new();
        for node in nodes {
            match node {
                Node::Text(t, _) => out.push(Part::Text(t.clone())),
                Node::Insert(e, at) => {
                    self.at(*at);
                    let t = self.inserted(e, line)?;
                    self.note_quotes(&out, &t.code, line)?;
                    if let Some(render) = self.st.render.as_mut() {
                        render.numbers |= matches!(t.ty, Ty::Int | Ty::Float | Ty::Bool);
                    }
                    out.extend(t.into_parts()?);
                }
                Node::If(branches, _) => {
                    self.at(node.at());
                    let text = self.choice(branches, line)?;
                    out.push(Part::Code(text));
                }
                Node::For {
                    name,
                    key,
                    list,
                    test,
                    body,
                    at,
                } => {
                    self.at(*at);
                    // An empty literal contributes no text. Its elements have
                    // no type and its body and condition are never evaluated.
                    if key.is_none() && matches!(list, Expr::List(values) if values.is_empty()) {
                        continue;
                    }
                    let names = (name.as_str(), key.as_ref());
                    let items = self.comprehension(names, list, test.as_ref(), body, line)?;
                    out.push(Part::Code(string_code(
                        format!("join({items}, \"\")"),
                        level::ATOM,
                    )));
                }
            }
        }
        Ok(out)
    }

    /// The branches of an `if` as one expression.
    fn choice(
        &mut self,
        branches: &[(Option<Expr>, Vec<Node>)],
        line: usize,
    ) -> Result<Code, Reason> {
        let Some(((test, body), rest)) = branches.split_first() else {
            return Ok(choice_code(Typed::text("")));
        };
        let Some(test) = test else {
            return Ok(choice_code(Typed::joined(self.inline(body, line)?)));
        };
        let test = self.truth(test, line)?;
        // The other branches never stand in the text.
        match test.constant() {
            Some(true) => return Ok(choice_code(Typed::joined(self.inline(body, line)?))),
            Some(false) => return self.choice(rest, line),
            None => {}
        }
        let then = self.under(&test.yes, |p| p.inline(body, line))?;
        let then = Typed::joined(then);
        let other = self.under(&test.no, |p| p.choice(rest, line))?;
        Ok(Code {
            given: then.given.clone().or(other.given),
            ..string_code(
                format!(
                    "{} if {} else {}",
                    then.at(level::ELSE),
                    test.at(level::ELSE),
                    other.code
                ),
                level::IF,
            )
        })
    }

    /// `[body for name in list when test]`.
    fn comprehension(
        &mut self,
        names: (&str, Option<&(String, Order)>),
        list: &Expr,
        test: Option<&Expr>,
        body: &[Node],
        line: usize,
    ) -> Result<String, Reason> {
        let input = LoopInput::new(names.0, list, test, body);
        self.over(names, input, None, true, line, |p, each, _| {
            let test = test.map(|t| p.truth(t, line)).transpose()?;
            let known = test.as_ref().map(|t| t.yes.clone()).unwrap_or_default();
            let body = p.under(&known, |p| p.inline(body, line))?;
            let when = test
                .map(|t| format!(" when {}", t.code))
                .unwrap_or_default();
            Ok(format!("[{} for {each}{when}]", Typed::joined(body).code))
        })
    }

    /// The lines of the nodes. A block of whole lines becomes a section, or
    /// inside of a loop, whose name a section does not see, the expression of
    /// a `$[...]`. `guard` is the condition of the sections around the nodes.
    fn lines(
        &mut self,
        nodes: &[Node],
        guard: Option<&Typed>,
        line: usize,
    ) -> Result<Body, Reason> {
        let mut out = Body::default();
        for node in nodes {
            match node {
                Node::Text(..) | Node::Insert(..) => {}
                Node::If(branches, tags) => {
                    let whole = indent_of(&out.rest).and_then(|i| whole_branches(branches, &i));
                    if let Some((branches, after)) = whole {
                        out.rest.clear();
                        self.if_sections(&branches, tags, guard, line, &mut out)?;
                        push_text(&mut out.rest, &after);
                        continue;
                    }
                }
                Node::For {
                    at,
                    name,
                    key,
                    list,
                    test,
                    body,
                } => {
                    let names = (name.as_str(), key.as_ref());
                    let whole = indent_of(&out.rest).and_then(|i| whole_lines(body, &i, &i));
                    if let Some(body) = whole {
                        self.at(*at);
                        if body.nodes.is_empty() {
                            continue;
                        }
                        let test = match (test.clone(), body.when) {
                            (Some(a), Some(b)) => Some(Expr::And(Box::new(a), Box::new(b))),
                            (a, b) => a.or(b),
                        };
                        let insertion =
                            self.for_section(names, list, test.as_ref(), &body.nodes, guard, line)?;
                        out.lines.push(Line::Insertion(insertion));
                        continue;
                    }
                }
            }
            for part in self.inline(std::slice::from_ref(node), line)? {
                if let Part::Code(c) = &part {
                    self.at(node.at());
                    crate::line::between_quotes(&out.rest, &c.code)?;
                }
                out.push(part, node.at());
            }
        }
        Ok(out)
    }

    fn in_loop(&self) -> bool {
        self.st
            .render
            .as_ref()
            .is_some_and(|r| !r.locals.is_empty())
    }

    fn if_sections(
        &mut self,
        branches: &[Branch<'_>],
        tags: &[usize],
        guard: Option<&Typed>,
        line: usize,
        out: &mut Body,
    ) -> Result<(), Reason> {
        if branches.iter().all(|(_, body)| body.nodes.is_empty()) {
            return Ok(());
        }
        // What the branches before this one tell.
        let mut before: Option<Typed> = None;
        for ((test, body), tag) in branches.iter().zip(tags) {
            let known = before.as_ref().map(|b| b.yes.clone()).unwrap_or_default();
            self.at(*tag);
            let own = match test {
                Some(test) => self.under(&known, |p| p.truth(test, line))?,
                None => Typed::bool(true),
            };
            let when = match &before {
                Some(b) => crate::expr::both(b.clone(), own.clone()),
                None => own.clone(),
            };
            let not = own.negated();
            before = Some(match before {
                Some(b) => crate::expr::both(b, not),
                None => not,
            });
            // A block without lines is no empty line.
            let chosen = when.clone();
            let when = match &body.when {
                Some(e) if when.constant() != Some(false) => {
                    let filled = self.under(&when.yes, |p| p.truth(e, line))?;
                    crate::expr::both(when, filled)
                }
                _ => when,
            };
            let body = &body.nodes;
            if body.is_empty() || when.constant() == Some(false) {
                continue;
            }
            if when.constant() == Some(true) {
                let body = self.lines(body, guard, line)?;
                out.lines.extend(body.lines);
                out.rest.extend(body.rest);
                out.rest_at = body.rest_at;
                continue;
            }
            let known = when.yes.clone();
            if self.in_loop() {
                let text = self.under(&known, |p| p.inline(body, line))?;
                let mut lines = fragment(text, *tag);
                lines.code = format!("[{}] if {} else []", lines.code, when.at(level::ELSE));
                out.lines.push(Line::Insertion(lines));
                continue;
            }
            let guarded = |t: Typed| match guard {
                Some(g) => crate::expr::both(g.clone(), t),
                None => t,
            };
            let (when, inner) = (guarded(when), guarded(chosen));
            let lines = self.under(&known, |p| p.lines(body, Some(&inner), line))?;
            self.at(*tag);
            let hint = match test {
                Some(test) => section_name(test),
                None => "other_lines".into(),
            };
            let insertion = self.section(&hint, None, Some(when.code), &lines)?;
            out.lines.push(Line::Insertion(insertion));
        }
        Ok(())
    }

    fn for_section(
        &mut self,
        names: (&str, Option<&(String, Order)>),
        list: &Expr,
        test: Option<&Expr>,
        body: &[Node],
        guard: Option<&Typed>,
        line: usize,
    ) -> Result<Insertion, Reason> {
        let at = self.st.render.as_ref().map_or(1, |r| r.at);
        let input = LoopInput::new(names.0, list, test, body);
        if self.in_loop() {
            return self.over(names, input, None, true, line, |p, each, _| {
                let test = test.map(|t| p.truth(t, line)).transpose()?;
                let known = test.as_ref().map(|t| t.yes.clone()).unwrap_or_default();
                let body = p.under(&known, |p| p.inline(body, line))?;
                let mut lines = fragment(body, at);
                let when = test
                    .map(|t| format!(" when {}", t.code))
                    .unwrap_or_default();
                lines.code = format!("[{} for {each}{when}]", lines.code);
                Ok(lines)
            });
        }
        let hint = section_name(list);
        let (each, when, lines) =
            self.over(names, input, guard, false, line, |p, mut each, items| {
                let test = test.map(|t| p.truth(t, line)).transpose()?;
                let known = test.as_ref().map(|t| t.yes.clone()).unwrap_or_default();
                // Jinja2 counts only the items that pass a loop filter.
                // A section counts every item, even if its when skips one.
                // The list expression already includes any transformations.
                // Only list sections supply items here. Mapping loops do not.
                if test.is_none()
                    && let Some(items) = items
                {
                    p.st.render.as_mut().ok_or("no template")?.position = Some(Position {
                        list: items.to_owned(),
                        index: None,
                    });
                }
                let lines = p.under(&known, |p| p.lines(body, None, line));
                let render = p.st.render.as_mut().ok_or("no template")?;
                if let Some(index) = render.position.take().and_then(|pos| pos.index) {
                    render.names.remove(&index);
                    each = format!("{index}, {each}");
                }
                let lines = lines?;
                let when = match (guard, test) {
                    (Some(g), Some(t)) => Some(crate::expr::both(g.clone(), t).code),
                    (Some(g), None) => Some(g.code.clone()),
                    (None, t) => t.map(|t| t.code),
                };
                Ok((each, when, lines))
            })?;
        self.at(at);
        self.section(&hint, Some(each), when, &lines)
    }

    /// Notes the line of the template with the tag that is being converted.
    fn at(&mut self, line: usize) {
        if let Some(render) = self.st.render.as_mut() {
            render.at = line;
        }
    }

    /// Declares a section and gives its insertion.
    fn section(
        &mut self,
        hint: &str,
        each: Option<String>,
        when: Option<String>,
        body: &Body,
    ) -> Result<Insertion, Reason> {
        let indent = body.indent();
        let block = body.block(indent)?;
        let parts = body.parts(indent);
        let one_line = body.rest.is_empty()
            && matches!(body.lines.as_slice(), [Line::Parts(p, _)] if !ends_open(p));
        let text = match parts {
            _ if source::fits_block(&block) && !one_line => Value::Insert(block),
            Some(parts) => Value::Expr(Typed::joined(without_break(parts)).code),
            None => return Err("a line of the template ends with spaces inside a block".into()),
        };
        let lines = match text {
            // The first line is the one with the key of the text.
            Value::Insert(_) => [&body.origins()[..1], &body.origins()].concat(),
            _ => body.origins()[..1].to_vec(),
        };
        Ok(Insertion {
            at: self.st.render.as_ref().map_or(1, |r| r.at),
            indent,
            code: self.declare_section(hint, each, when, text, lines)?,
            once: body.ends_once(),
        })
    }

    /// Declares a section with a name like `hint`, and gives its name.
    fn declare_section(
        &mut self,
        hint: &str,
        each: Option<String>,
        when: Option<String>,
        text: Value,
        lines: Vec<usize>,
    ) -> Result<String, Reason> {
        let base = ident(hint);
        let render = self.st.render.as_mut().ok_or("no template")?;
        let mut name = base.clone();
        let mut n = 1;
        while render.names.contains(&name) || crate::play::RESERVED.contains(&name.as_str()) {
            n += 1;
            name = format!("{base}_{n}");
        }
        render.names.insert(name.clone());
        render.sections.push(Section {
            name: name.clone(),
            each,
            when,
            text,
            at: render.at,
            lines,
        });
        Ok(name)
    }

    /// The content for a template: the call of `render`, or `@embed` for a
    /// file without marks of Jinja2.
    pub(crate) fn rendered(
        &mut self,
        source: crate::sources::FileSource,
        blocks: jinja::Blocks,
        line: usize,
    ) -> Result<String, Reason> {
        let anchored = source.anchored;
        let found = source.path;
        let src = source.name.as_str();
        let text = String::from_utf8(source.bytes)
            .map_err(|_| format!("the template {src} cannot be read: the file is not UTF-8"))?;
        if text.contains(['\r', '\0']) || text.starts_with('\u{feff}') {
            return Err(format!(
                "the template {src} has carriage returns, a byte order mark or a character U+0000, which .rclt files do not keep"
            ));
        }
        let stem = src.strip_suffix(".j2").unwrap_or(src);
        let of = |reason: String| format!("{reason}, in the template {src}");
        if !jinja::has_marks(&text) {
            return self.plain_text(stem, &text, &found);
        }
        let dirs = self.search();
        let parts = std::cell::RefCell::new(Vec::new());
        let files = |name: &str| {
            if anchored {
                return None;
            }
            let path = template_file(&dirs, name)?;
            parts.borrow_mut().push((name.to_owned(), path.clone()));
            disk::text(&path).ok()
        };
        // Jinja2 drops the last line break of a template.
        let (blocks, pieces) = jinja::template(text.strip_suffix('\n').unwrap_or(&text), blocks)
            .map_err(|e| format!("the template {src} is not converted: {e}"))?;
        let nodes = tree(pieces, blocks, &files).map_err(of)?;
        for (name, path) in parts.take() {
            crate::sources::not_of_a_caller(self, "templates", &name, &path)?;
        }
        let before = self.st.render.replace(Render::default());
        let body = self
            .lines(&nodes, None, line)
            .and_then(|body| self.end_of_text(body, &nodes, &text));
        let render = std::mem::replace(&mut self.st.render, before).unwrap_or_default();
        let (body, sure) = body.map_err(|reason| match render.at {
            0 => of(reason),
            at => format!("{}, line {at}", of(reason)),
        })?;
        if nodes.iter().all(|n| matches!(n, Node::Text(..))) {
            let text = known(&body.parts(0).unwrap_or_default()).unwrap_or_default();
            return self.plain_text(stem, &text, &found);
        }
        let lines = body.origins();
        let body = body.block(0).map_err(of)?;
        let mut texts = render.sections.iter().map(|s| match &s.text {
            Value::Expr(text) | Value::Insert(text) => text.as_str(),
            _ => "",
        });
        if has_null(&body) || texts.any(has_null) {
            return Err(of("a character U+0000 is not converted".into()));
        }
        if !sure {
            self.note(line, format!(
                "the file can have one line break more or less at its end than with Ansible, because the number depends on the values: end the template {src} with a line of text"
            ));
        }
        let path = PathBuf::from("templates").join(format!("{stem}.rclt"));
        self.declare_template(stem, path, render, (body, lines), &found)
    }

    /// What Ansible does with the end of a result: it adds line breaks until
    /// there are as many as at the end of the template, but not to a result
    /// without a text or a value, and not to a number or a Boolean. The nodes are those of
    /// the template without its last line break. `false` stands for a result
    /// that can have another number of line breaks.
    fn end_of_text(
        &mut self,
        mut body: Body,
        nodes: &[Node],
        text: &str,
    ) -> Result<(Body, bool), Reason> {
        let numbers = self.st.render.as_ref().is_some_and(|r| r.numbers);
        let wanted = text.len() - text.trim_end_matches('\n').len();
        if wanted == 0 || numbers && matches!(nodes, [Node::Insert(..)]) {
            return Ok((body, true));
        }
        let mut sure = !(numbers && only_values(nodes));
        // The last line that is not empty, and the line breaks after it.
        let mut last = std::mem::take(&mut body.rest);
        let mut at = body.rest_at.max(1);
        let mut found = 0;
        while last.is_empty() && matches!(body.lines.last(), Some(Line::Parts(..))) {
            if let Some(Line::Parts(parts, line)) = body.lines.pop() {
                last = parts;
                at = line;
                found += 1;
            }
        }
        let missing = wanted.saturating_sub(found);
        let filled = last.iter().any(filled);
        if last.is_empty() {
            body.empty_lines(match body.lines.is_empty() {
                true if found == 0 => 0,
                true => found + missing,
                // The lines of the insertion bring one line break.
                false => {
                    sure &= wanted == 1 || missing == 0 || ends_once(&body.lines);
                    found + missing.saturating_sub(1)
                }
            });
        } else if missing == 1 && !(filled && !ends_open(&last)) {
            // An insertion adds a line break where the text has none, and
            // writes nothing for an empty text. As the only thing in a file,
            // an empty value gets the line break too.
            let first = body.lines.is_empty();
            let fixed = body.lines.iter().any(|l| matches!(l, Line::Parts(..)));
            let whole = first && always(nodes);
            sure &= filled || fixed || whole || first && !only_values(nodes);
            let value = Typed::joined(last);
            let when = (!filled && !whole).then(|| format!("{} != \"\"", value.at(level::SUM)));
            self.at(at);
            let value = Value::Expr(value.code);
            let code = self.declare_section("last_line", None, when, value, vec![at])?;
            body.lines.push(Line::Insertion(Insertion {
                at,
                indent: 0,
                code,
                once: false,
            }));
            body.empty_lines(found);
        } else {
            sure &= missing == 0 || filled && !ends_open(&last);
            body.lines.push(Line::Parts(last, at));
            body.empty_lines(found + missing - 1);
        }
        Ok((body, sure))
    }

    fn declare_template(
        &mut self,
        stem: &str,
        path: PathBuf,
        render: Render,
        (body, lines): (String, Vec<usize>),
        from: &Path,
    ) -> Result<String, Reason> {
        let args: Vec<(String, String)> = render
            .params
            .iter()
            .map(|(name, _, value)| (name.clone(), value.clone()))
            .collect();
        let base = crate::play::param_ident(
            &PathBuf::from(stem)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        );
        let mut n = 1;
        let name = loop {
            let (name, file) = if n == 1 {
                (base.clone(), path.clone())
            } else {
                let file = path.with_extension(format!("{n}.rclt"));
                (format!("{base}_{n}"), file)
            };
            let template = Template {
                name: name.clone(),
                params: render
                    .params
                    .iter()
                    .map(|(name, ty, _)| (name.clone(), ty.clone()))
                    .collect(),
                sections: render.sections.clone(),
                source: format!("./{}", file.to_string_lossy().replace('\\', "/")),
            };
            let known = self.st.file.templates.iter().find(|t| t.name == name);
            let written = self.st.embedded.iter().find(|(p, _)| *p == file);
            let same = known.is_none_or(|t| *t == template)
                && written.is_none_or(|(_, b)| b == body.as_bytes())
                && self
                    .project
                    .claim(&self.out.join(&file), body.as_bytes(), Some(from));
            if same {
                self.project.origin(self.out.join(&file), from, &lines);
                if known.is_none() {
                    let place = (from.to_string_lossy().into_owned(), 1);
                    self.st.names.insert(name.clone(), place);
                    self.st.file.templates.push(template);
                }
                if written.is_none() {
                    self.st.embedded.push((file, body.into_bytes()));
                }
                break name;
            }
            n += 1;
        };
        let mut words = vec![name];
        words.extend(args.iter().map(|(name, value)| format!("{name}: {value}")));
        let line = format!("render({})", words.join(", "));
        Ok(if line.len() > 90 && words.len() > 2 {
            format!("render(\n{},\n)", words.join(",\n"))
        } else {
            line
        })
    }
}

/// A text that one branch of an `if` writes.
fn choice_code(t: Typed) -> Code {
    Code {
        given: t.given,
        ..string_code(t.code, t.level)
    }
}

pub(crate) fn string_code(code: String, level: u8) -> Code {
    Code {
        code,
        level,
        string: true,
        known: None,
        given: Given::default(),
    }
}

fn push_text(line: &mut Vec<Part>, text: &str) {
    if text.is_empty() {
        return;
    }
    match line.last_mut() {
        Some(Part::Text(t)) => t.push_str(text),
        _ => line.push(Part::Text(text.to_owned())),
    }
}

/// The list of a section stands outside the condition around it. Where only
/// that condition says that the list is there, another value stands in.
fn outside(items: &mut Typed, guard: Option<&Typed>, other: &str) {
    if let Some(g) = guard.filter(|g| g.yes.iter().any(|known| reads(&items.code, known))) {
        items.code = if g.yes.contains(&items.code) {
            format!("{} ?? {other}", items.code)
        } else {
            let when = g.at(level::ELSE);
            format!("{} if {when} else {other}", items.at(level::ELSE))
        };
        items.level = level::ELSE;
    }
}

/// Whether the source `code` has the reference `path`, and not only a longer
/// name with the same letters.
fn reads(code: &str, path: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices(path).any(|(i, _)| {
        !code[..i].ends_with(|c| part(c) || c == '.') && !code[i + path.len()..].starts_with(part)
    })
}

/// The name of a section from the names in its list or its condition.
fn section_name(e: &Expr) -> String {
    format!("{}_lines", subject(e))
}

/// The variable that a list or a condition is about.
fn subject(e: &Expr) -> String {
    match e {
        Expr::Name(_) | Expr::Attr(..) => param_name(e),
        Expr::Not(a) => format!("no_{}", subject(a)),
        Expr::And(a, _)
        | Expr::Or(a, _)
        | Expr::Op(_, a, _)
        | Expr::Test(a, ..)
        | Expr::Filter(a, ..) => subject(a),
        _ => "more".into(),
    }
}

fn cut_indent(parts: &[Part], indent: usize) -> Vec<Part> {
    let mut out = parts.to_vec();
    if let Some(Part::Text(t)) = out.first_mut() {
        *t = t.get(indent..).unwrap_or_default().to_owned();
    }
    out.retain(|p| !matches!(p, Part::Text(t) if t.is_empty()));
    out
}

/// Whether a text of a converted template has a character U+0000, or its escape
/// in an expression. No converted template writes one.
fn has_null(text: &str) -> bool {
    text.contains('\0') || text.replace("\\\\", "").contains("\\u0000")
}

/// Whether `test` holds for a text that the part can have.
fn can(part: &Part, test: fn(&str) -> bool) -> bool {
    match part {
        Part::Text(t) => test(t),
        Part::Code(c) => match &c.known {
            Some(text) => test(text),
            // Another text than the given ones is a plain word.
            None => !c.given.all || c.given.texts.iter().any(|t| test(t)),
        },
        Part::Words(_) => true,
    }
}

/// Whether the part can bring a line break.
fn breaks(part: &Part) -> bool {
    can(part, |t| t.contains('\n'))
}

/// Whether the part is no empty text, for every value.
fn filled(part: &Part) -> bool {
    !can(part, str::is_empty)
}

/// Whether the text of the parts can end with a line break.
fn ends_open(parts: &[Part]) -> bool {
    let end = parts.iter().rev().take_while(|p| !filled(p)).count();
    let last = parts.len().saturating_sub(end + 1);
    parts[last..].iter().any(|p| can(p, |t| t.ends_with('\n')))
}

/// The spaces before a line that can stand before the insertion of the line:
/// none if a value can bring a line break, because Ansible does not indent the
/// line after it, and none if the line can have nothing else.
fn own_indent(parts: &[Part]) -> usize {
    let Some(Part::Text(t)) = parts.first() else {
        return 0;
    };
    let spaces = t.bytes().take_while(|b| *b == b' ').count();
    let more = t.len() > spaces || parts[1..].iter().any(filled);
    if more && !parts.iter().any(breaks) {
        spaces
    } else {
        0
    }
}

/// The text of an insertion, which removes one line break at the end: the
/// parts without theirs, unless another one can stand before it.
fn without_break(mut parts: Vec<Part>) -> Vec<Part> {
    if let Some((Part::Text(last), before)) = parts.split_last_mut()
        && let Some(text) = last.strip_suffix('\n')
        && !text.ends_with('\n')
        && !(text.is_empty() && ends_open(before))
    {
        *last = text.to_owned();
    }
    parts
}

/// The lines of a block in a loop. The code is the text of one insertion.
fn fragment(parts: Vec<Part>, at: usize) -> Insertion {
    let mut body = Body::default();
    parts.into_iter().for_each(|p| body.push(p, at));
    let indent = body.indent();
    let text = without_break(body.parts(indent).unwrap_or_default());
    Insertion {
        at,
        indent,
        code: Typed::joined(text).code,
        once: body.ends_once(),
    }
}
