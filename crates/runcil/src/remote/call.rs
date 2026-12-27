//! One call to a remote machine: the program `ssh`, whose shell runs a
//! script and answers in lines. On the machine of the tool, the shell runs it
//! without `ssh`.

use std::ffi::OsStr;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::signals;
use crate::Failure;

/// The part of `ssh` that a call waits for before it looks at the signals
/// again.
const SLICE: Duration = Duration::from_millis(500);

/// The longest line of an answer. The rest of a machine that says something
/// else is not kept.
const LONGEST: usize = 64 << 10;

/// Why a call has no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Broken {
    /// The connection failed or was lost, with what `ssh` said about it.
    Lost(String),
    /// A signal asks this tool to end.
    Signal,
}

/// The machine of a run, as the command line names it.
pub struct Host {
    pub name: String,
}

impl Host {
    /// The machine of the destination `name` of `ssh`, or this one.
    pub fn new(name: &str) -> Result<Host, Failure> {
        if name.is_empty() || name.starts_with('-') {
            return Err(Failure::Usage(format!("{name:?} names no machine")));
        }
        Ok(Host {
            name: name.to_owned(),
        })
    }

    /// Whether it is the machine of the tool.
    pub fn local(&self) -> bool {
        self.name == "local"
    }

    /// The place of a run in a sentence.
    pub fn at(&self) -> String {
        match self.local() {
            true => "here".to_owned(),
            false => format!("at {}", self.name),
        }
    }

    /// The program that takes a script, without its arguments, and what it
    /// runs. `hidden` are variables that a process of this machine does not
    /// get. `ssh` passes none of them on.
    fn command(&self, words: &str, large: bool, hidden: &[OsString]) -> Command {
        if self.local() {
            let mut command = crate::vault::scenario_command("sh");
            command.args(["-c", words]);
            for name in hidden {
                command.env_remove(name);
            }
            // The run and the shell that waits for it are in a session of
            // their own: no signal of this terminal reaches them.
            // SAFETY: setsid(2) is safe between fork and exec, and the child
            // leads no group of processes yet.
            unsafe {
                command.pre_exec(|| match libc::setsid() {
                    -1 => Err(io::Error::last_os_error()),
                    _ => Ok(()),
                });
            }
            return command;
        }
        let mut command = crate::vault::scenario_command("ssh");
        for option in [
            // A connection that is shared does not notice its loss.
            "ControlPath=none",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
            "ConnectTimeout=10",
        ] {
            command.args(["-o", option]);
        }
        if large {
            command.arg("-C");
        }
        let remote = format!("sh -c {}", quote(words));
        command.args(["-T", "--", &self.name, &remote]);
        command
    }

    /// Starts a call that runs `script`. `large` is for a call that sends a
    /// program, and `hidden` names variables that hold secrets. The error is a
    /// text for a person.
    pub fn call(&self, script: &str, large: bool, hidden: &[OsString]) -> Result<Call, String> {
        let mark = mark();
        let script = format!("rr_mark={mark}\n{script}");
        // The shell must not read what comes behind the script. So it gets the
        // script from a program that stops at the right byte.
        let size = script.len();
        let words = format!("eval \"$(dd bs=1 count={size} 2>/dev/null)\"");
        let program = if self.local() { "sh" } else { "ssh" };
        let mut child = self
            .command(&words, large, hidden)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("the program {program} did not start: {e}"))?;
        let mut said = child.stderr.take().expect("the errors are a pipe");
        let said = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = said.read_to_end(&mut text);
            String::from_utf8_lossy(&text).into_owned()
        });
        let mut input = child.stdin.take();
        if let Some(input) = &mut input {
            // A connection that failed shows in the answer.
            let _ = write(input, script.as_bytes());
        }
        Ok(Call {
            output: child.stdout.take().expect("the output is a pipe"),
            child,
            input,
            said: Some(said),
            program,
            mark,
            marked: false,
            buffer: Vec::new(),
        })
    }
}

/// A call that runs.
pub struct Call {
    child: Child,
    input: Option<ChildStdin>,
    output: ChildStdout,
    said: Option<JoinHandle<String>>,
    /// Its name.
    program: &'static str,
    mark: String,
    /// Whether the mark came: what follows is from the script.
    marked: bool,
    /// What was read and not used yet.
    buffer: Vec<u8>,
}

