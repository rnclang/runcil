//! Compares what a playbook and its scenario did to two machines that started
//! alike. `tests/compare-effects.sh` runs them and collects the files that
//! this module reads:
//!
//! | File | Content |
//! |---|---|
//! | `N.files` | Every path of the machine before the first run (`0`) and after run `N`, as `find` prints it |
//! | `N.hashes` | The SHA-256 of every regular file, as `sha256sum -z` prints it |
//! | `N.attributes` | The path, the name and the value of every extended attribute, each with a NUL |
//! | `N.lines` | What the programs of the machine say about it: a line for each package, and with systemd for each unit and each file system below `/srv` |
//! | `N.calls` | The calls of the test commands during run `N`, in their order |
//! | `N.outcome` | `success`, or `failed` and the title of the step that failed |
//!
//! No content of a file is read or printed, only its hash.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// The number of runs of a case.
const RUNS: usize = 2;

type Result<T> = std::result::Result<T, String>;

/// A path of a machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Entry {
    /// The letter of `find -printf %y`: `f`, `d`, `l`, ...
    kind: String,
    mode: String,
    uid: String,
    gid: String,
    inode: String,
    time: String,
    /// The target of a symbolic link.
    target: String,
    /// The hash of a regular file.
    hash: String,
    /// The extended attributes. An ACL is one of them.
    attributes: BTreeMap<String, String>,
    /// The other names of the same file.
    names: BTreeSet<String>,
}

/// The paths of a machine, and the lines of its programs, such as `package tree
/// 2.1`. No line starts with a slash.
type State = BTreeMap<String, Entry>;

/// What a machine did in one run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Run {
    after: State,
    calls: Vec<String>,
    outcome: String,
}

/// A machine: its state before the first run, and the runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Machine {
    before: State,
    runs: Vec<Run>,
}

/// One way in which a machine differs from the one of Ansible.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Difference {
    /// The run, or 0 for the state before the first one.
    run: usize,
    /// What differs, without the values: `/srv/a: mode`. A known difference
    /// names it.
    effect: String,
    /// Both values.
    values: String,
}

/// A difference that the case expects.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Known {
    targets: Vec<String>,
    run: usize,
    effect: String,
}

/// Splits a text whose fields end with NUL.
fn fields(text: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = text.split('\0').collect();
    parts.pop();
    parts
}

/// Reads the list of `find` and the hashes. The format of the list is
/// `%y\t%m\t%U\t%G\t%i\t%T@\0%l\0%p\0`, with a last field `end` that shows
/// that the list is complete.
fn state(files: &str, hashes: &str, attributes: &str, lines: &str) -> Result<State> {
    let mut parts = fields(files);
    if parts.pop() != Some("end") {
        return Err("the list of the files is not complete".into());
    }
    let mut known = BTreeMap::new();
    for line in fields(hashes) {
        let (hash, path) = line
            .split_once("  ")
            .ok_or_else(|| format!("no hash and path: {line:?}"))?;
        known.insert(path, hash);
    }
    let mut out = State::new();
    let mut inodes: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for entry in parts.chunks(3) {
        let [head, target, path] = entry else {
            return Err("the list of the files has a part of an entry".into());
        };
        let head: Vec<&str> = head.split('\t').collect();
        let [kind, mode, uid, gid, inode, time] = head[..] else {
            return Err(format!("{path}: no entry of find: {head:?}"));
        };
        let hash = match (kind, known.remove(path)) {
            ("f", None) => return Err(format!("{path}: the file has no hash")),
            (_, hash) => hash.unwrap_or_default().to_owned(),
        };
        if kind == "f" {
            inodes.entry(inode).or_default().insert((*path).to_owned());
        }
        let entry = Entry {
            kind: kind.into(),
            mode: mode.into(),
            uid: uid.into(),
            gid: gid.into(),
            inode: inode.into(),
            time: time.into(),
            target: (*target).to_owned(),
            hash,
            ..Entry::default()
        };
        if out.insert((*path).to_owned(), entry).is_some() {
            return Err(format!("{path}: the path is in the list twice"));
        }
    }
    if let Some(path) = known.keys().next() {
        return Err(format!("{path}: a hash without an entry"));
    }
    for attribute in fields(attributes).chunks(3) {
        let [path, name, value] = attribute else {
            return Err("the list of the attributes has a part of an entry".into());
        };
        let entry = out
            .get_mut(*path)
            .ok_or_else(|| format!("{path}: an attribute without an entry"))?;
        entry
            .attributes
            .insert((*name).to_owned(), (*value).to_owned());
    }
    for (path, entry) in &mut out {
        if let Some(names) = inodes
            .get(entry.inode.as_str())
            .filter(|_| entry.kind == "f")
        {
            entry.names = names.iter().filter(|n| *n != path).cloned().collect();
        }
    }
    out.extend(lines.lines().map(|l| (l.to_owned(), Entry::default())));
    Ok(out)
}

