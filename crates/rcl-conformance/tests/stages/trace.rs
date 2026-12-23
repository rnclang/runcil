//! Looks for the value of a secret in what a program writes.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Command, Output};

use rcl_value::value::base64;

/// Every secret of a scenario starts with this text, so a part of a value is
/// found too.
pub const MARK: &str = "zq7Walk9";

/// A secret that is a number, for the errors of arithmetic.
pub const NUMBER: &str = "7042917305817";

/// Where `text` shows a part of a secret, as it is or in an encoding.
pub fn trace(text: &str) -> Option<String> {
    let mark = MARK.as_bytes();
    let mut needles = vec![NUMBER.to_owned()];
    // The three ways in which the bytes can fall into the groups of base64.
    // The first and the last group hold bits of their neighbors.
    for before in 0..3 {
        let bytes = [&vec![b'x'; before][..], mark].concat();
        let whole = base64::encode(&bytes);
        needles.push(whole[4..whole.len() - 4].to_owned());
    }
    needles.push(mark.iter().map(|b| format!("{b:02x}")).collect());
    for separator in [",", ", "] {
        let numbers: Vec<String> = mark.iter().map(u8::to_string).collect();
        needles.push(numbers.join(separator));
    }
    let lower = text.to_lowercase();
    text.lines()
        .zip(lower.lines())
        .find(|(line, lower)| {
            lower.contains(&MARK.to_lowercase()) || needles.iter().any(|n| line.contains(&**n))
        })
        .map(|(line, _)| line.to_owned())
}

pub fn all_output(output: &Output) -> String {
    let [out, err] = [&output.stdout, &output.stderr].map(|b| String::from_utf8_lossy(b));
    format!("{out}\n{err}")
}

/// Takes the terminal of the test from a program, which would ask there.
pub fn detach(command: &mut Command) {
    // SAFETY: setsid(2) is async-signal-safe. A new child leads no process
    // group, so it does not fail.
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
}

#[test]
fn a_trace_of_a_secret_is_found_in_every_encoding() {
    for shown in [
        "a zq7Walk9Token b",
        "header ZQ7WALK9TOKEN",
        "\"zq7Walk9",
        NUMBER,
        &base64::encode(b"zq7Walk9Token"),
        &base64::encode(b"a zq7Walk9Token"),
        &base64::encode(b"ab zq7Walk9Token"),
        "7a713757616c6b39",
        "[122, 113, 55, 87, 97, 108, 107, 57]",
    ] {
        assert!(trace(&format!("one\n{shown}\nthree")).is_some(), "{shown}");
    }
    assert_eq!(trace("{\"$redacted\":true} zq7walk 704291"), None);
}
