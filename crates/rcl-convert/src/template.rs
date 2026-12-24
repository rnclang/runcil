//! Template files. A template of Jinja2 that has only expressions, `if` and
//! `for` becomes a template of Runcil with an `.rclt` file. Blocks that hold
//! whole lines become sections; every other block becomes an expression in
//! its line. The module `template` of Ansible removes the line break after a
//! tag and keeps the spaces before it, and the converted text keeps both.

use std::collections::HashSet;
use std::path::PathBuf;

use crate::jinja::{self, Expr, Piece};
use crate::play::{Play, Reason, ident, template_file};
use crate::source::{self, Section, Template, Value};
use crate::typed::{Absent, Code, Given, Part, Ty, Typed, inserted, level};

/// What the template that is being converted takes from the scenario. A
/// template sees only its parameters.
#[derive(Debug, Clone, Default)]
pub struct Render {
    /// The parameters: the name, the type and the value that the step gives.
    params: Vec<(String, String, String)>,
    /// The expressions that became parameters.
    passed: Vec<(Expr, Typed)>,
    /// The names of the loops around the expression, as Jinja2 has them.
    locals: Vec<String>,
    /// The names that sections and loops of the template have.
    names: HashSet<String>,
    sections: Vec<Section>,
}

/// A part of a template with its blocks.
#[derive(Debug, Clone, PartialEq)]
enum Node {
    Text(String),
    Insert(Expr),
    /// The branches of an `if`, each with its condition. `else` has none.
    If(Vec<(Option<Expr>, Vec<Node>)>),
    /// `for name in list if test`.
    For {
        name: String,
        list: Expr,
        test: Option<Expr>,
        body: Vec<Node>,
    },
}

/// A line of the converted template, or an insertion of lines.
enum Line {
    Parts(Vec<Part>),
    /// The indentation and the expression of `$[...]`.
    Fragment(usize, String),
}

fn tree(pieces: &[Piece]) -> Result<Vec<Node>, Reason> {
    let mut at = 0;
    let (nodes, end) = block(pieces, &mut at, 0)?;
    match end {
        None => Ok(nodes),
        Some((tag, line)) => Err(format!("{{% {tag} %}} at line {line} has no beginning")),
    }
}

type End = Option<(String, usize)>;

/// The nodes up to a tag that ends or continues the block, and that tag.
fn block(pieces: &[Piece], at: &mut usize, depth: usize) -> Result<(Vec<Node>, End), Reason> {
    if depth > 32 {
        return Err("the blocks of the template are nested too deeply".into());
    }
    let mut out = Vec::new();
    while let Some(piece) = pieces.get(*at) {
        *at += 1;
        let (tag, line) = match piece {
            Piece::Text(t) => {
                out.push(Node::Text(t.clone()));
                continue;
            }
            Piece::Insert(e) => {
                out.push(Node::Insert(e.clone()));
                continue;
            }
            Piece::Tag(tag, line) => (tag.as_str(), *line),
        };
        let word = tag.split_whitespace().next().unwrap_or_default();
        let rest = tag[word.len()..].trim();
        let parse = |text: &str| {
            jinja::parse(text)
                .map_err(|e| format!("the tag {{% {tag} %}} at line {line} is not converted: {e}"))
        };
        match word {
            "else" | "elif" | "endif" | "endfor" => {
                return Ok((out, Some((tag.to_owned(), line))));
            }
            "if" => {
                let mut branches = Vec::new();
                let mut test = Some(parse(rest)?);
                loop {
                    let (body, end) = block(pieces, at, depth + 1)?;
                    branches.push((test.take(), body));
                    let (tag, line) = end.ok_or(format!("the if at line {line} is not closed"))?;
                    if let Some(next) = tag.strip_prefix("elif ") {
                        test = Some(jinja::parse(next).map_err(|e| {
                            format!("the tag {{% {tag} %}} at line {line} is not converted: {e}")
                        })?);
                    } else if tag != "else" {
                        break;
                    }
                }
                out.push(Node::If(branches));
            }
            "for" => {
                let (name, list) = rest
                    .split_once(" in ")
                    .ok_or(format!("the for at line {line} has no list"))?;
                if !crate::value::is_name(name.trim()) {
                    return Err(format!(
                        "the for at line {line} has several names, which is not converted"
                    ));
                }
                let (list, test) = match parse(list)? {
                    Expr::If(list, test, None) => (*list, Some(*test)),
                    list => (list, None),
                };
                let (body, end) = block(pieces, at, depth + 1)?;
                match end {
                    Some((tag, _)) if tag == "endfor" => {}
                    Some((tag, line)) => {
                        return Err(format!(
                            "{{% {tag} %}} at line {line} in a for is not converted"
                        ));
                    }
                    None => return Err(format!("the for at line {line} is not closed")),
                }
                out.push(Node::For {
                    name: name.trim().to_owned(),
                    list,
                    test,
                    body,
                });
            }
            _ => {
                return Err(format!(
                    "the tag {word} of Jinja2 at line {line} of the template is not converted"
                ));
            }
        }
    }
    Ok((out, None))
}

