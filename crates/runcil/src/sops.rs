//! The one encrypted file that a caller names with --sops-file. Never put
//! input, provider diagnostics or a decoded value in an error.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Stdio;

use serde::de::{self, Deserialize, Deserializer, MapAccess, Visitor};

use crate::Failure;

const INPUT_LIMIT: u64 = 1 << 20;
const OUTPUT_LIMIT: u64 = 64 << 10;

fn refused(reason: &str) -> Failure {
    Failure::Refused(format!("runcil: --sops-file: {reason}"))
}

/// Resolve the public paths before asking the provider. It gets precisely
/// the bytes we inspected, even if the file is replaced during the run.
pub fn values(path: &Path, names: &[String]) -> Result<Vec<u8>, Failure> {
    let bad = || refused("expected a regular file with one encrypted YAML mapping");
    if !matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("yml" | "yaml")
    ) {
        return Err(bad());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| bad())?;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= INPUT_LIMIT)
    {
        return Err(bad());
    }
    let mut encrypted = String::new();
    file.take(INPUT_LIMIT + 1)
        .read_to_string(&mut encrypted)
        .map_err(|_| bad())?;
    if encrypted.len() > INPUT_LIMIT as usize {
        return Err(bad());
    }
    let fields = rcl_convert::sops_bindings(&encrypted).ok_or_else(bad)?;
    if fields.len() != names.len() || names.iter().any(|name| !fields.contains_key(name)) {
        return Err(refused(
            "the protected fields must match the secrets of the scenario",
        ));
    }
    let reply = decrypt(encrypted.as_bytes())?;
    let invalid = || refused("expected one string for each protected field");
    let mut data: Data = serde_json::from_slice(&reply).map_err(|_| invalid())?;
    let mut result = BTreeMap::new();
    for (name, keys) in fields {
        let value = data.remove(&keys).ok_or_else(invalid)?;
        result.insert(name, value);
    }
    if !data.empty() {
        return Err(invalid());
    }
    serde_json::to_vec(&result).map_err(|_| invalid())
}

fn decrypt(input: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut child = crate::vault::scenario_command("sops")
        .args(["decrypt", "--input-type", "yaml", "--output-type", "json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| refused("could not start sops"))?;
    let mut stdin = child.stdin.take().expect("piped input");
    let mut stdout = child.stdout.take().expect("piped output");
    let mut reply = Vec::new();
    let ok = std::thread::scope(|scope| {
        // Read while writing, including when a provider fails before it
        // has read all its input. Close both ends before waiting for it.
        let writer = scope.spawn(move || stdin.write_all(input));
        let read = (&mut stdout).take(OUTPUT_LIMIT + 1).read_to_end(&mut reply);
        drop(stdout);
        if read.is_err() || reply.len() > OUTPUT_LIMIT as usize {
            let _ = child.kill();
        }
        let status = child.wait();
        writer.join().is_ok_and(|s| s.is_ok())
            && read.is_ok()
            && reply.len() <= OUTPUT_LIMIT as usize
            && status.is_ok_and(|s| s.success())
    });
    if !ok {
        return Err(refused(
            "sops did not return a complete reply within 64 KiB. Reading standard input requires SOPS 3.10 or later",
        ));
    }
    Ok(reply)
}

/// Only strings and nonempty objects, with no duplicate key at any depth.
/// An ordinary JSON map would silently keep the last of two values.
enum Data {
    Text(String),
    Object(BTreeMap<String, Data>),
}

impl Data {
    fn empty(&self) -> bool {
        matches!(self, Self::Object(object) if object.is_empty())
    }

    fn remove(&mut self, keys: &[String]) -> Option<String> {
        let Self::Object(object) = self else {
            return None;
        };
        let (key, rest) = keys.split_first()?;
        if rest.is_empty() {
            let Self::Text(value) = object.remove(key)? else {
                return None;
            };
            return Some(value);
        }
        let child = object.get_mut(key)?;
        let value = child.remove(rest)?;
        if child.empty() {
            object.remove(key);
        }
        Some(value)
    }
}

impl<'de> Deserialize<'de> for Data {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Field;
        impl<'de> Visitor<'de> for Field {
            type Value = Data;

            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a string or an object")
            }

            fn visit_str<E: de::Error>(self, text: &str) -> Result<Data, E> {
                Ok(Data::Text(text.to_owned()))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Data, A::Error> {
                let mut fields = BTreeMap::new();
                while let Some((name, value)) = map.next_entry()? {
                    if fields.insert(name, value).is_some() {
                        return Err(de::Error::custom("duplicate field"));
                    }
                }
                if fields.is_empty() {
                    return Err(de::Error::custom("empty object"));
                }
                Ok(Data::Object(fields))
            }
        }
        deserializer.deserialize_any(Field)
    }
}
