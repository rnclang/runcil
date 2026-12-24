//! The collector of OpenTelemetry of a run case (conformance/README.md of
//! the specification, section "Cases of the `run` stage"): it takes OTLP
//! over HTTP as JSON, and compares what it got with the case.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rcl_conformance::RunCase;
use serde_json::{Map, Value, json};

use super::program::notation;

/// How long a program can take for one request.
const LIMIT: Duration = Duration::from_secs(30);

/// A request: its path and its body.
type Request = (String, String);

/// A collector that runs until [`Collector::end`].
pub struct Collector {
    want: Value,
    secrets: Vec<String>,
    port: u16,
    got: Arc<Mutex<Vec<Request>>>,
    over: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Collector {
    /// Starts the collector of a case, if it has one, and names it in the
    /// environment of `command`.
    pub fn start(case: &RunCase, command: &mut Command) -> Result<Option<Collector>, String> {
        let Some(want) = &case.collector else {
            return Ok(None);
        };
        let want = notation(want);
        let status = want["answer"].as_i64().unwrap_or(200);
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy();
            if text.starts_with("OTEL_") || text.starts_with("TRACE") {
                command.env_remove(&name);
            }
        }
        command
            .env(
                "OTEL_EXPORTER_OTLP_ENDPOINT",
                format!("http://127.0.0.1:{port}"),
            )
            .env("OTEL_EXPORTER_OTLP_PROTOCOL", "http/json");
        let got = Arc::new(Mutex::new(Vec::new()));
        let over = Arc::new(AtomicBool::new(false));
        let (requests, ended) = (Arc::clone(&got), Arc::clone(&over));
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if ended.load(Ordering::SeqCst) {
                    return;
                }
                // A request that breaks off is one that the case misses.
                if let Ok(request) = stream.and_then(|stream| take(stream, status)) {
                    requests.lock().expect("the requests").push(request);
                }
            }
        });
        Ok(Some(Collector {
            want,
            secrets: case
                .secrets
                .iter()
                .map(|(_, value)| value.clone())
                .collect(),
            port,
            got,
            over,
            thread,
        }))
    }

    /// Ends the collector and compares what it got with the case.
    pub fn end(self) -> Result<(), String> {
        self.over.store(true, Ordering::SeqCst);
        // The listener waits for one more connection.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        self.thread.join().map_err(|_| "the collector failed")?;
        let got = std::mem::take(&mut *self.got.lock().expect("the requests"));
        compare(&self.want, &self.secrets, &got)
    }
}

/// Reads one request and answers it.
fn take(mut stream: TcpStream, status: i64) -> io::Result<Request> {
    stream.set_read_timeout(Some(LIMIT))?;
    let mut from = BufReader::new(&stream);
    let mut line = String::new();
    from.read_line(&mut line)?;
    let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
    let mut size = 0;
    loop {
        line.clear();
        from.read_line(&mut line)?;
        let Some((name, value)) = line.split_once(':') else {
            break;
        };
        if name.eq_ignore_ascii_case("content-length") {
            size = value.trim().parse().map_err(io::Error::other)?;
        }
    }
    let mut body = vec![0; size];
    from.read_exact(&mut body)?;
    write!(
        stream,
        "HTTP/1.1 {status} Answer\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )?;
    Ok((path, String::from_utf8(body).map_err(io::Error::other)?))
}

fn compare(want: &Value, secrets: &[String], got: &[Request]) -> Result<(), String> {
    let mut spans = Vec::new();
    let mut logs = Vec::new();
    for (path, body) in got {
        if let Some(secret) = secrets.iter().find(|secret| body.contains(*secret)) {
            return Err(format!("the collector got the secret {secret}: {body}"));
        }
        let body: Value = serde_json::from_str(body).map_err(|e| format!("{e} in {body}"))?;
        // In the text of the body a quote, a backslash or a line feed of the
        // secret is escaped.
        if let Some(secret) = secrets.iter().find(|secret| holds(&body, secret)) {
            return Err(format!("the collector got the secret {secret}: {body}"));
        }
        match path.as_str() {
            "/v1/traces" => spans.extend(items(&body, "resourceSpans", "scopeSpans", "spans")),
            "/v1/logs" => logs.extend(items(&body, "resourceLogs", "scopeLogs", "logRecords")),
            _ => return Err(format!("the collector got a request for {path}")),
        }
    }
    let root = valid(&spans, &logs)?;
    if let Some(want) = want.get("root") {
        same_span(want, root, &spans).map_err(|e| format!("{e}, in the spans {}", json!(spans)))?;
    }
    if let Some(want) = want.get("logs") {
        logs.sort_by_key(|log| number(&log["timeUnixNano"]));
        same_logs(want, &logs, &spans).map_err(|e| format!("{e}, in the logs {}", json!(logs)))?;
    }
    Ok(())
}

/// Whether a string of the value contains the secret.
fn holds(value: &Value, secret: &str) -> bool {
    match value {
        Value::String(text) => text.contains(secret),
        Value::Array(list) => list.iter().any(|value| holds(value, secret)),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| key.contains(secret) || holds(value, secret)),
        _ => false,
    }
}

