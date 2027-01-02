//! `runcil.yaml`, the manifest at the root of a project (project.md,
//! section 2). Its schema is spec/project/runcil.schema.json of the
//! specification.

mod packages;

pub use packages::{Dependency, Package, Pin, Pins, parse_lock, valid_range, version_matches};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use rcl_diag::Code;
use rcl_lint::Level;

use crate::wrapper::Connect;
use crate::yaml::{self, At, Key, Node, Plain, Value};

/// The name of the manifest in the root of a project.
pub const MANIFEST: &str = "runcil.yaml";

/// The name of the lock file next to it, which names the packages as they
/// were fetched (project.md, section 1).
pub const LOCK: &str = "runcil.lock";

/// The language version that this crate implements.
const LANGUAGE: i64 = 1;

/// The manifest of a project. The default is that of a project without
/// `runcil.yaml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    /// Direct dependencies. Each package supplies its own set for its imports.
    pub packages: BTreeMap<String, Dependency>,
    /// Packages for which the project explicitly allows native code.
    pub native: HashSet<String>,
    /// Versions and digests in the adjacent lock file, if any.
    pub pins: Pins,
    /// The sources of the secrets of an entry scenario, by the names of the
    /// secrets (secrets.md, section 8).
    pub secrets: BTreeMap<String, SecretSource>,
    /// `limits.maxFileSize`: the largest size of one file, in bytes.
    pub max_file_size: Option<u64>,
    /// `limits.maxProjectSize`: the largest size of all files together, in
    /// bytes.
    pub max_project_size: Option<u64>,
    /// The levels of the lint rules, by the names of the rules. A rule that
    /// is not here has the level `advice`.
    pub lint: HashMap<String, Level>,
    /// The project default for connections made by an inventory wrapper.
    pub connect: Option<Connect>,
    /// `ansible.accept`: the files of Ansible whose places without a form in
    /// the language the project accepts.
    pub accept: Vec<Accepted>,
}

/// An entry of `ansible.accept`, with its place in the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    /// The path of the file, from the root of the project.
    pub path: String,
    /// The line.
    pub line: usize,
    /// The column.
    pub column: usize,
}

/// Where the value of a secret comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretSource {
    /// The environment variable of this name.
    Env(String),
    /// The file at this path, relative to the root of the project.
    File(String),
    /// The standard output of this program with its arguments. It has at
    /// least one element.
    Command(Vec<String>),
    /// A field of a secret in a server of Vault.
    Vault(VaultField),
}

/// A field of a secret that an engine of the type KV of a server of Vault
/// keeps (secrets.md, section 8.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultField {
    /// The path where the engine is mounted.
    pub mount: String,
    /// The path of the secret in the engine.
    pub path: String,
    /// The name of the field.
    pub field: String,
    /// The version of the engine, 1 or 2.
    pub kv: u8,
}

/// An error of the manifest, at a line and a column of the file, both
/// counted from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    /// The line.
    pub line: usize,
    /// The column, in characters.
    pub column: usize,
    /// The code, where values.md gives one.
    pub code: Option<Code>,
    /// What is wrong.
    pub message: String,
}

