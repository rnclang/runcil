//! Scripts (language.md, section 12.11): the reference rule, and the `exec`
//! that performs `sh` (operations.md, section 3.7).
//!
//! The shell receives the text of the literal after its escapes, with a
//! reference to the variable `rcl_n` in the place of insertion `n`. The
//! reference fits the quotes of the shell around the insertion, so that the
//! value is never split into words or read as a pattern.

use std::collections::BTreeSet;

use rcl_contract::{Operation as Contracted, Sink};
use rcl_diag::{Code, Span};
use rcl_plan::{Arg, BinaryOp, Expr, ExprKind, Level, MapEntry, Presence, Type};
use rcl_syntax::ast::{Piece, Str};

use crate::command::inserted;
use crate::secret::Written;
use crate::{Checker, Place};

/// Whether `op` is `sh`, which the plan holds as an `exec`.
pub(crate) fn is_script(op: &Contracted) -> bool {
    op.contract == "core" && op.name == "sh"
}

/// The name of variable `n` of a script, counted from 0.
fn variable(n: usize) -> String {
    format!("rcl_{}", n + 1)
}

impl Checker<'_> {
    /// A script literal, as a list: the text of the script, then the text
    /// of each inserted value, in the order of the source. Each insertion
    /// is an exposing sink. [`Checker::script_exec`] makes the arguments of
    /// `exec` from this list; it is no part of a plan.
    pub(crate) fn script(&mut self, s: &Str, place: Place) -> Option<Expr> {
        // An insertion without a place does not hide the errors of the
        // values.
        let text = match prepare(s) {
            Ok(text) => Some(text),
            Err(error) => {
                self.error(Code::MisplacedInsertion, error.at, error.message);
                None
            }
        };
        let mut items = vec![self.text(s.span, text.clone().unwrap_or_default())];
        let mut failed = text.is_none();
        for piece in &s.pieces {
            if !matches!(piece, Piece::Name(_) | Piece::Insert { .. }) {
                continue;
            }
            let Some(mut value) = self.insertion(piece, place, false) else {
                failed = true;
                continue;
            };
            if !failed && !self.sink(Sink::Expose, Written::At(inserted(piece)), &mut value) {
                failed = true;
                continue;
            }
            items.push(if value.ty == Type::String {
                value
            } else {
                Expr {
                    ty: Type::String,
                    at: value.at.clone(),
                    level: Level::Public,
                    kind: ExprKind::Text { parts: vec![value] },
                }
            });
        }
        (!failed).then(|| Expr {
            ty: Type::list(Type::String),
            at: self.pos(s.span),
            level: Level::Public,
            kind: ExprKind::List { items },
        })
    }

    /// The arguments of the `exec` that performs `sh`, from the arguments
    /// of `sh` in their order: `cmd` is `[shell, "-e", "-c", script]`, and
    /// `env` holds the entries of the invocation and the variables of the
    /// script, which win. The other arguments are those of the invocation.
    pub(crate) fn script_exec(&self, op: &Contracted, args: Vec<Arg>) -> Vec<Arg> {
        // The order of the source is the order of the evaluation, so the
        // new arguments take the places of those that they come from.
        let (mut script, mut shell, mut env) = (None, None, None);
        let mut placed = Vec::new();
        for (place, arg) in args.into_iter().enumerate() {
            match arg.name.as_str() {
                "script" => script = Some((place, arg)),
                "shell" => shell = Some((place, arg)),
                "env" => env = Some((place, arg)),
                _ => placed.push((place, arg)),
            }
        }
        let (script_place, script) = script.expect("a required argument");

        let (text, variables) = match script.value.kind {
            ExprKind::List { mut items } => {
                let variables = items.split_off(1);
                (items.remove(0), variables)
            }
            // A constant expression.
            _ => (script.value, Vec::new()),
        };
        let string = |value: &str| Expr {
            ty: Type::String,
            at: script.at.clone(),
            level: Level::Public,
            kind: ExprKind::String {
                value: value.to_owned(),
            },
        };

        let default = op.arg("shell").and_then(|a| a.default.as_deref());
        let default = string(default.expect("the contract gives a shell"));
        // Only a shell that the run computes can fail, or have a value
        // outside the limits then.
        let (mut cmd_place, mut cmd_at) = (script_place, script.at.clone());
        let shell = match shell {
            None => default,
            Some((place, shell)) => {
                if !rcl_fold::is_constant(&shell.value) {
                    (cmd_place, cmd_at) = (place, shell.at);
                }
                self.or(shell.value, default)
            }
        };
        let mut cmd = Expr {
            ty: Type::list(Type::String),
            at: script.at.clone(),
            level: Level::Public,
            kind: ExprKind::List {
                items: vec![shell, string("-e"), string("-c"), text],
            },
        };
        self.mark(&mut cmd);
        let cmd = Arg {
            name: "cmd".to_owned(),
            at: cmd_at,
            value: cmd,
        };

        let env = if variables.is_empty() {
            env
        } else {
            let (place, at, given) = match env {
                Some((place, env)) => (place, env.at, Some(env.value)),
                None => (script_place, script.at.clone(), None),
            };
            let mut value = self.script_env(given, place < script_place, variables, &script.at);
            self.mark(&mut value);
            Some((
                place.min(script_place),
                Arg {
                    name: "env".to_owned(),
                    at,
                    value,
                },
            ))
        };

        placed.push((cmd_place, cmd));
        placed.extend(env);
        placed.sort_by_key(|(place, _)| *place);
        placed.into_iter().map(|(_, arg)| arg).collect()
    }

    /// The entries of `env` of an invocation of `sh`, if it gives any, with
    /// the variables of the script. `first` says that the source gives the
    /// entries before the script.
    fn script_env(
        &self,
        given: Option<Expr>,
        first: bool,
        variables: Vec<Expr>,
        at: &rcl_plan::Pos,
    ) -> Expr {
        let names: BTreeSet<String> = (0..variables.len()).map(variable).collect();
        let entries: Vec<MapEntry> = variables
            .into_iter()
            .enumerate()
            .map(|(n, value)| MapEntry {
                key: Expr {
                    ty: Type::String,
                    at: value.at.clone(),
                    level: Level::Public,
                    kind: ExprKind::String { value: variable(n) },
                },
                value,
            })
            .collect();
        let map = |at: &rcl_plan::Pos, entries| Expr {
            ty: Type::map(Type::String),
            at: at.clone(),
            level: Level::Public,
            kind: ExprKind::Map { entries },
        };
        let Some(given) = given else {
            return map(at, entries);
        };
        // The entries of a block stay entries, so that each is redacted on
        // its own. A key that the run computes can be the name of a
        // variable, and `merge` lets the variable win.
        let fixed = |entry: &MapEntry| matches!(entry.key.kind, ExprKind::String { .. });
        match given.kind {
            ExprKind::Map { entries: block } if block.iter().all(fixed) => {
                let kept = block.into_iter().filter(
                    |e| !matches!(&e.key.kind, ExprKind::String { value } if names.contains(value)),
                );
                let all = if first {
                    kept.chain(entries).collect()
                } else {
                    entries.into_iter().chain(kept).collect()
                };
                map(&given.at, all)
            }
            _ => {
                let at = given.at.clone();
                let given = self.or(given, map(&at, Vec::new()));
                let variables = map(&at, entries);
                let (args, argument_indices) = if first {
                    (vec![given, variables], Vec::new())
                } else {
                    (vec![variables, given], vec![1, 0])
                };
                Expr {
                    ty: Type::map(Type::String),
                    at,
                    level: Level::Public,
                    kind: ExprKind::Call {
                        function: "merge".to_owned(),
                        args,
                        argument_indices,
                    },
                }
            }
        }
    }

    /// `value`, or `default` where an argument whose value can be missing
    /// is not bound (language.md, section 5.7).
    fn or(&self, value: Expr, default: Expr) -> Expr {
        if self.presence(&value) == Presence::Present {
            return value;
        }
        Expr {
            ty: default.ty.clone(),
            at: value.at.clone(),
            level: Level::Public,
            kind: ExprKind::Binary {
                op: BinaryOp::Default,
                left: Box::new(value),
                right: Box::new(default),
            },
        }
    }
}

