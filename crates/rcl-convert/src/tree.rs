//! A template of Jinja2 as a tree of its blocks. The values of `set`, the
//! macros and the included files stand in the places that read them, so the
//! tree has only texts, expressions, conditions and loops.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::{collections::HashMap, mem};

use crate::jinja::{self, Args, Blocks, Expr, Order, Piece};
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
    /// The file of the macro, if it is not the template itself.
    home: Option<Rc<Home>>,
}

/// What a macro of another file sees.
struct Home {
    names: Names,
    macros: HashMap<String, Macro>,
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
    modules: HashMap<String, Rc<Home>>,
    /// The names outside of all loops and macros, which a macro sees. None
    /// where nothing is open.
    outside: Option<Names>,
    /// The names of the loops that are open.
    loops: Vec<String>,
    /// The macros and the files that are being read.
    active: Vec<String>,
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
            active: Vec::new(),
            count: Rc::default(),
        }
    }

    /// A reader of other pieces, which `what` names, inside of this one.
    fn inner(&self, pieces: Pieces, what: String, depth: usize) -> Result<Reader<'a>, Reason> {
        if self.active.contains(&what) {
            return Err(format!("{what} reads itself, which is not converted"));
        }
        self.count.set(self.count.get() + 1);
        if self.count.get() > MOST {
            return Err("the template calls too many macros".into());
        }
        let mut active = self.active.clone();
        active.push(what);
        Ok(Reader {
            pieces,
            at: 0,
            strict: self.strict,
            blocks: self.blocks,
            files: self.files,
            depth,
            macros: self.macros.clone(),
            modules: self.modules.clone(),
            outside: self.outside.clone(),
            loops: self.loops.clone(),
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
                Expr::Name(module) => (name, self.modules.get(module)?.macros.get(name)?),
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
        // A macro sees the names of its file, and not those of the place that
        // calls it.
        let outside = match &called.home {
            Some(home) => home.names.clone(),
            None => self.outside.clone().unwrap_or_else(|| names.clone()),
        };
        let outside = outside.hiding(&self.loops);
        let mut own = outside.clone();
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
        let mut reader = self.inner(Rc::clone(&called.body), what, depth + 1)?;
        reader.outside = Some(outside);
        if let Some(home) = &called.home {
            reader.macros.clone_from(&home.macros);
            reader.modules.clear();
        }
        let nodes = reader.whole(&mut own)?;
        Ok(match called.home {
            Some(_) => nodes.into_iter().map(|n| n.moved(line)).collect(),
            None => nodes,
        })
    }

    /// A reader of the file that a tag `word` at `line` names.
    fn file(
        &self,
        word: &str,
        name: &str,
        line: usize,
        depth: usize,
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
        self.inner(pieces.into(), format!("the file {name}"), depth + 1)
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
        let mut reader = self.file("include", name, line, depth)?;
        // The macros of this template do not see what the file sets.
        let home = Rc::new(Home {
            names: self.outside.clone().unwrap_or_else(|| names.clone()),
            macros: self.macros.clone(),
        });
        for m in reader.macros.values_mut() {
            m.home.get_or_insert_with(|| Rc::clone(&home));
        }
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
        let mut reader = self.file(word, file.trim(), line, depth)?;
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
        });
        let own = |m: &Macro| {
            let mut m = m.clone();
            m.home.get_or_insert_with(|| Rc::clone(&home));
            m
        };
        if word == "import" {
            names.forget(wanted.trim());
            let macros = home.macros.iter().map(|(n, m)| (n.clone(), own(m)));
            let module = Home {
                names: Names::closed(),
                macros: macros.collect(),
            };
            self.modules
                .insert(wanted.trim().to_owned(), Rc::new(module));
            return Ok(());
        }
        for one in wanted.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            let (name, alias) = one.split_once(" as ").unwrap_or((one, one));
            match home.macros.get(name.trim()) {
                Some(m) => {
                    self.macros.insert(alias.trim().to_owned(), own(m));
                }
                None => names.forget(alias.trim()),
            }
        }
        Ok(())
    }
}
