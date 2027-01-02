//! The expressions and templates of Jinja2 that the converter reads: a
//! parser into a small tree, with the precedence of Jinja2. The tree holds
//! more than the converter translates, so that a reason can name what is
//! not converted. Nothing is evaluated here.

use std::fmt;

use crate::tree;

/// An expression of Jinja2.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    /// A variable.
    Name(String),
    /// A string literal.
    Str(String),
    /// An integer literal.
    Int(i64),
    /// A floating point literal.
    Float(f64),
    /// `true` and `false`, also with a capital letter.
    Bool(bool),
    /// `none`.
    None,
    /// `[a, b]` or `(a, b)`.
    List(Vec<Expr>),
    /// `{a: b}`.
    Dict(Vec<(Expr, Expr)>),
    /// `a.b`, and `a['b']` with a literal name.
    Attr(Box<Expr>, String),
    /// `a[b]`.
    Index(Box<Expr>, Box<Expr>),
    /// `-a`.
    Neg(Box<Expr>),
    /// `not a`.
    Not(Box<Expr>),
    /// `a and b`.
    And(Box<Expr>, Box<Expr>),
    /// `a or b`.
    Or(Box<Expr>, Box<Expr>),
    /// An operator of arithmetic, `~`, a comparison, `in` or `not in`.
    Op(Op, Box<Expr>, Box<Expr>),
    /// `a if b else c`, in the order `a`, `b`, `c`.
    If(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
    /// `a | name(args)`.
    Filter(Box<Expr>, String, Args),
    /// `a is name(args)`.
    Test(Box<Expr>, String, Args),
    /// `a(args)`.
    Call(Box<Expr>, Args),
}

/// The arguments of a filter, a test or a call.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Args {
    /// The arguments by position.
    pub list: Vec<Expr>,
    /// The arguments by name.
    pub named: Vec<(String, Expr)>,
}

/// An operator between two operands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs, reason = "the names say it")]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
}

impl Op {
    /// The operator as Jinja2 writes it.
    pub fn text(self) -> &'static str {
        match self {
            Op::Add => "+",
            Op::Sub => "-",
            Op::Mul => "*",
            Op::Div => "/",
            Op::FloorDiv => "//",
            Op::Mod => "%",
            Op::Pow => "**",
            Op::Concat => "~",
            Op::Eq => "==",
            Op::Ne => "!=",
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::In => "in",
            Op::NotIn => "not in",
        }
    }
}

/// Why a text is no expression or no template that this module reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Name(String),
    Str(String),
    Int(u64),
    Float(f64),
    Sign(&'static str),
}

/// The operators and brackets, longest first.
const SIGNS: [&str; 26] = [
    "**", "//", "==", "!=", "<=", ">=", "(", ")", "[", "]", "{", "}", ",", ":", ".", "|", "+", "-",
    "*", "/", "%", "~", "<", ">", "=", ";",
];

fn tokens(text: &str, escapes: Escapes) -> Result<Vec<Token>, Error> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        let Some(c) = rest.chars().next() else {
            return Ok(out);
        };
        if c == '"' || c == '\'' {
            let (value, after) = string(rest, c, escapes)?;
            out.push(Token::Str(value));
            rest = after;
        } else if c.is_ascii_digit() {
            let end = rest
                .find(|c: char| !c.is_ascii_digit() && c != '_')
                .unwrap_or(rest.len());
            let mut size = end;
            let fraction = &rest[end..];
            // `1.5` is a number, and `a.0.b` was read before as an index.
            let after_dot = fraction.strip_prefix('.').unwrap_or_default();
            let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
            let in_path = matches!(out.last(), Some(Token::Sign(".")));
            if digits > 0 && !in_path {
                size += 1 + digits;
                let value = rest[..size].replace('_', "").parse();
                out.push(Token::Float(value.map_err(|_| bad(rest))?));
            } else {
                let value = rest[..size].replace('_', "").parse();
                out.push(Token::Int(value.map_err(|_| bad(rest))?));
            }
            rest = &rest[size..];
        } else if c.is_alphabetic() || c == '_' {
            let end = rest
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            out.push(Token::Name(rest[..end].to_owned()));
            rest = &rest[end..];
        } else {
            let sign = SIGNS
                .iter()
                .find(|s| rest.starts_with(**s))
                .ok_or_else(|| bad(rest))?;
            out.push(Token::Sign(sign));
            rest = &rest[sign.len()..];
        }
    }
}

fn bad(rest: &str) -> Error {
    let start: String = rest.chars().take(20).collect();
    Error(format!("{start:?} is no part of an expression"))
}

/// What a backslash in a string literal of an expression is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Escapes {
    /// The start of an escape, as Jinja2 reads it.
    Read,
    /// A backslash. Ansible doubles each one in the `{{ }}` of a playbook
    /// before Jinja2 reads it.
    Kept,
}

