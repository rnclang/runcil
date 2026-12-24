//! The cases of the stage `run` (conformance/README.md, section "Cases of
//! the `run` stage").

use std::path::Path;

use crate::yaml::Node;
use crate::{
    Expected, Target, cases, expected, inventory, keys, optional_text, project, std_files, target,
    with_std,
};

/// A case of the stage `run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunCase {
    /// The name of the case.
    pub name: String,
    /// The text of `main.rcl`, which the check accepts.
    pub source: String,
    /// The other files of the project, by name.
    pub files: Vec<(String, String)>,
    /// Files of standard packages, by their paths below `std/`.
    pub std: Vec<(String, String)>,
    /// The build target of the case, if it has one.
    pub target: Option<Target>,
    /// The supplied arguments, a mapping by name.
    pub args: Node,
    /// The options of the program for the run.
    pub options: Vec<String>,
    /// The values of the secrets of the entry scenario, by name.
    pub secrets: Vec<(String, String)>,
    /// The lines of the terminal. Without it, there is no terminal.
    pub terminal: Option<Vec<String>>,
    /// The scripted machines by name.
    pub machines: Vec<(String, Node)>,
    /// When the run is canceled on the clock of the case, as a duration.
    pub cancel_at: Option<String>,
    /// The entries of the script, each a mapping.
    pub world: Vec<Node>,
    /// The operations that the run performs, in their order. A case with a
    /// collector can leave them out.
    pub calls: Option<Vec<Node>>,
    /// The events that the run reports, if the case compares them.
    pub events: Option<Vec<Node>>,
    /// What a collector of OpenTelemetry gets, a mapping.
    pub collector: Option<Node>,
    /// The output of the scenario, if it declares one.
    pub output: Option<Node>,
    /// How the run ends.
    pub end: RunEnd,
    /// Whether the run is a dry run.
    pub dry_run: bool,
    /// The name and the contents of the inventory file, if any.
    pub inventory: Option<(String, String)>,
    /// Whether the case continues an earlier run.
    pub earlier: bool,
}

/// How a run ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunEnd {
    /// The status `success`.
    Success,
    /// The status `failed`, with the error of the run.
    Failed(RunError),
    /// The status `refused` of a resumed run.
    Refused,
}

/// The error of a failed run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunError {
    /// The code and the position.
    pub expected: Expected,
    /// The message, if the case compares it.
    pub message: Option<String>,
    /// The invocations that led to the failure, from the innermost to the
    /// entry file.
    pub frames: Vec<String>,
}

/// Reads a file of cases of the stage `run`.
pub fn run_cases(path: &Path) -> Result<Vec<RunCase>, String> {
    cases(path, |name, case| {
        keys(
            case,
            &[
                "name",
                "source",
                "files",
                "std",
                "target",
                "args",
                "options",
                "secrets",
                "terminal",
                "machines",
                "cancelAt",
                "world",
                "calls",
                "events",
                "collector",
                "status",
                "output",
                "error",
                "dryRun",
                "inventory",
                "earlier",
                "unknown",
            ],
        )?;
        let (source, files) = project(case)?;
        let std = std_files(case)?;
        let args = match case.get("args") {
            None => Node::Map(Vec::new()),
            Some(args @ Node::Map(_)) => args.clone(),
            Some(_) => return Err("expected a mapping of args".into()),
        };
        let cancel_at = match case.get("cancelAt") {
            None => None,
            Some(at) => match at.get("$duration") {
                Some(Node::Text(text) | Node::Scalar(text)) => Some(text.clone()),
                _ => return Err("expected a duration in cancelAt".into()),
            },
        };
        Ok(RunCase {
            name,
            source,
            files: with_std(files, &std),
            std,
            target: case.get("target").map(target).transpose()?,
            args,
            options: texts(case, "options")?.unwrap_or_default(),
            secrets: entries(case, "secrets")?
                .iter()
                .map(|(name, value)| Ok((name.clone(), scalar(value, "secrets")?)))
                .collect::<Result<_, String>>()?,
            terminal: texts(case, "terminal")?,
            machines: entries(case, "machines")?.to_vec(),
            cancel_at,
            world: list(case, "world")?.unwrap_or_default().to_vec(),
            calls: list(case, "calls")?.map(<[Node]>::to_vec),
            events: list(case, "events")?.map(<[Node]>::to_vec),
            collector: case.get("collector").cloned(),
            output: case.get("output").cloned(),
            end: end(case)?,
            dry_run: matches!(case.get("dryRun"), Some(Node::Scalar(s)) if s == "true"),
            inventory: inventory(case)?,
            earlier: case.get("earlier").is_some(),
        })
    })
}

fn end(case: &Node) -> Result<RunEnd, String> {
    match (optional_text(case, "status")?.as_deref(), case.get("error")) {
        (Some("success"), None) => Ok(RunEnd::Success),
        (Some("refused"), _) => Ok(RunEnd::Refused),
        (Some("failed"), Some(error)) => Ok(RunEnd::Failed(run_error(error)?)),
        _ => Err("expected success without an error, or failed with one".into()),
    }
}

/// The error of a run has two keys more than that of the other stages.
fn run_error(error: &Node) -> Result<RunError, String> {
    let Node::Map(fields) = error else {
        return Err("expected a mapping of error".into());
    };
    let place = fields
        .iter()
        .filter(|(key, _)| !matches!(key.as_str(), "message" | "frames"))
        .cloned()
        .collect();
    let case = Node::Map(vec![("error".to_owned(), Node::Map(place))]);
    Ok(RunError {
        expected: expected(&case, true)?.ok_or("expected an error")?,
        message: optional_text(error, "message")?,
        frames: texts(error, "frames")?.unwrap_or_default(),
    })
}

fn list<'a>(node: &'a Node, key: &str) -> Result<Option<&'a [Node]>, String> {
    match node.get(key) {
        None => Ok(None),
        Some(Node::Seq(items)) => Ok(Some(items)),
        Some(_) => Err(format!("expected a list of {key}")),
    }
}

fn entries<'a>(node: &'a Node, key: &str) -> Result<&'a [(String, Node)], String> {
    match node.get(key) {
        None => Ok(&[]),
        Some(Node::Map(entries)) => Ok(entries),
        Some(_) => Err(format!("expected a mapping of {key}")),
    }
}

fn texts(node: &Node, key: &str) -> Result<Option<Vec<String>>, String> {
    let Some(items) = list(node, key)? else {
        return Ok(None);
    };
    items
        .iter()
        .map(|n| scalar(n, key))
        .collect::<Result<_, _>>()
        .map(Some)
}

fn scalar(node: &Node, key: &str) -> Result<String, String> {
    match node {
        Node::Text(text) | Node::Scalar(text) => Ok(text.clone()),
        _ => Err(format!("expected a text in {key}")),
    }
}