/// The spans or the log records of a request.
fn items(body: &Value, resource: &str, scope: &str, name: &str) -> Vec<Value> {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let resources = list(&body[resource]).into_iter();
    resources
        .flat_map(|resource| list(&resource[scope]))
        .flat_map(|scope| list(&scope[name]))
        .collect()
}

/// A number of 64 bits, which OTLP writes as a string.
fn number(value: &Value) -> i64 {
    let text = value.as_str().and_then(|text| text.parse().ok());
    text.or(value.as_i64()).unwrap_or(-1)
}

/// Checks the ids, the trace and the times, and gives the root.
fn valid<'a>(spans: &'a [Value], logs: &[Value]) -> Result<&'a Value, String> {
    let id = |value: &Value, digits: usize| {
        value.as_str().is_some_and(|text| {
            text.len() == digits
                && text.bytes().all(|b| b.is_ascii_hexdigit())
                && text.bytes().any(|b| b != b'0')
        })
    };
    let mut roots = spans.iter().filter(|s| s.get("parentSpanId").is_none());
    let (Some(root), None) = (roots.next(), roots.next()) else {
        return Err(format!("expected one root in the spans {}", json!(spans)));
    };
    let mut ids = BTreeSet::new();
    for span in spans {
        if !id(&span["spanId"], 16) || !ids.insert(span["spanId"].as_str()) {
            return Err(format!(
                "the id of a span is not valid or not its own: {span}"
            ));
        }
        if span["parentSpanId"].is_null() {
            continue;
        }
        let parent = spans.iter().find(|s| s["spanId"] == span["parentSpanId"]);
        let parent = parent.ok_or_else(|| format!("the parent of a span is not there: {span}"))?;
        let time = |span: &Value| {
            let [start, end] = ["startTimeUnixNano", "endTimeUnixNano"].map(|k| number(&span[k]));
            (start, Reverse(end))
        };
        let ((start, end), (from, to)) = (time(span), time(parent));
        if start < from || end < to || start > end.0 {
            return Err(format!("a span is not in the time of its parent: {span}"));
        }
        // Spans that are the parents of each other lead to no root.
        let mut top = span;
        for _ in 0..spans.len() {
            let next = spans.iter().find(|s| s["spanId"] == top["parentSpanId"]);
            top = next.unwrap_or(top);
        }
        if top["spanId"] != root["spanId"] {
            return Err(format!("the root is not above a span: {span}"));
        }
    }
    for item in spans.iter().chain(logs) {
        if !id(&item["traceId"], 32) || item["traceId"] != root["traceId"] {
            return Err(format!("expected the trace of the root in {item}"));
        }
    }
    for log in logs {
        if !ids.contains(&log["spanId"].as_str()) {
            return Err(format!("the span of a log record is not there: {log}"));
        }
    }
    Ok(root)
}