/// The value of the string literal at the start of `text`, and what follows.
fn string(text: &str, quote: char, escapes: Escapes) -> Result<(String, &str), Error> {
    let mut out = String::new();
    let mut chars = text.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        if c == quote {
            return Ok((out, &text[i + 1..]));
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some((_, c)) = chars.next() else { break };
        if escapes == Escapes::Kept {
            out.push('\\');
            out.push(c);
            continue;
        }
        match c {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '\\' | '\'' | '"' => out.push(c),
            'a' => out.push('\u{7}'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'v' => out.push('\u{b}'),
            // A backslash at the end of a line joins the two lines.
            '\n' => {}
            'N' => return Err(Error("the escape \\N".into())),
            // Up to three octal digits.
            '0'..='7' => {
                let mut value = c.to_digit(8).unwrap_or_default();
                for _ in 0..2 {
                    let mut next = chars.clone();
                    let Some(digit) = next.next().and_then(|(_, c)| c.to_digit(8)) else {
                        break;
                    };
                    value = value * 8 + digit;
                    chars = next;
                }
                let value = char::from_u32(value);
                out.push(value.ok_or_else(|| Error(format!("the escape \\{c}")))?);
            }
            'x' | 'u' | 'U' => {
                let size = match c {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let digits: String = chars.by_ref().take(size).map(|(_, c)| c).collect();
                let value = u32::from_str_radix(&digits, 16)
                    .ok()
                    .and_then(char::from_u32);
                out.push(value.ok_or_else(|| Error(format!("the escape \\{c}{digits}")))?);
            }
            // Python keeps a backslash before any other character.
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    Err(Error("a string of the expression is not closed".into()))
}

fn dictionary_attribute(name: &str) -> bool {
    matches!(
        name,
        "clear"
            | "copy"
            | "fromkeys"
            | "get"
            | "items"
            | "keys"
            | "pop"
            | "popitem"
            | "setdefault"
            | "update"
            | "values"
    ) || name.starts_with("__") && name.ends_with("__")
}

/// The deepest nesting of an expression.
const DEPTH: usize = 64;

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
}

/// Parses one expression, such as a condition.
pub fn parse(text: &str) -> Result<Expr, Error> {
    parse_with(text, Escapes::Read)
}

fn parse_with(text: &str, escapes: Escapes) -> Result<Expr, Error> {
    let mut p = Parser {
        tokens: tokens(text, escapes)?,
        at: 0,
        depth: 0,
    };
    let e = p.condition()?;
    match p.tokens.get(p.at) {
        None => Ok(e),
        Some(t) => Err(unexpected(t)),
    }
}

fn unexpected(t: &Token) -> Error {
    Error(match t {
        Token::Name(n) => format!("the word {n} is not expected there"),
        Token::Str(s) => format!("the string {s:?} is not expected there"),
        Token::Int(n) => format!("the number {n} is not expected there"),
        Token::Float(n) => format!("the number {n} is not expected there"),
        Token::Sign(s) => format!("{s:?} is not expected there"),
    })
}

fn integer(magnitude: u64) -> Result<Expr, Error> {
    i64::try_from(magnitude)
        .map(Expr::Int)
        .map_err(|_| integer_overflow())
}

fn integer_overflow() -> Error {
    Error("an integer is outside the signed 64-bit range".into())
}

impl Parser {
    fn sign(&mut self, s: &str) -> bool {
        let found = matches!(self.tokens.get(self.at), Some(Token::Sign(t)) if *t == s);
        self.at += usize::from(found);
        found
    }

    fn word(&mut self, s: &str) -> bool {
        let found = matches!(self.tokens.get(self.at), Some(Token::Name(t)) if t == s);
        self.at += usize::from(found);
        found
    }

    fn expect(&mut self, s: &str) -> Result<(), Error> {
        if self.sign(s) {
            return Ok(());
        }
        Err(match self.tokens.get(self.at) {
            Some(t) => unexpected(t),
            None => Error(format!("{s:?} is missing at the end")),
        })
    }

    fn name(&mut self) -> Result<String, Error> {
        match self.tokens.get(self.at) {
            Some(Token::Name(n)) => {
                self.at += 1;
                Ok(n.clone())
            }
            Some(t) => Err(unexpected(t)),
            None => Err(Error("the expression ends early".into())),
        }
    }

    fn condition(&mut self) -> Result<Expr, Error> {
        self.depth += 1;
        if self.depth > DEPTH {
            return Err(Error("the expression is nested too deeply".into()));
        }
        let mut e = self.or()?;
        while self.word("if") {
            let test = self.or()?;
            let other = match self.word("else") {
                true => Some(Box::new(self.condition()?)),
                false => None,
            };
            e = Expr::If(Box::new(e), Box::new(test), other);
        }
        self.depth -= 1;
        Ok(e)
    }

    fn or(&mut self) -> Result<Expr, Error> {
        let mut e = self.and()?;
        while self.word("or") {
            e = Expr::Or(Box::new(e), Box::new(self.and()?));
        }
        Ok(e)
    }

    fn and(&mut self) -> Result<Expr, Error> {
        let mut e = self.not()?;
        while self.word("and") {
            e = Expr::And(Box::new(e), Box::new(self.not()?));
        }
        Ok(e)
    }

    fn not(&mut self) -> Result<Expr, Error> {
        let mut count = 0;
        while self.word("not") {
            count += 1;
        }
        let mut e = self.compare()?;
        for _ in 0..count {
            e = Expr::Not(Box::new(e));
        }
        Ok(e)
    }

    /// Comparisons: `a < b < c` is `a < b and b < c`.
    fn compare(&mut self) -> Result<Expr, Error> {
        let mut left = self.sum()?;
        let mut out: Option<Expr> = None;
        loop {
            let op = if self.word("in") {
                Op::In
            } else if matches!(self.tokens.get(self.at..self.at + 2),
                Some([Token::Name(a), Token::Name(b)]) if a == "not" && b == "in")
            {
                self.at += 2;
                Op::NotIn
            } else {
                let ops = [Op::Eq, Op::Ne, Op::Le, Op::Ge, Op::Lt, Op::Gt];
                match ops.into_iter().find(|op| self.sign(op.text())) {
                    Some(op) => op,
                    None => return Ok(out.unwrap_or(left)),
                }
            };
            let right = self.sum()?;
            let one = Expr::Op(op, Box::new(left), Box::new(right.clone()));
            out = Some(match out {
                None => one,
                Some(e) => Expr::And(Box::new(e), Box::new(one)),
            });
            left = right;
        }
    }

    fn binary(
        &mut self,
        ops: &[Op],
        next: fn(&mut Parser) -> Result<Expr, Error>,
    ) -> Result<Expr, Error> {
        let mut e = next(self)?;
        while let Some(op) = ops.iter().find(|op| self.sign(op.text())) {
            e = Expr::Op(*op, Box::new(e), Box::new(next(self)?));
        }
        Ok(e)
    }

    fn sum(&mut self) -> Result<Expr, Error> {
        self.binary(&[Op::Add, Op::Sub], Parser::concat)
    }

    fn concat(&mut self) -> Result<Expr, Error> {
        self.binary(&[Op::Concat], Parser::product)
    }

    fn product(&mut self) -> Result<Expr, Error> {
        self.binary(&[Op::Mul, Op::Div, Op::FloorDiv, Op::Mod], Parser::power)
    }

    fn power(&mut self) -> Result<Expr, Error> {
        self.binary(&[Op::Pow], |p| p.unary(true))
    }

    /// A sign, a value, its fields and calls, and then filters and tests,
    /// which stand after a sign and its operand.
    fn unary(&mut self, filters: bool) -> Result<Expr, Error> {
        self.depth += 1;
        if self.depth > DEPTH {
            return Err(Error("the expression is nested too deeply".into()));
        }
        let mut e = if self.sign("-") {
            // Only a unary minus can bring this magnitude into range.
            // A binary subtraction must still reject it on the right.
            if self.tokens.get(self.at) == Some(&Token::Int(i64::MIN.unsigned_abs())) {
                self.at += 1;
                Expr::Int(i64::MIN)
            } else {
                match self.unary(false)? {
                    Expr::Int(n) => Expr::Int(n.checked_neg().ok_or_else(integer_overflow)?),
                    Expr::Float(f) => Expr::Float(-f),
                    e => Expr::Neg(Box::new(e)),
                }
            }
        } else if self.sign("+") {
            self.unary(false)?
        } else {
            self.primary()?
        };
        e = self.postfix(e)?;
        if filters {
            loop {
                if self.sign("|") {
                    let name = self.dotted()?;
                    let args = match self.sign("(") {
                        true => self.args()?,
                        false => Args::default(),
                    };
                    e = Expr::Filter(Box::new(e), name, args);
                } else if self.word("is") {
                    e = self.test(e)?;
                } else if self.sign("(") {
                    e = Expr::Call(Box::new(e), self.args()?);
                } else {
                    break;
                }
            }
        }
        self.depth -= 1;
        Ok(e)
    }

    /// The name of a filter or a test, such as `ansible.builtin.default`.
    fn dotted(&mut self) -> Result<String, Error> {
        let mut name = self.name()?;
        while self.sign(".") {
            name = format!("{name}.{}", self.name()?);
        }
        Ok(name
            .strip_prefix("ansible.builtin.")
            .unwrap_or(&name)
            .to_owned())
    }

    fn test(&mut self, e: Expr) -> Result<Expr, Error> {
        let negated = self.word("not");
        let name = self.dotted()?;
        let mut args = Args::default();
        if self.sign("(") {
            args = self.args()?;
        } else {
            // A test takes one argument without parentheses.
            let starts = match self.tokens.get(self.at) {
                Some(Token::Name(n)) => !matches!(
                    n.as_str(),
                    "else" | "or" | "and" | "is" | "if" | "in" | "not"
                ),
                Some(Token::Sign(s)) => matches!(*s, "[" | "{"),
                Some(_) => true,
                None => false,
            };
            if starts {
                let value = self.primary()?;
                args.list.push(self.postfix(value)?);
            }
        }
        let e = Expr::Test(Box::new(e), name, args);
        Ok(if negated { Expr::Not(Box::new(e)) } else { e })
    }

    fn postfix(&mut self, mut e: Expr) -> Result<Expr, Error> {
        loop {
            if self.sign(".") {
                e = match self.tokens.get(self.at).cloned() {
                    // This is the last place where groups.items and
                    // groups["items"] still differ. Jinja looks up an
                    // attribute first for the former, a key for the latter.
                    Some(Token::Name(n))
                        if matches!(&e, Expr::Name(name) if name == "groups")
                            && !matches!(self.tokens.get(self.at + 1), Some(Token::Sign("(")))
                            && dictionary_attribute(&n) =>
                    {
                        return Err(Error(format!(
                            "groups.{n} can name a dictionary attribute. Only groups['{n}'] looks up the group first"
                        )));
                    }
                    Some(Token::Name(n)) => Expr::Attr(Box::new(e), n),
                    Some(Token::Int(n)) => Expr::Index(Box::new(e), Box::new(integer(n)?)),
                    Some(t) => return Err(unexpected(&t)),
                    None => return Err(Error("the expression ends early".into())),
                };
                self.at += 1;
            } else if self.sign("[") {
                let index = self.condition()?;
                if self.sign(":") {
                    return Err(Error("a slice".into()));
                }
                self.expect("]")?;
                e = match index {
                    Expr::Str(s) => Expr::Attr(Box::new(e), s),
                    i => Expr::Index(Box::new(e), Box::new(i)),
                };
            } else if self.sign("(") {
                e = Expr::Call(Box::new(e), self.args()?);
            } else {
                return Ok(e);
            }
        }
    }

    fn args(&mut self) -> Result<Args, Error> {
        let mut out = Args::default();
        while !self.sign(")") {
            if let Some([Token::Name(n), Token::Sign("=")]) = self.tokens.get(self.at..self.at + 2)
            {
                let name = n.clone();
                self.at += 2;
                out.named.push((name, self.condition()?));
            } else {
                if !out.named.is_empty() {
                    return Err(Error(
                        "a positional argument follows a named argument".into(),
                    ));
                }
                out.list.push(self.condition()?);
            }
            if !self.sign(",") {
                self.expect(")")?;
                break;
            }
        }
        Ok(out)
    }

    fn list(&mut self, end: &str) -> Result<(Vec<Expr>, bool), Error> {
        let mut out = Vec::new();
        let mut comma = false;
        while !self.sign(end) {
            out.push(self.condition()?);
            comma = self.sign(",");
            if !comma {
                self.expect(end)?;
                break;
            }
        }
        Ok((out, comma))
    }

    fn primary(&mut self) -> Result<Expr, Error> {
        let Some(token) = self.tokens.get(self.at).cloned() else {
            return Err(Error("the expression ends early".into()));
        };
        self.at += 1;
        Ok(match token {
            Token::Name(n) => match n.as_str() {
                "true" | "True" => Expr::Bool(true),
                "false" | "False" => Expr::Bool(false),
                "none" | "None" => Expr::None,
                "and" | "or" | "not" | "if" | "else" | "in" | "is" => {
                    return Err(unexpected(&Token::Name(n)));
                }
                _ => Expr::Name(n),
            },
            Token::Str(mut s) => {
                // Two literals next to each other are one.
                while let Some(Token::Str(more)) = self.tokens.get(self.at) {
                    s.push_str(more);
                    self.at += 1;
                }
                Expr::Str(s)
            }
            Token::Int(n) => integer(n)?,
            Token::Float(f) => Expr::Float(f),
            Token::Sign("(") => {
                let (mut list, comma) = self.list(")")?;
                match list.len() {
                    1 if !comma => list.remove(0),
                    _ => Expr::List(list),
                }
            }
            Token::Sign("[") => Expr::List(self.list("]")?.0),
            Token::Sign("{") => {
                let mut entries = Vec::new();
                while !self.sign("}") {
                    let key = self.condition()?;
                    self.expect(":")?;
                    entries.push((key, self.condition()?));
                    if !self.sign(",") {
                        self.expect("}")?;
                        break;
                    }
                }
                Expr::Dict(entries)
            }
            t => return Err(unexpected(&t)),
        })
    }
}

/// A piece of a template, before its blocks are put together.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// Text that is written as it is.
    Text(String),
    /// `{{ expression }}`, with its text.
    Insert(Expr),
    /// `{% tag %}`, with the text between the marks and the line of the
    /// template, counted from 1.
    Tag(String, usize),
}

/// The marks of a template and what closes them.
const MARKS: [(&str, &str); 3] = [("{{", "}}"), ("{%", "%}"), ("{#", "#}")];

/// Whether Ansible gives the text to Jinja2.
pub fn has_marks(text: &str) -> bool {
    text.starts_with(HEADER) || MARKS.iter().any(|(open, _)| text.contains(open))
}

/// The first line of a template with options for Jinja2.
pub const HEADER: &str = "#jinja2:";

/// The head of a loop: `name in list if test`, or `key, name in list` over the
/// entries of a mapping, which is `list` then.
#[derive(Debug, Clone, PartialEq)]
pub struct Loop {
    /// The name of an element, or of the value of an entry.
    pub name: String,
    /// The name of the key, and the order of the entries.
    pub key: Option<(String, Order)>,
    /// The list or the mapping.
    pub list: Expr,
    /// The condition.
    pub test: Option<Expr>,
}

/// The order of the entries of a mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// `.items()`: as they stand in the input.
    Input,
    /// `dictsort`: by their keys, without regard to the case.
    Folded,
    /// `.items() | sort`: by their keys.
    Sorted,
}

/// Reads what stands behind the word `for`.
pub fn for_loop(text: &str) -> Result<Loop, Error> {
    let (names, list) = text
        .split_once(" in ")
        .ok_or_else(|| Error("the loop has no list".into()))?;
    let names = names.trim();
    let names = names
        .strip_prefix('(')
        .map_or(names, |n| n.strip_suffix(')').unwrap_or(n));
    let names: Vec<&str> = names.split(',').map(str::trim).collect();
    if !names.iter().all(|n| crate::value::is_name(n)) {
        return Err(Error("the names of the loop are not read".into()));
    }
    let (list, test) = match parse(list)? {
        Expr::If(list, test, None) => (*list, Some(*test)),
        list => (list, None),
    };
    match names.as_slice() {
        [name] => Ok(Loop {
            name: (*name).to_owned(),
            key: None,
            list,
            test,
        }),
        [key, name] => {
            let (list, order) = entries(list).ok_or_else(|| {
                Error("a loop with two names is converted only over .items() or dictsort of a mapping".into())
            })?;
            Ok(Loop {
                name: (*name).to_owned(),
                key: Some(((*key).to_owned(), order)),
                list,
                test,
            })
        }
        _ => Err(Error(
            "a loop with more than two names is not converted".into(),
        )),
    }
}

/// The mapping whose entries the expression gives.
fn entries(e: Expr) -> Option<(Expr, Order)> {
    match e {
        Expr::Call(f, args) if args == Args::default() => match *f {
            Expr::Attr(map, method) if method == "items" => Some((*map, Order::Input)),
            _ => None,
        },
        Expr::Filter(e, filter, args) if args == Args::default() => match filter.as_str() {
            "dictsort" => Some((*e, Order::Folded)),
            "list" => entries(*e),
            "sort" => entries(*e).map(|(map, _)| (map, Order::Sorted)),
            _ => None,
        },
        _ => None,
    }
}

/// What happens to the white space around `{% %}` and `{# #}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blocks {
    /// The line break after a tag goes.
    pub trim: bool,
    /// The spaces before a tag go, if nothing else stands before it on its
    /// line.
    pub lstrip: bool,
}

