//! The lexer: from the bytes of a source file to tokens, comments and the
//! diagnostics of the lexical grammar (language.md, chapters 3, 10 and 33).
//!
//! It makes the tokens `NL`, `IN` and `OUT` from the indentation, ignores
//! line breaks inside brackets, except that a line break between braces ends
//! a field with a comma, and keeps comments beside the tokens. Where
//! it cannot make a token, it reports a diagnostic and puts a token of the
//! kind [`Kind::Error`] there, so that the parser stays silent at that place.

mod block;

use rcl_diag::{Code, Diagnostic, Source, Span};

use crate::token::{Comment, Kind, StrLit, StrPart, Token};

/// The result of [`lex`].
#[derive(Debug, Clone)]
pub struct Lexed {
    /// The source. Bytes that are not valid UTF-8 are replaced by U+FFFD;
    /// the lexer stops at the first of them.
    pub source: Source,
    /// The tokens. The last one is `Eof`.
    pub tokens: Vec<Token>,
    /// The comments, in the order of the source.
    pub comments: Vec<Comment>,
    /// The diagnostics, in the order in which the lexer found them. A
    /// bracket that is not closed is found at the end of its line.
    pub diagnostics: Vec<Diagnostic>,
}

impl Lexed {
    /// The text of the source that `span` covers.
    pub fn text(&self, span: Span) -> &str {
        &self.source.text()[span.start as usize..span.end as usize]
    }
}

/// Splits the file `name` with the content `bytes` into tokens.
///
/// # Panics
///
/// If the file has 4 GiB or more.
pub fn lex(name: &str, bytes: &[u8]) -> Lexed {
    lex_with(name, bytes, |lexer| lexer.run())
}

pub(crate) fn lex_template(name: &str, bytes: &[u8]) -> Lexed {
    lex_with(name, bytes, |lexer| lexer.template())
}

fn lex_with(name: &str, bytes: &[u8], run: impl FnOnce(&mut Lexer<'_>)) -> Lexed {
    let end = first_invalid(bytes);
    let source = Source::new(name, String::from_utf8_lossy(bytes).into_owned());
    let mut lexer = Lexer {
        bytes: source.text().as_bytes(),
        end,
        invalid: end < bytes.len(),
        source: &source,
        pos: 0,
        tokens: Vec::new(),
        comments: Vec::new(),
        diagnostics: Vec::new(),
        indents: vec![0],
        brackets: Vec::new(),
        stopped: false,
        depth: 0,
    };
    run(&mut lexer);
    let Lexer {
        tokens,
        comments,
        diagnostics,
        ..
    } = lexer;
    Lexed {
        source,
        tokens,
        comments,
        diagnostics,
    }
}

/// The offset of the first byte that makes the text invalid (`RCL1001`): a
/// byte that is not valid UTF-8, U+0000, or a carriage return without a line
/// feed. The length of the text if there is none.
fn first_invalid(bytes: &[u8]) -> usize {
    let valid = match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(e) => e.valid_up_to(),
    };
    (0..valid)
        .find(|&i| bytes[i] == 0 || (bytes[i] == b'\r' && bytes.get(i + 1) != Some(&b'\n')))
        .unwrap_or(valid)
}

/// Why a token could not be made.
enum Fail {
    /// The line ended inside a string or an insertion.
    Unclosed,
    /// The lexer reached a byte that makes the text invalid.
    Stop,
    /// An error at `offset`; the lexer goes on at `resume`.
    At {
        code: Code,
        offset: usize,
        message: String,
        resume: usize,
    },
}

/// An open delimiter and its offset.
type Open = (u8, usize);

/// The most insertions `$(…)` that can stand inside each other. A deeper one
/// is `RCL1102`. values.md, section 18, asks for at least 64 levels.
pub const MAX_INSERTION_DEPTH: usize = 64;

struct Lexer<'a> {
    /// The text. Only the bytes before `end` are read.
    bytes: &'a [u8],
    /// The offset of the first byte that makes the text invalid, or the
    /// length of the text.
    end: usize,
    /// Whether `end` is such a byte.
    invalid: bool,
    source: &'a Source,
    pos: usize,
    tokens: Vec<Token>,
    comments: Vec<Comment>,
    diagnostics: Vec<Diagnostic>,
    /// The columns of the open blocks, starting with 0.
    indents: Vec<usize>,
    /// The open brackets of the current logical line.
    brackets: Vec<Open>,
    /// Whether an invalid byte ended the work.
    stopped: bool,
    /// The number of insertions around the current token.
    depth: usize,
}

