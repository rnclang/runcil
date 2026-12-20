//! Block strings and external template files (language.md §§10.5–8 and 22).
//! Keep the margin-free source lines for the formatter. Only the decoded
//! parts see folding, chomping and insertion parsing.

use super::{Fail, Lexer, span};
use crate::token::{Block, BlockLit, Kind, StrLit, StrPart};
use rcl_diag::{Code, Span};

#[derive(Clone, Copy)]
enum Ending {
    Strip,
    Clip,
    Keep,
    File,
}

impl Lexer<'_> {
    /// Recognize a marker only at the end of a line outside brackets.
    pub(super) fn block(&mut self, first: usize) -> bool {
        let start = self.pos;
        let formatted = self.bytes[start] == b'f';
        let mark = start + usize::from(formatted);
        let folded = match self.byte(mark) {
            Some(b'>') => true,
            Some(b'|') => false,
            _ => return false,
        };
        let (ending, end) = match self.byte(mark + 1) {
            Some(b'-') => (Ending::Strip, mark + 2),
            Some(b'+') => (Ending::Keep, mark + 2),
            _ => (Ending::Clip, mark + 1),
        };
        let mut p = end;
        while self.byte(p) == Some(b' ') {
            p += 1;
        }
        let comment = match self.byte(p) {
            Some(b'#') => Some(span(p, self.eol(p))),
            None | Some(b'\n' | b'\r') => None,
            _ => return false,
        };
        let header_end = comment.map_or(p, |c| c.end as usize);
        let mut key = *self.indents.last().unwrap_or(&0);
        if let [dash, name, ..] = &self.tokens[first..]
            && dash.kind == Kind::Minus
        {
            key += (name.span.start - dash.span.start) as usize;
        }
        self.pos = header_end;
        self.line_break();
        let lines = self.content(key + 4, ending);
        self.pos = lines.last().map_or(header_end, |line| line.end as usize);
        let kind = match self.decode(&lines, formatted, folded, ending) {
            Some(literal) => Kind::Block(Box::new(BlockLit {
                block: Block {
                    marker: span(start, end),
                    comment,
                    lines,
                },
                literal,
            })),
            None => Kind::Error,
        };
        self.push(kind, start, self.pos);
        if let Some(comment) = comment {
            let after = self.pos;
            self.pos = comment.start as usize;
            self.comment(false);
            self.pos = after;
        }
        true
    }

    /// The file is one formatted literal without a marker, margin or chomping.
    pub(super) fn template(&mut self) {
        if self.bytes.starts_with(b"\xef\xbb\xbf") {
            self.report(
                Code::InvalidCharacter,
                0,
                "a template file starts with a byte order mark",
            );
        }
        let lines = self.content(0, Ending::File);
        let kind = match self.decode(&lines, true, false, Ending::File) {
            Some(literal) => Kind::Str(Box::new(literal)),
            None => Kind::Error,
        };
        self.push(kind, 0, self.end);
        if self.invalid {
            self.invalid_text();
        }
        self.push(Kind::Eof, self.bytes.len(), self.bytes.len());
    }

    /// Stop before the first nonblank line outside the margin. With a
    /// clipped or stripped ending, trailing empty lines belong to the source.
    fn content(&mut self, margin: usize, ending: Ending) -> Vec<Span> {
        let mut lines = Vec::new();
        let mut through = 0;
        while self.pos < self.end {
            let start = self.pos;
            let end = self.eol(start);
            let line = &self.bytes[start..end];
            let spaces = line.iter().take_while(|&&b| b == b' ').count();
            if spaces < margin && !line[spaces..].iter().all(|&b| matches!(b, b' ' | b'\t')) {
                if through == 0 && spaces > margin - 4 {
                    self.report(
                        Code::InvalidBlockLiteral,
                        start,
                        "the first line of text needs four spaces beyond its key",
                    );
                }
                break;
            }
            let from = (start + margin).min(end);
            lines.push(span(from, end));
            if from < end {
                through = lines.len();
            }
            self.pos = end;
            self.line_break();
        }
        if matches!(ending, Ending::Clip | Ending::Strip) {
            lines.truncate(through);
        }
        lines
    }

    fn line_text(&self, line: Span) -> &str {
        &self.source.text()[line.start as usize..line.end as usize]
    }

    fn ordinary(&self, line: Span, formatted: bool) -> bool {
        let text = self.line_text(line);
        !text.is_empty() && !text.starts_with([' ', '\t']) && !(formatted && text.starts_with("$["))
    }

    /// An adjacent pair of ordinary lines uses a space. For a paragraph
    /// break the empty lines supply the line feeds themselves.
    fn separator(
        &self,
        rest: &[Span],
        formatted: bool,
        folded: bool,
        ending: Ending,
    ) -> Option<char> {
        let line = rest[0];
        if rest.len() == 1 {
            return match ending {
                Ending::Strip => None,
                Ending::File if line.end as usize == self.end => None,
                _ => Some('\n'),
            };
        }
        if folded
            && self.ordinary(line, formatted)
            && let Some(next) = rest[1..].iter().find(|s| s.start != s.end)
            && self.ordinary(*next, formatted)
        {
            return (rest[1].start != rest[1].end).then_some(' ');
        }
        Some('\n')
    }

    fn decode(
        &mut self,
        lines: &[Span],
        formatted: bool,
        folded: bool,
        ending: Ending,
    ) -> Option<StrLit> {
        let mut parts = Vec::new();
        for (i, &line) in lines.iter().enumerate() {
            let sep = self.separator(&lines[i..], formatted, folded, ending);
            if formatted {
                match self.formatted_line(line, sep.is_some(), &mut parts) {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(Fail::At {
                        code,
                        offset,
                        message,
                        ..
                    }) => {
                        self.report(code, offset, message);
                        return None;
                    }
                    Err(Fail::Stop) => return None,
                    Err(Fail::Unclosed) => unreachable!("an unclosed insertion has a position"),
                }
            } else {
                self.copy_text(&mut parts, line.start as usize, line.end as usize);
            }
            if let Some(ch) = sep {
                let p = line.end as usize;
                let width = match self.byte(p) {
                    Some(b'\r') => 2,
                    Some(b'\n') => 1,
                    _ => 0,
                };
                parts.push(StrPart::Escape {
                    ch,
                    span: span(p, p + width),
                });
            }
        }
        Some(StrLit { parts })
    }

    fn copy_text(&self, parts: &mut Vec<StrPart>, start: usize, end: usize) {
        if start < end {
            let range = span(start, end);
            parts.push(StrPart::Text {
                text: self.line_text(range).to_owned(),
                span: range,
            });
        }
    }

    /// Return true for a line of fragments, which owns its line feed.
    fn formatted_line(
        &mut self,
        line: Span,
        line_feed: bool,
        parts: &mut Vec<StrPart>,
    ) -> Result<bool, Fail> {
        let start = line.start as usize;
        let end = line.end as usize;
        let mut from = start;
        while let Some(dollar) = self.bytes[from..end].iter().position(|&b| b == b'$') {
            let at = from + dollar;
            let closed = |error| match error {
                Fail::Unclosed => invalid(at, "the insertion is not closed on its line"),
                other => other,
            };
            if self.byte(at + 1) == Some(b'[') {
                if !self.bytes[start..at].iter().all(|&b| b == b' ') {
                    return Err(invalid(at, "only spaces can precede a fragment insertion"));
                }
                let (tokens, next) = self.insertion(at).map_err(closed)?;
                if let Some(offset) = self.bytes[next..end].iter().position(|&b| b != b' ') {
                    return Err(invalid(
                        next + offset,
                        "only spaces can follow a fragment insertion",
                    ));
                }
                parts.push(StrPart::Fragments {
                    tokens,
                    span: span(at, next),
                    indent: self.source.text()[start..at].to_owned(),
                    line_feed,
                });
                return Ok(true);
            }
            self.copy_text(parts, from, at);
            let (part, next) = self.scalar(at).map_err(closed)?;
            parts.push(part);
            from = next;
        }
        self.copy_text(parts, from, end);
        Ok(false)
    }
}

fn invalid(offset: usize, message: &str) -> Fail {
    Fail::At {
        code: Code::InvalidInsertion,
        offset,
        message: message.to_owned(),
        resume: offset + 1,
    }
}
