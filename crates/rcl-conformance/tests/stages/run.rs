//! The stage `run`: the cases of a file with one target are one program of
//! the test pack, and each case is a run of it on scripted machines.

use std::collections::BTreeMap;

use rcl_conformance::{RunCase, RunEnd, RunError};
use rcl_project::{Login, WRAPPER};
use serde_json::{Value, json};

use super::program::{Outcome, Program, Programs, Source, notation, run_file, value};
use super::world;

/// Runs the cases of a file and gives the outcome of each, in their order.
pub fn file(programs: &Programs, name: &str, cases: &[RunCase]) -> Vec<Outcome> {
    run_file(
        programs,
        name,
        cases,
        |case| Source {
            entry: &case.source,
            files: &case.files,
            target: case.target.as_ref(),
            hosts: case.inventory.is_some().then(|| login(&case.options).0),
        },
        run,
    )
}

/// Runs the case with the number `index` and compares what it did.
fn run(program: &Program, index: usize, case: &RunCase) -> Option<String> {
    let unsupported = [(case.earlier, "an earlier run")];
    if let Some((_, what)) = unsupported.iter().find(|(has, _)| *has) {
        return Some(format!("the harness does not support {what}"));
    }
    let (output, script) = match world::run(program, index, case) {
        Ok(end) => end,
        Err(e) => return Some(e),
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    let events: Vec<Value> = stderr
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let mut problems = Vec::new();
    problems.extend(script.err());
    let end = events.iter().find(|event| event["event"] == "end");
    match (&case.end, output.status.code()) {
        (RunEnd::Success, Some(0)) => {
            let want = match &case.output {
                Some(output) => notation(output),
                None => json!({"$missing": true}),
            };
            match value(&output) {
                Ok(got) if got == want => {}
                Ok(got) => problems.push(format!("expected the output {want}, got {got}")),
                Err(e) => problems.push(e),
            }
        }
        // A request for a restart has a status of its own (tool.md, section
        // "Exit status").
        (RunEnd::Failed(want), Some(status))
            if status
                == if want.expected.code == "RCL5010" {
                    6
                } else {
                    1
                } =>
        {
            let got = end.map_or(&Value::Null, |end| &end["error"]);
            if !same_error(want, got) {
                problems.push(format!("expected {want:?}, got {got}"));
            }
        }
        (want, _) => problems.push(format!(
            "expected {want:?}, got {} with {}",
            output.status,
            end.map_or_else(|| stderr.trim_end().to_owned(), ToString::to_string)
        )),
    }
    let calls = case.calls.iter().flatten();
    let want: Vec<_> = calls.map(notation).collect();
    let got = if case.dry_run {
        dry_run_calls(&events)
    } else {
        events.iter().filter_map(call).collect()
    };
    let compared = case.calls.is_some() || case.collector.is_none();
    if compared && !same_calls(&want, &got) {
        problems.push(format!(
            "expected the calls {}, got {}",
            Value::from(want),
            Value::from(got)
        ));
    }
    if let Some(want) = &case.events {
        let want: Vec<_> = want.iter().map(notation).collect();
        let got = named_events(&want, &events);
        if want.len() != got.len() || !want.iter().zip(&got).all(|(w, g)| is_event(w, g)) {
            problems.push(format!(
                "expected the events {}, got {}",
                Value::from(want),
                Value::from(got)
            ));
        }
    }
    (!problems.is_empty()).then(|| problems.join("; "))
}

/// The options of a run over an inventory that the wrapper depends on
/// (inventory.md, section 6), and those that the program reads.
pub fn login(options: &[String]) -> (Login, Vec<&str>) {
    let mut login = Login::default();
    let mut program = Vec::new();
    for option in options {
        match option.split_once('=') {
            Some(("--os", name)) => login.os = Some(name.to_owned()),
            None if option == "--become" => login.sudo = true,
            _ => program.push(option.as_str()),
        }
    }
    (login, program)
}

fn same_error(want: &RunError, got: &Value) -> bool {
    let place = &want.expected;
    let at = format!("{}:{}:{}", place.file, place.line, place.column);
    let frames = match &got["frames"] {
        Value::Null => Vec::new(),
        Value::Array(frames) => frames.iter().filter_map(Value::as_str).collect(),
        _ => return false,
    };
    got["code"] == place.code.as_str()
        && got["at"] == at.as_str()
        && frames == want.frames
        && want
            .message
            .as_ref()
            .is_none_or(|m| got["message"] == m.as_str())
}

/// The entry of `calls` that an event stands for.
fn call(event: &Value) -> Option<Value> {
    match event["event"].as_str()? {
        "started" if event["group"] == true => None,
        "started" => {
            let mut entry = serde_json::Map::new();
            let head = if event["module"].is_null() {
                "operation"
            } else {
                "module"
            };
            for key in [head, "args", "machine", "title"] {
                if let Some(value) = event.get(key) {
                    entry.insert(key.to_owned(), value.clone());
                }
            }
            // The wrapper of a run over an inventory has no file, and its
            // step `fail` only ends the run (inventory.md, section 10).
            let (file, _) = event["at"].as_str()?.split_once(':')?;
            if file == WRAPPER && event["operation"] == "fail" {
                return None;
            }
            if file != "main.rcl" && file != WRAPPER {
                entry.insert("file".to_owned(), file.into());
            }
            Some(entry.into())
        }
        "waiting" => Some(json!({"wait": {"$duration": event["wait"]}})),
        "opening" => Some(json!({"open": event["machine"]})),
        "closed" => Some(json!({"close": event["machine"]})),
        _ => None,
    }
}

/// The fields that name the frame of a step (events.md, section 2): events
/// with the same values belong to one execution of one step.
const FRAME: [&str; 4] = ["path", "at", "index", "key"];

/// The entries of `calls` that the events of a dry run stand for
/// (dry-run.md, section 10). The end of a step says what the dry run did
/// with it, so it adds to the entry of its start. A step in the state
/// unknown has only an end.
fn dry_run_calls(events: &[Value]) -> Vec<Value> {
    let mut calls: Vec<Value> = Vec::new();
    // The steps that started and did not end, with their places in `calls`.
    let mut open: Vec<([&Value; 4], usize)> = Vec::new();
    for event in events {
        let step = FRAME.map(|key| &event[key]);
        if event["event"] != "finished" {
            if let Some(entry) = call(event) {
                if event["event"] == "started" {
                    open.push((step, calls.len()));
                }
                calls.push(entry);
            }
            continue;
        }
        let place = match open.iter().rposition(|(other, _)| *other == step) {
            Some(i) => open.remove(i).1,
            None if event["state"] == "unknown" => {
                calls.push(unknown_step(event));
                calls.len() - 1
            }
            None => continue,
        };
        for key in ["state", "diff", "diffs", "failure"] {
            if let Some(value) = event.get(key) {
                calls[place][key] = value.clone();
            }
        }
        if let Some(changed) = event["result"].get("changed") {
            calls[place]["changed"] = changed.clone();
        }
    }
    calls
}

/// The entry of a step in the state unknown, which names no arguments and
/// no machine.
fn unknown_step(event: &Value) -> Value {
    let mut entry = json!({});
    for key in ["handler", "module", "operation"] {
        if let Some(name) = event.get(key).filter(|_| event["group"] != true) {
            entry[key] = name.clone();
            break;
        }
    }
    if let Some((file, at)) = event["at"].as_str().and_then(|at| at.split_once(':')) {
        entry["at"] = at.into();
        if file != "main.rcl" {
            entry["file"] = file.into();
        }
    }
    entry
}

fn same_calls(want: &[Value], got: &[Value]) -> bool {
    let mut rest = got;
    for want in want {
        if let Some(sequences) = want["interleaved"].as_array() {
            let sequences: Vec<&[Value]> = sequences
                .iter()
                .map(|s| s.as_array().map_or(&[][..], Vec::as_slice))
                .collect();
            let count = sequences.iter().map(|s| s.len()).sum();
            let Some((mixed, after)) = rest.split_at_checked(count) else {
                return false;
            };
            if !is_mix(&sequences, mixed) {
                return false;
            }
            rest = after;
        } else {
            let Some((first, after)) = rest.split_first() else {
                return false;
            };
            if !same_call(want, first) {
                return false;
            }
            rest = after;
        }
    }
    rest.is_empty()
}

/// Whether `got` holds the entries of all sequences, each sequence in its
/// order.
fn is_mix(sequences: &[&[Value]], got: &[Value]) -> bool {
    let Some((first, rest)) = got.split_first() else {
        return true;
    };
    (0..sequences.len()).any(|i| {
        let Some((want, after)) = sequences[i].split_first() else {
            return false;
        };
        let mut left = sequences.to_vec();
        left[i] = after;
        same_call(want, first) && is_mix(&left, rest)
    })
}

/// Whether a call is the one that a case lists. The machine, the file, the
/// diffs and the state of an operation always count. Other keys that the case
/// does not give are not compared.
fn same_call(want: &Value, got: &Value) -> bool {
    let (Some(entry), Some(call)) = (want.as_object(), got.as_object()) else {
        return false;
    };
    entry.iter().all(|(key, value)| match key.as_str() {
        "args" => world::same_args(value, &got["args"]),
        "failure" => got["failure"]["code"] == value["code"],
        _ => call.get(key) == Some(value),
    }) && ["machine", "file", "diff", "diffs", "state"]
        .iter()
        .all(|key| {
            entry.contains_key(*key)
                || !call.contains_key(*key)
                || (*key == "state" && call.contains_key("module"))
        })
}

/// Whether an event has the fields of `want`, its result those of the result
/// of `want`, an error in it those of the error of `want`, and its operation
/// the arguments that `want` lists. A field that `want` gives as null is
/// absent from the event.
fn is_event(want: &Value, got: &Value) -> bool {
    want.as_object().is_some_and(|want| {
        want.iter().all(|(key, value)| match key.as_str() {
            _ if value.is_null() => got.get(key).is_none(),
            "result" | "error" => has_fields(value, &got[key]),
            "args" => world::same_args(value, &got[key]),
            _ => got.get(key) == Some(value),
        })
    })
}

/// Whether a result, or an error in it, has the fields of `want`.
fn has_fields(want: &Value, got: &Value) -> bool {
    want.as_object().is_some_and(|want| {
        want.iter().all(|(key, value)| match key.as_str() {
            "error" if value.is_object() => has_fields(value, &got[key]),
            _ => got.get(key) == Some(value),
        })
    })
}

/// The events of the kinds that `want` names. The size of a piece of output
/// is not defined, so the pieces of one stream of one try are one event at
/// the place of the first piece of the try, stdout before stderr.
fn named_events(want: &[Value], events: &[Value]) -> Vec<Value> {
    let mut named: Vec<Value> = Vec::new();
    // The places of the two streams of a try in `named`.
    let mut tries: BTreeMap<String, [Option<usize>; 2]> = BTreeMap::new();
    for event in events {
        if !want.iter().any(|want| want["event"] == event["event"]) {
            continue;
        }
        if event["event"] != "output" {
            named.push(event.clone());
            continue;
        }
        let stream = usize::from(event["stream"] == "stderr");
        let id = (FRAME.map(|key| &event[key]), &event["attempt"]);
        let places = tries.entry(json!(id).to_string()).or_default();
        if let Some(place) = places[stream] {
            let text = [&named[place]["text"], &event["text"]]
                .map(|text| text.as_str().unwrap_or_default())
                .concat();
            named[place]["text"] = text.into();
            continue;
        }
        let place = match (stream, places[1]) {
            (0, Some(stderr)) => stderr,
            _ => named.len(),
        };
        named.insert(place, event.clone());
        for other in tries.values_mut().flatten().flatten() {
            if *other >= place {
                *other += 1;
            }
        }
        tries.entry(json!(id).to_string()).or_default()[stream] = Some(place);
    }
    named
}
