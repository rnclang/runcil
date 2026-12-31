//! File-backed TLS tasks for a single name. The target handles the key.

use crate::args::Args;
use crate::modules::{Op, optional_string, required, required_path};
use crate::play::{Play, Reason};
use crate::source::Step;

const NAMES: [&str; 3] = ["openssl_privatekey", "openssl_csr", "x509_certificate"];

pub fn short_name(module: &str) -> Option<&'static str> {
    let name = module.strip_prefix("community.crypto.").unwrap_or(module);
    NAMES.into_iter().find(|&s| s == name)
}

/// An unsupported task can carry a passphrase or a key. Even a commented
/// copy of the input would put that value in the exported source.
pub fn omit_source(lines: &[&str]) -> bool {
    lines
        .iter()
        .any(|line| NAMES.iter().any(|name| line.contains(name)))
        && lines.iter().any(|line| {
            line.contains("passphrase")
                || line.contains("privatekey_content")
                || line.contains("PRIVATE KEY-----")
        })
}

fn days(spec: &str) -> Option<u32> {
    let text = spec.strip_prefix('+')?.strip_suffix('d')?;
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|n| (1..=36500).contains(n))
}

pub fn convert(
    p: &mut Play<'_>,
    module: &str,
    args: &mut Args,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    if args
        .get(&["state"])
        .is_some_and(|s| s.literal_text() != Some("present"))
    {
        return Err("only a present TLS file is converted".into());
    }
    let op = match module {
        "openssl_privatekey" => "privateKey",
        "openssl_csr" => "request",
        "x509_certificate" => "selfSigned",
        _ => unreachable!(),
    };
    let mode = args
        .get(&["mode"])
        .ok_or("give the TLS file an explicit mode")?;
    let mode = p.mode(&mode, line)?;
    if !matches!(mode.as_str(), "0o600" | "0o640") && (op == "privateKey" || mode != "0o644") {
        return Err("give the TLS file 0600, 0640 or, for a public file, 0644".into());
    }
    let path = required_path(p, args, &["path"], line)?;
    let tls = p.import("std/tls");
    let mut step = Step::new(&format!("{tls}.{op}"), Some(path.clone()));
    if op == "privateKey" {
        if args
            .get(&["type"])
            .is_some_and(|s| s.literal_text() != Some("RSA"))
            || args
                .get(&["size"])
                .is_some_and(|s| s.literal_text() != Some("4096"))
        {
            return Err("only a 4096-bit RSA key is converted".into());
        }
        p.note(
            line,
            "an incompatible existing key stops the run instead of being replaced".into(),
        );
    } else {
        let key = required_path(p, args, &["privatekey_path"], line)?;
        if path == key {
            return Err("the key and the TLS file need different paths".into());
        }
        if op == "request" {
            step.prop("commonName", required(p, args, &["common_name"], line)?);
        } else {
            if !args
                .get(&["provider"])
                .is_some_and(|s| s.literal_text() == Some("selfsigned"))
            {
                return Err("only the selfsigned certificate provider is converted".into());
            }
            let request = required_path(p, args, &["csr_path"], line)?;
            if request == path || request == key {
                return Err("the request needs its own path".into());
            }
            let lifetime = args
                .get(&["selfsigned_not_after"])
                .and_then(|a| days(a.literal_text()?))
                .ok_or("give selfsigned_not_after in whole days, such as +90d")?;
            step.prop("request", request);
            step.prop("days", lifetime.to_string());
        }
        step.prop("key", key);
    }
    optional_string(p, args, &["owner"], "owner", &mut step, line)?;
    optional_string(p, args, &["group"], "group", &mut step, line)?;
    step.prop("mode", mode);
    Ok(vec![Op::host(step)])
}