fn span(start: usize, end: usize) -> Span {
    Span::new(start as u32, end as u32)
}

fn is_letter(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The words that need a right operand. After a dot they are the names of
/// fields.
const OPERATOR_WORDS: [&str; 8] = ["and", "or", "not", "in", "is", "if", "else", "has"];

/// Whether `kind` is an operator that needs a right operand.
fn is_operator(kind: &Kind) -> bool {
    matches!(
        kind,
        Kind::Plus
            | Kind::Minus
            | Kind::Star
            | Kind::Slash
            | Kind::Percent
            | Kind::Eq
            | Kind::NotEq
            | Kind::Lt
            | Kind::Le
            | Kind::Gt
            | Kind::Ge
            | Kind::QuestionQuestion
            | Kind::PipeGt
    )
}

impl Lexer<'_> {
    fn byte(&self, at: usize) -> Option<u8> {
        if at < self.end {
            Some(self.bytes[at])
        } else {
            None
        }
    }

    fn report(&mut self, code: Code, offset: usize, message: impl Into<String>) {
        let position = self.source.position(offset as u32);
        self.diagnostics
            .push(Diagnostic::new(code, position, message));
    }

    fn push(&mut self, kind: Kind, start: usize, end: usize) {
        self.tokens.push(Token {
            kind,
            span: span(start, end),
        });
    }

    /// The offset of the end of the physical line at `from`: its line break,
    /// or `end`.
    fn eol(&self, from: usize) -> usize {
        (from..self.end)
            .find(|&i| matches!(self.bytes[i], b'\n' | b'\r'))
            .unwrap_or(self.end)
    }

    fn run(&mut self) {
        while self.pos < self.end && !self.stopped {
            self.line();
        }
        if self.invalid && !self.stopped {
            self.invalid_text();
            self.push(Kind::Newline, self.end, self.end);
        }
        let eof = self.bytes.len();
        while self.indents.len() > 1 {
            self.indents.pop();
            self.push(Kind::Dedent, eof, eof);
        }
        self.push(Kind::Eof, eof, eof);
    }

    /// Reports the byte at `end` and stops.
    fn invalid_text(&mut self) {
        let message = match self.bytes.get(self.end) {
            Some(0) => "the character U+0000 is not allowed in a source file",
            Some(b'\r') => "a carriage return is not followed by a line feed",
            _ => "the source is not valid UTF-8",
        };
        self.report(Code::InvalidText, self.end, message);
        self.push(Kind::Error, self.end, self.end);
        self.brackets.clear();
        self.stopped = true;
    }

    /// Skips the line break at `pos`, if there is one.
    fn line_break(&mut self) {
        match self.byte(self.pos) {
            Some(b'\r') => self.pos += 2,
            Some(b'\n') => self.pos += 1,
            _ => {}
        }
    }

    /// Reads one physical line that starts outside brackets: its
    /// indentation, and then its logical line.
    fn line(&mut self) {
        let start = self.pos;
        let mut p = start;
        while self.byte(p) == Some(b' ') {
            p += 1;
        }
        if self.byte(p) == Some(b'\t') {
            self.report(
                Code::InvalidIndentation,
                p,
                "a tab in the indentation: indent with spaces",
            );
            self.push(Kind::Error, p, p + 1);
            self.push(Kind::Newline, p + 1, p + 1);
            self.pos = self.eol(p);
            self.line_break();
            return;
        }
        if matches!(self.byte(p), None | Some(b'\n' | b'\r' | b'#')) {
            // An empty line, or one with a comment only, does not open,
            // continue or close a block.
            self.pos = p;
            if self.byte(p) == Some(b'#') {
                self.comment(true);
            }
            self.line_break();
            return;
        }
        let column = p - start;
        let top = *self.indents.last().unwrap_or(&0);
        // Comments and blank lines add no tokens. The top indentation
        // belongs to the original statement, including a compact list key.
        if self.byte(p) == Some(b'|') && self.byte(p + 1) == Some(b'>') {
            if column > top
                && matches!(self.tokens.as_slice(), [.., previous, newline]
                if newline.kind == Kind::Newline && !matches!(previous.kind, Kind::Block(_) | Kind::Error))
            {
                self.tokens.pop();
                self.pos = p;
                self.logical_line();
            } else {
                self.report(
                    Code::UnexpectedToken,
                    p,
                    "a pipeline stage must continue an expression on a more indented line",
                );
                self.push(Kind::Error, p, p + 2);
                self.push(Kind::Newline, p + 2, p + 2);
                self.pos = self.eol(p);
            }
            self.line_break();
            return;
        }
        if column > top {
            self.indents.push(column);
            self.push(Kind::Indent, p, p);
        } else if column < top {
            while column < *self.indents.last().unwrap_or(&0) {
                self.indents.pop();
                self.push(Kind::Dedent, p, p);
            }
            if column != *self.indents.last().unwrap_or(&0) {
                self.report(
                    Code::InvalidIndentation,
                    p,
                    "the line returns to the indentation of no enclosing block",
                );
                self.push(Kind::Error, p, p);
                self.push(Kind::Newline, p, p);
                self.pos = self.eol(p);
                self.line_break();
                return;
            }
        }
        self.pos = p;
        self.logical_line();
        self.line_break();
    }

    /// Reads the tokens of a logical line, which goes on over line breaks
    /// inside brackets, and puts `NL` after them.
    fn logical_line(&mut self) {
        let first = self.tokens.len();
        let mut physical_has_token = false;
        while self.pos < self.end {
            match self.bytes[self.pos] {
                b' ' => self.pos += 1,
                b'\n' | b'\r' => {
                    if self.brackets.is_empty() {
                        break;
                    }
                    if physical_has_token {
                        self.end_field();
                    }
                    self.line_break();
                    physical_has_token = false;
                    // Indentation has no meaning inside brackets, but it is
                    // still made of spaces.
                    while self.byte(self.pos) == Some(b' ') {
                        self.pos += 1;
                    }
                    if self.byte(self.pos) == Some(b'\t') {
                        self.report(
                            Code::InvalidIndentation,
                            self.pos,
                            "a tab in the indentation: indent with spaces",
                        );
                        self.push(Kind::Error, self.pos, self.pos + 1);
                        while matches!(self.byte(self.pos), Some(b' ' | b'\t')) {
                            self.pos += 1;
                        }
                    }
                }
                b'#' => self.comment(!physical_has_token),
                _ => {
                    if self.brackets.is_empty() && self.block() {
                        break;
                    }
                    physical_has_token = true;
                    let mut brackets = std::mem::take(&mut self.brackets);
                    let result = self.token(self.pos, &mut brackets, false);
                    self.brackets = brackets;
                    match result {
                        Ok((mut token, next)) => {
                            if token.kind == Kind::Minus
                                && self.tokens.len() == first
                                && matches!(self.byte(next), None | Some(b' ' | b'\r' | b'\n'))
                            {
                                token.kind = Kind::Dash;
                            }
                            if token.kind == Kind::Colon && self.brackets.is_empty() {
                                self.list_field(first);
                            }
                            self.tokens.push(token);
                            self.pos = next;
                        }
                        Err(Fail::Stop) => {
                            self.pos = self.end;
                            break;
                        }
                        Err(Fail::Unclosed) => {
                            // Only a string inside an insertion gives this,
                            // and the string around it turns it into an
                            // error at its quote.
                            unreachable!("a token outside a string ended its line")
                        }
                        Err(Fail::At {
                            code,
                            offset,
                            message,
                            resume,
                        }) => {
                            self.report(code, offset, message);
                            let start = self.pos;
                            self.pos = resume.max(start + 1);
                            self.push(Kind::Error, start, self.pos);
                        }
                    }
                }
            }
        }
        if self.pos >= self.end {
            if self.invalid {
                self.invalid_text();
            } else if let Some(&(_, at)) = self.brackets.first() {
                self.report(
                    Code::UnbalancedBracket,
                    at,
                    "the bracket is not closed before the end of the file",
                );
                self.push(Kind::Error, self.end, self.end);
                self.brackets.clear();
            }
        }
        if self.tokens.len() > first {
            let end = self.tokens.last().map_or(0, |t| t.span.end as usize);
            self.push(Kind::Newline, end, end);
        }
    }

    /// Puts a comma without text after the last token of a line that ends
    /// between braces: the line break ends a field (language.md, section
    /// 33.14, rule 5). It ends none after the opening brace, after a comma
    /// and after an operator that needs a right operand.
    fn end_field(&mut self) {
        if self.brackets.last().is_none_or(|(open, _)| *open != b'{') {
            return;
        }
        let [.., before, last] = self.tokens.as_slice() else {
            return;
        };
        let word = &self.bytes[last.span.start as usize..last.span.end as usize];
        let operator = is_operator(&last.kind)
            || last.kind == Kind::Ident
                && before.kind != Kind::Dot
                && OPERATOR_WORDS.iter().any(|w| w.as_bytes() == word);
        if operator || matches!(last.kind, Kind::LBrace | Kind::Comma) {
            return;
        }
        let end = last.span.end as usize;
        self.push(Kind::Comma, end, end);
    }

    /// Treat the first key in `- name: value` as the start of an indented
    /// block (language.md, section 11.3). Wait for a colon outside brackets
    /// so a call with named arguments is still an ordinary list element.
    /// The colon follows the key: `- map[int]:` starts no block of fields
    /// (section 33.14, rule 12).
    fn list_field(&mut self, first: usize) {
        let [dash, key, rest @ ..] = &self.tokens[first..] else {
            return;
        };
        // A signed numeric case such as `- 1: message "one"` cannot start
        // a record. Only insert a block for tokens that can start a key: a
        // name, a dotted name or a string.
        let is_key = match key.kind {
            Kind::Str(_) | Kind::Raw(_) => rest.is_empty(),
            Kind::Ident => {
                let mut end = key.span.end;
                rest.chunks(2).all(|pair| match pair {
                    [dot, name] => {
                        let adjacent = dot.span.start == end && name.span.start == dot.span.end;
                        end = name.span.end;
                        dot.kind == Kind::Dot && name.kind == Kind::Ident && adjacent
                    }
                    _ => false,
                })
            }
            _ => false,
        };
        if dash.kind != Kind::Dash || !is_key {
            return;
        }
        let end = dash.span.end;
        let start = key.span.start;
        let column = self.indents.last().copied().unwrap_or(0) + (start - dash.span.start) as usize;
        self.indents.push(column);
        self.tokens.splice(
            first + 1..first + 1,
            [
                Token {
                    kind: Kind::Newline,
                    span: Span::new(end, end),
                },
                Token {
                    kind: Kind::Indent,
                    span: Span::new(start, start),
                },
            ],
        );
    }

    /// Reads a comment at `pos`, up to the end of its line.
    fn comment(&mut self, own_line: bool) {
        let start = self.pos;
        let end = self.eol(start);
        self.comments.push(Comment {
            span: span(start, end),
            doc: self.bytes[start..end].starts_with(b"##"),
            own_line,
            token: self.tokens.len() as u32,
        });
        self.pos = end;
    }

    /// Makes the token at `p`, and gives the offset after it. `brackets` are
    /// the open brackets around it. In an insertion (`nested`), `#` starts no
    /// token.
    fn token(
        &mut self,
        p: usize,
        brackets: &mut Vec<Open>,
        nested: bool,
    ) -> Result<(Token, usize), Fail> {
        let b = self.bytes[p];
        let next = self.byte(p + 1);
        let tok = |kind: Kind, len: usize| {
            Ok((
                Token {
                    kind,
                    span: span(p, p + len),
                },
                p + len,
            ))
        };
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let mut q = p + 1;
                while self.byte(q).is_some_and(is_word) {
                    q += 1;
                }
                tok(Kind::Ident, q - p)
            }
            b'0'..=b'9' => self.number(p),
            b'"' => {
                let (lit, end) = self.string(p, nested)?;
                Ok((
                    Token {
                        kind: Kind::Str(Box::new(lit)),
                        span: span(p, end),
                    },
                    end,
                ))
            }
            b'\'' => {
                let (lit, end) = self.raw(p, nested)?;
                Ok((
                    Token {
                        kind: Kind::Raw(Box::new(lit)),
                        span: span(p, end),
                    },
                    end,
                ))
            }
            b'(' | b'[' | b'{' => {
                brackets.push((b, p));
                let kind = match b {
                    b'(' => Kind::LParen,
                    b'[' => Kind::LBracket,
                    _ => Kind::LBrace,
                };
                tok(kind, 1)
            }
            b')' | b']' | b'}' => {
                let (partner, kind) = match b {
                    b')' => (b'(', Kind::RParen),
                    b']' => (b'[', Kind::RBracket),
                    _ => (b'{', Kind::RBrace),
                };
                if brackets.last().map(|o| o.0) == Some(partner) {
                    brackets.pop();
                    tok(kind, 1)
                } else {
                    Err(Fail::At {
                        code: Code::UnbalancedBracket,
                        offset: p,
                        message: format!("{:?} has no opening partner", b as char),
                        resume: p + 1,
                    })
                }
            }
            b':' => tok(Kind::Colon, 1),
            b',' => tok(Kind::Comma, 1),
            b'.' => tok(Kind::Dot, 1),
            b'+' => tok(Kind::Plus, 1),
            b'-' => tok(Kind::Minus, 1),
            b'*' => tok(Kind::Star, 1),
            b'/' => tok(Kind::Slash, 1),
            b'%' => tok(Kind::Percent, 1),
            b'=' if next == Some(b'=') => tok(Kind::Eq, 2),
            b'=' => tok(Kind::Assign, 1),
            b'!' if next == Some(b'=') => tok(Kind::NotEq, 2),
            b'<' if next == Some(b'=') => tok(Kind::Le, 2),
            b'<' => tok(Kind::Lt, 1),
            b'>' if next == Some(b'=') => tok(Kind::Ge, 2),
            b'>' => tok(Kind::Gt, 1),
            b'?' if next == Some(b'?') => tok(Kind::QuestionQuestion, 2),
            b'?' => tok(Kind::Question, 1),
            b'|' if next == Some(b'>') => tok(Kind::PipeGt, 2),
            b'|' => tok(Kind::Pipe, 1),
            b'@' if next.is_some_and(|b| is_letter(b) || b == b'[') => tok(Kind::At, 1),
            _ => {
                let ch = self.source.text()[p..].chars().next().unwrap_or('\u{fffd}');
                let message = match ch {
                    '\t' => "a tab can stand only in a string or a comment".to_owned(),
                    '\u{feff}' => "a byte order mark is not allowed".to_owned(),
                    '#' if nested => "a comment cannot stand in an insertion".to_owned(),
                    _ => format!("{ch:?} starts no token"),
                };
                Err(Fail::At {
                    code: Code::InvalidCharacter,
                    offset: p,
                    message,
                    resume: p + ch.len_utf8(),
                })
            }
        }
    }

    /// Reads a number or a duration at `p` (language.md, section 33.14).
    fn number(&mut self, p: usize) -> Result<(Token, usize), Fail> {
        let digits = |mut q: usize| {
            while self.byte(q).is_some_and(|b| b.is_ascii_digit()) {
                q += 1;
            }
            q
        };
        let bad = |message: &str| {
            let mut resume = p;
            while self.byte(resume).is_some_and(|b| is_word(b) || b == b'.') {
                resume += 1;
            }
            Err(Fail::At {
                code: Code::InvalidNumber,
                offset: p,
                message: message.to_owned(),
                resume,
            })
        };
        let done = |kind: Kind, q: usize| {
            if self.byte(q).is_some_and(is_word) {
                return bad("a number or a duration is followed by a letter, a digit or \"_\"");
            }
            Ok((
                Token {
                    kind,
                    span: span(p, q),
                },
                q,
            ))
        };

        // A duration comes first: (Decimal DurationUnit)+.
        let mut q = p;
        let mut units = 0;
        loop {
            let mut r = digits(q);
            if r == q {
                break;
            }
            if self.byte(r) == Some(b'.') && self.byte(r + 1).is_some_and(|b| b.is_ascii_digit()) {
                r = digits(r + 1);
            }
            let two = (self.byte(r), self.byte(r + 1));
            let unit = match two {
                (Some(b'n' | b'u' | b'm'), Some(b's')) => 2,
                (Some(b'h' | b'm' | b's'), _) => 1,
                _ => break,
            };
            q = r + unit;
            units += 1;
        }
        if units > 0 {
            return done(Kind::Duration, q);
        }

        if self.bytes[p] == b'0' && self.byte(p + 1) == Some(b'o') {
            let mut q = p + 2;
            while self.byte(q).is_some_and(|b| (b'0'..=b'7').contains(&b)) {
                q += 1;
            }
            if q == p + 2 {
                return bad("\"0o\" is not followed by an octal digit");
            }
            return done(Kind::Int, q);
        }
        let q = digits(p);
        if self.bytes[p] == b'0' && q > p + 1 {
            return bad("a decimal number does not start with 0: write 0o for an octal number");
        }
        if self.byte(q) == Some(b'.') && self.byte(q + 1).is_some_and(|b| b.is_ascii_digit()) {
            return done(Kind::Float, digits(q + 1));
        }
        done(Kind::Int, q)
    }

    /// Reads a string in double quotes at `q`. Outside an insertion, a
    /// string that is not closed is an error at its quote; inside one, the
    /// string around it is not closed.
    fn string(&mut self, q: usize, nested: bool) -> Result<(StrLit, usize), Fail> {
        match self.string_parts(q) {
            Ok(done) => Ok(done),
            Err(Fail::Unclosed) if !nested => Err(Fail::At {
                code: Code::InvalidString,
                offset: q,
                message: "the string is not closed on its line".to_owned(),
                resume: self.eol(q),
            }),
            Err(Fail::At {
                code,
                offset,
                message,
                ..
            }) => Err(Fail::At {
                code,
                offset,
                message,
                // The end of the string is not known.
                resume: self.eol(q),
            }),
            Err(other) => Err(other),
        }
    }

    /// The parts of the string in double quotes at `q`, and the offset after
    /// its closing quote.
    fn string_parts(&mut self, q: usize) -> Result<(StrLit, usize), Fail> {
        let mut parts = Vec::new();
        let mut p = q + 1;
        let mut text = p;
        let flush = |parts: &mut Vec<StrPart>, from: usize, to: usize, src: &str| {
            if to > from {
                parts.push(StrPart::Text {
                    text: src[from..to].to_owned(),
                    span: span(from, to),
                });
            }
        };
        let src = self.source.text();
        loop {
            let Some(b) = self.byte(p) else {
                return Err(if self.invalid {
                    Fail::Stop
                } else {
                    Fail::Unclosed
                });
            };
            match b {
                b'"' => {
                    flush(&mut parts, text, p, src);
                    return Ok((StrLit { parts }, p + 1));
                }
                b'\n' | b'\r' => return Err(Fail::Unclosed),
                b'\\' => {
                    flush(&mut parts, text, p, src);
                    let (ch, len) = self.escape(p)?;
                    parts.push(StrPart::Escape {
                        ch,
                        span: span(p, p + len),
                    });
                    p += len;
                    text = p;
                }
                b'$' => {
                    flush(&mut parts, text, p, src);
                    let (part, end) = self.scalar(p)?;
                    parts.push(part);
                    p = end;
                    text = p;
                }
                _ => p += src[p..].chars().next().map_or(1, char::len_utf8),
            }
        }
    }

    /// The dollar forms shared by double quotes, formatted blocks and template files.
    fn scalar(&mut self, p: usize) -> Result<(StrPart, usize), Fail> {
        match self.byte(p + 1) {
            Some(b'$') => Ok((
                StrPart::Escape {
                    ch: '$',
                    span: span(p, p + 2),
                },
                p + 2,
            )),
            Some(b) if is_letter(b) => {
                let mut e = p + 2;
                while self.byte(e).is_some_and(is_word) {
                    e += 1;
                }
                Ok((StrPart::Name { span: span(p, e) }, e))
            }
            Some(b'(') => {
                let (tokens, e) = self.insertion(p)?;
                Ok((
                    StrPart::Expr {
                        tokens,
                        span: span(p, e),
                    },
                    e,
                ))
            }
            _ => Err(Fail::At {
                code: Code::InvalidInsertion,
                offset: p,
                message: "expected a name or an insertion after \"$\", write $$ for a dollar sign"
                    .to_owned(),
                resume: p + 1,
            }),
        }
    }

    /// Reads the escape at the backslash `p`: the character and the length of
    /// the escape.
    fn escape(&self, p: usize) -> Result<(char, usize), Fail> {
        let bad = |message: &str| {
            Err(Fail::At {
                code: Code::InvalidString,
                offset: p,
                message: message.to_owned(),
                resume: p + 1,
            })
        };
        let simple = match self.byte(p + 1) {
            None | Some(b'\n' | b'\r') => return Err(Fail::Unclosed),
            Some(b'\\') => '\\',
            Some(b'"') => '"',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                let Some(unit) = self.hex4(p + 2) else {
                    return bad("\\u is not followed by four hexadecimal digits");
                };
                return match unit {
                    0xD800..=0xDBFF => {
                        let low =
                            if self.byte(p + 6) == Some(b'\\') && self.byte(p + 7) == Some(b'u') {
                                self.hex4(p + 8)
                            } else {
                                None
                            };
                        match low {
                            Some(low @ 0xDC00..=0xDFFF) => {
                                let c = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                                Ok((char::from_u32(c).unwrap_or('\u{fffd}'), 12))
                            }
                            _ => bad(
                                "the first half of a surrogate pair is not followed by the second",
                            ),
                        }
                    }
                    0xDC00..=0xDFFF => bad("the second half of a surrogate pair has no first half"),
                    _ => Ok((char::from_u32(unit).unwrap_or('\u{fffd}'), 6)),
                };
            }
            Some(_) => {
                return bad("unknown escape: a backslash is followed by \\, \", n, r, t or u");
            }
        };
        Ok((simple, 2))
    }

    /// The value of four hexadecimal digits at `p`.
    fn hex4(&self, p: usize) -> Option<u32> {
        let mut value = 0;
        for i in 0..4 {
            let digit = (self.byte(p + i)? as char).to_digit(16)?;
            value = value * 16 + digit;
        }
        Some(value)
    }

    /// Reads `$(…)` or `$[…]` at the dollar sign `p`. The last token is
    /// `Eof` at the matching delimiter.
    fn insertion(&mut self, p: usize) -> Result<(Vec<Token>, usize), Fail> {
        if self.depth >= MAX_INSERTION_DEPTH {
            return Err(Fail::At {
                code: Code::TooDeep,
                offset: p,
                message: format!(
                    "more than {MAX_INSERTION_DEPTH} insertions stand inside each other"
                ),
                resume: p + 1,
            });
        }
        self.depth += 1;
        let result = self.insertion_tokens(p);
        self.depth -= 1;
        result
    }

    fn insertion_tokens(&mut self, p: usize) -> Result<(Vec<Token>, usize), Fail> {
        let mut tokens = Vec::new();
        let mut brackets = Vec::new();
        let closer = if self.byte(p + 1) == Some(b'[') {
            b']'
        } else {
            b')'
        };
        let mut i = p + 2;
        loop {
            let Some(b) = self.byte(i) else {
                return Err(if self.invalid {
                    Fail::Stop
                } else {
                    Fail::Unclosed
                });
            };
            match b {
                b'\n' | b'\r' => return Err(Fail::Unclosed),
                b' ' => i += 1,
                b if b == closer && brackets.is_empty() => {
                    tokens.push(Token {
                        kind: Kind::Eof,
                        span: span(i, i),
                    });
                    return Ok((tokens, i + 1));
                }
                _ => {
                    let (token, next) = self.token(i, &mut brackets, true)?;
                    tokens.push(token);
                    i = next;
                }
            }
        }
    }

    /// Reads a string in single quotes at `q`.
    fn raw(&mut self, q: usize, nested: bool) -> Result<(StrLit, usize), Fail> {
        let src = self.source.text();
        let mut parts = Vec::new();
        let mut p = q + 1;
        let mut text = p;
        loop {
            match self.byte(p) {
                None if self.invalid => return Err(Fail::Stop),
                None | Some(b'\n' | b'\r') => {
                    if nested {
                        return Err(Fail::Unclosed);
                    }
                    return Err(Fail::At {
                        code: Code::InvalidString,
                        offset: q,
                        message: "the string is not closed on its line".to_owned(),
                        resume: self.eol(q),
                    });
                }
                Some(b'\'') => {
                    if p > text {
                        parts.push(StrPart::Text {
                            text: src[text..p].to_owned(),
                            span: span(text, p),
                        });
                    }
                    if self.byte(p + 1) == Some(b'\'') {
                        parts.push(StrPart::Escape {
                            ch: '\'',
                            span: span(p, p + 2),
                        });
                        p += 2;
                        text = p;
                    } else {
                        return Ok((StrLit { parts }, p + 1));
                    }
                }
                Some(_) => p += src[p..].chars().next().map_or(1, char::len_utf8),
            }
        }
    }
}