/// An insertion that the rule cannot place, the error `RCL2503`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Misplaced {
    /// The dollar sign of the insertion.
    pub at: Span,
    pub message: &'static str,
}

/// The text of a script with its references. The variables are the
/// insertions of the literal in their order, from `rcl_1`.
pub(crate) fn prepare(literal: &Str) -> Result<String, Misplaced> {
    let items = items(literal)?;
    let mut rule = Rule {
        text: String::new(),
        stack: vec![Context::Plain(Words::command())],
        here_document: false,
        word_start: true,
        insertions: 0,
    };
    let mut i = 0;
    while i < items.len() {
        i += rule.step(&items[i..])?;
    }
    Ok(rule.text)
}

/// One unit of the text after its escapes.
enum Item {
    Char(char),
    /// An insertion, by the position of its dollar sign.
    Insertion(Span),
}

fn items(literal: &Str) -> Result<Vec<Item>, Misplaced> {
    let mut items = Vec::new();
    for piece in &literal.pieces {
        match piece {
            Piece::Text { text, .. } => items.extend(text.chars().map(Item::Char)),
            Piece::Escape { ch, .. } => items.push(Item::Char(*ch)),
            Piece::Name(id) => items.push(Item::Insertion(dollar(id.span.start - 1))),
            Piece::Insert { span, .. } => items.push(Item::Insertion(dollar(span.start))),
            Piece::Fragments { span, .. } => {
                return Err(Misplaced {
                    at: dollar(span.start),
                    message: "a script cannot insert fragments",
                });
            }
        }
    }
    Ok(items)
}

