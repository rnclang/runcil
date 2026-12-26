//! The tokens that the lexer makes (language.md, sections 33.13 and 33.14).

use rcl_diag::Span;

/// A token: its kind and the bytes of the source that it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// What the token is.
    pub kind: Kind,
    /// The bytes of the token. `Newline`, `Indent`, `Dedent` and `Eof` cover
    /// no bytes: they stand where language.md, section 33.13, puts them.
    pub span: Span,
}

/// The kinds of tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// An identifier. Words such as `when` or `values` are identifiers too;
    /// the parser decides by the place where they stand.
    Ident,
    /// An integer: decimal digits without a leading zero, or `0o` and octal
    /// digits.
    Int,
    /// A number with a fraction: `1.5`.
    Float,
    /// A duration: `1h30m`, `1.5s`.
    Duration,
    /// A string in double quotes, which has escapes and insertions.
    Str(Box<StrLit>),
    /// A string in single quotes, which has neither.
    Raw(Box<StrLit>),
    /// A block literal with its original source lines.
    Block(Box<BlockLit>),
    /// `:`
    Colon,
    /// `,`
    Comma,
    /// `.`
    Dot,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `=`
    Assign,
    /// `==`
    Eq,
    /// `!=`
    NotEq,
    /// `+`
    Plus,
    /// `-` as an operator.
    Minus,
    /// `-` followed by a space or line break at the start of a list item.
    Dash,
    /// `*`
    Star,
    /// `/`
    Slash,
    /// `%`
    Percent,
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `?`
    Question,
    /// `??`
    QuestionQuestion,
    /// `|`
    Pipe,
    /// `|>`
    PipeGt,
    /// `@` directly before a letter, `_` or `[`: the start of an annotation
    /// or a prefix property (language.md, section 33.14, rule 13).
    At,
    /// `NL`: the end of a logical line.
    Newline,
    /// `IN`: the start of a block.
    Indent,
    /// `OUT`: the end of a block.
    Dedent,
    /// `EOF`: the end of the file.
    Eof,
    /// The place where the lexer could not make a token. The lexer has
    /// reported a diagnostic for it, so the parser reports nothing here and
    /// recovers.
    Error,
}

impl Kind {
    /// The text of an operator or a punctuation mark, or a word for the other
    /// kinds, for messages.
    pub fn describe(&self) -> &'static str {
        match self {
            Kind::Ident => "a name",
            Kind::Int | Kind::Float => "a number",
            Kind::Duration => "a duration",
            Kind::Str(_) | Kind::Raw(_) => "a string",
            Kind::Block(_) => "a block literal",
            Kind::Colon => "\":\"",
            Kind::Comma => "\",\"",
            Kind::Dot => "\".\"",
            Kind::LParen => "\"(\"",
            Kind::RParen => "\")\"",
            Kind::LBracket => "\"[\"",
            Kind::RBracket => "\"]\"",
            Kind::LBrace => "\"{\"",
            Kind::RBrace => "\"}\"",
            Kind::Assign => "\"=\"",
            Kind::Eq => "\"==\"",
            Kind::NotEq => "\"!=\"",
            Kind::Plus => "\"+\"",
            Kind::Minus | Kind::Dash => "\"-\"",
            Kind::Star => "\"*\"",
            Kind::Slash => "\"/\"",
            Kind::Percent => "\"%\"",
            Kind::Lt => "\"<\"",
            Kind::Le => "\"<=\"",
            Kind::Gt => "\">\"",
            Kind::Ge => "\">=\"",
            Kind::Question => "\"?\"",
            Kind::QuestionQuestion => "\"??\"",
            Kind::Pipe => "\"|\"",
            Kind::PipeGt => "\"|>\"",
            Kind::At => "\"@\"",
            Kind::Newline => "the end of the line",
            Kind::Indent => "an indented line",
            Kind::Dedent => "the end of the block",
            Kind::Eof => "the end of the file",
            Kind::Error => "an invalid token",
        }
    }
}

/// Source spans for printing a block literal without altering its contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// The marker including its chomping modifier.
    pub marker: Span,
    /// The comment on the marker line, if present.
    pub comment: Option<Span>,
    /// Original lines after removing the margin and before folding.
    pub lines: Vec<Span>,
}

/// A block literal and the text and insertions it gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockLit {
    /// The marker and lines.
    pub block: Block,
    /// The parts after folding and chomping.
    pub literal: StrLit,
}

/// A string literal: its parts in the order of the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrLit {
    /// The parts. Text that follows another text part directly is still a
    /// part of its own when an escape stands between them.
    pub parts: Vec<StrPart>,
}

impl StrLit {
    /// Whether the string inserts a value or fragments. `$$` inserts
    /// nothing.
    pub fn has_insertion(&self) -> bool {
        self.parts.iter().any(|p| {
            matches!(
                p,
                StrPart::Name { .. } | StrPart::Expr { .. } | StrPart::Fragments { .. }
            )
        })
    }

    /// The text of a string without insertions, after its escapes. `None` if
    /// the string inserts a value.
    pub fn text(&self) -> Option<String> {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                StrPart::Text { text, .. } => out.push_str(text),
                StrPart::Escape { ch, .. } => out.push(*ch),
                StrPart::Name { .. } | StrPart::Expr { .. } | StrPart::Fragments { .. } => {
                    return None;
                }
            }
        }
        Some(out)
    }
}

/// A part of a string literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StrPart {
    /// Characters as they stand in the source. The character at byte `i` of
    /// `text` is at byte `span.start + i` of the source.
    Text {
        /// The characters.
        text: String,
        /// Where they stand.
        span: Span,
    },
    /// One character that an escape gives: `\n`, `\u00e9`, a surrogate pair of
    /// two `\u` escapes, `$$` in double quotes, or `''` in single quotes. The
    /// character has the position of the first byte of the escape.
    Escape {
        /// The character.
        ch: char,
        /// The escape in the source.
        span: Span,
    },
    /// `$name`. The span covers the dollar sign and the name.
    Name {
        /// `$name`.
        span: Span,
    },
    /// A whole line containing `$[expression]`.
    Fragments {
        /// The tokens up to and including the terminating `Eof`.
        tokens: Vec<Token>,
        /// The insertion, excluding indentation and trailing spaces.
        span: Span,
        /// Spaces before the dollar sign beyond the margin.
        indent: String,
        /// Whether a line feed follows this insertion after chomping.
        line_feed: bool,
    },
    /// `$(expression)`. The span covers `$(` up to `)`.
    Expr {
        /// The tokens between the parentheses, followed by `Eof` at the
        /// closing parenthesis. They hold no `Newline`, `Indent` or `Dedent`.
        tokens: Vec<Token>,
        /// `$(…)`.
        span: Span,
    },
}

/// A comment, kept beside the tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    /// The comment from `#` to the end of its line, without the line break.
    pub span: Span,
    /// Whether it is a documentation comment: it starts with `##`.
    pub doc: bool,
    /// Whether no token stands before it on its line.
    pub own_line: bool,
    /// The index of the first token after the comment. For a comment at the
    /// end of a line of tokens, that is the `Newline` of the line.
    pub token: u32,
}
