//! The parser: recursive descent over the tokens of the lexer, by the
//! grammar of slice 1 and the constraints of language.md, section 33.15.
//!
//! After an error the parser goes on at the next statement, so that a file
//! gives all its syntax errors at once. It reports nothing at a token of the
//! kind [`Kind::Error`]: the lexer has reported that place.

mod call;
mod condition;
mod decl;
mod dotted;
mod group;
mod operator;
mod prefix;
mod property;
mod selection;

pub(crate) use dotted::merge_keys;
use prefix::Chain;

use rcl_diag::{Code, Diagnostic, Position, Source, Span};

use crate::annotation::Owner;
use crate::ast::{
    Annotation, ArgValue, BinOp, Binding, Body, Construct, Decl, Element, Elements, EmbeddedFile,
    Expr, Field, Fields, File, Forward, Ident, Invoke, Item, Key, Marker, MarkerKind, Operation,
    Output, Param, ParamEntry, Params, Piece, Prefix, Property, Str, TypeRef, Values,
};
use crate::lexer::{Lexed, lex, lex_template};
use crate::token::{Comment, Kind, StrLit, StrPart, Token};

/// The result of [`parse`].
#[derive(Debug, Clone)]
pub struct Parsed {
    /// The source.
    pub source: Source,
    /// The tokens of the lexer.
    pub tokens: Vec<Token>,
    /// The comments.
    pub comments: Vec<Comment>,
    /// The tree. After an error it holds the statements that could be read.
    pub file: File,
    /// The value annotations of the file that name a file of the project, in
    /// source order.
    pub embeds: Vec<EmbeddedFile>,
    /// The diagnostics of the lexer and the parser, in the order of their
    /// positions. The first one is normative.
    pub diagnostics: Vec<Diagnostic>,
}

/// The most expressions that can stand inside each other, counting every
/// operator of a chain such as `a + b + c` as one level. A deeper one is
/// `RCL1102`. values.md, section 18, asks for at least 64 levels.
pub const MAX_DEPTH: usize = 128;

/// Words that cannot stand as a name in an expression, as the head of an
/// invocation or as a type (`VarWord`).
const VAR_WORDS: [&str; 19] = [
    "true", "false", "null", "as", "not", "and", "or", "if", "else", "is", "has", "in", "missing",
    "present", "match", "when", "for", "each", "collect",
];

/// Words that cannot start the head of an invocation (`RootWord`).
const ROOT_WORDS: [&str; 24] = [
    "import",
    "primary",
    "param",
    "params",
    "secret",
    "session",
    "type",
    "values",
    "sessions",
    "defaults",
    "handler",
    "template",
    "test",
    "operation",
    "group",
    "embed",
    "match",
    "output",
    "outputs",
    "include",
    "slot",
    "fill",
    "trait",
    "use",
];

/// Whether an identifier may start an invocation without a qualifier.
pub(crate) fn head_word(word: &str) -> bool {
    !VAR_WORDS.contains(&word) && !ROOT_WORDS.contains(&word)
}

/// Words that cannot be the name of an argument (`PropertyWord`).
const PROPERTY_WORDS: [&str; 15] = [
    "each",
    "concurrency",
    "maxFailures",
    "sharedLimit",
    "when",
    "title",
    "sensitive",
    "using",
    "always",
    "policy",
    "notify",
    "deferHandlers",
    "args",
    "output",
    "outputs",
];

/// Words reserved for later use, which cannot be declared (section 3.3).
const RESERVED: [&str; 5] = ["include", "slot", "fill", "trait", "use"];

/// A template file, with positions in the file itself.
#[derive(Debug, Clone)]
pub struct TemplateFile {
    /// The original source.
    pub source: Source,
    /// Its formatted text, absent on a syntax error.
    pub body: Option<Str>,
    /// The value annotations that name a file of the project.
    pub embeds: Vec<EmbeddedFile>,
    /// Diagnostics in source order.
    pub diagnostics: Vec<Diagnostic>,
}

/// Parses a template file as a formatted block with no margin or chomping.
pub fn parse_template(name: &str, bytes: &[u8]) -> TemplateFile {
    let lexed = lex_template(name, bytes);
    let mut parser = Parser::new(&lexed);
    let body = parser.string(&lexed.tokens[0]).ok();
    let embeds = std::mem::take(&mut parser.embeds);
    let mut diagnostics = parser.diagnostics;
    diagnostics.extend(lexed.diagnostics);
    rcl_diag::sort(&mut diagnostics);
    TemplateFile {
        source: lexed.source,
        body: body.filter(|_| diagnostics.is_empty()),
        embeds,
        diagnostics,
    }
}

/// Parses the file `name` with the content `bytes`.
pub fn parse(name: &str, bytes: &[u8]) -> Parsed {
    let lexed = lex(name, bytes);
    let mut parser = Parser::new(&lexed);
    let file = parser.file();
    let embeds = std::mem::take(&mut parser.embeds);
    let mut diagnostics = lexed.diagnostics.clone();
    diagnostics.append(&mut parser.diagnostics);
    rcl_diag::sort(&mut diagnostics);
    Parsed {
        source: lexed.source,
        tokens: lexed.tokens,
        comments: lexed.comments,
        file,
        embeds,
        diagnostics,
    }
}

/// Where a value stands, which decides the forms that it can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Inside a line: an expression.
    Line,
    /// After `policy`, `args`, `outputs` or `using`: a block of fields.
    Fields,
    /// After a list dash: an expression or a block (`Element`).
    Element,
    /// After a key in a block: also a typed block (`Value`).
    Block,
}

impl Place {
    /// The place after a key: inside a line or in a block.
    fn after_key(line: bool) -> Self {
        if line { Place::Line } else { Place::Block }
    }
}

/// What holds a sequence of statements, which decides the declarations that
/// can stand before the steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holder {
    /// A file: every declaration.
    File,
    /// A declared operation: what the scenario of a file declares, but none
    /// of the declarations that a file exports (language.md, section 13.17).
    Operation,
    /// The steps of a group, a hook, a handler or a case: no declaration.
    Suite,
}

impl Holder {
    /// What can follow the output.
    fn end(self) -> &'static str {
        match self {
            Holder::Operation => "the end of the operation",
            Holder::File | Holder::Suite => "the end of the file",
        }
    }
}

/// A diagnostic was reported, and the statement is given up.
struct Stop;

type R<T> = Result<T, Stop>;

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    source: &'a Source,
    diagnostics: Vec<Diagnostic>,
    /// The number of expressions around the current one.
    depth: usize,
    /// The end of the last token that was taken, other than `NL`, `IN` and
    /// `OUT`.
    last_end: u32,
    /// Whether an expression stands on the line of an invocation, outside
    /// brackets. There a word such as `and` before a colon is the key of the
    /// next property, not an operator (language.md, section 39.3).
    line_keys: bool,
    /// The annotations of the whole file (language.md, section 40.1).
    unit_annotations: Vec<Annotation>,
    /// The value annotations that name a file of the project.
    embeds: Vec<EmbeddedFile>,
}

impl<'a> Parser<'a> {
    fn new(lexed: &'a Lexed) -> Self {
        Self {
            tokens: &lexed.tokens,
            pos: 0,
            source: &lexed.source,
            diagnostics: Vec::new(),
            depth: 0,
            last_end: 0,
            line_keys: false,
            unit_annotations: Vec::new(),
            embeds: Vec::new(),
        }
    }

    // ---- Tokens ---------------------------------------------------------

    fn peek(&self) -> &'a Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn nth(&self, n: usize) -> &'a Token {
        &self.tokens[(self.pos + n).min(self.tokens.len() - 1)]
    }

