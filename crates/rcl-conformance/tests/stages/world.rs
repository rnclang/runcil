//! The harness side of the world protocol (conformance/README.md of the
//! specification, section "The world protocol"): it stands for the machines
//! of a run case.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};
use std::{fs, thread};

use rcl_conformance::RunCase;
use rcl_value::value::{base64, format_duration, parse_duration};
use serde_json::{Value, json};

use super::collector::Collector;
use super::program::{Program, notation};

/// A run waits only for the harness. A program that takes longer hangs.
const LIMIT: Duration = Duration::from_secs(60);

/// The script of a case, and how far the run is in it.
struct World<'a> {
    case: &'a RunCase,
    entries: Vec<Entry>,
    machines: Vec<Machine>,
    /// Nanoseconds since the start of the case.
    clock: i64,
    /// When the case cancels the run, until it has done so.
    cancel_at: Option<i64>,
    /// The number of lines that the terminal gave.
    lines: usize,
}

struct Entry {
    call: Value,
    used: bool,
}

/// A machine that a session reaches (sessions.md, section 9).
struct Machine {
    name: String,
    description: Value,
    /// The number of tries to open a session to it.
    tries: usize,
    /// The place of its boot id in `boots`.
    boot: usize,
    /// Whether its system went down for a reboot and no session reached it
    /// since then.
    down: bool,
}

impl<'a> World<'a> {
    fn new(case: &'a RunCase) -> Result<Self, String> {
        let cancel_at = match &case.cancel_at {
            None => None,
            Some(text) => Some(parse_duration(text).ok_or(format!("cancelAt is {text:?}"))?),
        };
        let entries = case.world.iter().map(|entry| Entry {
            call: notation(entry),
            used: false,
        });
        let machines = case.machines.iter().map(|(name, description)| Machine {
            name: name.clone(),
            description: notation(description),
            tries: 0,
            boot: 0,
            down: false,
        });
        Ok(Self {
            case,
            entries: entries.collect(),
            machines: machines.collect(),
            clock: 0,
            cancel_at,
            lines: 0,
        })
    }

    /// The answer to a request, or why it fails the case.
    fn answer(&mut self, request: &Value) -> Result<Value, String> {
        match request["request"].as_str() {
            Some("call") => self.call(request),
            Some("open") => self.open(request),
            Some("close") => Ok(json!({})),
            Some("sleep") => self.sleep(request),
            Some("secret") => {
                let name = request["name"].as_str().unwrap_or_default();
                let secret = self.case.secrets.iter().find(|(n, _)| n == name);
                Ok(match secret {
                    Some((_, value)) => json!({"value": value}),
                    None => json!({"value": {"$missing": true}}),
                })
            }
            Some("terminal") => {
                let Some(lines) = &self.case.terminal else {
                    return Ok(json!({"none": true}));
                };
                let line = lines
                    .get(self.lines)
                    .ok_or("the terminal has no line left")?;
                self.lines += 1;
                Ok(json!({"line": line}))
            }
            _ => Err(format!("the harness does not answer {request}")),
        }
    }

    /// The machine whose system the machine of a session works on: itself,
    /// or the one at the end of its `via`.
    fn system(&mut self, name: &Value) -> Option<&mut Machine> {
        let place = |name: &Value| self.machines.iter().position(|m| *name == *m.name);
        let mut at = place(name)?;
        while !self.machines[at].description["via"].is_null() {
            at = place(&self.machines[at].description["via"])?;
        }
        self.machines.get_mut(at)
    }

