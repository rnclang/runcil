//! Where the report of a remote run goes: standard error of this tool.

use super::signals::Ends;
use std::io::{self, IsTerminal, Write};

/// Writes the bytes of a report. The program writes for a terminal if this
/// tool has one. A report for a terminal that goes elsewhere, as with
/// `attach` in a pipe, loses its escape sequences and the lines that it takes
/// back.
pub struct Screen<W> {
    out: W,
    terminal: bool,
    /// The line that has no end yet, if there is no terminal.
    line: Vec<u8>,
    /// Whether the last byte that was written ends a line.
    whole: bool,
    /// Whether the report is a stream of events. Nothing else goes between
    /// them.
    events: Option<bool>,
}

impl Screen<Ends<io::Stderr>> {
    /// The standard error of this process.
    pub fn stderr() -> Screen<Ends<io::Stderr>> {
        let terminal = io::stderr().is_terminal();
        Screen::new(Ends(io::stderr()), terminal)
    }
}

impl<W: Write> Screen<W> {
    fn new(out: W, terminal: bool) -> Screen<W> {
        Screen {
            out,
            terminal,
            line: Vec::new(),
            whole: true,
            events: None,
        }
    }

    /// Whether the report is a stream of events, if the command line says it.
    /// Without this call its first byte decides.
    pub fn says_nothing(&mut self, events: bool) {
        self.events = Some(events);
    }

    /// The next bytes of the report. There is no place to report an error of
    /// standard error.
    pub fn report(&mut self, bytes: &[u8]) {
        let Some(last) = bytes.last() else { return };
        self.events.get_or_insert(bytes[0] == b'{');
        if self.terminal {
            self.whole = *last == b'\n';
            let _ = self.out.write_all(bytes);
        } else {
            for piece in bytes.split_inclusive(|b| *b == b'\n') {
                self.line.extend_from_slice(piece);
                if piece.ends_with(b"\n") {
                    let _ = self.out.write_all(&plain(&self.line));
                    self.line.clear();
                }
            }
        }
        let _ = self.out.flush();
    }

    /// A line of the tool between those of the report.
    pub fn say(&mut self, text: &str) {
        if self.events == Some(true) {
            return;
        }
        if !self.whole {
            let _ = self.out.write_all(b"\n");
        }
        self.whole = true;
        let _ = writeln!(self.out, "runcil: {}", rcl_diag::visible(text));
    }

    /// The report is complete.
    pub fn end(&mut self) {
        let _ = self.out.write_all(&plain(&self.line));
        self.line.clear();
        if !self.whole {
            let _ = self.out.write_all(b"\n");
        }
        self.whole = true;
        let _ = self.out.flush();
    }
}

/// `line` as it stands in the end: without what the program took back, and
/// without escape sequences.
fn plain(line: &[u8]) -> Vec<u8> {
    const BACK: &[u8] = b"\r\x1b[2K";
    let start = line
        .windows(BACK.len())
        .rposition(|w| w == BACK)
        .map_or(0, |at| at + BACK.len());
    let mut out = Vec::with_capacity(line.len());
    let mut rest = line[start..].iter();
    while let Some(b) = rest.next() {
        if *b != 0x1b {
            out.push(*b);
        } else if rest.next() == Some(&b'[') {
            // The last byte of a sequence is a letter or one of a few signs.
            rest.by_ref().find(|b| (0x40..=0x7e).contains(*b));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(terminal: bool, pieces: &[&str], say: Option<&str>) -> String {
        let mut screen = Screen::new(Vec::new(), terminal);
        for piece in pieces {
            screen.report(piece.as_bytes());
        }
        if let Some(text) = say {
            screen.say(text);
        }
        screen.end();
        String::from_utf8(screen.out).unwrap()
    }

    #[test]
    fn a_report_for_a_terminal_becomes_lines() {
        let report = "running  a\r\x1b[2K\x1b[32mok\x1b[0m       a\nrunning  b";
        assert_eq!(shown(false, &[report], None), "ok       a\nrunning  b");
        for at in 0..report.len() {
            let pieces = [&report[..at], &report[at..]];
            assert_eq!(shown(false, &pieces, None), "ok       a\nrunning  b");
        }
        assert_eq!(shown(true, &[report], None), format!("{report}\n"));
    }

    #[test]
    fn a_line_of_the_tool_stands_alone() {
        assert_eq!(
            shown(true, &["running  a"], Some("lost")),
            "running  a\nruncil: lost\n"
        );
        assert_eq!(shown(true, &["ok  a\n"], Some("x")), "ok  a\nruncil: x\n");
        let events = "{\"event\":\"end\"}\n";
        assert_eq!(shown(false, &[events], Some("lost")), events);
    }
}