impl Call {
    /// The input of the script. A write fails if the connection is gone or a
    /// signal came, and the next answer says why.
    pub fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        match &mut self.input {
            Some(input) => write(input, bytes),
            None => Ok(()),
        }
    }

    /// Ends the input of the script.
    pub fn finish(&mut self) {
        self.input = None;
    }

    /// Waits for more output. The end of the output is the loss of the call.
    fn more(&mut self) -> Result<(), Broken> {
        loop {
            if signals::came() {
                return Err(Broken::Signal);
            }
            if !ready(self.output.as_raw_fd(), libc::POLLIN) {
                continue;
            }
            let mut piece = [0; 16 << 10];
            match self.output.read(&mut piece) {
                Ok(0) => return Err(self.lost()),
                Ok(n) => {
                    self.buffer.extend_from_slice(&piece[..n]);
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Err(self.lost()),
            }
        }
    }

    /// The reason of a call that ended without an answer.
    fn lost(&mut self) -> Broken {
        if signals::came() {
            return Broken::Signal;
        }
        self.input = None;
        let _ = self.child.kill();
        let status = self.child.wait();
        // A program that ssh started, such as one of ProxyCommand, can keep
        // the pipe open. What it says is not waited for then.
        let said = self.said.take().filter(|said| {
            let start = std::time::Instant::now();
            while !said.is_finished() && start.elapsed() < Duration::from_secs(1) {
                std::thread::sleep(Duration::from_millis(5));
            }
            said.is_finished()
        });
        let said = said.and_then(|said| said.join().ok()).unwrap_or_default();
        let said = said.trim();
        Broken::Lost(match (said.is_empty(), status) {
            (false, _) => said.replace('\r', ""),
            (true, Ok(status)) => format!("{} ended without an answer ({status})", self.program),
            (true, Err(e)) => format!("{} was lost: {e}", self.program),
        })
    }

    /// The next line of the answer.
    pub fn line(&mut self) -> Result<String, Broken> {
        loop {
            if let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line[..end]).into_owned();
                if self.marked {
                    return Ok(line);
                }
                self.marked = line == self.mark;
                continue;
            }
            if self.buffer.len() > LONGEST {
                match self.marked {
                    true => return Err(Broken::Lost("the answer is no line".to_owned())),
                    false => self.buffer.clear(),
                }
            }
            self.more()?;
        }
    }

    /// Gives `take` the next `count` bytes of the answer as they arrive.
    pub fn bytes(&mut self, mut count: u64, take: &mut dyn FnMut(&[u8])) -> Result<(), Broken> {
        while count > 0 {
            if self.buffer.is_empty() {
                self.more()?;
            }
            let here = self
                .buffer
                .len()
                .min(usize::try_from(count).unwrap_or(usize::MAX));
            take(&self.buffer[..here]);
            self.buffer.drain(..here);
            count -= here as u64;
        }
        Ok(())
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.input = None;
        // The answer is complete, or nobody wants it any more.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Writes `bytes`, but not longer than until a signal asks this tool to end:
/// an `ssh` without a connection takes nothing until it notices the loss.
fn write(mut input: &ChildStdin, mut bytes: &[u8]) -> io::Result<()> {
    // SAFETY: fcntl(2) with F_SETFL changes the flags of a descriptor that
    // `input` keeps open. The other end of the pipe has flags of its own.
    if unsafe { libc::fcntl(input.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    while !bytes.is_empty() {
        if signals::came() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match input.write(bytes) {
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                ready(input.as_raw_fd(), libc::POLLOUT);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Waits until the open descriptor `fd` is ready for `events`, or for a
/// moment. Gives whether it is ready.
fn ready(fd: RawFd, events: libc::c_short) -> bool {
    let mut poll = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    // SAFETY: `poll` is one entry.
    unsafe { libc::poll(&raw mut poll, 1, SLICE.as_millis() as libc::c_int) > 0 }
}

/// A word that no other call has.
fn mark() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("runcil-{time:x}-{:x}-{next:x}", std::process::id())
}

/// `text` as one word of a shell.
pub fn quote(text: impl AsRef<OsStr>) -> String {
    let text = text.as_ref().to_string_lossy();
    format!("'{}'", text.replace('\'', r"'\''"))
}