    /// The first unused entry with the machine, the operation and the
    /// arguments of the call answers it. A read of the boot id needs no
    /// entry.
    fn call(&mut self, request: &Value) -> Result<Value, String> {
        if request["operation"] == "bootId" {
            let system = self.system(&request["machine"]);
            let id = system.and_then(|s| s.description["boots"].get(s.boot));
            return match id {
                Some(id) => Ok(json!({"result": {"output": id}})),
                None => Err(format!("no boot id answers {request}")),
            };
        }
        let entry = self.entries.iter_mut().find(|entry| {
            !entry.used
                && entry.call["machine"] == request["machine"]
                && entry.call["operation"] == request["operation"]
                && same_args(&entry.call["args"], &request["args"])
        });
        let entry = entry.ok_or_else(|| format!("no entry of world answers {request}"))?;
        entry.used = true;
        let mut answer = serde_json::Map::new();
        for key in ["result", "failure", "duration", "state"] {
            if let Some(value) = entry.call.get(key) {
                answer.insert(key.to_owned(), value.clone());
            }
        }
        if request["operation"] == "reboot"
            && let Some(system) = self.system(&request["machine"])
        {
            system.down = true;
        }
        Ok(answer.into())
    }

    /// The machine with the type and the settings of the session, and with
    /// the machine that it works through, answers a try to open it.
    fn open(&mut self, request: &Value) -> Result<Value, String> {
        let machine = self.machines.iter_mut().find(|machine| {
            let is = &machine.description;
            is["type"] == request["type"]
                && is["via"] == request["via"]
                && same_args(&is["settings"], &request["settings"])
        });
        let machine = machine.ok_or_else(|| format!("no machine fits {request}"))?;
        let is = &machine.description;
        let mut answer = json!({"machine": machine.name});
        if let Some(tries) = is["open"].as_array() {
            let try_ = tries
                .get(machine.tries)
                .ok_or_else(|| format!("{} has no try left for {request}", machine.name))?;
            machine.tries += 1;
            if let Some(failure) = try_.get("failure") {
                answer["failure"] = failure.clone();
                return Ok(answer);
            }
        }
        // A sudo reads no system.
        if is["type"] == "ssh" {
            answer["kernel"] = is.get("kernel").cloned().unwrap_or("Linux".into());
        }
        // The first session after a reboot meets the next start of the
        // system, or the last one again if `boots` has no other.
        if let Some(system) = self.system(&answer["machine"])
            && std::mem::take(&mut system.down)
            && system.description["boots"].get(system.boot + 1).is_some()
        {
            system.boot += 1;
        }
        Ok(answer)
    }

    fn sleep(&mut self, request: &Value) -> Result<Value, String> {
        let duration = request["duration"]["$duration"]
            .as_str()
            .and_then(parse_duration)
            .filter(|d| *d > 0)
            .ok_or_else(|| format!("a sleep without a duration above 0s: {request}"))?;
        self.clock += duration;
        let cancel = self.cancel_at.take_if(|at| *at <= self.clock);
        if let Some(at) = cancel {
            self.clock = at;
        }
        let mut answer = json!({"clock": {"$duration": format_duration(self.clock)}});
        if cancel.is_some() {
            answer["canceled"] = true.into();
        }
        Ok(answer)
    }

    /// Every entry of the script must have answered a call.
    fn end(&self) -> Result<(), String> {
        match self.entries.iter().find(|entry| !entry.used) {
            Some(entry) => Err(format!("no call used the entry of world {}", entry.call)),
            None => Ok(()),
        }
    }
}

/// Answers the requests of a program until it ends.
fn serve(
    requests: impl Read,
    mut answers: impl Write,
    mut answer: impl FnMut(&Value) -> Result<Value, String>,
) -> Result<(), String> {
    for line in BufReader::new(requests).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let request = serde_json::from_str(&line).map_err(|e| format!("{e} in {line:?}"))?;
        let answer = answer(&request)?;
        writeln!(answers, "{answer}").map_err(|e| format!("cannot answer {line}: {e}"))?;
    }
    Ok(())
}

/// Whether a call has every argument of `want`, or a session every setting.
/// An argument that `want` does not list is not compared. An argument of bytes that accepts UTF-8
/// text, such as `stdin` or `content`, stands as a string in a case.
pub fn same_args(want: &Value, got: &Value) -> bool {
    let Some(want) = want.as_object() else {
        return want.is_null();
    };
    want.iter().all(|(name, want)| {
        got.get(name).is_some_and(|got| {
            want == got
                || want
                    .as_str()
                    .is_some_and(|text| got["$bytes"] == base64::encode(text.as_bytes()).as_str())
        })
    })
}

