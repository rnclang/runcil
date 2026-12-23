//! Streams on the machine of the program (network.md, section 10): a file
//! as the content of another file, as the input of a process and as the body
//! of a request. The run cases use scripted machines, which read no file.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::{fs, thread};

use serde_json::{Value, json};

use super::tool::Runner;

const MAIN: &str = r#"param dir: string
param url: string

fs.stream "$dir/source" as source

file "$dir/copy" as copy:
    content: source.output

file "$dir/copy" as again:
    content: source.output

exec "cksum" as executed:
    stdin: source.output
    readOnly: true

sh "cksum | cat" as piped:
    stdin: source.output
    readOnly: true

probe "cksum" as probed:
    stdin: source.output

http.put url as sent:
    body: source.output

output:
    changed: [copy.changed, again.changed]
    sums: unique([executed.text, piped.text, probed.text])
    status: sent.statusCode
"#;

/// More than one piece of 64 KiB, with bytes that are no text.
fn content() -> Vec<u8> {
    (0..200_000_u32).flat_map(|n| n.to_le_bytes()).collect()
}

/// Answers one request in a thread of its own, which sends the body. A
/// program that fails before the request leaves the thread waiting, so the
/// test does not join it.
fn serve(listener: TcpListener) -> Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a connection");
        let mut reader = BufReader::new(stream.try_clone().expect("a second handle"));
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("a header");
            let line = line.trim_end().to_lowercase();
            if let Some(value) = line.strip_prefix("content-length: ") {
                length = value.parse().expect("a length");
            } else if line.is_empty() {
                break;
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).expect("the body");
        stream
            .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .expect("an answer");
        let _ = sender.send(body);
    });
    receiver
}

#[test]
fn a_stream_reaches_a_file_a_process_and_a_request_in_both_link_modes() {
    let cli = Runner::new("streams");
    let source = content();
    for link in ["objects", "merged"] {
        let root = cli.write_project(link, &[("main.rcl".to_owned(), MAIN.to_owned())]);
        fs::write(root.join("source"), &source).expect("the source");
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = listener.local_addr().expect("an address");
        let bodies = serve(listener);
        let output = cli
            .command(&root)
            .args(["run", "--link", link, "main.rcl", "--dir"])
            .arg(&root)
            .arg(format!("--url=http://{address}/source"))
            .stdin(Stdio::null())
            .output()
            .expect("runcil run");
        let errors = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{link}: {errors}");
        let body = bodies.recv().expect("a request");
        assert!(body == source, "{link}: the body has {} bytes", body.len());
        let copy = fs::read(root.join("copy")).expect("the copy");
        assert!(copy == source, "{link}: the copy has {} bytes", copy.len());
        let sum = Command::new("cksum")
            .stdin(fs::File::open(root.join("source")).expect("the source"))
            .output()
            .expect("cksum");
        let sum = String::from_utf8(sum.stdout).expect("UTF-8");
        let output: Value = serde_json::from_slice(&output.stdout).expect("an output");
        assert_eq!(
            output,
            json!({"changed": [true, false], "sums": [sum.trim_end()], "status": 201}),
            "{link}"
        );
    }
}
