//! Scripts (language.md, section 12.11): the reference rule, and the `exec`
//! that performs `sh` (operations.md, section 3.7).
//!
//! The shell receives the text of the literal after its escapes, with a
//! reference to the variable `rcl_n` in the place of insertion `n`. The
//! reference fits the quotes of the shell around the insertion, so that the
//! value is never split into words or read as a pattern.
//!
//! In some places a shell evaluates the text of a value again: arithmetic,
//! an index, the name of a variable. A value that is not an `int` could run
//! a command there, so the rule names these places and the checker refuses
//! the insertion.

use std::collections::BTreeSet;

use rcl_contract::{Operation as Contracted, Sink};
use rcl_diag::{Code, Span};
use rcl_plan::{Arg, Expr, ExprKind, Level, MapEntry, Type};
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
        let mut failed = false;
        let script = prepare(s).unwrap_or_else(|error| {
            self.error(Code::MisplacedInsertion, error.at, error.message);
            failed = true;
            Script::default()
        });
        let mut items = vec![self.text(s.span, script.text)];
        let mut insertions = script.insertions.into_iter();
        for piece in &s.pieces {
            if !matches!(piece, Piece::Name(_) | Piece::Insert { .. }) {
                continue;
            }
            let evaluated = insertions.next();
            let Some(mut value) = self.insertion(piece, place, false) else {
                failed = true;
                continue;
            };
            // A shell runs a command that stands in a text that it
            // evaluates. The text of an `int` is a number.
            if value.ty != Type::Int
                && let Some(Insertion {
                    at,
                    evaluated: Some(evaluated),
                }) = evaluated
            {
                self.error(Code::MisplacedInsertion, at, evaluated.message());
                failed = true;
                continue;
            }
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
    pub(crate) fn script_exec(&self, args: Vec<Arg>) -> Vec<Arg> {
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
        let (shell_place, shell) = shell.expect("an argument with a default");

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

        // Only a shell that the run computes can fail, or have a value
        // outside the limits then.
        let (cmd_place, cmd_at) = if rcl_fold::is_constant(&shell.value) {
            (script_place, script.at.clone())
        } else {
            (shell_place, shell.at)
        };
        let mut cmd = Expr {
            ty: Type::list(Type::String),
            at: script.at.clone(),
            level: Level::Public,
            kind: ExprKind::List {
                items: vec![shell.value, string("-e"), string("-c"), text],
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
                let given = self.or_default(given, map(&at, Vec::new()));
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
}

/// An insertion that the rule cannot place, the error `RCL2503`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Misplaced {
    /// The dollar sign of the insertion.
    pub at: Span,
    pub message: &'static str,
}

/// A script as the shell receives it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Script {
    /// The text with its references.
    pub text: String,
    /// The insertions of the literal in their order. Their variables count
    /// from `rcl_1`.
    pub insertions: Vec<Insertion>,
}

/// An insertion of a script.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Insertion {
    /// The dollar sign.
    pub at: Span,
    /// The place, if a shell evaluates the text of the value there. Only an
    /// `int` can stand in it.
    pub evaluated: Option<Evaluated>,
}

/// A place where a shell evaluates the text of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Evaluated {
    /// `$((...))`, `((...))` and `$[...]`.
    Arithmetic,
    /// The offset or the length of `${name:offset:length}`.
    Offset,
    /// The index of an array.
    Index,
    /// An operand of `-eq`, `-ne`, `-lt`, `-le`, `-gt` or `-ge` in `[[`.
    Comparison,
    /// An argument of `let`, `declare -i`, `declare -a` and the like.
    Argument,
    /// The name of a variable that a command of the shell sets or tests.
    Name,
    /// The word after `>&` or `<&`.
    Descriptor,
}

impl Evaluated {
    fn message(self) -> &'static str {
        match self {
            Self::Arithmetic => {
                "a shell evaluates the text of a value in arithmetic, so only an int can stand here. Convert a string first, such as $(parse[int](text)). A subshell after a parenthesis needs a space between the two"
            }
            Self::Offset => {
                "a shell evaluates the offset and the length of an expansion as arithmetic, so only an int can stand here"
            }
            Self::Index => "a shell evaluates the index of an array, so only an int can stand here",
            Self::Comparison => {
                "[[ evaluates the operands of a comparison of numbers as arithmetic, so only an int can stand here"
            }
            Self::Argument => {
                "the shell evaluates this argument of the command, so only an int can stand here"
            }
            Self::Name => {
                "the shell evaluates the name of a variable that can hold an index, so only an int can stand here"
            }
            Self::Descriptor => {
                "a shell can evaluate the word after >& or <& a second time, so only an int can stand here"
            }
        }
    }
}

