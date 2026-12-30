//! A template of Jinja2 as a tree of its blocks. The values of `set`, the
//! macros and the included files stand in the places that read them, so the
//! tree has only texts, expressions, conditions and loops.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::{collections::HashMap, mem};

use crate::jinja::{self, Args, Blocks, Expr, Op, Order, Piece};
use crate::play::Reason;
use crate::sets::Names;

/// A part of a template with its blocks. The numbers are lines of the
/// template, counted from 1.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Node {
    Text(String, usize),
    Insert(Expr, usize),
    /// The branches of an `if`, each with its condition. `else` has none. The
    /// lines are those of their tags.
    If(Vec<(Option<Expr>, Vec<Node>)>, Vec<usize>),
    /// `for name in list if test`. With a `key`, `list` is a mapping.
    For {
        at: usize,
        name: String,
        key: Option<(String, Order)>,
        list: Expr,
        test: Option<Expr>,
        body: Vec<Node>,
    },
}

impl Node {
    /// The line where the node starts.
    pub(crate) fn at(&self) -> usize {
        match self {
            Node::Text(_, at) | Node::Insert(_, at) | Node::For { at, .. } => *at,
            Node::If(_, lines) => lines.first().copied().unwrap_or(1),
        }
    }

    /// The node with the line `line` everywhere. The text of another file
    /// belongs to the line that reads it.
    fn moved(self, line: usize) -> Node {
        let all = |nodes: Vec<Node>| nodes.into_iter().map(|n| n.moved(line)).collect();
        match self {
            Node::Text(text, _) => Node::Text(text, line),
            Node::Insert(e, _) => Node::Insert(e, line),
            Node::If(branches, lines) => Node::If(
                branches.into_iter().map(|(t, b)| (t, all(b))).collect(),
                vec![line; lines.len()],
            ),
            Node::For {
                name,
                key,
                list,
                test,
                body,
                ..
            } => Node::For {
                at: line,
                name,
                key,
                list,
                test,
                body: all(body),
            },
        }
    }
}

/// The text of a file by the name that `include` or `import` gives.
pub(crate) type Files<'a> = &'a dyn Fn(&str) -> Option<String>;

type Pieces = Rc<[(Piece, usize)]>;

/// The nodes of a template, or why it is not converted.
pub(crate) fn tree(
    pieces: Vec<(Piece, usize)>,
    blocks: Blocks,
    files: Files<'_>,
) -> Result<Vec<Node>, Reason> {
    let mut reader = Reader::new(pieces.into(), blocks, files, true);
    reader.whole(&mut Names::default())
}

/// The pieces of a string of a playbook, in which every `if` is an expression
/// now, as `{{ a if b else c }}`, and every `set` its value. The pieces stay as
/// they are if the string has another tag. The string ends with `breaks` line
/// breaks.
///
/// Ansible gives a result the line breaks at the end of its string, and leaves
/// out those that the result has: `{% endif %}` has taken one, and a branch can
/// bring one.
pub(crate) fn expressions(pieces: Vec<Piece>, breaks: usize) -> Vec<Piece> {
    let numbered = pieces.iter().cloned().map(|piece| (piece, 1)).collect();
    tree(numbered, Blocks::default(), &|_| None)
        .ok()
        .and_then(|nodes| in_line(nodes, breaks))
        .unwrap_or(pieces)
}

/// A loop in a one-line string with some literal text outside the loop.
/// A bare loop can produce no value. A line break taken by a tag can
/// depend on the last iteration.
pub(crate) fn repeated_text(pieces: &[Piece]) -> Option<Vec<Node>> {
    if !pieces.iter().any(|piece| matches!(piece, Piece::Tag(..))) {
        return None;
    }
    let numbered = pieces.iter().cloned().map(|piece| (piece, 1)).collect();
    let nodes = tree(numbered, Blocks::default(), &|_| None).ok()?;
    let plain = |node: &Node| matches!(node, Node::Text(..) | Node::Insert(..));
    let supported = nodes.iter().all(|node| match node {
        Node::For {
            key: None, body, ..
        } => body.iter().all(plain),
        _ => plain(node),
    });
    let text = nodes
        .iter()
        .any(|node| matches!(node, Node::Text(t, _) if !t.trim().is_empty()));
    let loops = nodes.iter().any(|node| matches!(node, Node::For { .. }));
    (supported && text && loops).then_some(nodes)
}