impl ManifestError {
    pub(crate) fn new((line, column): At, code: Option<Code>, message: impl Into<String>) -> Self {
        Self {
            line,
            column,
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ManifestError {
    /// Writes `line:column: error CODE: message`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: error", self.line, self.column)?;
        if let Some(code) = self.code {
            write!(f, " {code}")?;
        }
        write!(f, ": {}", self.message)
    }
}

impl Manifest {
    /// Reads the bytes of `runcil.yaml` for this version of the tool.
    ///
    /// # Errors
    ///
    /// As for [`Manifest::parse_for`].
    pub fn parse(bytes: &[u8]) -> Result<Self, Vec<ManifestError>> {
        Self::parse_for(bytes, Some(crate::VERSION))
    }

    /// Reads the bytes of `runcil.yaml` for the tool with this version. Without
    /// one, the key `tool` accepts every version.
    ///
    /// # Errors
    ///
    /// Every error of the file in the order of their places. After an error
    /// of the YAML syntax nothing more is read. A tool that the project does
    /// not accept is the only error: it need not know every key (project.md,
    /// section 2.6).
    pub fn parse_for(bytes: &[u8], tool: Option<&str>) -> Result<Self, Vec<ManifestError>> {
        let mut check = Check { errors: Vec::new() };
        let mut manifest = Self::default();
        match yaml::parse(bytes, &mut check.errors) {
            Ok(root) => {
                if let Some(error) = tool.and_then(|tool| not_accepted(&root, tool)) {
                    return Err(vec![error]);
                }
                check.manifest(&root, &mut manifest);
            }
            Err(error) => check.errors.push(error),
        }
        if check.errors.is_empty() {
            return Ok(manifest);
        }
        check.errors.sort_by_key(|e| (e.line, e.column));
        Err(check.errors)
    }
}

/// The number of bytes of a size (tool.md, section "Limits of size"):
/// digits with an optional unit, above zero. `None` for another text and
/// for a number that 64 bits do not hold.
pub fn parse_size(text: &str) -> Option<u64> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let unit = match &text[digits..] {
        "" | "B" => 1,
        "KiB" => 1 << 10,
        "MiB" => 1 << 20,
        "GiB" => 1 << 30,
        "TiB" => 1 << 40,
        _ => return None,
    };
    let bytes = text[..digits].parse::<u64>().ok()?.checked_mul(unit)?;
    (bytes != 0).then_some(bytes)
}

/// Compares the nodes of the document with the schema and collects the
/// errors.
struct Check {
    errors: Vec<ManifestError>,
}

impl Check {
    /// An error of the specification of the manifest, which has no code.
    fn error(&mut self, at: At, message: impl Into<String>) {
        self.errors.push(ManifestError::new(at, None, message));
    }

    /// A value of a wrong type, an unknown or missing key, or a number
    /// outside of its range.
    fn misfit(&mut self, at: At, message: impl Into<String>) {
        let code = Some(Code::InvalidExternalData);
        self.errors.push(ManifestError::new(at, code, message));
    }

