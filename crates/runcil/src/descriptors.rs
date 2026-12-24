//! The descriptors 0, 1 and 2 as the caller of `runcil` gave them.
//!
//! The start code of a Rust program opens `/dev/null` for each of them that
//! is closed. The program of `run` replaces this process and gets its
//! descriptors, so it would take `/dev/null` for something that the caller
//! gave: the secret of `--secret-fd=token=0` would be empty, and not an error
//! (#524). A function that runs before the start code notes the closed ones.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the descriptors 0, 1 and 2 were closed at the start.
static CLOSED: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];

/// The system calls the functions of this section before `main`.
#[used]
#[cfg_attr(
    target_vendor = "apple",
    unsafe(link_section = "__DATA,__mod_init_func,mod_init_funcs")
)]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = ".init_array"))]
static NOTE: extern "C" fn() = note;

extern "C" fn note() {
    for (fd, closed) in (0..).zip(&CLOSED) {
        // SAFETY: fcntl(2) with F_GETFD only asks whether the descriptor is
        // open.
        let open = unsafe { libc::fcntl(fd, libc::F_GETFD) } != -1;
        closed.store(!open, Ordering::Relaxed);
    }
}

/// Closes those that were closed at the start. Call it right before another
/// program replaces this process: the next file that this process opens would
/// get the free number.
pub fn restore() {
    for (fd, closed) in (0..).zip(&CLOSED) {
        if closed.load(Ordering::Relaxed) {
            // SAFETY: the start code opened the descriptor, and nothing owns
            // it.
            unsafe { libc::close(fd) };
        }
    }
}

/// Lets the program that `command` starts have `file`, under the number that it
/// has here. No other program that this process starts gets it.
pub fn inherit(command: &mut Command, file: &File) {
    let fd = file.as_raw_fd();
    let keep = move || {
        // SAFETY: fcntl(2) changes the flags of a descriptor, and a signal
        // handler can call it.
        match unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    };
    // SAFETY: `keep` allocates nothing and takes no lock.
    unsafe { command.pre_exec(keep) };
}