impl Default for Blocks {
    /// The options of Ansible.
    fn default() -> Self {
        Blocks {
            trim: true,
            lstrip: false,
        }
    }
}

/// The options of the first line of a template and the length of that line.
fn header(text: &str, mut blocks: Blocks) -> Result<(Blocks, usize), Error> {
    let Some(rest) = text.strip_prefix(HEADER) else {
        return Ok((blocks, 0));
    };
    let Some(end) = rest.find('\n') else {
        return Err(Error(format!("nothing follows the line {HEADER}")));
    };
    for pair in rest[..end].split(',') {
        let (key, value) = pair
            .split_once(':')
            .map(|(k, v)| (k.trim(), v.trim()))
            .ok_or_else(|| Error(format!("the line {HEADER} has an option without a value")))?;
        let on = match value {
            "True" => Some(true),
            "False" => Some(false),
            _ => None,
        };
        match (key, on) {
            ("trim_blocks", Some(on)) => blocks.trim = on,
            ("lstrip_blocks", Some(on)) => blocks.lstrip = on,
            _ => {
                return Err(Error(format!(
                    "the option {key}: {value} of the line {HEADER} is not converted"
                )));
            }
        }
    }
    Ok((blocks, HEADER.len() + end + 1))
}

/// The pieces of a string of a playbook. The line break after a tag and a
/// comment goes, as in a template file.
pub fn pieces(text: &str) -> Result<Vec<Piece>, Error> {
    let (blocks, header) = header(text, Blocks::default())?;
    let mut pieces: Vec<Piece> = Vec::new();
    for piece in plain(split(text, header, Escapes::Kept, blocks)?) {
        // A comment and a raw block leave texts that follow each other.
        match (pieces.last_mut(), piece) {
            (Some(Piece::Text(last)), Piece::Text(next)) => last.push_str(&next),
            (_, piece) => pieces.push(piece),
        }
    }
    let breaks = |text: &str| text.len() - text.trim_end_matches('\n').len();
    if pieces.iter().any(|piece| matches!(piece, Piece::Tag(..))) {
        return Ok(tree::expressions(pieces, breaks(text)));
    }
    // Ansible gives a result the line breaks at the end of the string, and
    // `{% endraw %}` has taken one.
    if let Some(Piece::Text(last)) = pieces.last_mut() {
        let missing = breaks(text).saturating_sub(breaks(last));
        last.push_str(&"\n".repeat(missing));
    }
    Ok(pieces)
}