/// The differences of two states. `times` are the paths whose time counts.
fn states(run: usize, ansible: &State, other: &State, times: &BTreeSet<String>) -> Vec<Difference> {
    let mut out = Vec::new();
    let mut add = |path: &str, what: &str, a: &str, b: &str| {
        out.push(Difference {
            run,
            effect: format!("{path}: {what}"),
            values: format!("ansible {a}, runcil {b}"),
        });
    };
    let paths: BTreeSet<&String> = ansible.keys().chain(other.keys()).collect();
    for path in paths {
        let (a, b) = match (ansible.get(path), other.get(path)) {
            (Some(a), Some(b)) => (a, b),
            (a, _) => {
                let is = |there: bool| if there { "has it" } else { "does not" };
                add(path, "exists", is(a.is_some()), is(a.is_none()));
                continue;
            }
        };
        if a.kind != b.kind {
            // The other fields of another kind of file say nothing.
            add(path, "type", &a.kind, &b.kind);
            continue;
        }
        let names = |e: &Entry| format!("{:?}", e.names);
        let attributes = |e: &Entry| format!("{:?}", e.attributes);
        for (what, a, b) in [
            ("mode", &a.mode, &b.mode),
            ("owner", &a.uid, &b.uid),
            ("group", &a.gid, &b.gid),
            ("target", &a.target, &b.target),
            ("content", &a.hash, &b.hash),
            ("hard links", &names(a), &names(b)),
            ("attributes", &attributes(a), &attributes(b)),
        ] {
            if a != b {
                add(path, what, a, b);
            }
        }
        if times.contains(path) && a.time != b.time {
            add(path, "time", &a.time, &b.time);
        }
    }
    out
}

/// The files that a run wrote again. A new file can reuse the inode and
/// preserve the time of its predecessor, as happens with /etc/passwd-.
/// Directory times change even for temporary files, so they do not count.
fn written(before: &State, after: &State) -> BTreeSet<String> {
    let same = |path: &String, entry: &Entry| {
        entry.kind == "d"
            || before.get(path).is_some_and(|b| {
                b.kind == entry.kind
                    && b.inode == entry.inode
                    && b.time == entry.time
                    && b.hash == entry.hash
                    && b.target == entry.target
            })
    };
    after
        .iter()
        .filter(|(path, entry)| !same(path, entry))
        .map(|(path, _)| path.clone())
        .collect()
}

/// The differences of two lists of calls.
fn calls(run: usize, ansible: &[String], other: &[String]) -> Vec<Difference> {
    let count = |list: &[String], call: &String| list.iter().filter(|c| *c == call).count();
    let all: BTreeSet<&String> = ansible.iter().chain(other).collect();
    let mut out = Vec::new();
    for call in all {
        let (a, b) = (count(ansible, call), count(other, call));
        if a != b {
            out.push(Difference {
                run,
                effect: format!("call {call:?}: count"),
                values: format!("ansible {a}, runcil {b}"),
            });
        }
    }
    if out.is_empty() && ansible != other {
        out.push(Difference {
            run,
            // The order is a part of the effect, so that a known difference
            // accepts this order and no other one.
            effect: format!("calls: order {}", other.join(", ")),
            values: format!("ansible {}", ansible.join(", ")),
        });
    }
    out
}