    /// The entries of a mapping. `what` starts the message of the error.
    fn map<'n>(&mut self, node: &'n Node, what: &str) -> Option<&'n [(Key, Node)]> {
        match &*node.value {
            Value::Map(entries) => return Some(entries),
            Value::Invalid => {}
            _ => self.misfit(node.at, format!("{what} is a mapping")),
        }
        None
    }

    fn unknown(&mut self, key: &Key, place: &str, known: &str) {
        let message = format!("{place} has no key {}; the keys are {known}", key.text);
        self.misfit(key.at, message);
    }

    fn string(&mut self, node: &Node, what: &str) -> Option<String> {
        match &*node.value {
            Value::Text(text) => return Some(text.clone()),
            Value::Plain(text) => match yaml::resolve(text) {
                Plain::Text => return Some(text.clone()),
                Plain::Null => self.misfit(node.at, format!("{what} is a string, not null")),
                Plain::Bool | Plain::Int(_) | Plain::Float => {
                    self.misfit(node.at, format!("{what} is a string: put {text} in quotes"))
                }
            },
            Value::Invalid => {}
            _ => self.misfit(node.at, format!("{what} is a string")),
        }
        None
    }

    /// A string with at least one character.
    fn filled(&mut self, node: &Node, what: &str) -> Option<String> {
        let text = self.string(node, what)?;
        if text.is_empty() {
            self.error(node.at, format!("{what} is empty"));
            return None;
        }
        Some(text)
    }

    /// The strings of a list.
    fn strings(&mut self, node: &Node, what: &str) -> Option<Vec<(At, String)>> {
        match &*node.value {
            Value::List(items) => {
                let what = format!("an element of {what}");
                let texts: Vec<_> = items
                    .iter()
                    .map(|item| Some((item.at, self.string(item, &what)?)))
                    .collect();
                texts.into_iter().collect()
            }
            Value::Invalid => None,
            _ => {
                self.misfit(node.at, format!("{what} is a list of strings"));
                None
            }
        }
    }

    fn manifest(&mut self, root: &Node, manifest: &mut Manifest) {
        let Some(entries) = self.map(root, "the manifest") else {
            return;
        };
        if !entries.iter().any(|(key, _)| key.text == "language") {
            let message = format!("the key language is missing: language: {LANGUAGE}");
            self.misfit(root.at, message);
        }
        for (key, node) in entries {
            match key.text.as_str() {
                "language" => self.language(node),
                "tool" => self.tool(node),
                "packages" => self.packages(node, &mut manifest.packages, true),
                "allow" => self.allow(node, &mut manifest.native),
                "secrets" => self.secrets(node, manifest),
                "limits" => self.limits(node, manifest),
                "lint" => self.lint(node, manifest),
                "inventory" => self.inventory(node, manifest),
                "ansible" => self.ansible(node, manifest),
                _ => self.unknown(
                    key,
                    "the manifest",
                    "language, tool, packages, allow, secrets, limits, lint, inventory and ansible",
                ),
            }
        }
    }

    fn tool(&mut self, node: &Node) {
        if let Some(range) = self.string(node, "tool") {
            self.range(node.at, &range);
        }
    }

    fn range(&mut self, at: At, range: &str) {
        if !is_range(range) {
            let message =
                format!("{range:?} is no range of versions, such as \"^1.2\" or \"1.4.2\"");
            self.error(at, message);
        }
    }

    fn language(&mut self, node: &Node) {
        let version = match &*node.value {
            Value::Plain(text) => match yaml::resolve(text) {
                Plain::Int(version) => Some(version),
                _ => None,
            },
            Value::Invalid => return,
            _ => None,
        };
        match version {
            Some(Some(LANGUAGE)) => {}
            Some(_) => self.error(
                node.at,
                format!("runcil implements the language version {LANGUAGE} only"),
            ),
            None => self.misfit(node.at, "language is an integer"),
        }
    }

    fn packages(&mut self, node: &Node, into: &mut BTreeMap<String, Dependency>, local: bool) {
        for (key, source) in self.map(node, "packages").unwrap_or_default() {
            self.package_name(key.at, &key.text);
            let what = format!("the source of the package {}", key.text);
            let Some(entries) = self.map(source, &what) else {
                continue;
            };
            let mut given = HashSet::new();
            let (mut git, mut version, mut path) = (None, None, None);
            for (key, value) in entries {
                let name = key.text.as_str();
                given.insert(name);
                match name {
                    "git" => {
                        git = self.filled(value, "git");
                    }
                    "version" => {
                        if let Some(range) = self.string(value, "version") {
                            self.range(value.at, &range);
                            version = Some(range);
                        }
                    }
                    "path" => {
                        path = self.string(value, "path");
                        if !local {
                            self.error(value.at, "a package dependency needs git and version");
                        }
                        if let Some(path) = &path
                            && !path.starts_with("./")
                            && !path.starts_with("../")
                        {
                            self.error(value.at, "path starts with ./ or ../");
                        }
                    }
                    _ => self.unknown(key, "the source of a package", "git, version and path"),
                }
            }
            if let Some(path) = path {
                into.insert(key.text.clone(), Dependency::Path(path));
            } else if let (Some(git), Some(version)) = (git, version) {
                into.insert(key.text.clone(), Dependency::Git { git, version });
            }
            let git = given.contains("git") && given.contains("version");
            let path = given.contains("path");
            let both = path && (given.contains("git") || given.contains("version"));
            if both || !(git || path) {
                self.error(source.at, format!("{what} is git and version, or path"));
            }
        }
    }

    fn package_name(&mut self, at: At, name: &str) {
        let part = |part: &str| {
            part.starts_with(|c: char| c.is_ascii_lowercase())
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        };
        if name.starts_with("std/") {
            let message = format!("{name} is a standard package, which needs no entry");
            self.error(at, message);
        } else if !name
            .split_once('/')
            .is_some_and(|(a, b)| part(a) && part(b))
        {
            let message = format!(
                "{name:?} is no name of a package: two parts with a / between them, \
                 of lower-case letters, digits and hyphens"
            );
            self.error(at, message);
        }
    }

    fn allow(&mut self, node: &Node, seen: &mut HashSet<String>) {
        for (key, value) in self.map(node, "allow").unwrap_or_default() {
            if key.text != "native" {
                self.unknown(key, "allow", "native");
                continue;
            }
            for (at, name) in self.strings(value, "native").unwrap_or_default() {
                self.package_name(at, &name);
                if !seen.insert(name.clone()) {
                    self.error(at, format!("native names {name} twice"));
                }
            }
        }
    }

    fn secrets(&mut self, node: &Node, manifest: &mut Manifest) {
        for (key, node) in self.map(node, "secrets").unwrap_or_default() {
            let name = &key.text;
            let first = |c: char| c.is_ascii_alphabetic() || c == '_';
            if !name.starts_with(first) || !name.chars().all(|c| first(c) || c.is_ascii_digit()) {
                self.error(key.at, format!("{name:?} is no name of a secret"));
            }
            let what = format!("the source of the secret {name}");
            let Some(entries) = self.map(node, &what) else {
                continue;
            };
            if entries.len() != 1 {
                let message = format!("{what} has one key: env, file, command or vault");
                self.error(node.at, message);
            }
            for (key, value) in entries {
                let source = match key.text.as_str() {
                    "env" => self.filled(value, "env").map(SecretSource::Env),
                    "file" => self.filled(value, "file").map(SecretSource::File),
                    "command" => self.strings(value, "command").and_then(|words| {
                        if words.is_empty() {
                            self.error(value.at, "command names no program");
                            return None;
                        }
                        let words = words.into_iter().map(|(_, word)| word);
                        Some(SecretSource::Command(words.collect()))
                    }),
                    "vault" => self.vault(value).map(SecretSource::Vault),
                    _ => {
                        self.unknown(
                            key,
                            "the source of a secret",
                            "env, file, command and vault",
                        );
                        None
                    }
                };
                if let Some(source) = source {
                    manifest.secrets.insert(name.clone(), source);
                }
            }
        }
    }

    fn vault(&mut self, node: &Node) -> Option<VaultField> {
        let entries = self.map(node, "vault")?;
        let (mut mount, mut path, mut field, mut kv) = (None, None, None, Some(2));
        for (key, value) in entries {
            match key.text.as_str() {
                "mount" => mount = Some(self.vault_path(value, "mount")),
                "path" => path = Some(self.vault_path(value, "path")),
                "field" => field = Some(self.filled(value, "field")),
                "kv" => kv = self.vault_version(value),
                _ => self.unknown(key, "vault", "mount, path, field and kv"),
            }
        }
        for (name, value) in [("mount", &mount), ("path", &path), ("field", &field)] {
            if value.is_none() {
                self.misfit(node.at, format!("vault needs the key {name}"));
            }
        }
        Some(VaultField {
            mount: mount??,
            path: path??,
            field: field??,
            kv: kv?,
        })
    }

    /// A path of Vault. A request would mean another one if a part were empty
    /// or a step in the tree.
    fn vault_path(&mut self, node: &Node, what: &str) -> Option<String> {
        let path = self.filled(node, what)?;
        if path.split('/').any(|part| matches!(part, "" | "." | "..")) {
            let message = format!(
                "{what} is a path of Vault such as app/db: no / at an end, and no empty part, . or .."
            );
            self.error(node.at, message);
            return None;
        }
        Some(path)
    }

    fn vault_version(&mut self, node: &Node) -> Option<u8> {
        if let Value::Plain(text) = &*node.value {
            match yaml::resolve(text) {
                Plain::Int(Some(1)) => return Some(1),
                Plain::Int(Some(2)) => return Some(2),
                _ => {}
            }
        }
        if !matches!(&*node.value, Value::Invalid) {
            self.misfit(node.at, "kv is the version of the engine: 1 or 2");
        }
        None
    }

    fn limits(&mut self, node: &Node, manifest: &mut Manifest) {
        for (key, value) in self.map(node, "limits").unwrap_or_default() {
            match key.text.as_str() {
                "maxFileSize" => manifest.max_file_size = self.size(value, &key.text),
                "maxProjectSize" => manifest.max_project_size = self.size(value, &key.text),
                _ => self.unknown(key, "limits", "maxFileSize and maxProjectSize"),
            }
        }
    }

    fn size(&mut self, node: &Node, name: &str) -> Option<u64> {
        let bytes = match &*node.value {
            Value::Text(text) => parse_size(text),
            Value::Plain(text) => match yaml::resolve(text) {
                Plain::Text => parse_size(text),
                Plain::Int(n) => n.and_then(|n| u64::try_from(n).ok()).filter(|n| *n != 0),
                _ => None,
            },
            Value::Invalid => return None,
            _ => None,
        };
        if bytes.is_none() {
            let message = format!("{name} is an integer above zero or a size such as 64MiB");
            self.misfit(node.at, message);
        }
        bytes
    }

    fn inventory(&mut self, node: &Node, manifest: &mut Manifest) {
        for (key, value) in self.map(node, "inventory").unwrap_or_default() {
            if key.text != "connect" {
                self.unknown(key, "inventory", "connect");
            } else if let Some(text) = self.string(value, "inventory.connect") {
                manifest.connect = Connect::parse(&text);
                if manifest.connect.is_none() {
                    self.misfit(value.at, "inventory.connect must be eager or lazy");
                }
            }
        }
    }

    fn ansible(&mut self, node: &Node, manifest: &mut Manifest) {
        for (key, value) in self.map(node, "ansible").unwrap_or_default() {
            if key.text != "accept" {
                self.unknown(key, "ansible", "accept");
                continue;
            }
            for (at, path) in self.strings(value, "accept").unwrap_or_default() {
                let part = |part: &str| !matches!(part, "" | "." | "..");
                if !path.split('/').all(part) {
                    let message = format!("{path:?} is no path of a file from the root");
                    self.error(at, message);
                } else if manifest.accept.iter().any(|a| a.path == path) {
                    self.error(at, format!("accept names {path} twice"));
                } else {
                    let (line, column) = at;
                    manifest.accept.push(Accepted { path, line, column });
                }
            }
        }
    }

    fn lint(&mut self, node: &Node, manifest: &mut Manifest) {
        for (key, value) in self.map(node, "lint").unwrap_or_default() {
            let name = &key.text;
            if rcl_lint::code(name).is_none() {
                self.error(key.at, format!("{name} is not the name of a lint rule"));
            }
            let level = match &*value.value {
                Value::Plain(text) | Value::Text(text) => text.parse::<Level>().ok(),
                Value::Invalid => continue,
                _ => None,
            };
            match level {
                Some(level) => {
                    manifest.lint.insert(name.clone(), level);
                }
                None => self.error(
                    value.at,
                    format!("the level of {name} is off, advice or error"),
                ),
            }
        }
    }
}