/// Starts the case `index` of a program with its script and waits for its
/// end. The second result says why the script or the collector failed the
/// case, if one did.
pub fn run(
    program: &Program,
    index: usize,
    case: &RunCase,
) -> Result<(Output, Result<(), String>), String> {
    let mut world = World::new(case)?;
    let mut command = program.command("json");
    let options = match &case.inventory {
        Some((name, text)) => {
            let dir = program.directory(index)?;
            fs::write(dir.join(name), text).map_err(|e| format!("{name}: {e}"))?;
            command.current_dir(dir);
            super::run::login(&case.options).1
        }
        None => case.options.iter().map(String::as_str).collect(),
    };
    command
        .args(case.dry_run.then_some("--dry-run"))
        .args(options);
    let collector = Collector::start(case, &mut command)?;
    let request = json!({"case": index, "args": notation(&case.args)});
    let run = scripted(command, &request, |request| world.answer(request));
    let collected = collector.map_or(Ok(()), Collector::end);
    let (output, served) = run?;
    Ok((output, served.and_then(|()| world.end()).and(collected)))
}

/// Starts a program of cases on the machines of the harness and waits for
/// its end. `answer` answers its requests. The second result is the error
/// with which `answer` stopped, if it did.
pub fn scripted(
    mut command: Command,
    case: &Value,
    answer: impl FnMut(&Value) -> Result<Value, String> + Send,
) -> Result<(Output, Result<(), String>), String> {
    let pipe = || io::pipe().map_err(|e| e.to_string());
    let ((requests, requests_w), (answers_r, answers)) = (pipe()?, pipe()?);
    let (r, w) = (answers_r.as_raw_fd(), requests_w.as_raw_fd());
    command
        .env("RUNCIL_WORLD", "fd:3,4")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // SAFETY: the closure runs in the child between fork and exec and calls
    // only fcntl(2) and dup2(2), which are async-signal-safe. It first
    // copies both descriptors above 9, so that no dup2 closes the other
    // one. The copies close at exec, and 3 and 4 stay open.
    unsafe {
        command.pre_exec(move || {
            let r = libc::fcntl(r, libc::F_DUPFD_CLOEXEC, 10);
            let w = libc::fcntl(w, libc::F_DUPFD_CLOEXEC, 10);
            if r < 0 || w < 0 || libc::dup2(r, 3) < 0 || libc::dup2(w, 4) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command
        .spawn()
        .map_err(|e| format!("the program did not start: {e}"))?;
    // The requests end when only the program had their writing end.
    drop((answers_r, requests_w));
    thread::scope(|scope| {
        let served = scope.spawn(move || serve(requests, answers, answer));
        let output = wait(child, &case.to_string())?;
        Ok((output, served.join().expect("the harness ends")))
    })
}

/// Writes the input of the program and collects its output. Ends a program
/// that does not end by itself.
fn wait(mut child: Child, input: &str) -> Result<Output, String> {
    let mut stdin = child.stdin.take().expect("a piped input");
    let mut stdout = child.stdout.take().expect("a piped output");
    let mut stderr = child.stderr.take().expect("a piped output");
    let start = Instant::now();
    thread::scope(|scope| {
        let stdout = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).map(|_| bytes)
        });
        let stderr = scope.spawn(move || {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes).map(|_| bytes)
        });
        // A program that ends early closes its input. Its status says why.
        let _ = stdin.write_all(input.as_bytes());
        drop(stdin);
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                break status;
            }
            if start.elapsed() > LIMIT {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("the program did not end in {} s", LIMIT.as_secs()));
            }
            thread::sleep(Duration::from_millis(1));
        };
        let read = |bytes: thread::ScopedJoinHandle<'_, io::Result<Vec<u8>>>| {
            bytes
                .join()
                .expect("the reader ends")
                .map_err(|e| e.to_string())
        };
        Ok(Output {
            status,
            stdout: read(stdout)?,
            stderr: read(stderr)?,
        })
    })
}