/// Every difference of a machine from the one of Ansible.
fn compare(ansible: &Machine, other: &Machine, times: &BTreeSet<String>) -> Vec<Difference> {
    let mut out = states(0, &ansible.before, &other.before, times);
    let mut before = (&ansible.before, &other.before);
    for (index, (a, b)) in ansible.runs.iter().zip(&other.runs).enumerate() {
        let run = index + 1;
        if a.outcome != b.outcome {
            out.push(Difference {
                run,
                effect: "outcome".into(),
                values: format!("ansible {:?}, runcil {:?}", a.outcome, b.outcome),
            });
        }
        out.extend(states(run, &a.after, &b.after, times));
        out.extend(calls(run, &a.calls, &b.calls));
        let (first, second) = (written(before.0, &a.after), written(before.1, &b.after));
        for path in first.symmetric_difference(&second) {
            // A path that one of them does not have is a difference already.
            if a.after.contains_key(path) && b.after.contains_key(path) {
                let is = |there: bool| if there { "writes it" } else { "does not" };
                out.push(Difference {
                    run,
                    effect: format!("{path}: written"),
                    values: format!(
                        "ansible {}, runcil {}",
                        is(first.contains(path)),
                        is(second.contains(path))
                    ),
                });
            }
        }
        before = (&a.after, &b.after);
    }
    out.sort();
    out
}

/// Reads the known differences of a case: `TARGET[,TARGET] RUN EFFECT` in a
/// line, below a comment with the reason and the address of an issue, or the
/// document that describes the difference.
fn known(text: &str) -> Result<Vec<Known>> {
    let mut out = Vec::new();
    let mut reason = String::new();
    // Whether the comment at hand belongs to lines that were read.
    let mut used = false;
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        if let Some(comment) = line.strip_prefix('#') {
            if used {
                reason.clear();
                used = false;
            }
            reason.push_str(comment);
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if !["/issues/", "docs/convert.md"]
            .iter()
            .any(|a| reason.contains(a))
        {
            return Err(format!(
                "known:{number}: a comment above gives the reason, and the address of an issue or docs/convert.md"
            ));
        }
        used = true;
        let mut parts = line.splitn(3, ' ');
        let (Some(targets), Some(run), Some(effect)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("known:{number}: expected TARGET RUN EFFECT"));
        };
        let run = run
            .parse()
            .ok()
            .filter(|n| (1..=RUNS).contains(n))
            .ok_or_else(|| format!("known:{number}: the run is 1 to {RUNS}"))?;
        out.push(Known {
            targets: targets.split(',').map(str::to_owned).collect(),
            run,
            effect: effect.to_owned(),
        });
    }
    Ok(out)
}

/// The lines about the differences that nobody expects, and about the known
/// ones that are gone.
fn verdict(target: &str, found: &[Difference], known: &[Known]) -> Vec<String> {
    let expected: Vec<&Known> = known
        .iter()
        .filter(|k| k.targets.iter().any(|t| t == target))
        .collect();
    let mut out: Vec<String> = found
        .iter()
        .filter(|d| {
            !expected
                .iter()
                .any(|k| k.run == d.run && k.effect == d.effect)
        })
        .map(|d| {
            let when = match d.run {
                0 => "before the first run".to_owned(),
                n => format!("run {n}"),
            };
            format!("{target}, {when}: {}: {}", d.effect, d.values)
        })
        .collect();
    out.extend(
        expected
            .iter()
            .filter(|k| !found.iter().any(|d| k.run == d.run && k.effect == d.effect))
            .map(|k| {
                format!(
                    "{target}, run {}: {}: the known difference is gone, so remove it from the file known",
                    k.run, k.effect
                )
            }),
    );
    out
}

