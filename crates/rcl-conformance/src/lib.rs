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

fn syntax_case(case: &Node) -> Result<SyntaxCase, String> {
    let text = |key: &str| case.get(key).and_then(Node::as_str).map(str::to_owned);
    let name = text("name").ok_or("a case without a name")?;
    let source = text("source").ok_or_else(|| format!("{name}: no source"))?;
    let error = match case.get("error") {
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
    };
    Ok(SyntaxCase {
        name,
        source,
        error,
        formatted: text("formatted"),
    })
}