    /// Takes the next token. The parser never moves past `Eof`.
    fn bump(&mut self) -> &'a Token {
        let token = self.peek();
        if token.kind != Kind::Eof {
            self.pos += 1;
            if !matches!(token.kind, Kind::Newline | Kind::Indent | Kind::Dedent) {
                self.last_end = token.span.end;
            }
        }
        token
    }

    fn text(&self, span: Span) -> &'a str {
        &self.source.text()[span.start as usize..span.end as usize]
    }

    fn is_word(&self, token: &Token, word: &str) -> bool {
        token.kind == Kind::Ident && self.text(token.span) == word
    }

    /// Whether the tokens from `n` on start a property on the line of an
    /// invocation: a key, which is a dotted path at its longest, a colon,
    /// and a value on the same line. A colon at the end of the line opens
    /// a block instead. `always` does not stand on the line, and only
    /// `policy`, `outputs`, `args`, `using` and the name of an argument take
    /// a dotted key (language.md, sections 39.3 and 39.4). Another key is no
    /// property there, and after the head it is the primary argument.
    fn starts_line_key(&self, n: usize) -> bool {
        if self.nth(n).kind != Kind::Ident {
            return false;
        }
        let word = self.text(self.nth(n).span);
        let mut end = n + 1;
        while self.nth(end).kind == Kind::Dot && self.nth(end + 1).kind == Kind::Ident {
            end += 2;
        }
        let fits = if end == n + 1 {
            word != "always"
        } else {
            matches!(word, "policy" | "outputs" | "args" | "using")
                || !PROPERTY_WORDS.contains(&word)
        };
        fits && self.nth(end).kind == Kind::Colon && self.nth(end + 1).kind != Kind::Newline
    }

    /// Whether the word at hand ends an expression on the line of an
    /// invocation because it is the key of the next property.
    fn at_line_key(&self) -> bool {
        self.line_keys && self.starts_line_key(0)
    }

    /// Runs `inner` inside brackets or an insertion, where every word is
    /// read by the rules of expressions.
    fn nested<T>(&mut self, inner: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let saved = std::mem::replace(&mut self.line_keys, false);
        let result = inner(self);
        self.line_keys = saved;
        result
    }

    fn ident(&self, token: &Token) -> Ident {
        Ident {
            name: self.text(token.span).to_owned(),
            span: token.span,
        }
    }

    // ---- Diagnostics ----------------------------------------------------

    /// The position of a token. `EOF`, and an `OUT` at the end, stand at
    /// column 1 of the line after the last one (language.md, section 33.13).
    fn position_of(&self, token: &Token) -> Position {
        self.position(
            token.span.start,
            matches!(token.kind, Kind::Eof | Kind::Dedent),
        )
    }

    fn position(&self, offset: u32, at_end: bool) -> Position {
        let text = self.source.text();
        let mut position = self.source.position(offset);
        if at_end && offset as usize == text.len() && !text.is_empty() && !text.ends_with('\n') {
            position.line += 1;
            position.column = 1;
        }
        position
    }

    fn report(&mut self, code: Code, position: Position, message: impl Into<String>) {
        self.diagnostics
            .push(Diagnostic::new(code, position, message));
    }

    /// Reports that `token` cannot continue the source (`RCL1101`), unless
    /// the lexer has reported it.
    fn unexpected(&mut self, token: &Token, wanted: &str) -> Stop {
        if token.kind != Kind::Error {
            let found = match &token.kind {
                Kind::Ident => format!("{:?}", self.text(token.span)),
                // The comma that a line break between braces makes.
                Kind::Comma if token.span.start == token.span.end => {
                    Kind::Newline.describe().to_owned()
                }
                kind => kind.describe().to_owned(),
            };
            let position = self.position_of(token);
            self.report(
                Code::UnexpectedToken,
                position,
                format!("{wanted} is expected here, not {found}"),
            );
        }
        Stop
    }

    fn expect(&mut self, kind: Kind, wanted: &str) -> R<&'a Token> {
        if self.peek().kind == kind {
            Ok(self.bump())
        } else {
            Err(self.unexpected(self.peek(), wanted))
        }
    }

    fn expect_ident(&mut self, wanted: &str) -> R<Ident> {
        let token = self.expect(Kind::Ident, wanted)?;
        Ok(self.ident(token))
    }

    /// Checks a name that a statement declares (`RCL1205`).
    fn declared(&mut self, name: &Ident) {
        if VAR_WORDS.contains(&name.name.as_str()) || RESERVED.contains(&name.name.as_str()) {
            let position = self.source.position(name.span.start);
            self.report(
                Code::ReservedName,
                position,
                format!("{:?} is a reserved word and cannot be declared", name.name),
            );
        }
    }

    // ---- Recovery -------------------------------------------------------

    /// Skips the rest of the logical line, and the block that it opens.
    fn recover(&mut self) {
        if self.peek().kind == Kind::Indent {
            self.skip_block();
            return;
        }
        loop {
            match self.peek().kind {
                Kind::Eof | Kind::Dedent => return,
                Kind::Newline => {
                    self.bump();
                    break;
                }
                _ => {
                    self.bump();
                }
            }
        }
        if self.peek().kind == Kind::Indent {
            self.skip_block();
        }
    }

    /// Skips the block that starts at the `IN` at hand.
    fn skip_block(&mut self) {
        let mut depth = 0usize;
        loop {
            match self.bump().kind {
                Kind::Indent => depth += 1,
                Kind::Dedent => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return;
                    }
                }
                Kind::Eof => return,
                _ => {}
            }
        }
    }

    /// Accept the indentation after a block header and a newline.
    fn open_block(&mut self, colon: u32) -> Option<()> {
        match self.peek().kind {
            Kind::Indent => {
                self.bump();
            }
            Kind::Error => return None,
            _ => {
                let position = self.position(colon, false);
                self.report(
                    Code::InvalidIndentation,
                    position,
                    "the block has no lines: indent the lines of the block",
                );
                return None;
            }
        }
        Some(())
    }

    /// Reads the lines of a block after `:` and `NL`. `colon` is the end of
    /// the colon that opens it. A block without lines is `RCL1002` after the
    /// colon. `None` if the block has no lines.
    fn block<T>(&mut self, colon: u32, mut line: impl FnMut(&mut Self) -> R<T>) -> Option<Vec<T>> {
        self.open_block(colon)?;
        let mut items = Vec::new();
        loop {
            match self.peek().kind {
                Kind::Dedent => {
                    self.bump();
                    break;
                }
                Kind::Eof => break,
                Kind::Indent => self.unexpected_indent(),
                Kind::Error => {
                    self.recover();
                }
                _ => match line(self) {
                    Ok(item) => items.push(item),
                    Err(Stop) => self.recover(),
                },
            }
        }
        Some(items)
    }

    /// Reports an indented line where no block can start, and skips it.
    fn unexpected_indent(&mut self) {
        let token = self.peek();
        let position = self.position_of(token);
        // After a type, such as in `web: Server`, the colon is missing.
        let named = self.pos >= 2
            && matches!(
                self.tokens[self.pos - 2].kind,
                Kind::Ident | Kind::RBracket | Kind::Question
            );
        self.report(
            Code::InvalidIndentation,
            position,
            if named {
                "the line is indented further, but no block starts here: \
                 a colon at the end of the line before opens a block"
            } else {
                "the line is indented further, but no block starts here"
            },
        );
        self.skip_block();
    }

    // ---- Statements -----------------------------------------------------

    /// `File = UnitAnnotation* Import* Decl* Item* Output? EOF`.
    fn file(&mut self) -> File {
        let (declarations, items, output) = self.statements(Holder::File);
        let annotations = std::mem::take(&mut self.unit_annotations);
        self.unique_tags(&annotations);
        File {
            annotations,
            declarations,
            items,
            output,
            span: Span::new(0, self.source.text().len() as u32),
        }
    }

    fn starts_invocation(&self, token: &Token) -> bool {
        token.kind == Kind::Ident && head_word(self.text(token.span))
    }

    /// `Operation = "operation" ID ":" NL IN OperationDecl* Item* OwnOutput? OUT`.
    fn operation(&mut self) -> R<Operation> {
        let start = self.bump().span;
        let name = self.expect_ident("the name of the operation")?;
        self.declared(&name);
        let header = start.to(self
            .expect(Kind::Colon, "\":\" after the name of the operation")?
            .span);
        self.expect(
            Kind::Newline,
            "a line break before the block of the operation",
        )?;
        self.enter()?;
        let (declarations, items, output) = if self.open_block(header.end).is_some() {
            let before = self.diagnostics.len();
            let body = self.statements(Holder::Operation);
            let steps = body.1.iter().any(|item| !matches!(item, Item::Values(_)));
            // A statement with an error can be the step.
            if !steps && body.2.is_none() && self.diagnostics.len() == before {
                self.issue(
                    Code::MissingPart,
                    name.span,
                    "an operation needs a step or an output",
                );
            }
            body
        } else {
            (Vec::new(), Vec::new(), None)
        };
        self.depth -= 1;
        let span = Span::new(start.start, self.last_end);
        Ok(Operation {
            annotations: Vec::new(),
            name,
            header,
            body: File {
                annotations: Vec::new(),
                declarations,
                items,
                output,
                span,
            },
            span,
        })
    }

    /// The top level, the block of an operation and case bodies share the
    /// rules for the final output. Only the first two can start with
    /// declarations.
    fn statements(&mut self, holder: Holder) -> (Vec<Decl>, Vec<Item>, Option<Output>) {
        let top_level = holder == Holder::File;
        let mut declarations = Vec::new();
        let mut items = Vec::new();
        let mut output = None;
        // 0: declarations may follow; 1: steps; 2: after the output.
        let mut phase = if holder == Holder::Suite { 1 } else { 0 };
        let mut has_primary = false;
        // The annotations and prefix properties before the next statement.
        let mut pending: Option<Chain> = None;
        loop {
            let token = self.peek();
            if pending.is_some() && matches!(token.kind, Kind::Eof | Kind::Dedent) {
                pending = None;
                self.unexpected(token, "the owner of the prefixes");
            }
            let starts_invoke = phase < 2 && self.starts_invocation(token);
            let statement = if phase < 2 {
                "a statement"
            } else {
                holder.end()
            };
            match &token.kind {
                Kind::Eof => break,
                Kind::Dedent if !top_level => {
                    self.bump();
                    break;
                }
                Kind::Newline | Kind::Dedent => {
                    self.bump();
                }
                Kind::Indent => {
                    pending = None;
                    self.unexpected_indent();
                }
                Kind::Error => {
                    pending = None;
                    self.recover();
                }
                Kind::At if phase < 2 => {
                    // An annotation of the file stands before the first
                    // import and declaration (language.md, section 40.1).
                    if top_level
                        && phase == 0
                        && declarations.is_empty()
                        && pending.is_none()
                        && self.is_word(self.nth(1), "unit")
                    {
                        match self.annotation(true) {
                            Ok(annotation) => self.unit_annotations.extend(annotation),
                            Err(Stop) => self.recover(),
                        }
                        continue;
                    }
                    match self.prefixes(true) {
                        Ok(chain) => pending = Some(chain),
                        Err(Stop) => {
                            pending = None;
                            self.recover();
                        }
                    }
                }
                Kind::Ident => {
                    let word = self.text(token.span);
                    let owner = match word {
                        "import" => Owner::Import,
                        "param" | "primary" => Owner::Parameter,
                        "params" => Owner::Params,
                        "secret" => Owner::Secret,
                        "type" => Owner::Type,
                        "template" => Owner::Template,
                        "test" => Owner::Test,
                        "defaults" => Owner::Defaults,
                        "handler" => Owner::Handler,
                        "operation" => Owner::Operation,
                        "session" => Owner::Session,
                        "sessions" => Owner::Sessions,
                        "values" => Owner::Values,
                        "match" => Owner::Match,
                        "group" => Owner::Group,
                        "output" | "outputs" => Owner::Output,
                        _ if starts_invoke => Owner::Invocation,
                        _ => Owner::Nothing,
                    };
                    let chain = match self.owner(pending.take(), token, owner) {
                        Ok(chain) => chain,
                        Err(Stop) => {
                            self.recover();
                            continue;
                        }
                    };
                    let Chain {
                        annotations,
                        prefixes,
                    } = chain;
                    let result = match word {
                        // An operation holds none of the declarations that a
                        // file exports (language.md, section 13.17).
                        "import" | "type" | "template" | "test" | "operation"
                            if holder == Holder::Operation =>
                        {
                            Err(self.unexpected(token, "a statement of the operation"))
                        }
                        "operation" if phase == 0 => self.operation().map(|mut o| {
                            o.annotations = annotations;
                            declarations.push(Decl::Operation(Box::new(o)));
                        }),
                        "import"
                            if phase == 0
                                && declarations
                                    .last()
                                    .is_none_or(|d| matches!(d, Decl::Import(_))) =>
                        {
                            self.import().map(|mut i| {
                                i.annotations = annotations;
                                declarations.push(Decl::Import(i));
                            })
                        }
                        "param" | "primary" if phase == 0 => {
                            self.param(None, &mut has_primary, true).map(|mut p| {
                                p.annotations = annotations;
                                declarations.push(Decl::Params(Params {
                                    annotations: Vec::new(),
                                    entries: vec![ParamEntry::Named(Box::new(p))],
                                }));
                            })
                        }
                        "secret" if phase == 0 => self.secret().map(|mut s| {
                            s.annotations = annotations;
                            declarations.push(Decl::Secret(s));
                        }),
                        "session" if phase == 0 => self.required_session().map(|mut s| {
                            s.annotations = annotations;
                            declarations.push(Decl::Session(Box::new(s)));
                        }),
                        "sessions" if phase == 0 => self.sessions().map(|(head, entries)| {
                            declarations.push(Decl::Sessions(head, entries))
                        }),
                        "params" if phase == 0 => self.params(&mut has_primary).map(|entries| {
                            declarations.push(Decl::Params(Params {
                                annotations,
                                entries,
                            }));
                        }),
                        "type" if phase == 0 => self.record().map(|mut r| {
                            r.annotations = annotations;
                            declarations.push(Decl::Record(r));
                        }),
                        "defaults" if phase == 0 => self.defaults().map(|mut defaults| {
                            defaults.annotations = annotations;
                            declarations.push(Decl::Defaults(defaults));
                        }),
                        "template" if phase == 0 => self.template().map(|t| {
                            declarations.extend(t.map(|mut t| {
                                t.annotations = annotations;
                                Decl::Template(Box::new(t))
                            }));
                        }),
                        "test" if phase == 0 => self.test_decl().map(|t| {
                            declarations.extend(t.map(|mut t| {
                                t.annotations = annotations;
                                Decl::Test(Box::new(t))
                            }));
                        }),
                        "handler" if phase == 0 => self.handler().map(|mut h| {
                            h.annotations = annotations;
                            declarations.push(Decl::Handler(h));
                        }),
                        "group" if phase < 2 => {
                            phase = 1;
                            self.group(prefixes).map(|mut g| {
                                g.annotations = annotations;
                                items.push(Item::Group(Box::new(g)));
                            })
                        }
                        "match" if phase < 2 => {
                            phase = 1;
                            self.match_step().map(|mut m| {
                                m.annotations = annotations;
                                items.push(Item::Match(Box::new(m)));
                            })
                        }
                        "values" if phase < 2 => {
                            phase = 1;
                            self.values().map(|v| items.push(Item::Values(v)))
                        }
                        "output" if phase < 2 => {
                            phase = 2;
                            self.output().map(|mut o| {
                                o.annotations = annotations;
                                output = Some(o);
                            })
                        }
                        // `outputs` starts no invocation (`RootWord`), so the
                        // token after it is the first that cannot continue,
                        // also a dot: the file takes no dotted key here.
                        "outputs" if phase < 2 => {
                            phase = 2;
                            if self.nth(1).kind == Kind::Colon {
                                self.outputs().map(|mut o| {
                                    o.annotations = annotations;
                                    output = Some(o);
                                })
                            } else {
                                Err(self.unexpected(self.nth(1), "\":\" after outputs"))
                            }
                        }
                        _ if starts_invoke => {
                            phase = 1;
                            self.invoke(false, prefixes).map(|mut i| {
                                i.annotations = annotations;
                                items.push(Item::Invoke(Box::new(i)));
                            })
                        }
                        // `embed` keeps its meaning only in a type and in a
                        // parameter block (language.md, section 3.3).
                        word if phase < 2 && (word == "embed" || RESERVED.contains(&word)) => {
                            let position = self.source.position(token.span.start);
                            self.report(
                                Code::ReservedName,
                                position,
                                format!("{word:?} is a reserved word"),
                            );
                            Err(Stop)
                        }
                        _ => Err(self.unexpected(token, statement)),
                    };
                    if result.is_err() {
                        self.recover();
                    }
                }
                _ => {
                    self.unexpected(token, statement);
                    self.recover();
                    // A dropped chain attaches to no later statement.
                    pending = None;
                }
            }
        }
        (declarations, items, output)
    }

    /// A block of entries that share the same header.
    fn params(&mut self, has_primary: &mut bool) -> R<Vec<ParamEntry>> {
        let start = self.bump().span;
        let colon = self.expect(Kind::Colon, "\":\" after params")?.span;
        self.expect(Kind::Newline, "the end of the line after params:")?;
        let header = start.to(colon);
        Ok(self
            .block(colon.end, |p| {
                let annotations = p.annotations(Owner::Parameter)?;
                if p.is_word(p.peek(), "embed")
                    && !matches!(p.nth(1).kind, Kind::Colon | Kind::Assign)
                {
                    if !annotations.is_empty() {
                        return Err(p.unexpected(p.peek(), "a parameter after its annotations"));
                    }
                    return p.embed().map(|value| ParamEntry::Embed(header, value));
                }
                let mut param = p.param(Some(header), has_primary, true)?;
                param.annotations = annotations;
                Ok(ParamEntry::Named(Box::new(param)))
            })
            .unwrap_or_default())
    }

    /// An input or a named entry of a parameters block. A name such as
    /// `primary:` inside a block can also be the name of the parameter.
    /// A parameter of a template takes no marker (`markers` is false).
    fn param(&mut self, group: Option<Span>, has_primary: &mut bool, markers: bool) -> R<Param> {
        let start = self.peek().span;
        let primary = (self.is_word(self.peek(), "primary")
            && (group.is_none() || !matches!(self.nth(1).kind, Kind::Colon | Kind::Assign)))
        .then(|| self.bump().span);
        if group.is_none() {
            if !self.is_word(self.peek(), "param") {
                return Err(self.unexpected(self.peek(), "\"param\" after primary"));
            }
            self.bump();
        }
        if let Some(mark) = primary {
            if *has_primary {
                let position = self.source.position(mark.start);
                self.report(
                    Code::Repeated,
                    position,
                    "there is already a primary parameter",
                );
            }
            *has_primary = true;
        }
        // A marker is a word before another name; alone it is the name.
        let token = self.peek();
        let marker = (markers && token.kind == Kind::Ident && self.nth(1).kind == Kind::Ident)
            .then(|| MarkerKind::from_word(self.text(token.span)))
            .flatten()
            .map(|kind| Marker {
                kind,
                span: token.span,
            });
        if marker.is_some() {
            self.bump();
        }
        let name = self.expect_ident("the name of the parameter")?;
        self.declared(&name);
        let ty = if self.peek().kind == Kind::Assign {
            None
        } else {
            self.expect(
                Kind::Colon,
                "a type annotation such as \": int\" or a default after the parameter name",
            )?;
            Some(self.type_name()?)
        };
        let default = self.init()?;
        let end = default
            .as_ref()
            .map(Expr::span)
            .or_else(|| ty.as_ref().map(|t| t.span))
            .unwrap_or(name.span);
        self.expect(Kind::Newline, "the end of the line")?;
        Ok(Param {
            annotations: Vec::new(),
            group,
            primary,
            marker,
            name,
            ty,
            default,
            span: start.to(end),
        })
    }

    /// A default expression for a parameter or a record field.
    fn init(&mut self) -> R<Option<Expr>> {
        if self.peek().kind != Kind::Assign {
            return Ok(None);
        }
        self.bump();
        self.expr().map(Some)
    }

    /// Parse each nested type under the same depth limit as expressions.
    fn type_name(&mut self) -> R<TypeRef> {
        self.enter()?;
        let result = self.type_ref();
        self.depth -= 1;
        result
    }

    /// `Type = TID ("." ID)* TypeArgs? "?"?`.
    fn type_ref(&mut self) -> R<TypeRef> {
        let token = self.peek();
        if !self.is_type(token) {
            return Err(self.unexpected(token, "a type"));
        }
        self.bump();
        let mut name = self.ident(token);
        while self.peek().kind == Kind::Dot {
            self.bump();
            let part = self.expect(Kind::Ident, "a name after the dot")?;
            name.name.push('.');
            name.name.push_str(self.text(part.span));
            name.span = name.span.to(part.span);
        }
        let args = self.type_args()?;
        let nullable = self.peek().kind == Kind::Question;
        if nullable {
            self.bump();
        }
        Ok(TypeRef {
            span: Span::new(token.span.start, self.last_end),
            name: name.name,
            name_span: name.span,
            args,
            nullable,
        })
    }

    fn type_args(&mut self) -> R<Vec<TypeRef>> {
        let mut args = Vec::new();
        if self.peek().kind == Kind::LBracket {
            self.bump();
            loop {
                args.push(self.type_name()?);
                if self.peek().kind != Kind::Comma {
                    break;
                }
                self.bump();
                if self.peek().kind == Kind::RBracket {
                    break;
                }
            }
            self.expect(Kind::RBracket, "\"]\" after the type arguments")?;
        }
        Ok(args)
    }

    /// A path or index expression can look like a type. Only commit
    /// after the token that distinguishes the two forms.
    fn type_if(&mut self, follows: impl FnOnce(&Self) -> bool) -> Option<TypeRef> {
        if !self.is_type(self.peek()) {
            return None;
        }
        let (pos, last_end, errors) = (self.pos, self.last_end, self.diagnostics.len());
        if let Ok(ty) = self.type_name()
            && follows(self)
        {
            return Some(ty);
        }
        self.pos = pos;
        self.last_end = last_end;
        self.diagnostics.truncate(errors);
        None
    }

    /// Whether `token` can be a type: `TID`.
    fn is_type(&self, token: &Token) -> bool {
        token.kind == Kind::Ident && !VAR_WORDS.contains(&self.text(token.span))
    }

    /// `Values = "values" ":" Bindings`.
    fn values(&mut self) -> R<Values> {
        let start = self.bump().span;
        let colon = self.expect(Kind::Colon, "\":\" after values")?.span.end;
        if self.peek().kind == Kind::Newline {
            self.bump();
            let bindings = self
                .block(colon, |p| {
                    let annotations = p.annotations(Owner::Binding)?;
                    let mut binding = p.binding(Place::Block)?;
                    binding.annotations = annotations;
                    if !binding.value.ends_line() {
                        p.expect(Kind::Newline, "the end of the line")?;
                    }
                    Ok(binding)
                })
                .unwrap_or_default();
            let end = bindings.last().map_or(start, |b| b.span);
            return Ok(Values {
                bindings,
                line: false,
                span: start.to(end),
            });
        }
        let mut bindings = vec![self.binding(Place::Line)?];
        while self.peek().kind == Kind::Comma {
            self.bump();
            bindings.push(self.binding(Place::Line)?);
        }
        self.expect(Kind::Newline, "\",\" or the end of the line")?;
        let end = bindings.last().map_or(start, |b| b.span);
        Ok(Values {
            bindings,
            line: true,
            span: start.to(end),
        })
    }

    /// `Binding` or `LineBinding`, without the end of the line.
    fn binding(&mut self, place: Place) -> R<Binding> {
        let name = self.expect_ident("the name of a value")?;
        self.declared(&name);
        self.expect(Kind::Colon, "\":\" after the name of a value")?;
        let value = self.value_expr(place)?;
        Ok(Binding {
            annotations: Vec::new(),
            span: name.span.to(value.span()),
            name,
            value,
        })
    }

    /// `Output = "output" ":" (Type "=")? Value`.
    fn output(&mut self) -> R<Output> {
        let output = self.output_value(true)?;
        if !output.value.ends_line() {
            self.expect(Kind::Newline, "the end of the line")?;
        }
        Ok(output)
    }

    /// `outputs:` and a block of fields: the output record of a scenario
    /// (language.md, section 13.8).
    fn outputs(&mut self) -> R<Output> {
        let Property::Fields {
            name,
            braces,
            fields,
        } = self.field_property(false)?
        else {
            unreachable!("field_property gives fields");
        };
        Ok(Output {
            annotations: Vec::new(),
            key: name.span,
            fields: true,
            ty: None,
            span: name.span.to(fields.span),
            value: if braces {
                Expr::Record(Box::new(fields))
            } else {
                Expr::Fields(Box::new(fields))
            },
        })
    }

    /// `output: value`, with a type if `typed`, without the end of the line.
    fn output_value(&mut self, typed: bool) -> R<Output> {
        let key = self.bump().span;
        self.expect(Kind::Colon, "\":\" after output")?;
        self.output_after(key, typed)
    }

    /// The value of the output with the key `key`, after its colon.
    fn output_after(&mut self, key: Span, typed: bool) -> R<Output> {
        // `output: null = 1` has no type: `null` is the value, and `=` the
        // first token that cannot continue.
        let ty = if typed && let Some(ty) = self.type_if(|p| p.peek().kind == Kind::Assign) {
            self.bump();
            Some(ty)
        } else {
            None
        };
        let value = self.value_expr(Place::after_key(!typed))?;
        Ok(Output {
            annotations: Vec::new(),
            key,
            fields: false,
            span: key.to(value.span()),
            ty,
            value,
        })
    }

    // ---- Invocations ----------------------------------------------------

    fn step_alias(&mut self) -> R<Option<Ident>> {
        if !self.is_word(self.peek(), "as") {
            return Ok(None);
        }
        self.bump();
        let name = self.expect_ident("a name after as")?;
        self.declared(&name);
        Ok(Some(name))
    }

    /// `Invoke = Header Tail`, including the header of an inline case, which
    /// takes no block.
    fn invoke(&mut self, line_only: bool, prefixes: Vec<Prefix>) -> R<Invoke> {
        let saved = std::mem::replace(&mut self.line_keys, true);
        let result = self.invoke_inner(line_only, prefixes);
        self.line_keys = saved;
        result
    }

    fn invoke_inner(&mut self, line_only: bool, prefixes: Vec<Prefix>) -> R<Invoke> {
        let first = self.bump();
        let mut head = vec![self.ident(first)];
        while self.peek().kind == Kind::Dot {
            self.bump();
            head.push(self.expect_ident("the name of an operation after \".\"")?);
        }
        let mut primary = None;
        if self.starts_expr(self.peek()) && !self.starts_line_key(0) && !self.starts_forward() {
            let token = self.peek();
            if token.span.start == self.last_end {
                return Err(self.unexpected(
                    token,
                    "a space between the head of the invocation and its argument",
                ));
            }
            primary = Some(self.expr()?);
        }
        let alias = if self.starts_line_key(0) {
            None
        } else {
            self.step_alias()?
        };
        let mut props = Vec::new();
        // No value has the name `when`: with a colon after it, it is a key.
        let guards = |p: &Self| p.is_word(p.peek(), "when") && p.nth(1).kind != Kind::Colon;
        if guards(self) {
            let key = self.bump().span;
            let value = self.expr()?;
            props.push(Property::When { key, value });
            if guards(self) {
                self.issue(Code::Repeated, self.peek().span, "when is given twice");
                return Err(Stop);
            }
        }
        let mut invoke = Invoke {
            annotations: Vec::new(),
            prefixes,
            span: head[0].span.to(Span::new(self.last_end, self.last_end)),
            head,
            primary,
            alias,
            header_guard: !props.is_empty(),
            props,
            line: false,
        };
        // `Tail = LineTail | ":" NL IN Part+ OUT`. A case on one line has
        // only the line tail.
        if !line_only && self.peek().kind == Kind::Colon {
            let colon = self.bump().span.end;
            let token = self.peek();
            if token.kind != Kind::Newline {
                if token.kind != Kind::Error {
                    let position = self.position_of(token);
                    self.report(
                        Code::UnexpectedToken,
                        position,
                        "a colon after the head opens a block and ends the line; \
                         write the properties on the line of the head without it",
                    );
                }
                return Err(Stop);
            }
            self.bump();
            self.line_keys = false;
            invoke
                .props
                .extend(self.block(colon, Self::part).unwrap_or_default());
            self.invoke_properties(&mut invoke);
        } else {
            let before = invoke.props.len();
            let result = self.line_parts(&mut invoke.props);
            invoke.line = invoke.props.len() > before;
            // The properties before an error are checked too: an error
            // of a constraint can stand before the error of the grammar.
            self.invoke_properties(&mut invoke);
            result?;
        }
        invoke.span = invoke.span.to(Span::new(self.last_end, self.last_end));
        Ok(invoke)
    }

    /// `LineTail = (","? LinePart)* NL`. A property without a comma before
    /// it needs a space before it (language.md, section 33.14, rule 14).
    fn line_parts(&mut self, props: &mut Vec<Property>) -> R<()> {
        loop {
            let token = self.peek();
            match token.kind {
                Kind::Newline => {
                    self.bump();
                    return Ok(());
                }
                Kind::Comma => {
                    self.bump();
                }
                Kind::Ident if token.span.start == self.last_end => {
                    return Err(self.unexpected(token, "a space or a comma before the property"));
                }
                Kind::Ident => {}
                _ => {
                    return Err(self.unexpected(token, "\",\", a property or the end of the line"));
                }
            }
            props.push(self.line_part()?);
        }
    }

    /// A property in the body of an invocation (`Part`).
    fn part(&mut self) -> R<Property> {
        let token = self.peek();
        if token.kind != Kind::Ident {
            return Err(self.unexpected(token, "the name of a property"));
        }
        let prop = match self.text(token.span) {
            "when" | "title" => self.guard_or_title()?,
            "always" => return self.hook(crate::ast::Hook::Always),
            "on" if self
                .tokens
                .get(self.pos + 1)
                .is_some_and(|t| self.is_word(t, "failure")) =>
            {
                return self.hook(crate::ast::Hook::OnFailure);
            }
            "output" => Property::Output(self.output_value(true)?),
            "forward" if self.starts_forward() => Property::Forward(self.forward(false)?),
            "each" | "concurrency" | "maxFailures" | "sharedLimit" | "sensitive" | "notify"
            | "deferHandlers" => self.control()?,
            "policy" | "args" | "outputs" | "using" => return self.field_property(false),
            word if PROPERTY_WORDS.contains(&word) => {
                return Err(self.unexpected(token, "the name of an argument"));
            }
            _ => return self.argument(false),
        };
        if !matches!(&prop, Property::Output(output) if output.value.ends_line()) {
            self.expect(Kind::Newline, "the end of the line")?;
        }
        Ok(prop)
    }

    /// A value after the colon of an argument or declaration part, including
    /// its newline or the end of its block of fields.
    fn arg_value(&mut self) -> R<ArgValue> {
        let value = self.value_expr(Place::Block)?;
        self.finish_argument(value)
    }

    fn finish_argument(&mut self, value: Expr) -> R<ArgValue> {
        if !value.ends_line() {
            self.expect(Kind::Newline, "the end of the line")?;
        }
        Ok(match value {
            Expr::Fields(fields) => ArgValue::Fields(*fields),
            expr => ArgValue::Expr(expr),
        })
    }

    /// Fields after a colon or the equals sign of a typed output. A block
    /// ends at its dedent. Inline fields leave the newline to their caller.
    fn field_block(&mut self, typed: bool) -> R<Fields> {
        self.enter()?;
        let fields = self.field_block_inner(typed);
        self.depth -= 1;
        fields
    }

    fn field_block_inner(&mut self, typed: bool) -> R<Fields> {
        let mut forward = None;
        let start = self.last_end;
        let line = self.peek().kind != Kind::Newline;
        let mut fields = if line {
            let mut fields = vec![self.field(Place::Line)?];
            while self.peek().kind == Kind::Comma {
                self.bump();
                fields.push(self.field(Place::Line)?);
            }
            fields
        } else {
            self.bump();
            self.block(start, |p| {
                if typed && p.starts_forward() {
                    p.record_forward(&mut forward)?;
                    p.expect(Kind::Newline, "the end of the line")?;
                    return Ok(None);
                }
                let field = p.record_entry(Place::Block)?;
                if !field.value.ends_line() {
                    p.expect(Kind::Newline, "the end of the line")?;
                }
                Ok(Some(field))
            })
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .collect()
        };
        let span = match (fields.first(), fields.last(), forward.as_deref()) {
            (Some(a), Some(b), Some(f)) => {
                Span::new(a.span.start.min(f.span.start), b.span.end.max(f.span.end))
            }
            (Some(a), Some(b), None) => a.span.to(b.span),
            (_, _, Some(f)) => f.span,
            _ => Span::new(start, start),
        };
        self.group_keys(&mut fields);
        Ok(Fields {
            forward,
            fields,
            line,
            span,
            dotted: false,
        })
    }

    /// Whether the tokens at hand start the directive `forward`: the word
    /// and a name after it (language.md, section 18.5). In every other use
    /// `forward` is a name.
    fn starts_forward(&self) -> bool {
        let source = self.nth(1);
        self.is_word(self.peek(), "forward")
            && source.kind == Kind::Ident
            && !VAR_WORDS.contains(&self.text(source.span))
    }

    /// The `forward` of a typed record, which takes one.
    fn record_forward(&mut self, forward: &mut Option<Box<Forward>>) -> R<()> {
        if forward.is_some() {
            let at = self.peek().span;
            self.issue(Code::Repeated, at, "a typed record takes one forward");
        }
        let found = self.forward(false)?;
        forward.get_or_insert(Box::new(found));
        Ok(())
    }

    /// `ForwardPart`: a qualified record source and its optional filter.
    /// On the line of an invocation, `only` and `except` can also be the
    /// name of the next argument.
    fn forward(&mut self, line: bool) -> R<Forward> {
        let depth = self.depth;
        let forward = self.forward_inner(line);
        self.depth = depth;
        forward
    }

    fn forward_inner(&mut self, line: bool) -> R<Forward> {
        let start = self.bump().span;
        let mut source = Expr::Name(self.expect_ident("a record name")?);
        while self.peek().kind == Kind::Dot {
            self.enter()?;
            let dot = self.bump().span;
            let name = self.expect_ident("a field name")?;
            source = Expr::Field {
                base: Box::new(source),
                dot,
                name,
            };
        }
        let mut names = Vec::new();
        let except = self.is_word(self.peek(), "except");
        let argument = line && matches!(self.nth(1).kind, Kind::Colon | Kind::Dot);
        let brackets = if !argument && (except || self.is_word(self.peek(), "only")) {
            self.bump();
            let open = self.expect(Kind::LBracket, "a list of field names")?.span;
            loop {
                names.push(self.expect_ident("a field name")?);
                if self.peek().kind != Kind::Comma {
                    break;
                }
                self.bump();
                if self.peek().kind == Kind::RBracket {
                    break;
                }
            }
            let close = self
                .expect(Kind::RBracket, "the end of the field names")?
                .span;
            Some(open.to(close))
        } else {
            None
        };
        let span = Span::new(start.start, self.last_end);
        Ok(Forward {
            source,
            brackets,
            names,
            except,
            span,
        })
    }

    /// `when: expr` or `title: expr`.
    fn guard_or_title(&mut self) -> R<Property> {
        let key = self.bump();
        let word = self.text(key.span);
        self.expect(Kind::Colon, "\":\"")?;
        let value = self.expr()?;
        Ok(if word == "when" {
            Property::When {
                key: key.span,
                value,
            }
        } else {
            Property::Title {
                key: key.span,
                value,
            }
        })
    }

    /// A property that can stand on the line of an invocation (`LinePart`).
    fn line_part(&mut self) -> R<Property> {
        let token = self.peek();
        if token.kind != Kind::Ident {
            return Err(self.unexpected(token, "the name of a property"));
        }
        match self.text(token.span) {
            "when" | "title" => self.guard_or_title(),
            "output" => Ok(Property::Output(self.output_value(false)?)),
            "each" | "concurrency" | "maxFailures" | "sharedLimit" | "notify" | "deferHandlers"
            | "sensitive" => self.control(),
            "policy" | "outputs" | "args" | "using" => self.field_property(true),
            "forward" if self.starts_forward() => Ok(Property::Forward(self.forward(true)?)),
            word if PROPERTY_WORDS.contains(&word) => {
                Err(self.unexpected(token, "the name of an argument"))
            }
            _ => self.argument(true),
        }
    }

    /// The argument forms shared by invocations and defaults.
    fn argument(&mut self, line: bool) -> R<Property> {
        let token = self.bump();
        let name = self.ident(token);
        let place = Place::after_key(line);
        let expr = self.key_value(true, place, "\":\" after the name of an argument")?;
        let value = if line {
            match expr {
                Expr::Fields(fields) => ArgValue::Fields(*fields),
                expr => ArgValue::Expr(expr),
            }
        } else {
            self.finish_argument(expr)?
        };
        Ok(Property::Arg { name, value })
    }

    /// The token that cannot continue a block of fields that starts at
    /// hand, if any, and what it should be. Such a block starts with the end
    /// of the line, or on the line with a key and its colon (`Fields`). A
    /// key in parentheses has an error of its own (`starts_field`).
    fn not_fields(&self) -> Option<(&'a Token, &'static str)> {
        let token = self.peek();
        match token.kind {
            Kind::Newline | Kind::LParen => None,
            Kind::Ident | Kind::Str(_) | Kind::Raw(_) => Some(self.nth(1))
                .filter(|t| t.kind != Kind::Colon)
                .map(|t| (t, "\":\" after the key of a field")),
            _ => Some((token, "a block of fields")),
        }
    }

    /// Whether the tokens at hand start a field on the line: a key and a
    /// colon. A key in parentheses is followed by a colon after its closing
    /// parenthesis.
    fn starts_field(&self) -> bool {
        match self.peek().kind {
            // A dotted key does not stand in a block of fields on a line: a
            // dotted name is a member access, and its colon cannot follow
            // (language.md, section 39.4).
            Kind::Ident => self.nth(1).kind == Kind::Colon,
            Kind::Str(_) | Kind::Raw(_) => self.nth(1).kind == Kind::Colon,
            Kind::LParen => {
                let mut depth = 0usize;
                let mut n = 0;
                loop {
                    match self.nth(n).kind {
                        Kind::LParen => depth += 1,
                        Kind::RParen => {
                            depth -= 1;
                            if depth == 0 {
                                return self.nth(n + 1).kind == Kind::Colon;
                            }
                        }
                        Kind::Newline | Kind::Eof => return false,
                        _ => {}
                    }
                    n += 1;
                }
            }
            _ => false,
        }
    }

    /// Only complete entries can omit the value. In particular a
    /// bare expression after a colon or dash stays a scalar.
    fn record_entry(&mut self, place: Place) -> R<Field> {
        let token = self.peek();
        let ends_entry = if place == Place::Block {
            self.nth(1).kind == Kind::Newline
        } else {
            matches!(self.nth(1).kind, Kind::RBrace | Kind::Comma)
        };
        if ends_entry && token.kind == Kind::Ident && !VAR_WORDS.contains(&self.text(token.span)) {
            self.bump();
            let id = self.ident(token);
            return Ok(Field {
                span: id.span,
                key: Key::Name(id.clone()),
                value: Expr::Name(id),
            });
        }
        self.field(place)
    }

    /// `RecordLiteral`, or the braces of a `TypedRecord`, which take a
    /// `forward`. The span of the fields is the span of the braces.
    fn braces(&mut self, typed: bool) -> R<Fields> {
        let open = self.bump().span;
        let mut fields = Vec::new();
        let mut forward = None;
        while self.peek().kind != Kind::RBrace {
            if typed && self.starts_forward() {
                self.record_forward(&mut forward)?;
            } else {
                fields.push(self.record_entry(Place::Line)?);
            }
            if self.peek().kind != Kind::Comma {
                break;
            }
            self.bump();
        }
        let close = self.expect(Kind::RBrace, "\",\" or \"}\"")?.span;
        Ok(Fields {
            forward,
            dotted: false,
            fields,
            line: true,
            span: open.to(close),
        })
    }

    /// `Field = Key ":" Expr`, without the end of the line, with
    /// `Key = ID | STR | RAW`. Whether a string key may insert values
    /// depends on the expected type of the block, so the checker decides it.
    fn field(&mut self, place: Place) -> R<Field> {
        let token = self.peek();
        let key = match &token.kind {
            Kind::Ident => {
                self.bump();
                Key::Name(self.ident(token))
            }
            Kind::Str(_) | Kind::Raw(_) => {
                self.bump();
                Key::Str(self.string(token)?)
            }
            _ => return Err(self.unexpected(token, "a key")),
        };
        let dots = place == Place::Block && matches!(key, Key::Name(_));
        let value = self.key_value(dots, place, "\":\" after a key")?;
        Ok(Field {
            span: key.span().to(value.span()),
            key,
            value,
        })
    }

    /// Whether the end of the line at hand opens a block of elements. A
    /// annotation in a block after a key belongs to an element.
    fn starts_elements(&self) -> bool {
        self.peek().kind == Kind::Newline
            && self.nth(1).kind == Kind::Indent
            && matches!(self.nth(2).kind, Kind::Dash | Kind::At)
    }

    /// `Elements = NL IN (NoLint* DASH Element)+ OUT`. A compact record
    /// starts with a synthetic newline and indent, so both styles use the
    /// regular field parser.
    fn elements(&mut self) -> R<Elements> {
        self.enter()?;
        let colon = self.last_end;
        self.bump();
        let mut start = None;
        let items = self
            .block(colon, |p| {
                let annotations = p.annotations(Owner::Element)?;
                let dash = p.expect(Kind::Dash, "a dash before the list element")?.span;
                start.get_or_insert(dash);
                let value = p.value_expr(Place::Element)?;
                if !value.ends_line() {
                    p.expect(Kind::Newline, "the end of the element")?;
                }
                Ok(Element { annotations, value })
            })
            .unwrap_or_default();
        self.depth -= 1;
        let start = start.unwrap_or(Span::new(colon, colon));
        let span = items.last().map_or(start, |e| start.to(e.value.span()));
        Ok(Elements { items, span })
    }

    /// The value at `place`. A block is always the entire value. It is
    /// never an operand.
    fn value_expr(&mut self, place: Place) -> R<Expr> {
        match place {
            Place::Line => return self.expr(),
            Place::Fields => return Ok(Expr::Fields(Box::new(self.field_block(false)?))),
            Place::Element => {}
            Place::Block => {
                if let Some(construct) = self.typed_block()? {
                    return Ok(construct);
                }
            }
        }
        if self.starts_elements() {
            return Ok(Expr::Elements(self.elements()?));
        }
        if self.peek().kind == Kind::Newline || self.starts_field() {
            return Ok(Expr::Fields(Box::new(self.field_block(false)?)));
        }
        if matches!(self.peek().kind, Kind::Block(_)) {
            let token = self.bump();
            return Ok(Expr::Str(Box::new(self.string(token)?)));
        }
        if self.is_word(self.peek(), "match") {
            return self.match_value();
        }
        if self.is_word(self.peek(), "collect") {
            return self.collect_value();
        }
        // Every word can be a key here, so the token after a word that is
        // no value is the first that cannot continue.
        if self.peek().kind == Kind::Ident && !self.starts_expr(self.peek()) {
            self.bump();
            return Err(self.unexpected(self.peek(), "\":\" after a key"));
        }
        self.expr()
    }

    /// `TypedBlock = Type ":" (NL IN (Forward | Field)+ OUT | Elements)`.
    /// `None` and nothing read if no type and colon stand at hand. A single
    /// name and a colon are the key of a field, unless the colon ends the
    /// line (language.md, section 4.4).
    fn typed_block(&mut self) -> R<Option<Expr>> {
        if self.starts_field() && self.nth(2).kind != Kind::Newline {
            return Ok(None);
        }
        let Some(ty) = self.type_if(|p| p.peek().kind == Kind::Colon) else {
            return Ok(None);
        };
        self.bump();
        if self.peek().kind != Kind::Newline {
            return Err(
                self.unexpected(self.peek(), "the end of the line after a type and a colon")
            );
        }
        let body = if self.starts_elements() {
            Body::Elements(self.elements()?)
        } else {
            Body::Fields(self.field_block(true)?)
        };
        Ok(Some(Expr::Construct(Box::new(Construct { ty, body }))))
    }

    // ---- Expressions ----------------------------------------------------

    /// Whether `token` can start an expression.
    fn starts_expr(&self, token: &Token) -> bool {
        match &token.kind {
            Kind::Minus
            | Kind::Int
            | Kind::Float
            | Kind::Duration
            | Kind::Str(_)
            | Kind::Raw(_)
            | Kind::LParen
            | Kind::LBracket
            | Kind::LBrace
            | Kind::At => true,
            Kind::Ident => {
                let word = self.text(token.span);
                matches!(word, "true" | "false" | "null" | "not") || !VAR_WORDS.contains(&word)
            }
            _ => false,
        }
    }

    /// Counts one more level of nesting; `RCL1102` past [`MAX_DEPTH`].
    fn enter(&mut self) -> R<()> {
        if self.depth >= MAX_DEPTH {
            let token = self.peek();
            if token.kind != Kind::Error {
                let position = self.position_of(token);
                self.report(
                    Code::TooDeep,
                    position,
                    format!("more than {MAX_DEPTH} levels of nesting"),
                );
            }
            return Err(Stop);
        }
        self.depth += 1;
        Ok(())
    }

    /// An expression, with the nesting budget restored after any error.
    fn expr(&mut self) -> R<Expr> {
        let depth = self.depth;
        self.enter()?;
        let result = self.pipeline();
        self.depth = depth;
        result
    }

    fn binary(&mut self, op: BinOp, op_span: Span, left: Expr, right: Expr) -> Expr {
        Expr::Binary {
            op,
            op_span,
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    /// Reads `operand (op operand)*`, where `op` is the operator at hand
    /// if `op_at` gives one. Each operator is one level of nesting.
    fn chain(
        &mut self,
        operand: fn(&mut Self) -> R<Expr>,
        op_at: fn(&Self) -> Option<BinOp>,
    ) -> R<Expr> {
        let mut left = operand(self)?;
        let depth = self.depth;
        let result = loop {
            let Some(op) = op_at(self) else {
                break Ok(left);
            };
            if let Err(stop) = self.enter() {
                break Err(stop);
            }
            let op_span = self.bump().span;
            match operand(self) {
                Ok(right) => left = self.binary(op, op_span, left, right),
                Err(stop) => break Err(stop),
            }
        };
        self.depth = depth;
        result
    }

    /// `Or = And ("or" And)*`.
    fn or(&mut self) -> R<Expr> {
        self.chain(Self::and, |p| {
            (p.is_word(p.peek(), "or") && !p.at_line_key()).then_some(BinOp::Or)
        })
    }

    /// `And = Not ("and" Not)*`.
    fn and(&mut self) -> R<Expr> {
        self.chain(Self::not, |p| {
            (p.is_word(p.peek(), "and") && !p.at_line_key()).then_some(BinOp::And)
        })
    }

    /// `Not = "not" Not | Test`.
    fn not(&mut self) -> R<Expr> {
        if !self.is_word(self.peek(), "not") {
            return self.test();
        }
        let op = self.bump().span;
        self.enter()?;
        let operand = self.not();
        self.depth -= 1;
        Ok(Expr::Not {
            op,
            operand: Box::new(operand?),
        })
    }

    /// `Postfix | TypedRecord`. Each field or index after an atom is one
    /// level of nesting. None follows the braces of a typed record.
    fn postfix(&mut self) -> R<Expr> {
        if let Some(ty) = self.type_if(|p| p.peek().kind == Kind::LBrace) {
            let body = Body::Braces(self.nested(|p| p.braces(true))?);
            return Ok(Expr::Construct(Box::new(Construct { ty, body })));
        }
        let mut expr = self.atom()?;
        let depth = self.depth;
        let result = self.fields(&mut expr);
        self.depth = depth;
        result.map(|()| expr)
    }

    /// Read fields and indexes from left to right.
    fn fields(&mut self, expr: &mut Expr) -> R<()> {
        while matches!(self.peek().kind, Kind::Dot | Kind::LBracket) {
            self.enter()?;
            if self.peek().kind == Kind::LBracket {
                let open = self.bump().span;
                let index = self.nested(Self::expr)?;
                let close = self.expect(Kind::RBracket, "\"]\" after the index")?.span;
                let base = std::mem::replace(expr, Expr::Null(open));
                *expr = Expr::Index {
                    base: Box::new(base),
                    index: Box::new(index),
                    brackets: open.to(close),
                };
                continue;
            }
            let dot = self.bump().span;
            let name = self.expect_ident("the name of a field")?;
            let base = std::mem::replace(expr, Expr::Null(name.span));
            *expr = Expr::Field {
                base: Box::new(base),
                dot,
                name,
            };
        }
        Ok(())
    }

    /// `Atom = Literal | Call | VAR | "(" Expr ")" | "[" ExprList? "]"`.
    fn atom(&mut self) -> R<Expr> {
        let token = self.peek();
        match &token.kind {
            Kind::Int => {
                self.bump();
                Ok(Expr::Int(token.span))
            }
            Kind::Float => {
                self.bump();
                Ok(Expr::Float(token.span))
            }
            Kind::Duration => {
                self.bump();
                Ok(Expr::Duration(token.span))
            }
            Kind::Str(_) | Kind::Raw(_) => {
                self.bump();
                Ok(Expr::Str(Box::new(self.string(token)?)))
            }
            Kind::Ident => match self.text(token.span) {
                "true" | "false" => {
                    self.bump();
                    Ok(Expr::Bool(self.text(token.span) == "true", token.span))
                }
                "null" => {
                    self.bump();
                    Ok(Expr::Null(token.span))
                }
                word if VAR_WORDS.contains(&word) => Err(self.unexpected(token, "a value")),
                _ => {
                    self.bump();
                    self.name_or_call(self.ident(token))
                }
            },
            Kind::LParen => self.nested(|p| {
                let open = p.bump().span;
                let inner = p.expr()?;
                let close = p.expect(Kind::RParen, "\")\"")?.span;
                Ok(Expr::Paren {
                    inner: Box::new(inner),
                    span: open.to(close),
                })
            }),
            Kind::LBrace => Ok(Expr::Record(Box::new(self.nested(|p| p.braces(false))?))),
            Kind::LBracket => self.nested(Self::list),
            Kind::At => self.value_annotation(),
            _ => Err(self.unexpected(token, "a value")),
        }
    }

    /// `"[" (ExprList | Comprehension)? "]"`.
    fn list(&mut self) -> R<Expr> {
        let open = self.bump().span;
        let mut items = Vec::new();
        while self.peek().kind != Kind::RBracket {
            let item = self.expr()?;
            if items.is_empty() && self.is_word(self.peek(), "for") {
                return self.comprehension(open, item);
            }
            items.push(item);
            if self.peek().kind != Kind::Comma {
                break;
            }
            self.bump();
        }
        let close = self.expect(Kind::RBracket, "\",\" or \"]\"")?.span;
        Ok(Expr::List {
            items,
            span: open.to(close),
        })
    }

    /// The string literal of `token`, with its insertions parsed.
    fn string(&mut self, token: &'a Token) -> R<Str> {
        let (lit, raw, block): (&'a StrLit, bool, _) = match &token.kind {
            Kind::Str(lit) => (lit, false, None),
            Kind::Raw(lit) => (lit, true, None),
            Kind::Block(b) => (&b.literal, false, Some(Box::new(b.block.clone()))),
            _ => return Err(self.unexpected(token, "a string")),
        };
        let mut pieces = Vec::new();
        for part in &lit.parts {
            pieces.push(match part {
                StrPart::Text { text, span } => Piece::Text {
                    text: text.clone(),
                    span: *span,
                },
                StrPart::Escape { ch, span } => Piece::Escape {
                    ch: *ch,
                    span: *span,
                },
                StrPart::Name { span } => {
                    let name = Span::new(span.start + 1, span.end);
                    Piece::Name(Ident {
                        name: self.text(name).to_owned(),
                        span: name,
                    })
                }
                StrPart::Fragments {
                    tokens,
                    span,
                    indent,
                    line_feed,
                } => Piece::Fragments {
                    expr: self.insertion(tokens)?,
                    span: *span,
                    indent: indent.clone(),
                    line_feed: *line_feed,
                },
                StrPart::Expr { tokens, span } => Piece::Insert {
                    expr: self.insertion(tokens)?,
                    span: *span,
                },
            });
        }
        Ok(Str {
            pieces,
            raw,
            block,
            span: token.span,
        })
    }

    /// Parses one expression up to the closing delimiter of an insertion.
    fn insertion(&mut self, tokens: &'a [Token]) -> R<Expr> {
        let saved = (self.tokens, self.pos, self.last_end);
        self.tokens = tokens;
        self.pos = 0;
        let result = self.nested(|p| {
            let expr = p.expr()?;
            p.expect(Kind::Eof, "the end of the insertion")?;
            Ok(expr)
        });
        (self.tokens, self.pos, self.last_end) = saved;
        result
    }
}