/// Checks what a case says about the run of Ansible, so that a case cannot
/// pass without its subject. A line is one of
///
/// - `RUN calls NAME COUNT`: the calls of a test command;
/// - `RUN writes PATH` and `RUN keeps PATH`: whether the run wrote the file;
/// - `RUN has PATH`: whether the path is there after the run;
/// - `RUN removes PATH`: whether an existing path disappears;
/// - `RUN succeeds` and `RUN fails TITLE`.
fn expectations(text: &str, ansible: &Machine) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut count = 0;
    for line in text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let wrong = || format!("expect: no expectation: {line:?}");
        let (run, rest) = line.split_once(' ').ok_or_else(wrong)?;
        let index: usize = run.parse().map_err(|_| wrong())?;
        let run = index
            .checked_sub(1)
            .and_then(|i| ansible.runs.get(i))
            .ok_or_else(wrong)?;
        let before = match index {
            1 => &ansible.before,
            n => &ansible.runs[n - 2].after,
        };
        let (verb, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let holds = match verb {
            "succeeds" => run.outcome == "success",
            "fails" => run.outcome == format!("failed {rest}"),
            "has" => run.after.contains_key(rest),
            "removes" => before.contains_key(rest) && !run.after.contains_key(rest),
            "writes" => written(before, &run.after).contains(rest),
            "keeps" => run.after.contains_key(rest) && !written(before, &run.after).contains(rest),
            "calls" => {
                let (name, wanted) = rest.rsplit_once(' ').ok_or_else(wrong)?;
                let wanted: usize = wanted.parse().map_err(|_| wrong())?;
                let is = |call: &&String| call.split(' ').next() == Some(name);
                run.calls.iter().filter(is).count() == wanted
            }
            _ => return Err(wrong()),
        };
        count += 1;
        if !holds {
            out.push(format!("ansible: the case expects {line:?}"));
        }
    }
    if count == 0 {
        return Err("expect: the case expects nothing".into());
    }
    Ok(out)
}

fn machine(dir: &Path) -> Result<Machine> {
    let read = |name: String| {
        let path = dir.join(name);
        fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
    };
    let state = |n: usize| {
        state(
            &read(format!("{n}.files"))?,
            &read(format!("{n}.hashes"))?,
            &read(format!("{n}.attributes"))?,
            &read(format!("{n}.lines"))?,
        )
        .map_err(|e| format!("{}, state {n}: {e}", dir.display()))
    };
    let mut runs = Vec::new();
    for n in 1..=RUNS {
        let calls = read(format!("{n}.calls"))?;
        runs.push(Run {
            after: state(n)?,
            calls: fields(&calls).into_iter().map(str::to_owned).collect(),
            outcome: read(format!("{n}.outcome"))?.trim_end().to_owned(),
        });
    }
    Ok(Machine {
        before: state(0)?,
        runs,
    })
}

/// Compares the machines `dir/TARGET` with `dir/ansible` for the case in
/// `case`, and prints each difference that `dir/known` does not name.
pub fn effects(case: &Path, dir: &Path, targets: &[&str]) -> Result<()> {
    let optional = |path: PathBuf| match fs::read_to_string(&path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    };
    let times = optional(case.join("times"))?
        .lines()
        .map(str::to_owned)
        .collect();
    let known = known(&optional(dir.join("known"))?)?;
    let ansible = machine(&dir.join("ansible"))?;
    let mut problems = expectations(&optional(case.join("expect"))?, &ansible)?;
    for target in targets {
        let found = compare(&ansible, &machine(&dir.join(target))?, &times);
        problems.extend(verdict(target, &found, &known));
    }
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    for problem in &problems {
        eprintln!("{name}: {problem}");
    }
    match problems.len() {
        0 => Ok(()),
        n => Err(format!(
            "{name}: {n} differences that the case does not expect"
        )),
    }
}

/// The outcome of a run of `ansible-playbook`: its exit status and its output.
pub fn of_ansible(status: i32, log: &str) -> Result<String> {
    match status {
        0 => Ok("success".into()),
        2 => {
            let mut title = "";
            // The task of the last failure, and of the one before it.
            let mut failed = ("", "");
            for line in log.lines() {
                let task = ["TASK [", "RUNNING HANDLER ["]
                    .iter()
                    .find_map(|start| line.strip_prefix(start));
                if let Some((name, _)) = task.and_then(|rest| rest.rsplit_once(']')) {
                    title = name;
                } else if ["fatal: [", "failed: ["]
                    .iter()
                    .any(|s| line.starts_with(s))
                {
                    if failed.0 != title {
                        failed = (title, failed.0);
                    }
                } else if line == "...ignoring" {
                    failed = (failed.1, "");
                }
            }
            match failed.0 {
                "" => Err("Ansible names no task that failed".into()),
                title => Ok(format!("failed {title}")),
            }
        }
        n => Err(format!("ansible-playbook ends with the status {n}")),
    }
}

