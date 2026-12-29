//! Runs the cases of a stage in a second process with a limit of memory and
//! of time. A case that a check cannot finish is one failed case, and takes
//! neither the machine nor the results of the other cases with it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use std::{env, thread};

use super::program::Outcome;

/// What one case may use.
#[derive(Clone, Copy)]
pub struct Limits {
    /// The memory in use, in MiB, with what the process holds for all cases.
    pub mebibytes: usize,
    /// The time until the result.
    pub time: Duration,
}

/// The number of the first case of a second process, and its limit of memory
/// in MiB.
const FIRST: &str = "RCL_CONFORMANCE_FIRST";
const MEBIBYTES: &str = "RCL_CONFORMANCE_MEBIBYTES";

/// Stands before a result on a line of the output of the second process.
/// The test library can write its own text before it.
const MARK: &str = "\u{1}result ";

/// The status of a process that reached its limit of memory.
const TOO_MUCH: i32 = 77;

/// The allocator of the system with a count of the bytes in use. A limit of
/// the address space is no replacement: macOS does not enforce it.
pub struct Counting;

static USED: AtomicUsize = AtomicUsize::new(0);
static LIMIT: AtomicUsize = AtomicUsize::new(usize::MAX);

fn take(bytes: usize) {
    let used = USED.fetch_add(bytes, Ordering::Relaxed);
    if used.saturating_add(bytes) > LIMIT.load(Ordering::Relaxed) {
        // SAFETY: the call takes a number and does not return.
        unsafe { libc::_exit(TOO_MUCH) }
    }
}

fn give_back(bytes: usize) {
    USED.fetch_sub(bytes, Ordering::Relaxed);
}

// SAFETY: every method passes its arguments on to the allocator of the
// system and gives its answer.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        take(layout.size());
        // SAFETY: the caller keeps the rules of the method.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        take(layout.size());
        // SAFETY: the caller keeps the rules of the method.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        give_back(layout.size());
        // SAFETY: the caller keeps the rules of the method.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        take(new_size);
        give_back(layout.size());
        // SAFETY: the caller keeps the rules of the method.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// The outcomes of the `count` cases that the test `worker` of this program
/// checks with [`worker`] in a process of its own. A new process goes on
/// after a case without a result.
pub fn run(worker: &str, count: usize, limits: Limits) -> Vec<Outcome> {
    let mut outcomes: Vec<Outcome> = Vec::new();
    while outcomes.len() < count {
        let mut child = Command::new(env::current_exe().expect("the path of this program"))
            .args([worker, "--exact", "--nocapture", "--test-threads=1"])
            .env(FIRST, outcomes.len().to_string())
            .env(MEBIBYTES, limits.mebibytes.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("a second process of this program");
        let output = BufReader::new(child.stdout.take().expect("the output is a pipe"));
        let (send, results) = mpsc::channel();
        let reader = thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if let Some((_, result)) = line.split_once(MARK) {
                    let result: Option<String> =
                        serde_json::from_str(result).expect("a result of a case");
                    if send.send(result).is_err() {
                        break;
                    }
                }
            }
        });
        while outcomes.len() < count {
            let reason = match results.recv_timeout(limits.time) {
                Ok(result) => {
                    outcomes.push(result.into());
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => {
                    format!("the case takes more than {:?}", limits.time)
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let status = child.wait().expect("the end of the second process");
                    if status.code() == Some(TOO_MUCH) {
                        format!("the case needs more than {} MiB", limits.mebibytes)
                    } else {
                        format!("the process of the case ended with {status}")
                    }
                }
            };
            outcomes.push(Outcome::Failed(reason));
            break;
        }
        // The process still runs after its last result, or after the limit
        // of time. It has nothing more to say.
        let _ = child.kill();
        child.wait().expect("the end of the second process");
        reader.join().expect("the results of the cases");
    }
    outcomes
}

/// The body of the test that [`run`] starts in a second process. It does
/// nothing in a normal run of the tests.
pub fn worker<T>(
    cases: impl FnOnce() -> Vec<T> + Send,
    check: impl Fn(&T) -> Option<String> + Send,
) {
    let number = |name| -> Option<usize> { env::var(name).ok()?.parse().ok() };
    let (Some(first), Some(mebibytes)) = (number(FIRST), number(MEBIBYTES)) else {
        return;
    };
    let all = move || {
        let cases = cases();
        LIMIT.store(mebibytes << 20, Ordering::Relaxed);
        for case in &cases[first..] {
            let result = serde_json::to_string(&check(case)).expect("a text is JSON");
            println!("{MARK}{result}");
        }
    };
    on_check_stack(all);
}

/// Check cases can nest calls and types. Run the workers and the nightly
/// source mutations on the same stack. Unoptimized frames for these inputs
/// can exceed the default stack of a test thread.
pub fn on_check_stack(check: impl FnOnce() + Send) {
    thread::scope(|scope| {
        let thread = thread::Builder::new().stack_size(64 << 20);
        thread.spawn_scoped(scope, check).expect("a thread");
    });
}