/// Whether the string has a tag, such as `{% if %}`, and not only a text that
/// looks like one.
pub fn has_statements(text: &str) -> bool {
    split(text, 0, Escapes::Kept, Blocks::default()).is_ok_and(|pieces| {
        pieces
            .iter()
            .any(|(piece, _)| matches!(piece, Piece::Tag(..)))
    })
}

/// The pieces of a template file, and of a condition with `{{ }}`.
pub fn file_pieces(text: &str) -> Result<Vec<Piece>, Error> {
    Ok(plain(template(text, Blocks::default())?.1))
}

/// The pieces of the file of a template, each with the line where it starts,
/// counted from 1. The options in its first line go before `blocks`.
pub fn template(text: &str, blocks: Blocks) -> Result<(Blocks, Vec<(Piece, usize)>), Error> {
    let (blocks, header) = header(text, blocks)?;
    Ok((blocks, split(text, header, Escapes::Read, blocks)?))
}

/// The pieces of a file that a template includes. Such a file has no line with
/// options.
pub fn part(text: &str, blocks: Blocks) -> Result<Vec<(Piece, usize)>, Error> {
    split(text, 0, Escapes::Read, blocks)
}

fn plain(pieces: Vec<(Piece, usize)>) -> Vec<Piece> {
    pieces.into_iter().map(|(piece, _)| piece).collect()
}