/// The text of a script with its references, and the places of its
/// insertions.
pub(crate) fn prepare(literal: &Str) -> Result<Script, Misplaced> {
    let items = items(literal)?;
    let mut rule = Rule {
        script: Script::default(),
        stack: vec![Context::Plain(Words::command())],
        here_document: false,
        word_start: true,
    };
    let mut i = 0;
    while i < items.len() {
        i += rule.step(&items[i..])?;
    }
    Ok(rule.script)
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
    Expansion(Quoting, Part),
    /// Arithmetic up to this character: `)` for `$((...))` and `((...))`,
    /// `]` for `$[...]`. A quote has no meaning there.
    Arithmetic(char),
}

/// The part of a parameter expansion that the rule reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// Before the first character. A special parameter such as `@`, and the
    /// `#` and `!` before a name, are one character here.
    Start,
    Name,
    /// The index of an array, with the number of its open brackets.
    Index(usize),
    /// After the `:` of `${name:offset:length}`.
    Offset,
    /// After an operator such as `:-` or `%`.
    Word,
}

impl Part {
    /// The part after the character `c`, with the character that follows.
    fn after(self, c: char, next: Option<char>) -> Self {
        match (self, c) {
            (Self::Start, _) => Self::Name,
            (Self::Name, '[') => Self::Index(1),
            (Self::Name, ':') if !matches!(next, Some('-' | '=' | '?' | '+')) => Self::Offset,
            (Self::Name, '@' | '*' | '_') => Self::Name,
            (Self::Name, _) if c.is_alphanumeric() => Self::Name,
            (Self::Name, _) => Self::Word,
            (Self::Index(open), '[') => Self::Index(open + 1),
            (Self::Index(1), ']') => Self::Name,
            (Self::Index(open), ']') => Self::Index(open - 1),
            _ => self,
        }
    }
}

/// The words of a `plain` context, as far as the reserved words of `case`
/// and the places that a shell evaluates need them.
struct Words {
    /// The next word is the first word of a command.
    command: bool,
    /// The words of the command so far are assignments, or `command` or
    /// `builtin`, so the next word can be its name.
    prefix: bool,
    /// The words are the elements of `name=(...)`.
    array: bool,
    /// The current word, if one has started.
    word: Option<String>,
    /// The current word has only characters that are not quoted, escaped
    /// or inserted, so it can be a reserved word.
    literal: bool,
    /// The current word has an `=`, also between quotes.
    equals: bool,
    /// The current word is the target of a redirection.
    redirect: Option<Redirect>,
    /// What the command does with its arguments.
    builtin: Builtin,
    /// The word before the current one makes the shell evaluate it.
    operand: Option<Evaluated>,
    /// The insertions of the current word.
    inserted: Vec<usize>,
    /// The insertions of the word before the current one.
    before: Vec<usize>,
    /// The insertions that turned out to be operands of a comparison.
    compared: Vec<usize>,
    /// The open `case` commands, the innermost last.
    cases: Vec<Case>,
}

/// The target of a redirection.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Redirect {
    File,
    /// After `>&` or `<&`.
    Descriptor,
}

/// The commands of a shell that evaluate their arguments.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Builtin {
    /// Every other command.
    Other,
    /// Evaluates every argument: `let`.
    Let,
    /// Takes names of variables: `read` and `unset`.
    Names,
    /// `declare`, `typeset` and `local`: takes names, each with a value that
    /// it evaluates after some options.
    Declare {
        values: bool,
        /// `-i` holds for the elements of an array as well.
        integer: bool,
    },
    /// Takes the name of a variable after `-v`: `printf`, `test` and `[`.
    Variable,
    /// `[[`, up to its `]]`.
    Brackets,
    /// `function`, up to the `{` of the body.
    Function,
}

impl Builtin {
    fn of(name: &str) -> Self {
        match name {
            "let" => Self::Let,
            "read" | "unset" => Self::Names,
            "declare" | "typeset" | "local" => Self::Declare {
                values: false,
                integer: false,
            },
            "printf" | "test" | "[" => Self::Variable,
            "[[" => Self::Brackets,
            "function" => Self::Function,
            _ => Self::Other,
        }
    }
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
const COMMAND_WORDS: [&str; 10] = [
    "if", "then", "else", "elif", "do", "while", "until", "!", "{", "time",
];

impl Words {
    /// The words of commands.
    fn command() -> Self {
        Self {
            command: true,
            prefix: false,
            array: false,
            word: None,
            literal: true,
            equals: false,
            redirect: None,
            builtin: Builtin::Other,
            operand: None,
            inserted: Vec::new(),
            before: Vec::new(),
            compared: Vec::new(),
            cases: Vec::new(),
        }
    }

