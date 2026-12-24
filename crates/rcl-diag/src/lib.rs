//! Codes, positions, spans and the rendering of diagnostics.
//!
//! The table of codes is generated from `rnclang/spec/diagnostics.yaml` of the
//! pinned specification. Positions follow `values.md`, section 17: a line and
//! a column, both starting at 1, where every code point counts as one column,
//! and the name of the file from the root of the project.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

include!(concat!(env!("OUT_DIR"), "/codes.rs"));

impl Code {
    /// The number of the code: 1001 for `RCL1001`.
    pub const fn number(self) -> u16 {
        self as u16
    }
}

impl fmt::Display for Code {
    /// Writes the code as `RCL1001`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RCL{}", self.number())
    }
}

/// The error of parsing a text that is not a code of `diagnostics.yaml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCode(pub String);

impl fmt::Display for UnknownCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a code of diagnostics.yaml", self.0)
    }
}

impl std::error::Error for UnknownCode {}

impl FromStr for Code {
    type Err = UnknownCode;

    /// Parses `RCL1001`.
    fn from_str(s: &str) -> Result<Code, UnknownCode> {
        s.strip_prefix("RCL")
            .filter(|n| n.len() == 4 && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse().ok())
            .and_then(Code::from_number)
            .ok_or_else(|| UnknownCode(s.to_owned()))
    }
}

/// A range of bytes in one source file, from `start` up to `end`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    /// The offset of the first byte.
    pub start: u32,
    /// The offset after the last byte.
    pub end: u32,
}

impl Span {
    /// The span from `start` up to `end`.
    pub const fn new(start: u32, end: u32) -> Span {
        Span { start, end }
    }

    /// The span that covers both spans and what is between them.
    pub fn to(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

/// A source file: its name from the root of the project and its text.
#[derive(Debug, Clone)]
pub struct Source {
    name: Arc<str>,
    text: Arc<str>,
    /// The offset of the first byte of every line.
    lines: Vec<u32>,
}

impl Source {
    /// A source with the name `name` and the text `text`.
    ///
    /// # Panics
    ///
    /// If the text has 4 GiB or more: offsets are 32-bit numbers. A project
    /// limits its files to much less.
    pub fn new(name: impl Into<Arc<str>>, text: impl Into<Arc<str>>) -> Source {
        let text = text.into();
        assert!(
            u32::try_from(text.len()).is_ok(),
            "a source has less than 4 GiB"
        );
        let mut lines = vec![0];
        lines.extend(
            text.bytes()
                .enumerate()
                .filter(|(_, b)| *b == b'\n')
                .map(|(i, _)| i as u32 + 1),
        );
        Source {
            name: name.into(),
            text,
            lines,
        }
    }

    /// The name of the file, from the root of the project.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether a position with the name `file` is in this source. Two sources
    /// can have the same name: a project can have a file with the path of a
    /// module of `std/`. The positions of a source share its name.
    pub fn holds(&self, file: &Arc<str>) -> bool {
        Arc::ptr_eq(&self.name, file)
    }

    /// The text of the file.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The position of the byte at `offset`. An offset past the end is the
    /// end of the text.
    pub fn position(&self, offset: u32) -> Position {
        let offset = offset.min(self.text.len() as u32);
        let line = self.lines.partition_point(|&start| start <= offset) - 1;
        let start = self.lines[line] as usize;
        // Every byte that does not continue a code point starts one.
        let column = self.text.as_bytes()[start..offset as usize]
            .iter()
            .filter(|&&b| b & 0xC0 != 0x80)
            .count();
        Position {
            file: self.name.clone(),
            line: line as u32 + 1,
            column: column as u32 + 1,
            offset,
        }
    }

    /// The position of the first column of line `line`, counted from 1. A line
    /// past the end is the last one.
    pub fn line_start(&self, line: u32) -> Position {
        let index = (line.max(1) as usize).min(self.lines.len()) - 1;
        self.position(self.lines[index])
    }

    /// The text of line `line`, counted from 1, without its end: the line
    /// feed and a carriage return before it. A line that does not exist is
    /// empty.
    pub fn line(&self, line: u32) -> &str {
        let Some(&start) = (line as usize)
            .checked_sub(1)
            .and_then(|i| self.lines.get(i))
        else {
            return "";
        };
        let rest = &self.text[start as usize..];
        let end = rest.find('\n').unwrap_or(rest.len());
        let text = &rest[..end];
        text.strip_suffix('\r').unwrap_or(text)
    }
}

/// A position in a source file (`values.md`, section 17).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Position {
    /// The name of the file, from the root of the project.
    pub file: Arc<str>,
    /// The line, counted from 1.
    pub line: u32,
    /// The column, counted from 1 in code points.
    pub column: u32,
    /// The offset in bytes from the start of the file. It is not compared
    /// between implementations.
    pub offset: u32,
}

impl fmt::Display for Position {
    /// Writes `file:line:column`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

/// A second place that a diagnostic points at, such as the first
/// declaration of a name that is declared twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// The place.
    pub position: Position,
    /// What is there.
    pub message: String,
}

/// A problem in a source.
///
/// The code and the position are part of the language. The message is not:
/// it can be worded freely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// The code.
    pub code: Code,
    /// The position that `diagnostics.yaml` gives for the code.
    pub position: Position,
    /// The message for a person.
    pub message: String,
    /// An optional second position.
    pub second: Option<Note>,
}