fn dollar(start: u32) -> Span {
    Span::new(start, start + 1)
}

/// Whether the quotes of the shell around a parameter expansion are
/// double quotes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Quoting {
    Plain,
    Double,
}

enum Context {
    Plain(Words),
    Single,
    Double,
    Comment,
    /// `${...}`, with the quotes around it.
    Expansion(Quoting),
}

/// The words of a `plain` context, as far as the reserved words of `case`
/// need them.
struct Words {
    /// The next word is the first word of a command.
    command: bool,
    /// The current word, if one has started.
    word: Option<String>,
    /// The current word has only characters that are not quoted, escaped
    /// or inserted, so it can be a reserved word.
    literal: bool,
    /// The open `case` commands, the innermost last.
    cases: Vec<Case>,
}

/// Where a `case` command stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    /// After `case`, before the word.
    Word,
    /// Before `in`.
    In,
    /// Before or in a pattern. Its `)` starts the body of the arm.
    Pattern { started: bool },
    /// The commands of an arm, up to `;;` or `esac`.
    Body,
}

/// Words after which another command starts.
const COMMAND_WORDS: [&str; 9] = [
    "if", "then", "else", "elif", "do", "while", "until", "!", "{",
];

impl Words {
    fn command() -> Self {
        Self {
            command: true,
            word: None,
            literal: true,
            cases: Vec::new(),
        }
    }

    /// A character of the current word, or the start of one.
    fn char(&mut self, c: char) {
        self.word.get_or_insert_with(String::new).push(c);
    }

    /// A quote, an escape, an insertion or an expansion in a word.
    fn part(&mut self) {
        self.word.get_or_insert_with(String::new);
        self.literal = false;
    }