/// Where `{% endraw %}` starts.
fn end_of_raw(text: &str) -> Option<usize> {
    let sign = |c: char| c == '-' || c == '+';
    text.match_indices("{%").map(|(at, _)| at).find(|at| {
        let tag = &text[at + 2..];
        let tag = tag.strip_prefix(sign).unwrap_or(tag).trim_start();
        tag.strip_prefix("endraw").is_some_and(|rest| {
            let rest = rest.trim_start();
            rest.strip_prefix(sign).unwrap_or(rest).starts_with("%}")
        })
    })
}

/// Splits the text from the byte `from` on.
fn split(
    text: &str,
    from: usize,
    escapes: Escapes,
    blocks: Blocks,
) -> Result<Vec<(Piece, usize)>, Error> {
    let mut out: Vec<(Piece, usize)> = Vec::new();
    let mut rest = &text[from..];
    let mut strip = false;
    // Only `{% endraw %}` is a mark.
    let mut raw = false;
    // Whether `rest` starts a line.
    let mut starts = true;
    let line_of = |rest: &str| text[..text.len() - rest.len()].matches('\n').count() + 1;
    loop {
        let marks = MARKS
            .iter()
            .filter_map(|(open, close)| Some((rest.find(open)?, *open, *close)));
        let next = match raw {
            true => Some((
                end_of_raw(rest).ok_or_else(|| Error("the tag raw is not closed".into()))?,
                "{%",
                "%}",
            )),
            false => marks.min(),
        };
        let (mut before, found) = match next {
            Some((at, open, close)) => (&rest[..at], Some((at, open, close))),
            None => (rest, None),
        };
        if strip {
            before = before.trim_start();
        }
        // `before` is a part of `text`, and `trim_start` moved its start.
        let start = text.len() - rest.len() + (found.map_or(rest.len(), |f| f.0) - before.len());
        let start = text[..start].matches('\n').count() + 1;
        let Some((at, open, close)) = found else {
            if !before.is_empty() {
                out.push((Piece::Text(before.to_owned()), start));
            }
            return Ok(out);
        };
        let line = line_of(&rest[at..]);
        let mut inside = &rest[at + 2..];
        if let Some(after) = inside.strip_prefix('-') {
            before = before.trim_end();
            inside = after;
        } else if let Some(after) = inside.strip_prefix('+') {
            inside = after;
        } else if blocks.lstrip && open != "{{" {
            let line = before.rfind('\n').map(|i| i + 1);
            let own = line.or(starts.then_some(0));
            if let Some(own) = own.filter(|i| before[*i..].trim().is_empty()) {
                before = &before[..own];
            }
        }
        if !before.is_empty() {
            out.push((Piece::Text(before.to_owned()), start));
        }
        let end = match open {
            "{#" => inside.find(close),
            _ => closing(inside, close),
        }
        .ok_or_else(|| Error(format!("{open} of the template is not closed")))?;
        let mut body = &inside[..end];
        rest = &inside[end + 2..];
        strip = false;
        starts = false;
        if let Some(b) = body.strip_suffix('-') {
            body = b;
            strip = true;
        } else if let Some(b) = body.strip_suffix('+') {
            body = b;
        } else if open != "{{"
            && blocks.trim
            && !(open == "{%" && body.trim() == "raw")
            && let Some(after) = rest.strip_prefix('\n')
        {
            rest = after;
            starts = true;
        }
        match open {
            "{{" => out.push((Piece::Insert(parse_with(body, escapes)?), line)),
            "{%" => {
                let tag = body.trim();
                match tag {
                    "raw" => raw = true,
                    "endraw" if raw => raw = false,
                    _ => out.push((Piece::Tag(tag.to_owned(), line), line)),
                }
            }
            _ => {}
        }
    }
}