impl Diagnostic {
    /// A diagnostic without a second position.
    pub fn new(code: Code, position: Position, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            code,
            position,
            message: message.into(),
            second: None,
        }
    }

    /// The same diagnostic with a second position.
    pub fn with_second(mut self, position: Position, message: impl Into<String>) -> Diagnostic {
        self.second = Some(Note {
            position,
            message: message.into(),
        });
        self
    }

    /// The diagnostic for a person: the position, the code and the message,
    /// then the line of the source with a mark under the column. The second
    /// position follows in the same form. `sources` are the files that the
    /// positions can name; a position in another file is shown without its
    /// line. Conversion errors omit both excerpts to avoid printing input
    /// that failed to convert. With `color`, add terminal escape sequences.
    /// Those of the source are made [`visible`].
    pub fn render(&self, sources: &[Source], color: bool) -> String {
        self.render_as(Severity::Error, sources, color)
    }

    /// [`Diagnostic::render`] with the word of `severity` before the code.
    pub fn render_as(&self, severity: Severity, sources: &[Source], color: bool) -> String {
        let style = Style::new(color);
        let (word, tint) = match severity {
            Severity::Error => ("error", style.red),
            Severity::Advice => ("advice", style.yellow),
        };
        let mut out = String::new();
        out.push_str(&format!(
            "{}{}:{} {tint}{word} {}{}: {}\n",
            style.bold,
            one_line(&self.position.to_string()),
            style.reset,
            self.code,
            style.reset,
            one_line(&self.message)
        ));
        let sources = if self.code == Code::ConversionFailed {
            &[][..]
        } else {
            sources
        };
        excerpt(&mut out, &self.position, sources, &style);
        if let Some(note) = &self.second {
            out.push_str(&format!(
                "{}{}:{} {}note{}: {}\n",
                style.bold,
                one_line(&note.position.to_string()),
                style.reset,
                style.blue,
                style.reset,
                one_line(&note.message)
            ));
            excerpt(&mut out, &note.position, sources, &style);
        }
        out
    }
}

impl fmt::Display for Diagnostic {
    /// Writes `file:line:column: error CODE: message`, on one line.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: error {}: {}",
            self.position, self.code, self.message
        )
    }
}

/// How a diagnostic is reported: as an error, or as the advice of a lint
/// rule (language.md, section 40.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// An error, or the advice of a rule at the level `error`.
    Error,
    /// The advice of a rule.
    Advice,
}

/// Sorts diagnostics as `values.md`, section 17, orders them: by the name of
/// the file, then by the position, then by the code.
pub fn sort(diagnostics: &mut [Diagnostic]) {
    diagnostics.sort_by(|a, b| {
        let key = |d: &Diagnostic| (d.position.file.clone(), d.position.offset, d.code);
        key(a).cmp(&key(b))
    });
}

/// `text` for a person: a control character is shown as its escape, such as
/// `\u{1b}`, so that it does nothing to a terminal. So is a character that
/// changes the direction of a text, because it shows a line in another order
/// than the one that `runcil` reads. Line feeds and tabs stay.
pub fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' | '\t' => out.push(c),
            '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => out.extend(c.escape_unicode()),
            c if c.is_control() => out.extend(c.escape_default()),
            c => out.push(c),
        }
    }
    out
}

/// [`visible`] on one line.
pub fn one_line(text: &str) -> String {
    visible(text).replace('\n', "\\n").replace('\t', "\\t")
}

/// Escape sequences of a terminal, or empty texts.
struct Style {
    bold: &'static str,
    red: &'static str,
    yellow: &'static str,
    blue: &'static str,
    reset: &'static str,
}

impl Style {
    fn new(color: bool) -> Style {
        if color {
            Style {
                bold: "\x1b[1m",
                red: "\x1b[1;31m",
                yellow: "\x1b[1;33m",
                blue: "\x1b[1;34m",
                reset: "\x1b[0m",
            }
        } else {
            Style {
                bold: "",
                red: "",
                yellow: "",
                blue: "",
                reset: "",
            }
        }
    }
}

/// Writes the line of `position` and a mark under its column, if one of
/// `sources` is its file.
fn excerpt(out: &mut String, position: &Position, sources: &[Source], style: &Style) {
    let holds = |s: &&Source| s.holds(&position.file);
    let named = |s: &&Source| *s.name == *position.file;
    let Some(source) = sources
        .iter()
        .find(holds)
        .or_else(|| sources.iter().find(named))
    else {
        return;
    };
    let line = source.line(position.line);
    let text = visible(line);
    let number = position.line.to_string();
    let pad = " ".repeat(number.len());
    // The mark keeps the tabs of the line before it, so that it stands under
    // the column in a terminal.
    let before: String = line.chars().take(position.column as usize - 1).collect();
    let before: String = visible(&before)
        .chars()
        .map(|c| if c == '\t' { '\t' } else { ' ' })
        .collect();
    out.push_str(&format!("{}{number} |{} {text}\n", style.blue, style.reset));
    out.push_str(&format!(
        "{}{pad} |{} {before}{}^{}\n",
        style.blue, style.reset, style.red, style.reset
    ));
}