/// The attributes by name, with their values as a case writes them.
fn attributes(of: &Value) -> Map<String, Value> {
    fn plain(value: &Value) -> Value {
        if let Some(number) = value.get("intValue") {
            return self::number(number).into();
        }
        if let Some(list) = value["arrayValue"]["values"].as_array() {
            return list.iter().map(plain).collect();
        }
        let scalar = value.get("stringValue").or(value.get("boolValue"));
        scalar.unwrap_or(value).clone()
    }
    let list = of["attributes"].as_array();
    let pairs = list.into_iter().flatten().map(|pair| {
        let key = pair["key"].as_str().unwrap_or_default();
        (key.to_owned(), plain(&pair["value"]))
    });
    pairs.collect()
}

/// Compares the attributes that a case names. One that is null is absent.
fn same_attributes(want: &Value, got: &Value) -> Result<(), String> {
    let has = attributes(got);
    for (name, value) in want["attributes"].as_object().into_iter().flatten() {
        let got = has.get(name).unwrap_or(&Value::Null);
        if got != value {
            return Err(format!("expected {value} as {name}, got {got}"));
        }
    }
    Ok(())
}

fn same_span(want: &Value, got: &Value, spans: &[Value]) -> Result<(), String> {
    let name = &want["name"];
    if *name != got["name"] {
        return Err(format!("expected the span {name}, got {}", got["name"]));
    }
    let of = |e| format!("{e} of the span {name}");
    same_attributes(want, got).map_err(of)?;
    // The code 2 is `Error`.
    let failed = got["status"]["code"] == 2;
    let error = attributes(got).remove("error.type").unwrap_or(Value::Null);
    let message = &got["status"]["message"];
    if want["error"] != error || failed == error.is_null() {
        let status = &got["status"];
        return Err(of(format!(
            "expected {} as the error, got {error} and {status}",
            want["error"]
        )));
    }
    if want.get("message").is_some_and(|want| want != message) {
        return Err(of(format!(
            "expected the message {}, got {message}",
            want["message"]
        )));
    }
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let (want_events, events) = (list(&want["events"]), list(&got["events"]));
    if want_events.len() != events.len() {
        return Err(of(format!("expected {} events", want_events.len())));
    }
    for (want, got) in want_events.iter().zip(&events) {
        if want["name"] != got["name"] {
            let (want, got) = (&want["name"], &got["name"]);
            return Err(of(format!("expected the event {want}, got {got}")));
        }
        same_attributes(want, got).map_err(of)?;
    }
    let children = spans.iter();
    let mut children: Vec<&Value> = children
        .filter(|s| s["parentSpanId"] == got["spanId"])
        .collect();
    children.sort_by_cached_key(|span| {
        let has = attributes(span);
        let int = |name| has.get(name).map_or(-1, number);
        (
            has.get("code.file.path").map(ToString::to_string),
            [
                int("code.line.number"),
                int("code.column.number"),
                int("runcil.index"),
                number(&span["startTimeUnixNano"]),
            ],
        )
    });
    let want_children = list(&want["children"]);
    if want_children.len() != children.len() {
        let names: Vec<_> = children.iter().map(|span| &span["name"]).collect();
        let count = want_children.len();
        return Err(of(format!("expected {count} children, got {names:?}")));
    }
    let mut pairs = want_children.iter().zip(children);
    pairs.try_for_each(|(want, got)| same_span(want, got, spans))
}