/// The error of a tool whose version the key `tool` does not accept.
fn not_accepted(root: &Node, tool: &str) -> Option<ManifestError> {
    let Value::Map(entries) = &*root.value else {
        return None;
    };
    let (_, node) = entries.iter().find(|(key, _)| key.text == "tool")?;
    let range = match &*node.value {
        Value::Plain(text) | Value::Text(text) if is_range(text) => text,
        _ => return None,
    };
    if in_range(range, tool) {
        return None;
    }
    let message = format!("the project needs the version {range} of runcil, and this is {tool}");
    Some(ManifestError::new(
        node.at,
        Some(Code::ToolVersion),
        message,
    ))
}

/// Whether a range has the version, without the text after its three numbers.
fn in_range(range: &str, version: &str) -> bool {
    let version = version.split(['-', '+']).next().unwrap_or_default();
    // Components are canonical decimal strings. Order by length, then by
    // digits, so that distinct large components never round to the same value.
    fn numbers(text: &str) -> Vec<(usize, &str)> {
        text.split('.').map(|n| (n.len(), n)).collect()
    }
    let has = numbers(version);
    let Some(least) = range.strip_prefix('^').map(numbers) else {
        return has == numbers(range);
    };
    // The numbers up to the first that is not 0 stay the same.
    let first = least.iter().position(|&(_, digits)| digits != "0");
    let same = first.map_or(least.len(), |first| first + 1);
    let mut lowest = least.clone();
    lowest.resize(3, (1, "0"));
    has >= lowest && has.get(..same) == least.get(..same)
}

/// Whether the text is a range of versions (project.md, section 2.1): `^`
/// with one to three numbers, or three numbers.
fn is_range(text: &str) -> bool {
    let (numbers, few) = match text.strip_prefix('^') {
        Some(rest) => (rest, true),
        None => (text, false),
    };
    let parts: Vec<_> = numbers.split('.').collect();
    let count = if few {
        (1..=3).contains(&parts.len())
    } else {
        parts.len() == 3
    };
    count
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && (*part == "0" || !part.starts_with('0'))
        })
}
