//! The signals that end this tool while a run goes on elsewhere. They end the
//! tool, and not the run (tool.md, section "What the tool shows").

use std::io::{self, Write};
use std::sync::atomic::{AtomicI32, Ordering};

/// The last signal that came, or 0.
static CAME: AtomicI32 = AtomicI32::new(0);

extern "C" fn note(signal: libc::c_int) {
    CAME.store(signal, Ordering::Relaxed);
}

const SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

/// From here on `SIGINT`, `SIGTERM` and `SIGHUP` are only noted. One that the
/// caller of this tool ignores stays ignored.
pub fn hold() {
    for signal in SIGNALS {
        let _ = replace(signal);
    }
}

/// The tool ends now. The next signal ends it also if nobody reads its last
/// words.
pub fn release() {
    for signal in SIGNALS {
        // SAFETY: both structures are valid, and zeros are the default of a
        // signal.
        unsafe {
            let mut now: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, std::ptr::null(), &raw mut now);
            if now.sa_sigaction != libc::SIG_IGN {
                let default: libc::sigaction = std::mem::zeroed();
                libc::sigaction(signal, &raw const default, std::ptr::null_mut());
            }
        }
    }
}

/// Notes a signal in the place of what it did, which is the result.
fn replace(signal: libc::c_int) -> Option<libc::sigaction> {
    // SAFETY: the handler only stores into an atomic. Both structures are
    // valid, and zeros are a valid sigaction.
    unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(signal, std::ptr::null(), &raw mut old);
        if old.sa_sigaction == libc::SIG_IGN {
            return None;
        }
        let mut new: libc::sigaction = std::mem::zeroed();
        new.sa_sigaction = note as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::sigemptyset(&raw mut new.sa_mask);
        libc::sigaction(signal, &raw const new, std::ptr::null_mut());
        Some(old)
    }
}

/// Holds the signals until it is dropped. Then they do again what they did
/// before, and one that came does it.
pub struct Held([Option<libc::sigaction>; 3]);

impl Held {
    pub fn new() -> Held {
        Held(SIGNALS.map(replace))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        for (signal, old) in SIGNALS.into_iter().zip(&self.0) {
            if let Some(old) = old {
                // SAFETY: `old` is what sigaction(2) gave for this signal.
                unsafe { libc::sigaction(signal, old, std::ptr::null_mut()) };
            }
        }
        let came = CAME.swap(0, Ordering::Relaxed);
        if came != 0 {
            // SAFETY: raise(3) sends the signal to this thread.
            unsafe { libc::raise(came) };
        }
    }
}

/// Whether one of them came.
pub fn came() -> bool {
    CAME.load(Ordering::Relaxed) != 0
}

/// A writer that a signal ends while nobody reads. `write_all` would begin
/// again after each one.
pub struct Ends<W>(pub W);

impl<W: Write> Write for Ends<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.0.write(bytes).map_err(ended)? {
            // The signal came when a part was written.
            count if count < bytes.len() && came() => Err(ended(io::ErrorKind::Interrupted.into())),
            count => Ok(count),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush().map_err(ended)
    }
}

fn ended(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::Interrupted if came() => io::Error::other("a signal came"),
        _ => error,
    }
}