    /// The words after a `(` that stands in these words.
    fn nested(&self) -> Self {
        let mut words = Self::command();
        if self.builtin == Builtin::Brackets {
            words.builtin = Builtin::Brackets;
        } else if self.word.is_some() {
            words.command = false;
            words.array = true;
            if matches!(self.builtin, Builtin::Declare { integer: true, .. }) {
                words.builtin = Builtin::Let;
            }
        }
        words
    }

    /// The next word starts a command, but in `[[` and in an array.
    fn start(&mut self) {
        if self.builtin == Builtin::Brackets || self.array {
            return;
        }
        self.command = true;
        self.prefix = false;
        self.builtin = Builtin::Other;
        self.operand = None;
    }

    /// A character of the current word, or the start of one.
    fn char(&mut self, c: char) {
        self.equals |= c == '=';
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
        let inserted = std::mem::take(&mut self.inserted);
        self.equals = false;
        if self.redirect.take().is_some() {
            return;
        }
        if self.builtin == Builtin::Brackets {
            self.operand = None;
            match word.as_str() {
                "]]" => self.builtin = Builtin::Other,
                "-v" => self.operand = Some(Evaluated::Name),
                "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" => {
                    self.compared.append(&mut self.before);
                    self.operand = Some(Evaluated::Comparison);
                }
                _ => {}
            }
            self.before = inserted;
            return;
        }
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
            // Only a word in the place of a command opens another one.
            _ if self.command && COMMAND_WORDS.iter().any(|w| reserved(w)) => return,
            _ if self.command || self.prefix => {
                self.prefix = assignment(&word) || reserved("command") || reserved("builtin");
                if !self.prefix {
                    self.builtin = Builtin::of(&word);
                }
            }
            _ if self.builtin == Builtin::Function && reserved("{") => return self.start(),
            _ => self.argument(&word),
        }
        self.command = false;
    }

    /// An argument of the command has ended.
    fn argument(&mut self, word: &str) {
        self.operand = None;
        match &mut self.builtin {
            Builtin::Variable if word == "-v" => self.operand = Some(Evaluated::Name),
            Builtin::Declare { values, integer } if word.starts_with('-') => {
                // The value of an array or of a reference to a variable is
                // evaluated as well.
                *values |= word.contains(['i', 'a', 'A', 'n']);
                *integer |= word.contains('i');
            }
            _ => {}
        }
    }

    /// How the shell evaluates an insertion that stands here.
    fn evaluated(&self) -> Option<Evaluated> {
        match self.redirect {
            Some(Redirect::File) => return None,
            Some(Redirect::Descriptor) => return Some(Evaluated::Descriptor),
            None => {}
        }
        if !matches!(self.cases.last(), None | Some(Case::Body)) {
            return None;
        }
        if self.index() {
            return Some(Evaluated::Index);
        }
        self.operand.or(match self.builtin {
            Builtin::Let | Builtin::Declare { values: true, .. } => Some(Evaluated::Argument),
            Builtin::Names => Some(Evaluated::Name),
            Builtin::Declare { .. } if !self.equals => Some(Evaluated::Name),
            _ => None,
        })
    }