    /// A character that ends the current word.
    fn end(&mut self) {
        let Some(word) = self.word.take() else {
            return;
        };
        let literal = std::mem::replace(&mut self.literal, true);
        let reserved = |name: &str| literal && word == name;
        let case = self.cases.last().copied();
        match case {
            Some(Case::Word) => self.set(Case::In),
            Some(Case::In) => {
                if reserved("in") {
                    self.set(Case::Pattern { started: false });
                }
            }
            Some(Case::Pattern { started: false }) if reserved("esac") => {
                self.cases.pop();
            }
            Some(Case::Pattern { .. }) => self.set(Case::Pattern { started: true }),
            _ if self.command && reserved("case") => self.cases.push(Case::Word),
            Some(Case::Body) if self.command && reserved("esac") => {
                self.cases.pop();
            }
            _ => {
                // Only a word in the place of a command opens another one.
                self.command = self.command && COMMAND_WORDS.iter().any(|w| reserved(w));
                return;
            }
        }
        self.command = false;
    }

    fn set(&mut self, case: Case) {
        if let Some(last) = self.cases.last_mut() {
            *last = case;
        }
    }

    fn pattern(&self) -> Option<bool> {
        match self.cases.last() {
            Some(Case::Pattern { started }) => Some(*started),
            _ => None,
        }
    }
}

struct Rule {
    text: String,
    /// The open contexts. The last one is the current context.
    stack: Vec<Context>,
    /// `<<` stood in the context `plain`.
    here_document: bool,
    /// A `#` here starts a word.
    word_start: bool,
    insertions: usize,
}

impl Rule {
    /// Apply the rule to the first item and give the number of items that
    /// it took.
    fn step(&mut self, items: &[Item]) -> Result<usize, Misplaced> {
        let c = match items[0] {
            Item::Insertion(at) => {
                self.insert(at)?;
                return Ok(1);
            }
            Item::Char(c) => c,
        };
        let next = match items.get(1) {
            Some(Item::Char(d)) => Some(*d),
            _ => None,
        };
        let escapes = matches!(
            self.stack.last(),
            Some(Context::Plain(_) | Context::Double | Context::Expansion(_))
        );
        if c == '\\' && escapes {
            return self.escape(items);
        }
        let taken = match self.stack.last_mut().expect("the plain context stays") {
            Context::Plain(words) => {
                match Self::plain(words, c, next, self.word_start, &mut self.here_document) {
                    Plain::Push(context, taken) => {
                        self.stack.push(context);
                        taken
                    }
                    Plain::Pop => {
                        if self.stack.len() > 1 {
                            self.stack.pop();
                        }
                        1
                    }
                    Plain::Taken(taken) => taken,
                }
            }
            Context::Single => {
                if c == '\'' {
                    self.stack.pop();
                }
                1
            }
            Context::Comment => {
                if c == '\n' {
                    self.stack.pop();
                }
                1
            }
            Context::Double => match (c, next) {
                ('"', _) => {
                    self.stack.pop();
                    1
                }
                ('$', Some('{')) => self.open(Context::Expansion(Quoting::Double)),
                ('$', Some('(')) => self.open(Context::Plain(Words::command())),
                _ => 1,
            },
            Context::Expansion(quoting) => {
                let quoting = *quoting;
                match (c, next) {
                    ('}', _) => {
                        self.stack.pop();
                        1
                    }
                    ('$', Some('{')) => self.open(Context::Expansion(quoting)),
                    ('$', Some('(')) => self.open(Context::Plain(Words::command())),
                    ('"', _) => {
                        self.stack.push(Context::Double);
                        1
                    }
                    ('\'', _) if quoting == Quoting::Plain => {
                        self.stack.push(Context::Single);
                        1
                    }
                    _ => 1,
                }
            }
        };
        // A pair such as `${` or `<<` takes the next character as well.
        let mut last = c;
        self.text.push(c);
        if let (2, Some(second)) = (taken, next) {
            self.text.push(second);
            last = second;
        }
        self.word_start = last.is_whitespace() || ";&|()<>".contains(last);
        Ok(taken)
    }

    /// The two characters of a pair that opens a context.
    fn open(&mut self, context: Context) -> usize {
        self.stack.push(context);
        2
    }

