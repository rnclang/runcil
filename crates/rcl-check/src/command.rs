//! Command lines (language.md, section 12.10): a string literal in the
//! place of an argument whose contract allows one is split into words.

use rcl_contract::Sink;
use rcl_diag::{Code, Span};
use rcl_plan::{Expr, ExprKind, Level, Type, Word};
use rcl_syntax::ast::{self, Piece};

use crate::secret::Written;
use crate::{Checker, Place, expr::ungroup};

/// The expression of an insertion, where `RCL2401` stands.
pub(crate) fn inserted(piece: &Piece) -> Span {
    match piece {
        Piece::Name(id) => id.span,
        Piece::Insert { expr, .. } | Piece::Fragments { expr, .. } => ungroup(expr).span(),
        Piece::Text { span, .. } | Piece::Escape { span, .. } => *span,
    }
}

/// A character of the text of the literal after its escapes, or an
/// insertion.
enum Item<'p> {
    Char(char, Span),
    Insert(&'p Piece),
}

/// A word while it is read.
#[derive(Default)]
struct Building {
    started: bool,
    at: Option<Span>,
    parts: Vec<Expr>,
    text: String,
    text_at: Option<Span>,
    spread: Option<Expr>,
    inserted: bool,
}

/// White space (values.md, section 2.3).
fn blank(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{c}' | '\r' | ' ')
}

impl Checker<'_> {
    /// The words of a command line, as an expression of the type
    /// `list[string]`. Each insertion is a sink of the class `sink`
    /// (secrets.md, section 4): `RCL2401` is at the first one that does not
    /// accept its value.
    pub(crate) fn command(&mut self, s: &ast::Str, place: Place, sink: Sink) -> Option<Expr> {
        let mut items = Vec::new();
        for piece in &s.pieces {
            match piece {
                Piece::Text { text, span } => {
                    for (i, c) in text.char_indices() {
                        let at = span.start + u32::try_from(i).expect("a short text");
                        items.push(Item::Char(c, Span::new(at, at + 1)));
                    }
                }
                Piece::Escape { ch, span } => items.push(Item::Char(*ch, *span)),
                Piece::Name(_) | Piece::Insert { .. } | Piece::Fragments { .. } => {
                    items.push(Item::Insert(piece))
                }
            }
        }

        let mut words: Vec<Word> = Vec::new();
        let mut word = Building::default();
        let mut quote: Option<(char, Span)> = None;
        let mut failed = false;
        for (i, item) in items.iter().enumerate() {
            match item {
                Item::Char(c, span) => match quote {
                    None if blank(*c) => {
                        self.end_word(&mut words, std::mem::take(&mut word));
                    }
                    None if *c == '\'' || *c == '"' => {
                        quote = Some((*c, *span));
                        word.start(*span);
                    }
                    None if "|&;<>()$`\\".contains(*c) => {
                        self.shell(*c, *span);
                        failed = true;
                    }
                    Some((q, _)) if *c == q => quote = None,
                    Some(('"', _)) if "$`\\".contains(*c) => {
                        self.shell(*c, *span);
                        failed = true;
                    }
                    _ => {
                        word.start(*span);
                        word.text_at.get_or_insert(*span);
                        word.text.push(*c);
                    }
                },
                Item::Insert(piece) => {
                    let dollar = match piece {
                        Piece::Name(id) => Span::new(id.span.start - 1, id.span.start),
                        Piece::Insert { span, .. } | Piece::Fragments { span, .. } => *span,
                        _ => unreachable!("an insertion"),
                    };
                    let Some(mut value) = self.insertion(piece, place, true) else {
                        failed = true;
                        continue;
                    };
                    if !failed && !self.sink(sink, Written::At(inserted(piece)), &mut value) {
                        failed = true;
                        continue;
                    }
                    if value.ty == Type::list(Type::String) {
                        let next_ends = match items.get(i + 1) {
                            None => true,
                            Some(Item::Char(c, _)) => blank(*c),
                            Some(Item::Insert(_)) => false,
                        };
                        if quote.is_some() || word.started || !next_ends {
                            self.error(
                                Code::MisplacedInsertion,
                                dollar,
                                "a list in a command line must be a word by itself",
                            );
                            failed = true;
                            continue;
                        }
                        word.start(dollar);
                        word.spread = Some(value);
                    } else {
                        word.start(dollar);
                        if let Some(span) = word.text_at.take() {
                            let text = std::mem::take(&mut word.text);
                            word.parts.push(self.text(span, text));
                        }
                        word.parts.push(value);
                        word.inserted = true;
                    }
                }
            }
        }
        if let Some((_, span)) = quote {
            self.error(Code::UnclosedQuote, span, "the quote is not closed");
            failed = true;
        }
        self.end_word(&mut words, word);
        if failed {
            return None;
        }
        if let Some(first) = words.first()
            && matches!(&first.value.kind, ExprKind::String { value } if value.is_empty())
        {
            self.error(
                Code::InvalidArgument,
                s.span,
                "the first word of the command line is empty",
            );
            return None;
        }
        Some(Expr {
            ty: Type::list(Type::String),
            at: self.pos(s.span),
            level: Level::Public,
            kind: ExprKind::Command { words },
        })
    }

    fn shell(&mut self, c: char, span: Span) {
        self.error(
            Code::ShellCharacter,
            span,
            format!("{c:?} acts only in a shell; put it between single quotes"),
        );
    }

    fn end_word(&self, words: &mut Vec<Word>, mut word: Building) {
        if !word.started {
            return;
        }
        let at = word.at.expect("a started word has a position");
        if let Some(list) = word.spread {
            words.push(Word {
                spread: true,
                value: list,
            });
            return;
        }
        if !word.inserted {
            words.push(Word {
                spread: false,
                value: self.text(at, word.text),
            });
            return;
        }
        if let Some(span) = word.text_at.take() {
            word.parts.push(self.text(span, word.text));
        }
        words.push(Word {
            spread: false,
            value: Expr {
                ty: Type::String,
                at: self.pos(at),
                level: Level::Public,
                kind: ExprKind::Text { parts: word.parts },
            },
        });
    }
}

impl Building {
    fn start(&mut self, span: Span) {
        if !self.started {
            self.started = true;
            self.at = Some(span);
        }
    }
}