/// The spaces before a block, if nothing else stands before it on its line.
fn indent_of(line: &[Part]) -> Option<String> {
    match line {
        [] => Some(String::new()),
        [Part::Text(t)] if t.bytes().all(|b| b == b' ') => Some(t.clone()),
        _ => None,
    }
}

/// A template that has text and comments only, without the comments. Jinja2
/// drops the last line break of a template, and Ansible adds line breaks
/// until the result ends with as many as the template, unless the result is
/// empty.
fn uncommented(text: &str) -> Result<String, Reason> {
    let written = |text: &str| -> Result<String, Reason> {
        let pieces = jinja::file_pieces(text).map_err(|e| e.to_string())?;
        Ok(pieces.iter().map(Piece::text).collect())
    };
    if written(text)? == text {
        return Ok(text.to_owned());
    }
    let mut out = written(text.strip_suffix('\n').unwrap_or(text))?;
    let breaks = |t: &str| t.len() - t.trim_end_matches('\n').len();
    if !out.is_empty() {
        out.push_str(&"\n".repeat(breaks(text).saturating_sub(breaks(&out))));
    }
    Ok(out)
}

/// Whether nodes write something, whatever the values are.
fn always(nodes: &[Node]) -> bool {
    nodes.iter().any(|node| match node {
        Node::Text(t) => !t.is_empty(),
        Node::Insert(_) => true,
        Node::If(branches) => {
            branches.last().is_some_and(|(test, _)| test.is_none())
                && branches.iter().all(|(_, body)| always(body))
        }
        Node::For { .. } => false,
    })
}

