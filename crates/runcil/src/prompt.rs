//! A question on the terminal whose answer does not show.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;

use crate::remote::signals::{self, Held};

/// The terminal as it was. Dropping this restores it.
struct Restore<'a>(&'a File, libc::termios);

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        // SAFETY: the file is open, and tcgetattr filled the structure.
        unsafe { libc::tcsetattr(self.0.as_raw_fd(), libc::TCSAFLUSH, &raw const self.1) };
    }
}

/// Waits until the terminal has a key, or for a moment. Gives whether it has
/// one. poll(2) of macOS does not know terminals, so this is select(2).
fn typed(tty: &File) -> bool {
    let fd = tty.as_raw_fd();
    if usize::try_from(fd).is_ok_and(|fd| fd >= libc::FD_SETSIZE) {
        return true;
    }
    let mut wait = libc::timeval {
        tv_sec: 0,
        tv_usec: 200_000,
    };
    // SAFETY: zeros are an empty set, `fd` is open and below FD_SETSIZE, and
    // select(2) writes only into the set and the time.
    unsafe {
        let mut set: libc::fd_set = std::mem::zeroed();
        libc::FD_SET(fd, &raw mut set);
        let none = std::ptr::null_mut();
        libc::select(fd + 1, &raw mut set, none, none, &raw mut wait) > 0
    }
}

/// Asks `question` on the terminal of this process and gives the line that was
/// typed, without its end. `None` without a terminal. Ctrl+C and the signals
/// that end a process do so as everywhere, with the terminal as it was.
pub fn ask(question: &str) -> io::Result<Option<Vec<u8>>> {
    let tty = OpenOptions::new().read(true).write(true).open("/dev/tty");
    let Ok(tty) = tty else { return Ok(None) };
    // SAFETY: zeros are a valid termios, and tcgetattr writes only into it.
    let mut modes: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: as above, with an open file.
    if unsafe { libc::tcgetattr(tty.as_raw_fd(), &raw mut modes) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let held = Held::new();
    let restore = Restore(&tty, modes);
    // The keys come one by one. Otherwise a signal could end this process
    // while the terminal shows nothing.
    modes.c_lflag &= !(libc::ECHO | libc::ICANON | libc::ISIG);
    // SAFETY: the file is open, and the structure came from tcgetattr.
    if unsafe { libc::tcsetattr(tty.as_raw_fd(), libc::TCSAFLUSH, &raw const modes) } == -1 {
        return Err(io::Error::last_os_error());
    }
    write!(&tty, "{question}: ")?;
    let mut line = Vec::new();
    let end = loop {
        if signals::came() {
            break Err(io::ErrorKind::Interrupted.into());
        }
        if !typed(&tty) {
            continue;
        }
        let mut key = [0];
        match (&tty).read(&mut key) {
            Ok(0) => break Err(io::ErrorKind::UnexpectedEof.into()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => break Err(e),
            Ok(_) => {}
        }
        match key[0] {
            b'\n' | b'\r' => break Ok(false),
            3 => break Ok(true),
            4 if line.is_empty() => break Err(io::ErrorKind::UnexpectedEof.into()),
            21 => line.clear(),
            8 | 127 => {
                // The bytes of one sign.
                while line.pop().is_some_and(|b| b & 0xc0 == 0x80) {}
            }
            b => line.push(b),
        }
    };
    let _ = writeln!(&tty);
    drop(restore);
    drop(held);
    if end? {
        // SAFETY: raise(3) sends the signal to this process.
        unsafe { libc::raise(libc::SIGINT) };
    }
    Ok(Some(line))
}
