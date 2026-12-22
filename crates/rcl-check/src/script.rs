//! The reference rule of a script (language.md, section 12.11). The shell
//! receives the text of the literal after its escapes, with a reference to
//! the variable `rcl_n` in the place of insertion `n`. The reference fits
//! the quotes of the shell around the insertion, so that the value is never
//! split into words or read as a pattern.

use rcl_diag::Span;
use rcl_syntax::ast::{Piece, Str};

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
        self.insertions += 1;
        let n = self.insertions;
        let reference = match self.stack.last_mut().expect("the plain context stays") {
            Context::Plain(words) => {
                words.part();
                format!("\"${{rcl_{n}}}\"")
            }
            Context::Expansion(Quoting::Plain) => format!("\"${{rcl_{n}}}\""),
            Context::Double | Context::Comment | Context::Expansion(Quoting::Double) => {
                format!("${{rcl_{n}}}")
            }
            Context::Single => format!("'\"${{rcl_{n}}}\"'"),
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