/// The outcome of a program: its exit status and its events.
pub fn of_program(status: i32, events: &str) -> Result<String> {
    match status {
        0 => Ok("success".into()),
        1 => {
            let events: Vec<serde_json::Value> = events
                .lines()
                .filter(|line| line.starts_with('{'))
                .map(|line| serde_json::from_str(line).map_err(|e| format!("{line}: {e}")))
                .collect::<Result<_>>()?;
            let end = events
                .iter()
                .rfind(|e| e["event"] == "end")
                .ok_or("the program has no event end")?;
            let at = &end["error"]["at"];
            let title = events
                .iter()
                .rfind(|e| e["event"] == "started" && e["at"] == *at)
                // An error in a value has the position of the value. The
                // innermost step that it ends is the first one that has it.
                .or_else(|| {
                    events.iter().find(|e| {
                        let error = &e["result"]["error"];
                        e["event"] == "finished"
                            && error["code"] == end["error"]["code"]
                            && error["message"] == end["error"]["message"]
                    })
                })
                .and_then(|e| e["title"].as_str())
                .ok_or_else(|| format!("no step with a title at {at}"))?;
            Ok(format!("failed {title}"))
        }
        n => Err(format!("the program ends with the status {n}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "aa";

    /// A state from `PATH KIND MODE UID INODE TIME` lines.
    fn made(lines: &[&str]) -> State {
        let mut files = String::new();
        let mut hashes = String::new();
        for line in lines {
            let [path, kind, mode, uid, inode, time] = line.split(' ').collect::<Vec<_>>()[..]
            else {
                panic!("{line}");
            };
            files += &format!("{kind}\t{mode}\t{uid}\t0\t{inode}\t{time}\0\0{path}\0");
            if kind == "f" {
                hashes += &format!("{HASH}  {path}\0");
            }
        }
        files += "end\0";
        state(&files, &hashes, "", "").expect("a state")
    }

    const BASE: [&str; 3] = ["/a f 644 0 1 5", "/b f 644 0 1 5", "/d d 755 0 3 5"];

    fn run(lines: &[&str], calls: &[&str]) -> Machine {
        let run = Run {
            after: made(lines),
            calls: calls.iter().map(|c| (*c).to_owned()).collect(),
            outcome: "success".into(),
        };
        Machine {
            before: made(&BASE),
            runs: vec![run.clone(), run],
        }
    }

    fn effects_of(other: &Machine) -> Vec<String> {
        let ansible = run(&BASE, &["reload web"]);
        compare(&ansible, other, &BTreeSet::new())
            .into_iter()
            .map(|d| format!("{} {}", d.run, d.effect))
            .collect()
    }

    #[test]
    fn new_bytes_or_a_new_target_count_even_with_the_same_inode_and_time() {
        let before = made(&[
            "/file f 644 0 1 5",
            "/link l 777 0 2 5",
            "/other f 600 0 3 5",
        ]);
        let mut after = before.clone();
        after.get_mut("/file").unwrap().hash = "bb".into();
        after.get_mut("/link").unwrap().target = "updated".into();
        after.get_mut("/other").unwrap().mode = "644".into();
        assert_eq!(
            written(&before, &after),
            BTreeSet::from(["/file".into(), "/link".into()])
        );
        assert!(written(&after, &after).is_empty());
    }

    #[test]
    fn each_kind_of_difference_has_its_own_line() {
        assert_eq!(effects_of(&run(&BASE, &["reload web"])), [""; 0]);
        let rows: [(&[&str], &[&str], &[&str]); 7] = [
            // One more file.
            (
                &[
                    "/a f 644 0 1 5",
                    "/b f 644 0 1 5",
                    "/c f 644 0 9 5",
                    "/d d 755 0 3 5",
                ],
                &["reload web"],
                &["1 /c: exists", "2 /c: exists"],
            ),
            // Only the owner.
            (
                &["/a f 644 7 1 5", "/b f 644 7 1 5", "/d d 755 0 3 5"],
                &["reload web"],
                &["1 /a: owner", "1 /b: owner", "2 /a: owner", "2 /b: owner"],
            ),
            // Two copies in the place of two names of one file.
            (
                &["/a f 644 0 1 5", "/b f 644 0 2 5", "/d d 755 0 3 5"],
                &["reload web"],
                &[
                    "1 /a: hard links",
                    "1 /b: hard links",
                    "1 /b: written",
                    "2 /a: hard links",
                    "2 /b: hard links",
                ],
            ),
            // The same content, written again.
            (
                &["/a f 644 0 1 6", "/b f 644 0 1 6", "/d d 755 0 3 5"],
                &["reload web"],
                &["1 /a: written", "1 /b: written"],
            ),
            // A new time of a directory is no difference.
            (
                &["/a f 644 0 1 5", "/b f 644 0 1 5", "/d d 755 0 3 9"],
                &["reload web"],
                &[],
            ),
            (
                &BASE,
                &["reload web", "reload web"],
                &[
                    "1 call \"reload web\": count",
                    "2 call \"reload web\": count",
                ],
            ),
            (
                &["/a l 777 0 1 5", "/b f 600 0 2 5", "/d d 755 0 3 5"],
                &["reload web"],
                &[
                    "1 /a: type",
                    "1 /a: written",
                    "1 /b: hard links",
                    "1 /b: mode",
                    "1 /b: written",
                    "2 /a: type",
                    "2 /b: hard links",
                    "2 /b: mode",
                ],
            ),
        ];
        for (lines, calls, want) in rows {
            assert_eq!(effects_of(&run(lines, calls)), want, "{lines:?} {calls:?}");
        }
    }

    #[test]
    fn a_time_counts_only_where_the_case_names_the_path() {
        let other = made(&["/a f 644 0 1 5", "/b f 644 0 1 5", "/d d 755 0 3 9"]);
        let times = |paths: &[&str]| paths.iter().map(|p| (*p).to_owned()).collect();
        assert_eq!(states(1, &made(&BASE), &other, &times(&["/a"])), []);
        let found = states(1, &made(&BASE), &other, &times(&["/d"]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].effect, "/d: time");
    }

    #[test]
    fn the_order_of_the_calls_counts() {
        let list = |calls: &[&str]| calls.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>();
        let found = calls(1, &list(&["a", "b"]), &list(&["b", "a"]));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].effect, "calls: order b, a");
    }

    #[test]
    fn attributes_and_lines_count() {
        let entry = "f\t644\t0\t0\t1\t5\0\0/a\0end\0";
        let hash = "aa  /a\0";
        let state = |attributes, lines| state(entry, hash, attributes, lines);
        let ansible = state("/a\0user.x\0aa\0", "package tree 1\n").expect("a state");
        let other = state("/a\0user.x\0bb\0", "package tree 2\n").expect("a state");
        let found = states(1, &ansible, &other, &BTreeSet::new());
        let effects: Vec<&str> = found.iter().map(|d| d.effect.as_str()).collect();
        let packages = ["package tree 1: exists", "package tree 2: exists"];
        assert_eq!(effects, [&["/a: attributes"][..], &packages].concat());
        assert!(state("/b\0user.x\0aa\0", "").is_err());
        assert!(state("/a\0user.x\0", "").is_err());
    }

    #[test]
    fn an_incomplete_list_is_an_error() {
        let entry = "f\t644\t0\t0\t1\t5\0\0/a\0";
        for (files, hashes) in [
            (entry.to_owned(), "aa  /a\0"),
            (format!("{entry}end\0"), ""),
            (format!("{entry}end\0"), "aa  /a\0aa  /b\0"),
            (format!("{entry}{entry}end\0"), "aa  /a\0"),
        ] {
            assert!(
                state(&files, hashes, "", "").is_err(),
                "{files:?} {hashes:?}"
            );
        }
    }

    #[test]
    fn a_known_difference_needs_a_reason_and_has_to_occur() {
        let text =
            "# Written through the link: https://example.com/issues/1\nruncil,direct 1 /a: type\n";
        let list = known(text).expect("known");
        let found = [
            Difference {
                run: 1,
                effect: "/a: type".into(),
                values: String::new(),
            },
            Difference {
                run: 2,
                effect: "/a: type".into(),
                values: "x".into(),
            },
        ];
        assert_eq!(
            verdict("runcil", &found, &list),
            ["runcil, run 2: /a: type: x"]
        );
        assert_eq!(verdict("direct", &[], &list).len(), 1);
        assert_eq!(verdict("other", &[], &list), [""; 0]);
        for text in [
            "runcil 1 /a: type\n",
            "# No address\nruncil 1 /a: type\n",
            "# /issues/1\nruncil 3 /a: type\n",
            "# /issues/1\nruncil 1 /a: type\n# Another reason\nruncil 1 /b: type\n",
        ] {
            assert!(known(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_case_says_what_ansible_does() {
        let ansible = run(
            &["/a f 644 0 1 6", "/b f 644 0 1 6", "/d d 755 0 3 5"],
            &["reload web"],
        );
        let holds = "1 calls reload 1\n1 writes /a\n2 keeps /a\n1 has /d\n1 succeeds\n";
        assert_eq!(expectations(holds, &ansible), Ok(Vec::new()));
        let fails = "2 calls reload 0\n2 writes /a\n1 keeps /a\n1 fails Copy it\n";
        assert_eq!(expectations(fails, &ansible).map(|p| p.len()), Ok(4));
        let removed = run(&["/a f 644 0 1 5"], &[]);
        assert_eq!(expectations("1 removes /b\n", &removed), Ok(Vec::new()));
        let stays = "1 removes /a\n1 removes /missing\n2 removes /b\n";
        assert_eq!(expectations(stays, &removed).map(|p| p.len()), Ok(3));
        for text in ["", "3 succeeds\n", "1 sings\n", "succeeds\n"] {
            assert!(expectations(text, &ansible).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_failure_names_its_step() {
        // The task of always runs after the failure, and the failure of the
        // last one is ignored.
        let log = "TASK [One] ***\nok: [localhost]\n\nTASK [Two [a]] ***\nfailed: [localhost] (item=x) => {}\nfailed: [localhost] (item=y) => {}\n\nTASK [Clean up] ***\nchanged: [localhost]\n\nTASK [Look] ***\nfatal: [localhost]: FAILED!\n...ignoring\n\nPLAY RECAP ***\n";
        assert_eq!(of_ansible(2, log), Ok("failed Two [a]".into()));
        assert!(of_ansible(2, "PLAY RECAP ***\n").is_err());
        assert_eq!(of_ansible(0, log), Ok("success".into()));
        for status in [1, 4, 124, 250] {
            assert!(of_ansible(status, log).is_err());
        }
        let events = concat!(
            "runcil: a warning\n",
            r#"{"event":"started","at":"m.rcl:3:1","title":"One"}"#,
            "\n",
            r#"{"event":"started","at":"m.rcl:7:1","title":"Two"}"#,
            "\n",
            r#"{"event":"end","status":"failed","error":{"code":"RCL5101","at":"m.rcl:7:1"}}"#,
            "\n"
        );
        assert_eq!(of_program(1, events), Ok("failed Two".into()));
        for status in [2, 3, 6, 124] {
            assert!(of_program(status, events).is_err());
        }
        // An error in a value of the step.
        let events = concat!(
            r#"{"event":"started","at":"m.rcl:3:1","title":"One"}"#,
            "\n",
            r#"{"event":"finished","title":"One","result":{"error":null}}"#,
            "\n",
            r#"{"event":"finished","title":"Two","result":{"error":{"code":"RCL4014","message":"m"}}}"#,
            "\n",
            r#"{"event":"finished","title":"All","result":{"error":{"code":"RCL4014","message":"m"}}}"#,
            "\n",
            r#"{"event":"end","status":"failed","error":{"code":"RCL4014","message":"m","at":"t.rclt:2:6"}}"#,
            "\n"
        );
        assert_eq!(of_program(1, events), Ok("failed Two".into()));
    }
}