/// Where `close` stands in `text` outside of a string literal.
fn closing(text: &str, close: &str) -> Option<usize> {
    let mut quote = None;
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        match quote {
            Some(_) if escaped => escaped = false,
            Some(_) if c == '\\' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if text[i..].starts_with(close) => return Some(i),
            None if c == '"' || c == '\'' => quote = Some(c),
            None => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tree with parentheses around every operation.
    fn show(e: &Expr) -> String {
        let args = |a: &Args| {
            let mut all: Vec<String> = a.list.iter().map(show).collect();
            all.extend(a.named.iter().map(|(n, e)| format!("{n}={}", show(e))));
            all.join(", ")
        };
        match e {
            Expr::Name(n) => n.clone(),
            Expr::Str(s) => format!("{s:?}"),
            Expr::Int(n) => n.to_string(),
            Expr::Float(f) => format!("{f:?}"),
            Expr::Bool(b) => b.to_string(),
            Expr::None => "none".into(),
            Expr::List(l) => format!("[{}]", l.iter().map(show).collect::<Vec<_>>().join(", ")),
            Expr::Dict(d) => {
                let entry = |(k, v): &(Expr, Expr)| format!("{}: {}", show(k), show(v));
                format!("{{{}}}", d.iter().map(entry).collect::<Vec<_>>().join(", "))
            }
            Expr::Attr(e, n) => format!("{}.{n}", show(e)),
            Expr::Index(e, i) => format!("{}[{}]", show(e), show(i)),
            Expr::Neg(e) => format!("(-{})", show(e)),
            Expr::Not(e) => format!("(not {})", show(e)),
            Expr::And(a, b) => format!("({} and {})", show(a), show(b)),
            Expr::Or(a, b) => format!("({} or {})", show(a), show(b)),
            Expr::Op(op, a, b) => format!("({} {} {})", show(a), op.text(), show(b)),
            Expr::If(a, b, c) => format!(
                "({} if {} else {})",
                show(a),
                show(b),
                c.as_ref().map_or("-".into(), |c| show(c))
            ),
            Expr::Filter(e, n, a) => format!("{n}({}; {})", show(e), args(a)),
            Expr::Test(e, n, a) => format!("{n}?({}; {})", show(e), args(a)),
            Expr::Call(e, a) => format!("{}({})", show(e), args(a)),
        }
    }

    #[test]
    fn integer_limits_account_for_a_unary_minus() {
        for text in ["-9223372036854775808", "- 9_223_372_036_854_775_808"] {
            assert_eq!(parse(text), Ok(Expr::Int(i64::MIN)), "{text}");
        }
        assert_eq!(parse("9223372036854775807"), Ok(Expr::Int(i64::MAX)));
        for text in [
            "9223372036854775808",
            "+9223372036854775808",
            "--9223372036854775808",
            "-(-9223372036854775808)",
            "-9223372036854775809",
            "x - 9223372036854775808",
            "x.9223372036854775808",
            "18446744073709551616",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn expressions_have_the_precedence_of_jinja2() {
        let rows = [
            ("a or b and not c == 1", "(a or (b and (not (c == 1))))"),
            ("a + b * c - d", "((a + (b * c)) - d)"),
            ("a + b ~ c", "(a + (b ~ c))"),
            ("a + b | int", "(a + int(b; ))"),
            ("(a + b) | int", "int((a + b); )"),
            ("-a | abs", "abs((-a); )"),
            ("not a is defined", "(not defined?(a; ))"),
            ("a is not defined and b", "((not defined?(a; )) and b)"),
            ("r.rc == 0", "(r.rc == 0)"),
            ("r['rc'] != 0", "(r.rc != 0)"),
            ("a[0].b[c]", "a[0].b[c]"),
            ("a.0.b", "a[0].b"),
            ("x not in ['a', \"b\"]", "(x not in [\"a\", \"b\"])"),
            ("1 < a <= 5", "((1 < a) and (a <= 5))"),
            ("a if b else c if d else e", "(a if b else (c if d else e))"),
            ("a if b", "(a if b else -)"),
            (
                "x | default('d', boolean=true) | upper",
                "upper(default(x; \"d\", boolean=true); )",
            ),
            ("a is version('1.2', '>=')", "version?(a; \"1.2\", \">=\")"),
            ("a is divisibleby 3 or b", "(divisibleby?(a; 3) or b)"),
            ("lookup('env', 'HOME')", "lookup(\"env\", \"HOME\")"),
            ("a.split(',')[0]", "a.split(\",\")[0]"),
            ("{'a': 1, 'b': [2]}", "{\"a\": 1, \"b\": [2]}"),
            ("('a', 'b')", "[\"a\", \"b\"]"),
            ("'a' 'b' ~ 1.5", "(\"ab\" ~ 1.5)"),
            ("x | ansible.builtin.lower", "lower(x; )"),
            ("x is failed", "failed?(x; )"),
        ];
        for (text, want) in rows {
            assert_eq!(parse(text).map(|e| show(&e)).as_deref(), Ok(want), "{text}");
        }
        for text in [
            "", "a b", "a +", "(a", "'a", "a[1:2]", "a.", "a | ", "a ? b",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
        assert!(parse(&"(".repeat(1000)).is_err());
        assert!(parse(&"-".repeat(1000)).is_err());
    }

    #[test]
    fn templates_split_into_pieces() {
        let text = |s: &str| Piece::Text(s.into());
        let name = |s: &str| Piece::Insert(Expr::Name(s.into()));
        let tag = |s: &str, line| Piece::Tag(s.into(), line);
        let choice = |a: Expr, test: &str, b: Option<Expr>| {
            let test = Box::new(Expr::Name(test.into()));
            Piece::Insert(Expr::If(Box::new(a), test, b.map(Box::new)))
        };
        let string = |s: &str| Expr::Str(s.into());
        let rows = [
            ("a {{ b }}\n", vec![text("a "), name("b"), text("\n")]),
            (
                "x\n{% if a %}\ny\n{% endif %}\nz",
                vec![
                    text("x\n"),
                    choice(string("y\n"), "a", Some(string(""))),
                    text("z"),
                ],
            ),
            (
                "{% if a %}y{% else %}{{ b }}{% endif %}",
                vec![choice(string("y"), "a", Some(Expr::Name("b".into())))],
            ),
            // Ansible adds the line break that a branch does not bring.
            (
                "{% if a %}y\n{% else %}z{% endif %}\n",
                vec![choice(
                    string("y\n"),
                    "a",
                    Some(Expr::Op(
                        Op::Concat,
                        Box::new(string("z")),
                        Box::new(string("\n")),
                    )),
                )],
            ),
            (
                "x{% if a %}y{% endif %}\n",
                vec![
                    text("x"),
                    choice(string("y"), "a", Some(string(""))),
                    text("\n"),
                ],
            ),
            // Where the condition is false, this is no text at all.
            (
                "{% if a %}y{% endif %}\n\n",
                vec![choice(
                    Expr::Op(Op::Concat, Box::new(string("y")), Box::new(string("\n\n"))),
                    "a",
                    None,
                )],
            ),
            // Nothing but a statement that writes nothing is no text.
            ("{% if false %}y{% endif %}\n", vec![text("")]),
            ("{% if true %}y{% endif %}\n", vec![text("y\n")]),
            // A branch with line breaks only ends as the text before it.
            (
                "x\n{% if a %}\n\n{% else %}z{% endif %}\n\n",
                vec![
                    text("x\n"),
                    choice(
                        string("\n"),
                        "a",
                        Some(Expr::Op(
                            Op::Concat,
                            Box::new(string("z")),
                            Box::new(string("\n\n")),
                        )),
                    ),
                ],
            ),
            // Nobody knows whether the value brings the line break.
            (
                "{% if a %}y\n{% else %}{{ b }}{% endif %}\n",
                vec![
                    tag("if a", 1),
                    text("y\n"),
                    tag("else", 2),
                    name("b"),
                    tag("endif", 2),
                ],
            ),
            // The type of the value decides about the line break.
            (
                "{% if a %}{{ b }}{% endif %}\n",
                vec![tag("if a", 1), name("b"), tag("endif", 1)],
            ),
            (
                "{% for a in b %}c{% endfor %}",
                vec![tag("for a in b", 1), text("c"), tag("endfor", 1)],
            ),
            ("a {# {{ b }} #}\nc", vec![text("a c")]),
            ("a{# raw #}\nb{# c #}\n\n", vec![text("ab\n\n")]),
            (
                "a \n{%- if b -%}\n  c",
                vec![text("a"), tag("if b", 2), text("c")],
            ),
            ("{{ '}}' }}", vec![Piece::Insert(Expr::Str("}}".into()))]),
            // The line break after raw stays, and the one after endraw goes.
            (
                "a\n{% raw %}\n{{ b }} {% if %}\n{% endraw %}\nc",
                vec![text("a\n\n{{ b }} {% if %}\nc")],
            ),
            (
                "{%- raw -%}\n {{ b }}\n {%- endraw -%}\n{{ c }}",
                vec![text("{{ b }}"), name("c")],
            ),
        ];
        for (input, want) in rows {
            assert_eq!(pieces(input), Ok(want), "{input:?}");
        }
        assert!(pieces("{{ a").is_err());
        assert!(pieces("{% raw %}x").is_err());
    }
}