    /// A backslash and the character after it are passed over.
    fn escape(&mut self, items: &[Item]) -> Result<usize, Misplaced> {
        if let Some(Context::Plain(words)) = self.stack.last_mut() {
            words.part();
        }
        self.text.push('\\');
        self.word_start = false;
        match items.get(1) {
            Some(Item::Insertion(at)) => Err(Misplaced {
                at: *at,
                message: "the backslash before this insertion would take the first character of its reference",
            }),
            Some(Item::Char(c)) => {
                self.text.push(*c);
                Ok(2)
            }
            None => Ok(1),
        }
    }

    fn insert(&mut self, at: Span) -> Result<(), Misplaced> {
        if self.here_document {
            return Err(Misplaced {
                at,
                message: "a script cannot insert a value after a here-document operator. Give the value through env",
            });
        }
        let name = variable(self.insertions);
        self.insertions += 1;
        let reference = match self.stack.last_mut().expect("the plain context stays") {
            Context::Plain(words) => {
                words.part();
                format!("\"${{{name}}}\"")
            }
            Context::Expansion(Quoting::Plain) => format!("\"${{{name}}}\""),
            Context::Double | Context::Comment | Context::Expansion(Quoting::Double) => {
                format!("${{{name}}}")
            }
            Context::Single => format!("'\"${{{name}}}\"'"),
        };
        self.text.push_str(&reference);
        self.word_start = false;
        Ok(())
    }

    /// A character in the context `plain`.
    fn plain(
        words: &mut Words,
        c: char,
        next: Option<char>,
        word_start: bool,
        here_document: &mut bool,
    ) -> Plain {
        match (c, next) {
            ('\'', _) => {
                words.part();
                Plain::Push(Context::Single, 1)
            }
            ('"', _) => {
                words.part();
                Plain::Push(Context::Double, 1)
            }
            ('$', Some('{')) => {
                words.part();
                Plain::Push(Context::Expansion(Quoting::Plain), 2)
            }
            ('$', Some('(')) => {
                words.part();
                Plain::Push(Context::Plain(Words::command()), 2)
            }
            ('#', _) if word_start => Plain::Push(Context::Comment, 1),
            ('(', _) => {
                words.end();
                if words.pattern() == Some(false) {
                    // The optional `(` of a pattern belongs to it.
                    words.set(Case::Pattern { started: true });
                    Plain::Taken(1)
                } else {
                    Plain::Push(Context::Plain(Words::command()), 1)
                }
            }
            (')', _) => {
                words.end();
                if words.pattern().is_some() {
                    words.set(Case::Body);
                    words.command = true;
                    Plain::Taken(1)
                } else {
                    Plain::Pop
                }
            }
            ('<', Some('<')) => {
                words.end();
                *here_document = true;
                Plain::Taken(2)
            }
            (';', Some(';')) => {
                words.end();
                if words.cases.last() == Some(&Case::Body) {
                    words.set(Case::Pattern { started: false });
                }
                words.command = true;
                Plain::Taken(2)
            }
            (';' | '&' | '\n', _) => {
                words.end();
                words.command = true;
                Plain::Taken(1)
            }
            ('|', _) => {
                words.end();
                // `|` separates the alternatives of a pattern.
                if words.pattern().is_none() {
                    words.command = true;
                }
                Plain::Taken(1)
            }
            ('<' | '>', _) => {
                words.end();
                Plain::Taken(1)
            }
            (c, _) if c.is_whitespace() => {
                words.end();
                Plain::Taken(1)
            }
            (c, _) => {
                words.char(c);
                Plain::Taken(1)
            }
        }
    }
}

/// What a character in the context `plain` does to the list of contexts.
enum Plain {
    /// Open a context. The pair `${` or `$(` takes two characters.
    Push(Context, usize),
    /// `)` closes the current context, unless it is the only one.
    Pop,
    /// The number of characters taken, with no change of context.
    Taken(usize),
}

#[cfg(test)]
mod tests;