/// Whether nodes write nothing, whatever the values are.
fn never(nodes: &[Node]) -> bool {
    nodes.iter().all(|node| match node {
        Node::Text(t) => t.is_empty(),
        Node::Insert(_) => false,
        Node::If(branches) => branches.iter().all(|(_, body)| never(body)),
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
        Some(Node::Text(t)) => {
            let body = t.strip_suffix(after)?;
            let only_spaces = body.is_empty() && nodes.len() > 1;
            if !body.ends_with('\n') && !(only_spaces && ends_line(&nodes[..nodes.len() - 1])) {
                return None;
            }
            *t = body.to_owned();
        }
        Some(block) => {
            if !after.is_empty() || !ends_line(std::slice::from_ref(block)) {
                return None;
            }
        }
    }
    out.retain(|n| !matches!(n, Node::Text(t) if t.is_empty()));
    if never(&out) {
        out.clear();
    } else if !always(&out) {
        // Where the lines are missing, the spaces around them are not.
        if !before.is_empty() || !after.is_empty() {
            return None;
        }
        return match out.as_slice() {
            // The condition of the only thing in a block is one of the block.
            [Node::If(branches)] if let [(Some(test), body)] = branches.as_slice() => {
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
        out.insert(0, Node::Text(before.to_owned()));
    }
    Some(Whole {
        nodes: out,
        when: None,
    })
}

/// The spaces after the last line break of the nodes.
fn tail(nodes: &[Node]) -> &str {
    match nodes.last() {
        Some(Node::Text(t)) => {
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
        Some(Node::Text(t)) => t.ends_with('\n'),
        Some(Node::Insert(_)) => false,
        Some(Node::If(branches)) => {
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
        let render = self.st.render.as_ref()?;
        let name = root(e)?;
        if render.locals.iter().any(|l| l == name) {
            return None;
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
        // A literal needs no parameter.
        let number = t.code.bytes().all(|b| b.is_ascii_digit());
        if t.constant().is_some() || number || (t.known.is_some() && t.parts.is_some()) {
            return Ok(t);
        }
        let ty = match t.ty {
            Ty::Distribution | Ty::Family | Ty::Encoded => "string".to_owned(),
            Ty::Major | Ty::Mode => "int".to_owned(),
            _ => self.type_text(&t.ty, &param_name(e))?,
        };
        let undefined = matches!(t.absent, Absent::Undefined(_));
        let value = match (&t.absent, e) {
            (Absent::Undefined(_), Expr::Name(_)) => t.code.clone(),
            (Absent::Undefined(_), _) => format!("{} ?? null", t.at(level::OR)),
            _ => t.clone().present()?.code,
        };
        let base = ident(&param_name(e));
        let render = self.st.render.as_mut().ok_or("no template")?;
        let mut name = base.clone();
        let mut n = 1;
        while render.names.contains(&name) || crate::play::RESERVED.contains(&name.as_str()) {
            n += 1;
            name = format!("{base}_{n}");
        }
        render.names.insert(name.clone());
        let ty = if undefined { format!("{ty}?") } else { ty };
        render.params.push((name.clone(), ty, value));
        let out = Typed {
            absent: if undefined { t.absent } else { Absent::Never },
            known: t.known,
            secret: t.secret,
            ..Typed::new(name, t.ty, level::ATOM)
        };
        render.passed.push((e.clone(), out.clone()));
        Ok(out)
    }

    /// Runs `f` where the name of a loop is bound, and gives the name that it
    /// has in the converted template.
    fn with_local<T>(
        &mut self,
        name: &str,
        ty: Ty,
        f: impl FnOnce(&mut Self, &str) -> Result<T, Reason>,
    ) -> Result<T, Reason> {
        let render = self.st.render.as_mut().ok_or("no template")?;
        let base = ident(name);
        let mut own = base.clone();
        let mut n = 1;
        while render.names.contains(&own) || crate::play::RESERVED.contains(&own.as_str()) {
            n += 1;
            own = format!("{base}_{n}");
        }
        render.names.insert(own.clone());
        render.locals.push(name.to_owned());
        self.push_local(name, &own, ty);
        let out = f(self, &own);
        self.pop_local();
        if let Some(render) = self.st.render.as_mut() {
            render.locals.pop();
            render.names.remove(&own);
        }
        out
    }

    /// The list of a loop and the type of its elements.
    fn loop_list(&mut self, list: &Expr, line: usize) -> Result<(Typed, Ty), Reason> {
        let list = self.expr(list, Some(&Ty::strings()), line)?.present()?;
        match list.ty.clone() {
            Ty::List(t) => Ok((list, *t)),
            _ => Err("a for over a value that is no list is not converted".into()),
        }
    }

    /// The text of the nodes as parts of one line.
    fn inline(&mut self, nodes: &[Node], line: usize) -> Result<Vec<Part>, Reason> {
        let mut out = Vec::new();
        for node in nodes {
            match node {
                Node::Text(t) => out.push(Part::Text(t.clone())),
                Node::Insert(e) => {
                    let t = self.expr(e, Some(&Ty::Str), line)?;
                    out.extend(t.into_parts()?);
                }
                Node::If(branches) => {
                    let text = self.choice(branches, line)?;
                    out.push(Part::Code(text));
                }
                Node::For {
                    name,
                    list,
                    test,
                    body,
                } => {
                    let items = self.comprehension(name, list, test.as_ref(), body, line)?;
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
            return Ok(string_code("\"\"".into(), level::ATOM));
        };
        let Some(test) = test else {
            let t = Typed::joined(self.inline(body, line)?);
            return Ok(string_code(t.code, t.level));
        };
        let test = self.truth(test, line)?;
        let then = self.under(&test.yes, |p| p.inline(body, line))?;
        let then = Typed::joined(then);
        let other = self.under(&test.no, |p| p.choice(rest, line))?;
        Ok(match test.constant() {
            Some(true) => string_code(then.code, then.level),
            Some(false) => other,
            None => string_code(
                format!(
                    "{} if {} else {}",
                    then.at(level::ELSE),
                    test.at(level::ELSE),
                    other.code
                ),
                level::IF,
            ),
        })
    }

    /// `[body for name in list when test]`.
    fn comprehension(
        &mut self,
        name: &str,
        list: &Expr,
        test: Option<&Expr>,
        body: &[Node],
        line: usize,
    ) -> Result<String, Reason> {
        let (list, ty) = self.loop_list(list, line)?;
        self.with_local(name, ty, |p, own| {
            let test = test.map(|t| p.truth(t, line)).transpose()?;
            let known = test.as_ref().map(|t| t.yes.clone()).unwrap_or_default();
            let body = p.under(&known, |p| p.inline(body, line))?;
            let when = test
                .map(|t| format!(" when {}", t.code))
                .unwrap_or_default();
            Ok(format!(
                "[{} for {own} in {}{when}]",
                Typed::joined(body).code,
                list.code
            ))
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
    ) -> Result<Vec<Line>, Reason> {
        let mut out = Vec::new();
        let mut current: Vec<Part> = Vec::new();
        for node in nodes {
            match node {
                Node::Text(t) => {
                    let mut rest = t.as_str();
                    while let Some((before, after)) = rest.split_once('\n') {
                        push_text(&mut current, before);
                        out.push(Line::Parts(std::mem::take(&mut current)));
                        rest = after;
                    }
                    push_text(&mut current, rest);
                }
                Node::Insert(_) => {
                    current.extend(self.inline(std::slice::from_ref(node), line)?);
                }
                Node::If(branches) => {
                    match indent_of(&current).and_then(|i| whole_branches(branches, &i)) {
                        Some((branches, after)) => {
                            self.if_sections(&branches, guard, line, &mut out)?;
                            current.clear();
                            push_text(&mut current, &after);
                        }
                        None => current.extend(self.inline(std::slice::from_ref(node), line)?),
                    }
                }
                Node::For {
                    name,
                    list,
                    test,
                    body,
                } => {
                    let whole = indent_of(&current).and_then(|i| whole_lines(body, &i, &i));
                    match whole {
                        Some(body) if body.nodes.is_empty() => {}
                        Some(body) => {
                            let test = match (test.clone(), body.when) {
                                (Some(a), Some(b)) => Some(Expr::And(Box::new(a), Box::new(b))),
                                (a, b) => a.or(b),
                            };
                            self.for_section(
                                name,
                                list,
                                test.as_ref(),
                                &body.nodes,
                                guard,
                                line,
                                &mut out,
                            )?;
                        }
                        None => current.extend(self.inline(std::slice::from_ref(node), line)?),
                    }
                }
            }
        }
        if !current.is_empty() {
            out.push(Line::Parts(current));
            // The last line has no line break.
            out.push(Line::Parts(vec![Part::Text("\0".into())]));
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
        guard: Option<&Typed>,
        line: usize,
        out: &mut Vec<Line>,
    ) -> Result<(), Reason> {
        if branches.iter().all(|(_, body)| body.nodes.is_empty()) {
            return Ok(());
        }
        // What the branches before this one tell.
        let mut before: Option<Typed> = None;
        for (test, body) in branches {
            let known = before.as_ref().map(|b| b.yes.clone()).unwrap_or_default();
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
                out.extend(self.lines(body, guard, line)?);
                continue;
            }
            let known = when.yes.clone();
            if self.in_loop() {
                let text = self.under(&known, |p| p.inline(body, line))?;
                let (indent, text) = fragment_text(text);
                out.push(Line::Fragment(
                    indent,
                    format!("[{text}] if {} else []", when.at(level::ELSE)),
                ));
                continue;
            }
            let guarded = |t: Typed| match guard {
                Some(g) => crate::expr::both(g.clone(), t),
                None => t,
            };
            let (when, inner) = (guarded(when), guarded(chosen));
            let lines = self.under(&known, |p| p.lines(body, Some(&inner), line))?;
            let hint = match test {
                Some(test) => section_name(test),
                None => "other_lines".into(),
            };
            self.section(&hint, None, Some(when.code), lines, out)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments, reason = "the parts of one for")]
    fn for_section(
        &mut self,
        name: &str,
        list: &Expr,
        test: Option<&Expr>,
        body: &[Node],
        guard: Option<&Typed>,
        line: usize,
        out: &mut Vec<Line>,
    ) -> Result<(), Reason> {
        if self.in_loop() {
            let (items, ty) = self.loop_list(list, line)?;
            let (indent, text) = self.with_local(name, ty, |p, own| {
                let test = test.map(|t| p.truth(t, line)).transpose()?;
                let known = test.as_ref().map(|t| t.yes.clone()).unwrap_or_default();
                let body = p.under(&known, |p| p.inline(body, line))?;
                let (indent, text) = fragment_text(body);
                let when = test
                    .map(|t| format!(" when {}", t.code))
                    .unwrap_or_default();
                Ok((
                    indent,
                    format!("[{text} for {own} in {}{when}]", items.code),
                ))
            })?;
            out.push(Line::Fragment(indent, text));
            return Ok(());
        }
        let hint = section_name(list);
        let (items, ty) = self.loop_list(list, line)?;
        let (each, when, lines) = self.with_local(name, ty, |p, own| {
            let test = test.map(|t| p.truth(t, line)).transpose()?;
            let known = test.as_ref().map(|t| t.yes.clone()).unwrap_or_default();
            let lines = p.under(&known, |p| p.lines(body, None, line))?;
            let when = match (guard, test) {
                (Some(g), Some(t)) => Some(crate::expr::both(g.clone(), t).code),
                (Some(g), None) => Some(g.code.clone()),
                (None, t) => t.map(|t| t.code),
            };
            Ok((format!("{own} in {}", items.code), when, lines))
        })?;
        self.section(&hint, Some(each), when, lines, out)
    }

    /// Declares a section and puts its insertion among the lines.
    fn section(
        &mut self,
        hint: &str,
        each: Option<String>,
        when: Option<String>,
        lines: Vec<Line>,
        out: &mut Vec<Line>,
    ) -> Result<(), Reason> {
        let indent = common_indent(&lines);
        let block = block_text(&lines, indent)?;
        let fragments = lines.iter().any(|l| matches!(l, Line::Fragment(..)));
        let text = match lines.as_slice() {
            [Line::Parts(parts)] if !ends_open(parts) => {
                Value::Expr(Typed::joined(cut_indent(parts, indent)).code)
            }
            _ if source::fits_block(&block) => Value::Insert(block),
            _ if !fragments => {
                let mut parts = Vec::new();
                for line in &lines {
                    if let Line::Parts(p) = line {
                        parts.extend(cut_indent(p, indent));
                        parts.push(Part::Text("\n".into()));
                    }
                }
                // The insertion of the section gives the last line break.
                if !matches!(lines.last(), Some(Line::Parts(p)) if p.is_empty()) {
                    parts.pop();
                }
                Value::Expr(Typed::joined(parts).code)
            }
            _ => return Err("a line of the template ends with spaces inside a block".into()),
        };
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
        });
        out.push(Line::Fragment(indent, name));
        Ok(())
    }

    /// The content for a template: the call of `render`, or the resource of a
    /// file without marks of Jinja2.
    pub fn rendered(&mut self, src: &str, line: usize) -> Result<String, Reason> {
        let found = template_file(&self.search(), src).ok_or_else(|| {
            format!("the template {src} is not in templates/ next to the playbook")
        })?;
        let text = std::fs::read_to_string(&found)
            .map_err(|e| format!("the template {src} cannot be read: {e}"))?;
        if text.contains('\r') || text.starts_with('\u{feff}') {
            return Err(format!(
                "the template {src} has carriage returns or a byte order mark, which .rclt files do not keep"
            ));
        }
        let stem = src.strip_suffix(".j2").unwrap_or(src);
        let of = |reason: String| format!("{reason}, in the template {src}");
        let pieces = jinja::file_pieces(&text)
            .map_err(|e| format!("the template {src} is not converted: {e}"))?;
        if pieces.iter().all(|p| matches!(p, Piece::Text(_))) {
            return self.text_resource(stem, &uncommented(&text).map_err(of)?);
        }
        let nodes = tree(&pieces).map_err(of)?;
        let before = self.st.render.replace(Render::default());
        let lines = self.lines(&nodes, None, line);
        let render = std::mem::replace(&mut self.st.render, before).unwrap_or_default();
        let mut lines = lines.map_err(of)?;
        self.end_of_text(&mut lines, &text).map_err(of)?;
        let body = block_text(&lines, 0)?;
        let path = PathBuf::from("templates").join(format!("{stem}.rclt"));
        self.declare_template(stem, path, render, body)
    }

    /// Ansible gives the result at least as many line breaks at its end as
    /// the template has.
    fn end_of_text(&mut self, lines: &mut Vec<Line>, text: &str) -> Result<(), Reason> {
        let open = matches!(lines.last(), Some(Line::Parts(p)) if *p == [Part::Text("\0".into())]);
        if !text.ends_with('\n') {
            return Ok(());
        }
        if open {
            let [.., Line::Parts(last), _] = lines.as_slice() else {
                return Ok(());
            };
            if last
                .iter()
                .any(|p| matches!(p, Part::Code(c) if c.code.contains("\\n")))
            {
                return Err(
                    "the last line ends in a block with line breaks, which is not converted".into(),
                );
            }
            lines.pop();
        } else if let Some(Line::Parts(last)) = lines.last()
            && let Some(Part::Code(c)) = last.last()
            && c.known.as_ref().is_some_and(|k| k.ends_with('\n'))
        {
            // The value brings the line break itself.
            lines.push(Line::Parts(vec![Part::Text("\0".into())]));
        }
        Ok(())
    }

    fn declare_template(
        &mut self,
        stem: &str,
        path: PathBuf,
        render: Render,
        body: String,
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
            let written = self.st.resources.iter().find(|(p, _)| *p == file);
            let same = known.is_none_or(|t| *t == template)
                && written.is_none_or(|(_, b)| b == body.as_bytes())
                && self.project.claim(&self.out.join(&file), body.as_bytes());
            if same {
                if known.is_none() {
                    self.st.file.templates.push(template);
                }
                if written.is_none() {
                    self.st.resources.push((file, body.into_bytes()));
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

fn string_code(code: String, level: u8) -> Code {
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

/// The spaces that every line that is not empty starts with.
fn common_indent(lines: &[Line]) -> usize {
    let spaces = |t: &str| t.bytes().take_while(|b| *b == b' ').count();
    lines
        .iter()
        .filter_map(|l| match l {
            Line::Fragment(indent, _) => Some(*indent),
            Line::Parts(parts) => match parts.first()? {
                Part::Text(t) => Some(spaces(t)),
                _ => Some(0),
            },
        })
        .min()
        .unwrap_or(0)
}

/// The lines as the text of an `f|` literal or of an `.rclt` file.
fn block_text(lines: &[Line], indent: usize) -> Result<String, Reason> {
    let mut out = String::new();
    for line in lines {
        match line {
            Line::Parts(parts) if *parts == [Part::Text("\0".into())] => {
                out.pop();
            }
            Line::Parts(parts) => {
                let text = inserted(&cut_indent(parts, indent), |t| t.replace('$', "$$"));
                if text.contains('\n') {
                    return Err("an expression of the template has several lines".into());
                }
                out.push_str(&text);
                out.push('\n');
            }
            Line::Fragment(own, code) => {
                out.push_str(&" ".repeat(own - indent));
                out.push_str(&format!("$[{code}]\n"));
            }
        }
    }
    Ok(out)
}

/// Whether a value that can bring a line break ends the parts.
fn ends_open(parts: &[Part]) -> bool {
    let Some(Part::Code(c)) = parts.last() else {
        return false;
    };
    c.string
        && match &c.known {
            Some(text) => text.ends_with('\n'),
            None => !c.given.all || c.given.texts.iter().any(|t| t.ends_with('\n')),
        }
}

/// The text of a `$[...]` in a loop: the indentation of its lines and a
/// string literal. An insertion removes one line break at the end, so the
/// literal has none, unless another one stands before it.
fn fragment_text(parts: Vec<Part>) -> (usize, String) {
    let mut parts = parts;
    let open = parts.len() > 1 && ends_open(&parts[..parts.len() - 1]);
    if let Some(Part::Text(t)) = parts.last_mut()
        && let Some(text) = t.strip_suffix('\n')
        && !text.ends_with('\n')
        && !(open && text.is_empty())
    {
        *t = text.to_owned();
    }
    // The indentation of a text of one line stands before the insertion.
    let single = !parts
        .iter()
        .any(|p| matches!(p, Part::Text(t) if t.contains('\n')));
    let indent = match parts.first() {
        Some(Part::Text(t)) if single => t.bytes().take_while(|b| *b == b' ').count(),
        _ => 0,
    };
    let parts = cut_indent(&parts, indent);
    (indent, Typed::joined(parts).code)
}