/// [`expressions`] of the nodes, or `None` for a string that is not converted.
fn in_line(mut nodes: Vec<Node>, breaks: usize) -> Option<Vec<Piece>> {
    // Jinja2 does not read the last line break of a string.
    if let [.., Node::If(..), Node::Text(end, _)] = nodes.as_mut_slice()
        && end.bytes().all(|b| b == b'\n')
    {
        end.pop();
        if end.is_empty() {
            nodes.pop();
        }
    }
    if nodes.is_empty() {
        // Only statements that write nothing. This is no text at all, whatever
        // line break follows them.
        return Some(vec![Piece::Text(String::new())]);
    }
    let whole = matches!(nodes.as_slice(), [Node::If(..)]);
    let empty = whole && open(&nodes);
    if empty && breaks > 0 && alone(&nodes) {
        // A number loses the line break, and a text keeps it.
        return None;
    }
    end_with(&mut nodes, breaks, empty)?;
    let mut out: Vec<Piece> = Vec::new();
    for node in nodes {
        match (out.last_mut(), node) {
            (Some(Piece::Text(last)), Node::Text(next, _)) => last.push_str(&next),
            (_, Node::Text(text, _)) => out.push(Piece::Text(text)),
            (_, Node::Insert(e, _)) => out.push(Piece::Insert(e)),
            // The value of the whole string keeps its type.
            (_, node) if whole => out.push(Piece::Insert(value(&[node])?)),
            (_, node) => out.push(Piece::Insert(text_of(&[node])?)),
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Whether the `if` writes nothing in some case.
fn open(nodes: &[Node]) -> bool {
    let [Node::If(branches, _)] = nodes else {
        return nodes.is_empty();
    };
    branches.last().is_none_or(|(test, _)| test.is_some())
        || branches.iter().any(|(_, body)| open(body))
}

/// Whether a branch of the `if` is one insertion, so that its value has a type.
fn alone(nodes: &[Node]) -> bool {
    match nodes {
        [Node::Insert(..)] => true,
        [Node::If(branches, _)] => branches.iter().any(|(_, body)| alone(body)),
        _ => false,
    }
}

/// Adds the line breaks that are missing at the end of the string. `empty`: the
/// string is one `if`, and where it writes nothing the string is no text at
/// all. `None` if the end of a branch is not known and decides about them.
fn end_with(nodes: &mut Vec<Node>, breaks: usize, empty: bool) -> Option<()> {
    fn end(node: Option<&Node>) -> usize {
        match node {
            Some(Node::Text(text, _)) => text.len() - text.trim_end_matches('\n').len(),
            _ => 0,
        }
    }
    let there = end(nodes.last());
    let Some(missing) = breaks.checked_sub(there).filter(|n| *n > 0) else {
        return Some(());
    };
    let only = |node: &Node| matches!(node, Node::Text(t, _) if t.bytes().all(|b| b == b'\n'));
    let at = nodes.len() - usize::from(nodes.last().is_some_and(only));
    let (before, last) = nodes[..at].split_at_mut(at.saturating_sub(1));
    let [Node::If(branches, _)] = last else {
        nodes.push(Node::Text("\n".repeat(missing), 1));
        return Some(());
    };
    if branches.last().is_some_and(|(test, _)| test.is_some()) {
        branches.push((None, Vec::new()));
    }
    // A branch can bring line breaks. Behind one that has nothing else, those
    // that stand before the `if` count too.
    let mut each = Vec::new();
    for (_, body) in &*branches {
        let brings = match body.as_slice() {
            [] if empty => missing,
            [.., Node::If(..)] => return None,
            body if body.iter().all(only) => {
                let own: usize = body.iter().map(|node| end(Some(node))).sum();
                own + end(before.last())
            }
            body => end(body.last()),
        };
        each.push(missing.saturating_sub(brings));
    }
    if each.windows(2).all(|w| w[0] == w[1]) {
        if let Some(more) = each.first().filter(|n| **n > 0) {
            nodes.insert(at, Node::Text("\n".repeat(*more), 1));
        }
        return Some(());
    }
    for ((_, body), more) in branches.iter_mut().zip(each) {
        if more > 0 {
            if matches!(body.last(), Some(Node::Insert(..))) {
                // The value can bring line breaks of its own.
                return None;
            }
            body.push(Node::Text("\n".repeat(more), 1));
        }
    }
    Some(())
}

/// The value of the nodes as one expression, with the type that it has.
fn value(nodes: &[Node]) -> Option<Expr> {
    match nodes {
        [Node::Insert(e, _)] => Some(e.clone()),
        [Node::If(branches, _)] => chosen(branches, value, false),
        _ => text_of(nodes),
    }
}

/// The text of the nodes as one expression.
fn text_of(nodes: &[Node]) -> Option<Expr> {
    let mut items = Vec::new();
    for node in nodes {
        items.push(match node {
            Node::Text(text, _) if text.is_empty() => continue,
            Node::Text(text, _) => Expr::Str(text.clone()),
            Node::Insert(e, _) => {
                Expr::Filter(Box::new(e.clone()), "string".into(), Args::default())
            }
            Node::If(branches, _) => chosen(branches, text_of, true)?,
            Node::For { .. } => return None,
        });
    }
    let concat = |a, b| Expr::Op(Op::Concat, Box::new(a), Box::new(b));
    let text = items.into_iter().reduce(concat);
    Some(text.unwrap_or(Expr::Str(String::new())))
}

/// The branches of an `if`, each as `of` gives it. Without `else`, the other
/// value is an empty text in a `text`, and otherwise the expression has none.
fn chosen(
    branches: &[(Option<Expr>, Vec<Node>)],
    of: fn(&[Node]) -> Option<Expr>,
    text: bool,
) -> Option<Expr> {
    let ((test, body), rest) = branches.split_first()?;
    let Some(test) = test else {
        return of(body);
    };
    let other = match rest {
        [] if text => Some(Box::new(Expr::Str(String::new()))),
        [] => None,
        [(None, body)] if body.is_empty() && !text => None,
        rest => Some(Box::new(chosen(rest, of, text)?)),
    };
    Some(Expr::If(Box::new(of(body)?), Box::new(test.clone()), other))
}

/// The nodes of a template for the search for its variables. What is not
/// converted is left out.
pub(crate) fn outline(pieces: Vec<(Piece, usize)>, blocks: Blocks, files: Files<'_>) -> Vec<Node> {
    let mut reader = Reader::new(pieces.into(), blocks, files, false);
    reader.whole(&mut Names::default()).unwrap_or_default()
}

/// The calls of macros and the files that one template can read. The texts of
/// macros that call others grow with each step.
const MOST: usize = 1000;

type End = Option<(String, usize)>;

/// `{% macro name(params) %}` and its text.
#[derive(Clone)]
struct Macro {
    /// The parameters with their defaults.
    params: Vec<(String, Option<Expr>)>,
    body: Pieces,
    /// What the macro sees. None for one of the same text: it sees the values
    /// that the names of the text have at the call.
    home: Option<Rc<Home>>,
    /// It comes from a file that the template imports.
    foreign: bool,
}

/// What a macro sees at the place where it stands.
struct Home {
    names: Names,
    macros: HashMap<String, Macro>,
    modules: HashMap<String, HashMap<String, Macro>>,
    /// The number of open loops whose variables it sees.
    seen: usize,
}

impl Home {
    /// The macros, each of which sees what this place sees.
    fn macros(self: &Rc<Self>) -> HashMap<String, Macro> {
        let bound = |m: &Macro| {
            let mut m = m.clone();
            m.home.get_or_insert_with(|| Rc::clone(self));
            m
        };
        let macros = self.macros.iter();
        macros.map(|(name, m)| (name.clone(), bound(m))).collect()
    }
}

/// A text that is being read, to find one that reads itself.
#[derive(Clone)]
enum Active {
    Macro(Pieces),
    File(String),
}

impl PartialEq for Active {
    fn eq(&self, other: &Active) -> bool {
        match (self, other) {
            // Two macros can have the same name in different files.
            (Active::Macro(a), Active::Macro(b)) => Rc::ptr_eq(a, b),
            (Active::File(a), Active::File(b)) => a == b,
            _ => false,
        }
    }
}

/// Reads the pieces of a template. If it is not `strict`, it leaves out what is
/// not converted.
struct Reader<'a> {
    pieces: Pieces,
    at: usize,
    strict: bool,
    blocks: Blocks,
    files: Files<'a>,
    /// The number of blocks around these pieces.
    depth: usize,
    macros: HashMap<String, Macro>,
    /// The files that `import` gives a name.
    modules: HashMap<String, HashMap<String, Macro>>,
    /// The names outside of the loops of this text, which a macro of it sees.
    /// None where no loop is open.
    outside: Option<Names>,
    /// The names of the loops that are open, also around this text.
    loops: Vec<String>,
    /// The number of the loops around this text.
    seen: usize,
    /// The macros and the files that are being read.
    active: Vec<Active>,
    count: Rc<Cell<usize>>,
}

impl<'a> Reader<'a> {
    fn new(pieces: Pieces, blocks: Blocks, files: Files<'a>, strict: bool) -> Self {
        Reader {
            pieces,
            at: 0,
            strict,
            blocks,
            files,
            depth: 0,
            macros: HashMap::new(),
            modules: HashMap::new(),
            outside: None,
            loops: Vec::new(),
            seen: 0,
            active: Vec::new(),
            count: Rc::default(),
        }
    }

    /// What a macro sees that stands in this text outside of its loops.
    fn home(&self, names: &Names) -> Rc<Home> {
        Rc::new(Home {
            names: self.outside.as_ref().unwrap_or(names).clone(),
            macros: self.macros.clone(),
            modules: self.modules.clone(),
            seen: self.seen,
        })
    }

    /// A reader of other pieces inside of this one, with the macros that `home`
    /// sees. `what` names the pieces.
    fn inner(
        &self,
        pieces: Pieces,
        what: &str,
        part: Active,
        depth: usize,
        home: &Rc<Home>,
    ) -> Result<Reader<'a>, Reason> {
        if self.active.contains(&part) {
            return Err(format!("{what} reads itself, which is not converted"));
        }
        self.count.set(self.count.get() + 1);
        if self.count.get() > MOST {
            return Err("the template calls too many macros".into());
        }
        let mut active = self.active.clone();
        active.push(part);
        Ok(Reader {
            pieces,
            at: 0,
            strict: self.strict,
            blocks: self.blocks,
            files: self.files,
            depth,
            macros: home.macros(),
            modules: home.modules.clone(),
            outside: None,
            loops: self.loops.clone(),
            seen: self.loops.len(),
            active,
            count: Rc::clone(&self.count),
        })
    }

    /// The value, or none in place of an error that does not count.
    fn or_skip<T>(&self, result: Result<T, Reason>) -> Result<Option<T>, Reason> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(_) if !self.strict => Ok(None),
            Err(reason) => Err(reason),
        }
    }

    /// All nodes of the pieces.
    fn whole(&mut self, names: &mut Names) -> Result<Vec<Node>, Reason> {
        let mut out = Vec::new();
        loop {
            let (nodes, end) = self.block(self.depth, names)?;
            out.extend(nodes);
            let Some((tag, line)) = end else {
                return Ok(out);
            };
            self.or_skip(Err::<(), _>(format!(
                "{{% {tag} %}} at line {line} has no beginning"
            )))?;
        }
    }

    /// The nodes up to a tag that ends or continues the block, and that tag.
    /// `names` has what the template has set.
    fn block(&mut self, depth: usize, names: &mut Names) -> Result<(Vec<Node>, End), Reason> {
        if depth > 32 {
            return Err("the blocks of the template are nested too deeply".into());
        }
        let pieces = Rc::clone(&self.pieces);
        let mut out = Vec::new();
        while let Some((piece, line)) = pieces.get(self.at) {
            self.at += 1;
            let (tag, line) = match piece {
                Piece::Text(t) => {
                    out.push(Node::Text(t.clone(), *line));
                    continue;
                }
                Piece::Insert(e) => {
                    let nodes = self.inserted(e, *line, depth, names);
                    out.extend(self.or_skip(nodes)?.unwrap_or_default());
                    continue;
                }
                Piece::Tag(tag, line) => (tag.as_str(), *line),
            };
            let word = tag.split_whitespace().next().unwrap_or_default();
            let rest = tag[word.len()..].trim();
            match word {
                "else" | "elif" | "endif" | "endfor" => {
                    return Ok((out, Some((tag.to_owned(), line))));
                }
                "if" => out.extend(self.branches(rest, line, depth, names)?),
                "set" => {
                    let set = names.set(rest, line);
                    self.or_skip(set)?;
                }
                "for" => out.extend(self.repeated(rest, line, depth, names)?),
                "include" => {
                    let nodes = self.include(rest, line, depth, names);
                    out.extend(self.or_skip(nodes)?.unwrap_or_default());
                }
                "macro" | "import" | "from" => {
                    let read = if depth > self.depth {
                        Err(format!(
                            "the {word} at line {line} of the template stands in another block, which is not converted"
                        ))
                    } else if word == "macro" {
                        self.define(rest, line)
                    } else {
                        self.import(word, rest, line, depth, names)
                    };
                    if self.or_skip(read)?.is_none() {
                        // A macro from before can have another text now.
                        self.macros.clear();
                        self.modules.clear();
                    }
                }
                _ => {
                    self.or_skip(Err::<(), _>(format!(
                        "the tag {word} of Jinja2 at line {line} of the template is not converted"
                    )))?;
                }
            }
        }
        Ok((out, None))
    }

    /// The condition of an `if` or `elif` at `line`.
    fn test(&self, word: &str, text: &str, line: usize, names: &Names) -> Result<Expr, Reason> {
        let test = jinja::parse(text).map_err(|e| {
            format!("the tag {{% {word} {text} %}} at line {line} is not converted: {e}")
        });
        let test = test.and_then(|e| names.fill(&e));
        Ok(self.or_skip(test)?.unwrap_or(Expr::Bool(true)))
    }

    /// An `if` with the condition `test`, up to its end. A parameter of a macro
    /// can decide which branch is taken.
    fn branches(
        &mut self,
        test: &str,
        line: usize,
        depth: usize,
        names: &mut Names,
    ) -> Result<Vec<Node>, Reason> {
        let mut branches = Vec::new();
        let mut ends = Vec::new();
        let mut lines = Vec::new();
        let mut next = Some((Some(self.test("if", test, line, names)?), line));
        // A branch before this one is always taken.
        let mut done = false;
        while let Some((test, at)) = next.take() {
            let never = done || test == Some(Expr::Bool(false));
            let test = test.filter(|t| *t != Expr::Bool(true));
            done |= test.is_none();
            let mut own = names.clone();
            // Nothing in a branch that is never taken has to be converted.
            let strict = self.strict;
            self.strict = strict && !never;
            let read = self.block(depth + 1, &mut own);
            self.strict = strict;
            let (body, end) = read?;
            if !never {
                ends.push((test.clone(), own));
                branches.push((test, body));
                lines.push(at);
            }
            let (tag, at) = end.ok_or(format!("the if at line {line} is not closed"))?;
            if let Some(test) = tag.strip_prefix("elif ") {
                let test = match done {
                    true => Expr::Bool(false),
                    false => self.test("elif", test.trim(), at, names)?,
                };
                next = Some((Some(test), at));
            } else if tag == "else" {
                next = Some((None, at));
            }
        }
        *names = mem::take(names).after(ends, line)?;
        Ok(match branches.as_mut_slice() {
            [] => Vec::new(),
            [(None, body)] => mem::take(body),
            _ => vec![Node::If(branches, lines)],
        })
    }

    /// A `for` with `head` behind the word, up to its end. Without a list that
    /// is converted, only the body counts.
    fn repeated(
        &mut self,
        head: &str,
        line: usize,
        depth: usize,
        names: &Names,
    ) -> Result<Vec<Node>, Reason> {
        let head = jinja::for_loop(head)
            .map_err(|e| format!("the for at line {line} of the template is not converted: {e}"));
        let head = self.or_skip(head)?;
        let bound: Vec<String> = head
            .iter()
            .flat_map(|h| [Some(&h.name), h.key.as_ref().map(|(key, _)| key)])
            .flatten()
            .cloned()
            .collect();
        // A name that the body sets is new in each pass.
        let mut own = names.in_loop(&bound);
        let head = match head {
            Some(head) => {
                let test = head.test.map(|t| own.fill(&t)).transpose();
                let test = self.or_skip(test)?.flatten();
                let list = self.or_skip(names.fill(&head.list))?;
                list.map(|list| (head.name, head.key, list, test))
            }
            None => None,
        };
        let open = self.loops.len();
        self.loops.extend(bound);
        let first = self.outside.is_none();
        self.outside.get_or_insert_with(|| names.clone());
        let body = self.passes(line, depth, &mut own);
        self.loops.truncate(open);
        if first {
            self.outside = None;
        }
        let body = body?;
        Ok(match head {
            Some((name, key, list, test)) => vec![Node::For {
                at: line,
                name,
                key,
                list,
                test,
                body,
            }],
            None => body,
        })
    }

    /// The body of the `for` at `line`.
    fn passes(
        &mut self,
        line: usize,
        depth: usize,
        names: &mut Names,
    ) -> Result<Vec<Node>, Reason> {
        let mut out = Vec::new();
        loop {
            let (nodes, end) = self.block(depth + 1, names)?;
            out.extend(nodes);
            match end {
                Some((tag, _)) if tag == "endfor" => return Ok(out),
                Some((tag, line)) => {
                    self.or_skip(Err::<(), _>(format!(
                        "{{% {tag} %}} at line {line} in a for is not converted"
                    )))?;
                }
                None => return Err(format!("the for at line {line} is not closed")),
            }
        }
    }

    /// What `{{ e }}` writes.
    fn inserted(
        &mut self,
        e: &Expr,
        line: usize,
        depth: usize,
        names: &Names,
    ) -> Result<Vec<Node>, Reason> {
        if let Expr::Call(f, args) = e
            && let Some((name, called)) = self.called(f)
        {
            return self.expand(&name, &called, args, line, depth, names);
        }
        if let Some(name) = self.calls(e) {
            return Err(format!(
                "the call of the macro {name} at line {line} of the template is converted only alone between {{{{ and }}}}"
            ));
        }
        Ok(vec![Node::Insert(names.fill(e)?, line)])
    }

    /// The macro that the expression names.
    fn called(&self, f: &Expr) -> Option<(String, Macro)> {
        let (name, found) = match f {
            Expr::Name(name) => (name, self.macros.get(name)?),
            Expr::Attr(of, name) => match of.as_ref() {
                Expr::Name(module) => (name, self.modules.get(module)?.get(name)?),
                _ => return None,
            },
            _ => return None,
        };
        Some((name.clone(), found.clone()))
    }

    /// A macro that a part of the expression calls.
    fn calls(&self, e: &Expr) -> Option<String> {
        if let Expr::Call(f, _) = e
            && let Some((name, _)) = self.called(f)
        {
            return Some(name);
        }
        crate::sets::parts(e)
            .into_iter()
            .find_map(|e| self.calls(e))
    }

    /// Reads `name(params)` behind the word `macro`, and the text up to
    /// `endmacro`.
    fn define(&mut self, head: &str, line: usize) -> Result<(), Reason> {
        let body = self.macro_body(line)?;
        let of = |what: &str| format!("the macro at line {line} of the template {what}");
        let Ok(Expr::Call(name, args)) = jinja::parse(head) else {
            return Err(of("is not converted"));
        };
        let Expr::Name(name) = *name else {
            return Err(of("is not converted"));
        };
        let mut params = Vec::new();
        for param in args.list {
            let Expr::Name(param) = param else {
                return Err(of("is not converted"));
            };
            params.push((param, None));
        }
        params.extend(
            args.named
                .into_iter()
                .map(|(n, default)| (n, Some(default))),
        );
        let found = Macro {
            params,
            body: self.pieces[body].into(),
            home: None,
            foreign: false,
        };
        self.macros.insert(name, found);
        Ok(())
    }

    /// The pieces of the macro at `line`, and goes behind its end.
    fn macro_body(&mut self, line: usize) -> Result<Range<usize>, Reason> {
        let start = self.at;
        let mut open = 1;
        while let Some((piece, _)) = self.pieces.get(self.at) {
            self.at += 1;
            if let Piece::Tag(tag, _) = piece {
                match tag.split_whitespace().next() {
                    Some("macro") => open += 1,
                    Some("endmacro") => open -= 1,
                    _ => {}
                }
            }
            if open == 0 {
                return Ok(start..self.at - 1);
            }
        }
        Err(format!("the macro at line {line} is not closed"))
    }

    /// The text of the macro `name` for the arguments of a call at `line`.
    fn expand(
        &mut self,
        name: &str,
        called: &Macro,
        args: &Args,
        line: usize,
        depth: usize,
        names: &Names,
    ) -> Result<Vec<Node>, Reason> {
        let of = |what: String| format!("the call of the macro {name} at line {line} {what}");
        // A macro sees the names around its own place, and not those of the
        // place that calls it.
        let home = called.home.clone().unwrap_or_else(|| self.home(names));
        let mut own = home.names.hiding(&self.loops[home.seen..]);
        for special in ["varargs", "kwargs", "caller"] {
            own.forget(special);
        }
        if args.list.len() > called.params.len() {
            return Err(of("has too many arguments".into()));
        }
        let known = |n: &String| called.params.iter().any(|(param, _)| param == n);
        if let Some((n, _)) = args.named.iter().find(|(n, _)| !known(n)) {
            return Err(of(format!("has the argument {n}, which is no parameter")));
        }
        for (i, (param, default)) in called.params.iter().enumerate() {
            let named = args.named.iter().find(|(n, _)| n == param);
            match (args.list.get(i).or(named.map(|(_, e)| e)), default) {
                (Some(e), _) => {
                    if let Some(other) = self.calls(e) {
                        return Err(of(format!("has the result of the macro {other}")));
                    }
                    own.bind(param, names.fill(e)?);
                }
                (None, Some(default)) => {
                    let default = own.fill(default)?;
                    own.bind(param, default);
                }
                (None, None) => own.leave_out(param),
            }
        }
        let what = format!("the macro {name}");
        let body = &called.body;
        let part = Active::Macro(Rc::clone(body));
        let mut reader = self.inner(Rc::clone(body), &what, part, depth + 1, &home)?;
        let nodes = reader.whole(&mut own)?;
        Ok(match called.foreign {
            true => nodes.into_iter().map(|n| n.moved(line)).collect(),
            false => nodes,
        })
    }

    /// A reader of the file that a tag `word` at `line` names.
    fn file(
        &self,
        word: &str,
        name: &str,
        line: usize,
        depth: usize,
        names: &Names,
    ) -> Result<Reader<'a>, Reason> {
        let Ok(Expr::Str(name)) = jinja::parse(name) else {
            return Err(format!(
                "the {word} at line {line} of the template is converted only for one fixed name"
            ));
        };
        let text = (self.files)(&name).ok_or_else(|| {
            format!(
                "the {word} at line {line} of the template names {name}, which is not in templates/"
            )
        })?;
        if text.contains(['\r', '\0']) || text.starts_with('\u{feff}') {
            return Err(format!(
                "the file {name} of the template has carriage returns, a byte order mark or a character U+0000"
            ));
        }
        // Jinja2 drops the last line break of each file.
        let pieces = jinja::part(text.strip_suffix('\n').unwrap_or(&text), self.blocks)
            .map_err(|e| format!("the file {name} of the template is not converted: {e}"))?;
        let what = format!("the file {name}");
        let home = self.home(names);
        self.inner(pieces.into(), &what, Active::File(name), depth + 1, &home)
    }

    /// The nodes of the file that `{% include %}` names.
    fn include(
        &mut self,
        rest: &str,
        line: usize,
        depth: usize,
        names: &Names,
    ) -> Result<Vec<Node>, Reason> {
        let name = rest.strip_suffix("with context").unwrap_or(rest);
        let mut reader = self.file("include", name, line, depth, names)?;
        // What the file sets stays in it.
        let nodes = reader.whole(&mut names.clone())?;
        Ok(nodes.into_iter().map(|n| n.moved(line)).collect())
    }

    /// Reads the macros of the file that `import` or `from` names.
    fn import(
        &mut self,
        word: &str,
        rest: &str,
        line: usize,
        depth: usize,
        names: &mut Names,
    ) -> Result<(), Reason> {
        let of = || format!("the {word} at line {line} of the template is not converted");
        let without = rest.strip_suffix("without context");
        let with = rest
            .strip_suffix("with context")
            .filter(|_| without.is_none());
        let rest = with.or(without).unwrap_or(rest).trim();
        let between = if word == "import" { " as " } else { " import " };
        let (file, wanted) = rest.rsplit_once(between).ok_or_else(of)?;
        let mut reader = self.file(word, file.trim(), line, depth, names)?;
        reader.macros.clear();
        reader.modules.clear();
        // Only the macros and the values that the template reads count.
        reader.strict = false;
        let mut inside = match with {
            Some(_) => names.clone(),
            None => Names::closed(),
        };
        reader.whole(&mut inside)?;
        let home = Rc::new(Home {
            names: inside,
            macros: reader.macros,
            modules: reader.modules,
            seen: self.loops.len(),
        });
        let mut macros = home.macros();
        for m in macros.values_mut() {
            m.foreign = true;
        }
        if word == "import" {
            names.forget(wanted.trim());
            self.modules.insert(wanted.trim().to_owned(), macros);
            return Ok(());
        }
        for one in wanted.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            let (name, alias) = one.split_once(" as ").unwrap_or((one, one));
            match macros.get(name.trim()) {
                Some(m) => {
                    self.macros.insert(alias.trim().to_owned(), m.clone());
                }
                None => names.forget(alias.trim()),
            }
        }
        Ok(())
    }
}
