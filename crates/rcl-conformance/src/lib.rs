//! The harness for the conformance cases of the specification.
//!
//! The cases are YAML files in `rnclang/conformance/` (conformance/README.md
//! of the specification). This crate reads them; the tests of each stage run
//! them.

use std::path::Path;

pub mod yaml;

use yaml::Node;

/// A case of the stage `syntax`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxCase {
    /// The name of the case.
    pub name: String,
    /// The text of the `.rcl` file.
    pub source: String,
    /// The first error, if the source is rejected.
    pub error: Option<Expected>,
    /// The canonical text of the source, if the case gives it.
    pub formatted: Option<String>,
}

/// An expected error: its code and its position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expected {
    /// The code, such as `RCL1101`.
    pub code: String,
    /// The line, counted from 1.
    pub line: u32,
    /// The column, counted from 1 in code points.
    pub column: u32,
}

/// Reads a file of cases of the stage `syntax`.
pub fn syntax_cases(path: &Path) -> Result<Vec<SyntaxCase>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let at = |e: String| format!("{}: {e}", path.display());
    let doc = yaml::parse(&text).map_err(at)?;
    let cases = doc
        .get("cases")
        .and_then(Node::as_seq)
        .ok_or_else(|| at("no list cases".to_owned()))?;
    cases
        .iter()
        .map(|case| syntax_case(case).map_err(at))
        .collect()
}

/// A case of the stage `check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckCase {
    /// The name of the case.
    pub name: String,
    /// The text of the `.rcl` file.
    pub source: String,
    /// The profile of the case, if it has one.
    pub profile: Option<Node>,
    /// Whether the source must be accepted.
    pub ok: bool,
    /// The first error, if the source is rejected.
    pub error: Option<Expected>,
}

/// Reads a file of cases of the stage `check`.
pub fn check_cases(path: &Path) -> Result<Vec<CheckCase>, String> {
    let at = |e: String| format!("{}: {e}", path.display());
    cases(path)?
        .iter()
        .map(|case| {
            let (name, source) = name_and_source(case)?;
            let ok = case.get("ok").and_then(Node::as_str) == Some("true");
            let error = expected(&name, case)?;
            if ok == error.is_some() {
                return Err(format!("{name}: a case has ok: true or an error"));
            }
            Ok(CheckCase {
                name,
                source,
                profile: case.get("profile").cloned(),
                ok,
                error,
            })
        })
        .collect::<Result<_, String>>()
        .map_err(at)
}

/// The name and the source of every case of a file of any stage.
pub fn sources(path: &Path) -> Result<Vec<(String, String)>, String> {
    let at = |e: String| format!("{}: {e}", path.display());
    cases(path)?
        .iter()
        .map(name_and_source)
        .collect::<Result<_, String>>()
        .map_err(at)
}

fn cases(path: &Path) -> Result<Vec<Node>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let at = |e: String| format!("{}: {e}", path.display());
    let doc = yaml::parse(&text).map_err(at)?;
    doc.get("cases")
        .and_then(Node::as_seq)
        .map(<[Node]>::to_vec)
        .ok_or_else(|| at("no list cases".to_owned()))
}

fn name_and_source(case: &Node) -> Result<(String, String), String> {
    let text = |key: &str| case.get(key).and_then(Node::as_str).map(str::to_owned);
    let name = text("name").ok_or("a case without a name")?;
    let source = text("source").ok_or_else(|| format!("{name}: no source"))?;
    Ok((name, source))
}

fn syntax_case(case: &Node) -> Result<SyntaxCase, String> {
    let text = |key: &str| case.get(key).and_then(Node::as_str).map(str::to_owned);
    let (name, source) = name_and_source(case)?;
    let error = expected(&name, case)?;
    Ok(SyntaxCase {
        name,
        source,
        error,
        formatted: text("formatted"),
    })
}

/// The key `error` of a case.
fn expected(name: &str, case: &Node) -> Result<Option<Expected>, String> {
    Ok(match case.get("error") {
        None => None,
        Some(e) => {
            let code = e.get("code").and_then(Node::as_str);
            let at = e.get("at").and_then(Node::as_str);
            let (Some(code), Some(at)) = (code, at) else {
                return Err(format!("{name}: an error needs code and at"));
            };
            let (line, column) = at
                .split_once(':')
                .and_then(|(l, c)| Some((l.parse().ok()?, c.parse().ok()?)))
                .ok_or_else(|| format!("{name}: {at:?} is not line:column"))?;
            Some(Expected {
                code: code.to_owned(),
                line,
                column,
            })
        }
    })
}
