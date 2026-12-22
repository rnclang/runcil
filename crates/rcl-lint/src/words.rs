//! The words of a command of `exec` and of a script of `sh`, as far as the
//! tree shows them (language.md, sections 12.10 and 12.11). No rule runs a
//! command, and no rule knows the value of an insertion.

use rcl_syntax::ast::{Expr, Piece, Str};

/// A word, with its text if no insertion is a part of it.
pub(crate) type Word = Option<String>;

/// A character of a literal after its escapes, or an insertion.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Char(char),
    Insert,
}

fn items(s: &Str) -> Vec<Item> {
    let mut out = Vec::new();
    for piece in &s.pieces {
        match piece {
            Piece::Text { text, .. } => out.extend(text.chars().map(Item::Char)),
            Piece::Escape { ch, .. } => out.push(Item::Char(*ch)),
            Piece::Name(_) | Piece::Insert { .. } | Piece::Fragments { .. } => {
                out.push(Item::Insert);
            }
        }
    }
    out
}

/// White space (values.md, section 2.3).
fn blank(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{c}' | '\r' | ' ')
}

/// A word while it is read.
#[derive(Default)]
struct Building {
    started: bool,
    text: String,
    inserted: bool,
}

impl Building {
    fn end(&mut self, words: &mut Vec<Word>) {
        let word = std::mem::take(self);
        if word.started {
            words.push((!word.inserted).then_some(word.text));
        }
    }
}

/// The words of the command of `exec`: the elements of a list literal, or
/// the words of a command line. `None` if the command is another
/// expression, or a command line with an error that the check reports.
pub(crate) fn command(value: &Expr) -> Option<Vec<Word>> {
    match value {
        Expr::List { items, .. } | Expr::Elements { items, .. } => Some(
            items
                .iter()
                .map(|item| match item {
                    Expr::Str(s) => s.literal(),
                    _ => None,
                })
                .collect(),
        ),
        Expr::Str(s) => command_line(s),
        _ => None,
    }
}

fn command_line(s: &Str) -> Option<Vec<Word>> {
    let mut words = Vec::new();
    let mut word = Building::default();
    let mut quote = None;
    for item in items(s) {
        let c = match item {
            Item::Insert => {
                word.started = true;
                word.inserted = true;
                continue;
            }
            Item::Char(c) => c,
        };
        match quote {
            None if blank(c) => word.end(&mut words),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                word.started = true;
            }
            None if "|&;<>()$`\\".contains(c) => return None,
            Some(q) if c == q => quote = None,
            Some('"') if "$`\\".contains(c) => return None,
            _ => {
                word.started = true;
                word.text.push(c);
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    word.end(&mut words);
    Some(words)
}

/// What the tree shows of a script of `sh`.
pub(crate) struct Script {
    /// The words, split at white space outside quotes, without their
    /// quotes. Outside quotes a backslash takes the next character into
    /// the word, and the characters of the operators of the shell, such
    /// as `>` and `|`, end a word and belong to none.
    pub words: Vec<Word>,
    /// Whether the text uses nothing of a shell by the characters that
    /// `needless-shell` allows: outside quotes only letters, digits,
    /// spaces, insertions and `- _ . / : , + @ % =`, between `"` no `$`,
    /// `` ` `` or `\`, and every quote closed.
    pub plain: bool,
    /// Whether `>>` stands outside quotes.
    pub appends: bool,
}

/// The words and the characters of a script.
pub(crate) fn script(s: &Str) -> Script {
    let mut words = Vec::new();
    let mut word = Building::default();
    let mut quote = None;
    let mut plain = true;
    let mut appends = false;
    // Whether the item before was a `>` outside quotes.
    let mut after_gt = false;
    let mut escaped = false;
    for item in items(s) {
        let c = match item {
            Item::Insert => {
                word.started = true;
                word.inserted = true;
                after_gt = false;
                escaped = false;
                continue;
            }
            Item::Char(c) => c,
        };
        if escaped {
            escaped = false;
            word.started = true;
            // Between `"` a backslash escapes only `$`, `` ` ``, `"`, `\`
            // and a line break, and stays before another character.
            if quote == Some('"') && !"$`\"\\\n".contains(c) {
                word.text.push('\\');
            }
            word.text.push(c);
            after_gt = false;
            continue;
        }
        let gt = quote.is_none() && c == '>';
        match quote {
            None if blank(c) => {
                plain &= c == ' ' || c == '\t';
                word.end(&mut words);
            }
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                word.started = true;
            }
            None => {
                plain &= c.is_alphanumeric() || "-_./:,+@%=".contains(c);
                if c == '\\' {
                    escaped = true;
                } else if "|&;<>()".contains(c) {
                    word.end(&mut words);
                } else {
                    word.started = true;
                    word.text.push(c);
                }
            }
            Some(q) if c == q => quote = None,
            Some(q) => {
                plain &= q == '\'' || !"$`\\".contains(c);
                if q == '"' && c == '\\' {
                    escaped = true;
                } else {
                    word.text.push(c);
                }
            }
        }
        appends |= gt && after_gt;
        after_gt = gt;
    }
    plain &= quote.is_none();
    word.end(&mut words);
    Script {
        words,
        plain,
        appends,
    }
}

/// The program that a word names: the word, or its last part if it is a
/// path.
pub(crate) fn program(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}
