//! What `runcil` prints.
//!
//! A reader that ended, as in `runcil version | head -1`, is no error: the
//! command does its work and keeps its status. A terminal gets no escape
//! sequence that comes from a source, from the name of a file or from a
//! tool.

use std::io::{self, ErrorKind, IsTerminal, Write};

use rcl_diag::visible;

/// Writes `text` to standard output. A file and a pipe get it as it is.
pub fn print(text: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let result = if out.is_terminal() {
        out.write_all(visible(text).as_bytes())
    } else {
        out.write_all(text.as_bytes())
    };
    match result.and_then(|()| out.flush()) {
        Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(()),
        other => other.map_err(|e| io::Error::new(e.kind(), format!("standard output: {e}"))),
    }
}

/// Replaces the line of the terminal at standard error with `text`, without
/// a line feed. An empty text removes the line.
pub fn progress(text: &str) {
    let mut err = io::stderr().lock();
    let _ = write!(err, "\r\x1b[2K{}", visible(text)).and_then(|()| err.flush());
}

/// Writes the message `text` and a line feed to standard error. There is no
/// place to report an error of standard error.
pub fn message(text: &str) {
    let _ = writeln!(io::stderr().lock(), "{}", visible(text));
}