    /// Whether the current word is in the index of an assignment, such as
    /// `name[index]=value`, or `[index]=value` in an array.
    fn index(&self) -> bool {
        let Some(word) = &self.word else {
            return false;
        };
        let name = word.find('[').map(|end| &word[..end]);
        let assigns = if self.array {
            name == Some("")
        } else {
            (self.command || self.prefix) && name.is_some_and(is_name)
        };
        assigns && word.matches('[').count() > word.matches(']').count()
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

fn is_number(text: &str) -> bool {
    text.chars().all(|c| c.is_ascii_digit())
}

/// Whether the text is the name of a variable of the shell.
fn is_name(text: &str) -> bool {
    !text.is_empty()
        && !text.starts_with(|c: char| c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether a word is an assignment, such as `name=value`, `name+=value` or
/// `name[index]=value`.
fn assignment(word: &str) -> bool {
    let end = word.find(['=', '[']).unwrap_or(0);
    let name = &word[..end];
    word.contains('=') && is_name(name.strip_suffix('+').unwrap_or(name))
}

struct Rule {
    script: Script,
    /// The open contexts. The last one is the current context.
    stack: Vec<Context>,
    /// `<<` stood in the context `plain`.
    here_document: bool,
    /// A `#` here starts a word.
    word_start: bool,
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
        let char_at = |n: usize| match items.get(n) {
            Some(Item::Char(c)) => Some(*c),
            _ => None,
        };
        let next = char_at(1);
        // Single quotes and comments give a backslash and a dollar sign no
        // meaning.
        let expands = !matches!(
            self.stack.last(),
            Some(Context::Single | Context::Comment) | None
        );
        if c == '\\' && expands {
            return self.escape(items);
        }
        let opened = if c == '$' && expands {
            self.dollar(next, char_at(2))
        } else {
            None
        };
        let taken = match opened {
            Some(taken) => taken,
            None => self.char(c, next),
        };
        // A pair such as `${` or `<<` takes the next characters as well.
        let mut last = c;
        self.script.text.push(c);
        for more in (1..taken).filter_map(char_at) {
            self.script.text.push(more);
            last = more;
        }
        self.word_start = last.is_whitespace() || ";&|()<>".contains(last);
        Ok(taken)
    }

    /// A character that is no escape and opens no expansion, with the one
    /// after it. Gives the number of characters taken.
    fn char(&mut self, c: char, next: Option<char>) -> usize {
        match self.stack.last_mut().expect("the plain context stays") {
            Context::Plain(words) => {
                let step = Self::plain(words, c, next, self.word_start, &mut self.here_document);
                for n in words.compared.drain(..) {
                    self.script.insertions[n]
                        .evaluated
                        .get_or_insert(Evaluated::Comparison);
                }
                match step {
                    Plain::Push(context, taken) => {
                        self.stack.push(context);
                        taken
                    }
                    Plain::Arithmetic => {
                        self.arithmetic();
                        2
                    }
                    Plain::Pop => {
                        if self.stack.len() > 1 {
                            self.stack.pop();
                        }
                        // After a subshell and after the `()` of a function
                        // a command can start.
                        if let Some(Context::Plain(words)) = self.stack.last_mut()
                            && words.word.is_none()
                        {
                            words.start();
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
                self.quoted(c);
                1
            }
            Context::Comment => {
                if c == '\n' {
                    self.stack.pop();
                }
                1
            }
            Context::Double => {
                if c == '"' {
                    self.stack.pop();
                }
                self.quoted(c);
                1
            }
            Context::Expansion(quoting, part) => {
                match c {
                    '}' => {
                        self.stack.pop();
                    }
                    '"' => self.stack.push(Context::Double),
                    '\'' if *quoting == Quoting::Plain => self.stack.push(Context::Single),
                    _ => *part = part.after(c, next),
                }
                1
            }
            Context::Arithmetic(close) => {
                let close = *close;
                if c == close {
                    self.stack.pop();
                } else if (c, close) == ('(', ')') || (c, close) == ('[', ']') {
                    self.stack.push(Context::Arithmetic(close));
                }
                1
            }
        }
    }

    /// A character between quotes: an `=` ends the name in an argument of
    /// `declare`.
    fn quoted(&mut self, c: char) {
        if c != '=' {
            return;
        }
        let around = self
            .stack
            .iter_mut()
            .rev()
            .find(|context| !matches!(context, Context::Single | Context::Double));
        if let Some(Context::Plain(words)) = around {
            words.equals = true;
        }
    }

    /// The contexts that a dollar sign and the characters after it open, in
    /// the number of characters that they take.
    fn dollar(&mut self, next: Option<char>, third: Option<char>) -> Option<usize> {
        if !matches!(next, Some('{' | '(' | '[')) {
            return None;
        }
        let quoting = match self.stack.last_mut() {
            Some(Context::Plain(words)) => {
                words.part();
                Quoting::Plain
            }
            Some(Context::Expansion(quoting, _)) => *quoting,
            _ => Quoting::Double,
        };
        match (next, third) {
            (Some('{'), _) => {
                self.stack.push(Context::Expansion(quoting, Part::Start));
                Some(2)
            }
            (Some('['), _) => {
                self.stack.push(Context::Arithmetic(']'));
                Some(2)
            }
            (_, Some('(')) => {
                self.arithmetic();
                Some(3)
            }
            _ => {
                self.stack.push(Context::Plain(Words::command()));
                Some(2)
            }
        }
    }

    /// The two parentheses of arithmetic. Each one is closed on its own, so
    /// a subshell in a subshell without a space ends where the shell ends
    /// it.
    fn arithmetic(&mut self) {
        self.stack.push(Context::Plain(Words::command()));
        self.stack.push(Context::Arithmetic(')'));
    }

    /// A backslash and the character after it are passed over.
    fn escape(&mut self, items: &[Item]) -> Result<usize, Misplaced> {
        if let Some(Context::Plain(words)) = self.stack.last_mut() {
            words.part();
        }
        self.script.text.push('\\');
        self.word_start = false;
        match items.get(1) {
            Some(Item::Insertion(at)) => Err(Misplaced {
                at: *at,
                message: "the backslash before this insertion would take the first character of its reference",
            }),
            Some(Item::Char(c)) => {
                self.script.text.push(*c);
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
        let n = self.script.insertions.len();
        let evaluated = self.evaluated(n);
        self.script.insertions.push(Insertion { at, evaluated });
        let name = variable(n);
        let reference = match self.stack.last_mut().expect("the plain context stays") {
            Context::Plain(words) => {
                words.part();
                format!("\"${{{name}}}\"")
            }
            // The shell puts the value into the text of the arithmetic. The
            // parentheses keep a minus before the insertion apart from the
            // one of a negative number: `--` is an operator.
            Context::Arithmetic(_) => format!("(${{{name}}})"),
            Context::Expansion(Quoting::Plain, Part::Start | Part::Name | Part::Word) => {
                format!("\"${{{name}}}\"")
            }
            Context::Double | Context::Comment | Context::Expansion(..) => {
                format!("${{{name}}}")
            }
            Context::Single => format!("'\"${{{name}}}\"'"),
        };
        self.script.text.push_str(&reference);
        self.word_start = false;
        Ok(())
    }

    /// How a shell evaluates insertion `n`, which stands here. Quotes and
    /// the word of an expansion pass their value on to what is around them.
    fn evaluated(&mut self, n: usize) -> Option<Evaluated> {
        for context in self.stack.iter_mut().rev() {
            match context {
                Context::Arithmetic(_) => return Some(Evaluated::Arithmetic),
                Context::Expansion(_, Part::Index(_)) => return Some(Evaluated::Index),
                Context::Expansion(_, Part::Offset) => return Some(Evaluated::Offset),
                Context::Plain(words) => {
                    words.inserted.push(n);
                    return words.evaluated();
                }
                Context::Comment => return None,
                Context::Single | Context::Double | Context::Expansion(..) => {}
            }
        }
        None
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
            ('#', _) if word_start => Plain::Push(Context::Comment, 1),
            ('(', _) if words.word.as_ref().is_some_and(|w| w.ends_with('=')) => {
                Plain::Push(Context::Plain(words.nested()), 1)
            }
            ('(', _) => {
                words.end();
                words.redirect = None;
                if words.pattern() == Some(false) {
                    // The optional `(` of a pattern belongs to it.
                    words.set(Case::Pattern { started: true });
                    Plain::Taken(1)
                } else if next == Some('(') && words.builtin != Builtin::Brackets {
                    Plain::Arithmetic
                } else {
                    Plain::Push(Context::Plain(words.nested()), 1)
                }
            }
            (')', _) => {
                words.end();
                if words.pattern().is_some() {
                    words.set(Case::Body);
                    words.start();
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
                words.start();
                Plain::Taken(2)
            }
            // The rest of an operator such as `>&` or `>|`.
            ('&' | '|', _) if words.redirect.is_some() && words.word.is_none() => {
                if c == '&' {
                    words.redirect = Some(Redirect::Descriptor);
                }
                Plain::Taken(1)
            }
            (';' | '&' | '\n', _) => {
                words.end();
                words.start();
                Plain::Taken(1)
            }
            ('|', _) => {
                words.end();
                // `|` separates the alternatives of a pattern.
                if words.pattern().is_none() {
                    words.start();
                }
                Plain::Taken(1)
            }
            ('<' | '>', _) => {
                // The number of a descriptor, as in `2>`, is no word.
                if words.literal && words.word.as_ref().is_some_and(|w| is_number(w)) {
                    words.word = None;
                }
                words.end();
                words.redirect = Some(Redirect::File);
                Plain::Taken(1)
            }
            // An index can hold spaces.
            (c, _) if c.is_whitespace() && !words.index() => {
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
    /// Open a context.
    Push(Context, usize),
    /// `((` opens arithmetic.
    Arithmetic,
    /// `)` closes the current context, unless it is the only one.
    Pop,
    /// The number of characters taken, with no change of context.
    Taken(usize),
}

#[cfg(test)]
mod tests;