/// Joins the pieces of each stream of a span into one record, at the place of
/// the first piece of the span, with that of `stdout` before `stderr`.
fn joined(logs: &[Value]) -> Vec<Value> {
    let stream = |log: &Value| attributes(log).get("log.iostream").map(ToString::to_string);
    let mut out: Vec<Value> = Vec::new();
    for log in logs {
        let Some(own) = stream(log) else {
            out.push(log.clone());
            continue;
        };
        let same = |other: &Value| other["spanId"] == log["spanId"];
        let first = out.iter().position(|o| same(o) && stream(o).is_some());
        let piece = out
            .iter_mut()
            .find(|o| same(o) && stream(o).as_ref() == Some(&own));
        if let Some(piece) = piece {
            let text = |log: &Value| log["body"]["stringValue"].as_str().map(str::to_owned);
            let whole = text(piece).unwrap_or_default() + &text(log).unwrap_or_default();
            piece["body"]["stringValue"] = json!(whole);
        } else if let Some(first) = first {
            let before = stream(&out[first]) < Some(own);
            out.insert(first + usize::from(!before), log.clone());
        } else {
            out.push(log.clone());
        }
    }
    out
}

fn same_logs(want: &Value, got: &[Value], spans: &[Value]) -> Result<(), String> {
    let want = want.as_array().ok_or("expected a list of logs")?;
    let got = &joined(got);
    if want.len() != got.len() {
        return Err(format!("expected {} log records", want.len()));
    }
    for (want, got) in want.iter().zip(got) {
        let span = spans.iter().find(|s| s["spanId"] == got["spanId"]);
        let pairs = [
            ("severity", &got["severityNumber"]),
            ("body", &got["body"]["stringValue"]),
            ("span", &span.unwrap_or(&Value::Null)["name"]),
        ];
        for (key, got) in pairs {
            if want[key] != *got {
                return Err(format!("expected {} as {key}, got {got}", want[key]));
            }
        }
        same_attributes(want, got)?;
    }
    Ok(())
}

#[test]
fn a_collector_finds_what_no_case_expects() {
    let span = |id: u64, parent: Option<u64>| {
        let mut span = json!({
            "traceId": format!("{:032x}", 1), "spanId": format!("{id:016x}"),
            "startTimeUnixNano": "1", "endTimeUnixNano": "2", "name": "exec",
        });
        if let Some(parent) = parent {
            span["parentSpanId"] = json!(format!("{parent:016x}"));
        }
        span
    };
    let sent = |spans: &[Value]| {
        let body = json!({"resourceSpans": [{"scopeSpans": [{"spans": spans}]}]});
        ("/v1/traces".to_owned(), body.to_string())
    };
    let check = |spans: &[Value], secrets: &[String]| compare(&json!({}), secrets, &[sent(spans)]);

    assert_eq!(check(&[span(1, None), span(2, Some(1))], &[]), Ok(()));
    let own = check(&[span(1, None), span(2, Some(2))], &[]).unwrap_err();
    assert!(own.starts_with("the root is not above a span"), "{own}");
    let ring = [span(1, None), span(2, Some(3)), span(3, Some(2))];
    let ring = check(&ring, &[]).unwrap_err();
    assert!(ring.starts_with("the root is not above a span"), "{ring}");

    let mut leak = span(1, None);
    leak["name"] = json!("a \"quoted\"\nvalue");
    let leak = check(&[leak], &["\"quoted\"\nvalue".to_owned()]).unwrap_err();
    assert!(leak.starts_with("the collector got the secret"), "{leak}");

    let piece = |stream: &str, text: &str| {
        let name = json!({"key": "log.iostream", "value": {"stringValue": stream}});
        json!({"spanId": "1", "attributes": [name], "body": {"stringValue": text}})
    };
    let pieces = [
        piece("stderr", "b"),
        piece("stdout", "a"),
        piece("stderr", "c"),
    ];
    let bodies = |logs: &[Value]| -> Vec<Value> {
        let joined = joined(logs);
        joined
            .iter()
            .map(|log| log["body"]["stringValue"].clone())
            .collect()
    };
    assert_eq!(bodies(&pieces), ["a", "bc"]);
    let pieces = [piece("stdout", "a"), piece("stderr", "b")];
    assert_eq!(bodies(&pieces), ["a", "b"]);
}
