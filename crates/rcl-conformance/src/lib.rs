//! The harness for the conformance cases of the specification.
//!
//! The cases are YAML files in `rnclang/conformance/` (conformance/README.md
//! of the specification). This crate reads them; the tests of each stage run
//! them.

use std::path::Path;

mod run;
mod tests;
pub mod yaml;

pub use run::{RunCase, RunEnd, RunError, run_cases};
pub use tests::{
    ConvertAct, ConvertCase, DocCase, FailedTest, HistoryCase, TestCase, convert_cases, doc_cases,
    history_cases, test_cases,
};

use rcl_contract::{Contract, Profile};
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
    /// The file name, relative to the project root.
    pub file: String,
    /// The code, such as `RCL1101`.
    pub code: String,
    /// The line, counted from 1.
    pub line: u32,
    /// The column, counted from 1 in code points.
    pub column: u32,
}

/// Reads a file of cases of the stage `syntax`.
pub fn syntax_cases(path: &Path) -> Result<Vec<SyntaxCase>, String> {
    cases(path, |name, case| {
        keys(case, &["name", "source", "formatted", "error"])?;
        let error = expected(case, false)?;
        let formatted = optional_text(case, "formatted")?;
        if error.is_some() && formatted.is_some() {
            return Err("a rejected source cannot have formatted text".into());
        }
        Ok(SyntaxCase {
            name,
            source: text(case, "source")?,
            error,
            formatted,
        })
    })
}

/// A case of the stage `check`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckCase {
    /// The name of the case.
    pub name: String,
    /// The source text of `main.rcl`.
    pub source: String,
    /// The other files of the project, in their original order.
    pub files: Vec<(String, String)>,
    /// The version of the tool, for the key `tool` of `runcil.yaml`.
    pub tool: Option<String>,
    /// Files of standard packages, by their paths below `std/`.
    pub std: Vec<(String, String)>,
    /// Additional contracts for the checker.
    pub contracts: Vec<Contract>,
    /// The profile of the program and of every session, if the case has
    /// one.
    pub profile: Option<Profile>,
    /// Profiles by their names, for a case about the profile of a session.
    /// A name that it does not give has the profile of the specification.
    pub profiles: Option<Vec<Profile>>,
    /// The profile of the target of the entry file by its name, as `--os`
    /// gives it.
    pub os: Option<String>,
    /// The build target of the case, if it has one. A case without it has
    /// the same result for every target.
    pub target: Option<Target>,
    /// Whether the source must be accepted.
    pub ok: bool,
    /// The first error, if the source is rejected.
    pub error: Option<Expected>,
}

/// A build target: an operating system and an architecture (language.md,
/// section 40.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// The operating system, such as `linux`.
    pub os: String,
    /// The architecture, such as `arm64`.
    pub arch: String,
}

/// Reads a file of cases of the stage `check`.
pub fn check_cases(path: &Path) -> Result<Vec<CheckCase>, String> {
    cases(path, |name, case| {
        keys(
            case,
            &[
                "name",
                "source",
                "files",
                "tool",
                "std",
                "contracts",
                "profile",
                "profiles",
                "os",
                "target",
                "ok",
                "error",
            ],
        )?;
        let error = expected(case, true)?;
        let ok = matches!(case.get("ok"), Some(Node::Scalar(s)) if s == "true");
        if ok == error.is_some() || (!ok && case.get("ok").is_some()) {
            return Err("expected either ok: true or an error".into());
        }
        let (source, files) = project(case)?;
        let contracts = match case.get("contracts") {
            Some(Node::Seq(items)) => items
                .iter()
                .map(|n| Contract::from_node(&n.into()).map_err(|e| e.to_string()))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("expected a list of contracts".into()),
            None => Vec::new(),
        };
        let profile = case
            .get("profile")
            .map(|n| Profile::from_node(&n.into()).map_err(|e| e.to_string()))
            .transpose()?;
        let profiles = match case.get("profiles") {
            Some(Node::Map(entries)) => Some(
                entries
                    .iter()
                    .map(|(_, n)| Profile::from_node(&n.into()).map_err(|e| e.to_string()))
                    .collect::<Result<_, _>>()?,
            ),
            Some(_) => return Err("expected profiles by their names".into()),
            None => None,
        };
        let os = match case.get("os") {
            Some(Node::Scalar(name) | Node::Text(name)) => Some(name.clone()),
            Some(_) => return Err("expected the name of a profile in os".into()),
            None => None,
        };
        let target = case.get("target").map(target).transpose()?;
        if profiles.is_some() && (profile.is_some() || target.is_none()) {
            return Err("a case with profiles has target and no profile".into());
        }
        if os.is_some() && profiles.is_none() {
            return Err("a case with os has profiles".into());
        }
        let std = std_files(case)?;
        Ok(CheckCase {
            name,
            source,
            tool: optional_text(case, "tool")?,
            files: with_std(files, &std),
            std,
            contracts,
            profile,
            profiles,
            os,
            target,
            ok,
            error,
        })
    })
}

/// A case of the stage `lint` (conformance/README.md, section "Cases of
/// the `lint` stage").
#[derive(Debug, Clone)]
pub struct LintCase {
    /// The name of the case.
    pub name: String,
    /// The text of `main.rcl`.
    pub source: String,
    /// The other files of the project, by name.
    pub files: Vec<(String, String)>,
    /// The build target of the case, if it has one.
    pub target: Option<Target>,
    /// The contracts of the case, after the contracts of the specification.
    pub contracts: Vec<Contract>,
    /// The rules that run.
    pub rules: Vec<LintRule>,
    /// The advice that the linter reports, in the order of positions: the
    /// rule, and the line and column in `main.rcl`.
    pub advice: Vec<(String, u32, u32)>,
    /// The first error of the syntax or of the check.
    pub error: Option<Expected>,
}

/// A rule of a lint case: a registered rule, or a rule of the case that
/// finds advice at the positions of `reports`.
#[derive(Debug, Clone)]
pub struct LintRule {
    /// The name of the rule.
    pub name: String,
    /// `off`, `advice` or `error`.
    pub level: String,
    /// The positions where a rule of the case finds advice, as line and
    /// column in `main.rcl`.
    pub reports: Option<Vec<(u32, u32)>>,
    /// Whether the rule needs the check, and so reports nothing when the
    /// check fails.
    pub needs_check: bool,
}

/// Reads a file of cases of the stage `lint`.
pub fn lint_cases(path: &Path) -> Result<Vec<LintCase>, String> {
    cases(path, |name, case| {
        keys(
            case,
            &[
                "name",
                "source",
                "files",
                "target",
                "contracts",
                "rules",
                "advice",
                "error",
            ],
        )?;
        let (source, files) = project(case)?;
        let contracts = match case.get("contracts") {
            Some(Node::Seq(items)) => items
                .iter()
                .map(|n| Contract::from_node(&n.into()).map_err(|e| e.to_string()))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("expected a list of contracts".into()),
            None => Vec::new(),
        };
        let target = case.get("target").map(target).transpose()?;
        let rules = match case.get("rules") {
            Some(Node::Map(rules)) => rules
                .iter()
                .map(|(name, rule)| lint_rule(name, rule))
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("expected a mapping of rules".into()),
            None => Vec::new(),
        };
        let advice = match case.get("advice") {
            Some(Node::Seq(items)) => items
                .iter()
                .map(|item| {
                    keys(item, &["rule", "at"])?;
                    let (line, column) = position(item)?;
                    Ok((text(item, "rule")?, line, column))
                })
                .collect::<Result<_, String>>()?,
            Some(_) => return Err("expected a list of advice".into()),
            None => Vec::new(),
        };
        Ok(LintCase {
            name,
            source,
            files,
            target,
            contracts,
            rules,
            advice,
            error: expected(case, true)?,
        })
    })
}

fn lint_rule(name: &str, rule: &Node) -> Result<LintRule, String> {
    keys(rule, &["level", "reports", "needs"])?;
    let level = optional_text(rule, "level")?.unwrap_or_else(|| "advice".into());
    if !matches!(level.as_str(), "off" | "advice" | "error") {
        return Err(format!("{name}: unknown level {level:?}"));
    }
    let reports = match rule.get("reports") {
        Some(Node::Seq(items)) => Some(
            items
                .iter()
                .map(|item| {
                    let at = item.as_str().ok_or("expected line:column")?;
                    let coordinate = |s: &str| s.parse::<u32>().ok().filter(|n| *n > 0);
                    at.split_once(':')
                        .and_then(|(l, c)| Some((coordinate(l)?, coordinate(c)?)))
                        .ok_or_else(|| format!("{at:?} is not a positive line:column"))
                })
                .collect::<Result<_, String>>()?,
        ),
        Some(_) => return Err(format!("{name}: expected a list of reports")),
        None => None,
    };
    let needs = optional_text(rule, "needs")?.unwrap_or_else(|| "syntax".into());
    if !matches!(needs.as_str(), "syntax" | "check") {
        return Err(format!("{name}: unknown need {needs:?}"));
    }
    Ok(LintRule {
        name: name.to_owned(),
        level,
        reports,
        needs_check: needs == "check",
    })
}

fn target(node: &Node) -> Result<Target, String> {
    keys(node, &["os", "arch"])?;
    Ok(Target {
        os: text(node, "os")?,
        arch: text(node, "arch")?,
    })
}

/// The files of a project with the files of standard packages of the case
/// under `std/`, where the loader finds them beside those of the
/// specification.
fn with_std(mut files: Vec<(String, String)>, std: &[(String, String)]) -> Vec<(String, String)> {
    files.extend(
        std.iter()
            .map(|(path, text)| (format!("std/{path}"), text.clone())),
    );
    files
}

/// The files of standard packages of a case, by their paths below `std/`.
fn std_files(case: &Node) -> Result<Vec<(String, String)>, String> {
    match case.get("std") {
        None => Ok(Vec::new()),
        Some(Node::Map(files)) => files
            .iter()
            .map(|(file, value)| {
                let content = value.as_str().ok_or("expected file contents")?;
                Ok((file.clone(), content.to_owned()))
            })
            .collect(),
        Some(_) => Err("expected a mapping of std files".into()),
    }
}

fn project(case: &Node) -> Result<(String, Vec<(String, String)>), String> {
    match (case.get("source"), case.get("files")) {
        (Some(_), None) => Ok((text(case, "source")?, vec![])),
        (None, Some(Node::Map(files))) => {
            let mut source = None;
            let mut other = Vec::new();
            for (file, value) in files {
                let content = value.as_str().ok_or("expected file contents")?.to_owned();
                if file == "main.rcl" {
                    source = Some(content);
                } else {
                    other.push((file.clone(), content));
                }
            }
            Ok((source.ok_or("no main.rcl in files")?, other))
        }
        _ => Err("expected either source or files".into()),
    }
}

/// A case of the stage `evaluate` (conformance/README.md, section "Cases of
/// the `evaluate` stage").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvaluateCase {
    /// The name of the case.
    pub name: String,
    /// The text of `main.rcl`, which the check accepts.
    pub source: String,
    /// The other files of the project, by name.
    pub files: Vec<(String, String)>,
    /// The build target of the case, if it has one.
    pub target: Option<Target>,
    /// The supplied arguments, a mapping by name in the notation of
    /// values.md, section 16.
    pub args: Node,
    /// How the evaluation ends.
    pub result: EvaluateResult,
}

/// The two possible ends of an evaluate case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvaluateResult {
    /// The output of the scenario, in the notation of the arguments.
    Output(Node),
    /// The error that ends the evaluation.
    Error(Expected),
}

/// Reads a file of cases of the stage `evaluate`.
pub fn evaluate_cases(path: &Path) -> Result<Vec<EvaluateCase>, String> {
    cases(path, |name, case| {
        keys(
            case,
            &[
                "name", "source", "files", "args", "target", "output", "error",
            ],
        )?;
        let (source, files) = project(case)?;
        let args = match case.get("args") {
            None => Node::Map(Vec::new()),
            Some(args @ Node::Map(_)) => args.clone(),
            Some(_) => return Err("expected a mapping of args".into()),
        };
        let result = match (case.get("output"), expected(case, true)?) {
            (Some(output), None) => EvaluateResult::Output(output.clone()),
            (None, Some(error)) => EvaluateResult::Error(error),
            _ => return Err("expected either an output or an error".into()),
        };
        Ok(EvaluateCase {
            name,
            source,
            files,
            target: case.get("target").map(target).transpose()?,
            args,
            result,
        })
    })
}

/// A case of the stage `tool`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCase {
    /// The name of the case.
    pub name: String,
    /// The scenario that declares the parameters.
    pub source: String,
    /// Arguments after the path of the scenario.
    pub argv: Vec<String>,
    /// The name and contents of an argument file, if any.
    pub args_file: Option<(String, String)>,
    /// The name and contents of an inventory file, if any.
    pub inventory: Option<(String, String)>,
    /// The expected arguments or exit status.
    pub result: ToolResult,
    /// The text of standard output, which a case with a status can give.
    pub stdout: Option<String>,
    /// Properties of the object that `--describe` writes, for a case with the
    /// status 0.
    pub description: Option<Node>,
    /// The error that a case with the status 2 can give.
    pub error: Option<ToolError>,
}

/// An error that a program reports before its first step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError {
    /// The code, such as `RCL2012`.
    pub code: String,
    /// The position of the error and that of the step that the selection
    /// leaves out, each as `line:column`.
    pub at: Vec<String>,
}

/// The two possible assertions of a tool case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolResult {
    /// A valid invocation binds these arguments.
    Arguments(Node),
    /// An invalid invocation, help or version exits before any step runs.
    Status(i32),
}

/// Reads a file of cases of the stage `tool`.
pub fn tool_cases(path: &Path) -> Result<Vec<ToolCase>, String> {
    cases(path, |name, case| {
        keys(
            case,
            &[
                "name",
                "source",
                "argv",
                "argsFile",
                "inventory",
                "args",
                "status",
                "stdout",
                "description",
                "error",
            ],
        )?;
        let source = text(case, "source")?;
        let argv = case
            .get("argv")
            .and_then(Node::as_seq)
            .ok_or("expected an argv list")?
            .iter()
            .map(|arg| {
                arg.as_str()
                    .map(str::to_owned)
                    .ok_or("expected a scalar argument")
            })
            .collect::<Result<Vec<_>, _>>()?;
        let args_file = match case.get("argsFile") {
            None => None,
            Some(f) => {
                keys(f, &["name", "text"])?;
                let file = text(f, "name")?;
                if !matches!(
                    Path::new(&file).components().next(),
                    Some(std::path::Component::Normal(_))
                ) || Path::new(&file).components().count() != 1
                    || file == "main.rcl"
                {
                    return Err(format!("invalid argument file name {file:?}"));
                }
                Some((file, text(f, "text")?))
            }
        };
        let inventory = inventory(case)?;
        let result = match (case.get("args"), case.get("status")) {
            (Some(args @ Node::Map(_)), None) => ToolResult::Arguments(args.clone()),
            (None, Some(Node::Scalar(s))) if s == "0" || s == "2" => {
                ToolResult::Status(if s == "0" { 0 } else { 2 })
            }
            _ => return Err("expected either an args mapping or status 0 or 2".into()),
        };
        let stdout = match case.get("stdout") {
            None => None,
            Some(_) if matches!(result, ToolResult::Status(_)) => Some(text(case, "stdout")?),
            Some(_) => return Err("stdout stands with a status".into()),
        };
        let description = match case.get("description") {
            None => None,
            Some(want @ Node::Map(_)) if result == ToolResult::Status(0) => Some(want.clone()),
            Some(_) => return Err("description is a mapping and stands with the status 0".into()),
        };
        let error = match case.get("error") {
            None => None,
            Some(error) if result == ToolResult::Status(2) => {
                keys(error, &["code", "at", "leftOut"])?;
                let mut at = vec![text(error, "at")?];
                if error.get("leftOut").is_some() {
                    at.push(text(error, "leftOut")?);
                }
                Some(ToolError {
                    code: text(error, "code")?,
                    at,
                })
            }
            Some(_) => return Err("an error stands with the status 2".into()),
        };
        Ok(ToolCase {
            name,
            source,
            argv,
            args_file,
            inventory,
            result,
            stdout,
            description,
            error,
        })
    })
}

/// The name and the contents of the inventory file of a case.
fn inventory(case: &Node) -> Result<Option<(String, String)>, String> {
    let Some(file) = case.get("inventory") else {
        return Ok(None);
    };
    keys(file, &["name", "text"])?;
    Ok(Some((text(file, "name")?, text(file, "text")?)))
}

/// The name and the source of every single-file case of a file of any stage.
pub fn sources(path: &Path) -> Result<Vec<(String, String)>, String> {
    cases(path, |name, case| Ok((name, text(case, "source")?)))
}

/// The names of the cases of a file of any stage.
pub fn names(path: &Path) -> Result<Vec<String>, String> {
    cases(path, |name, _| Ok(name))
}

fn cases<T>(
    path: &Path,
    read: impl Fn(String, &Node) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    let source = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    read_cases(&source, read).map_err(|e| format!("{}: {e}", path.display()))
}

fn read_cases<T>(
    source: &str,
    read: impl Fn(String, &Node) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    let doc = yaml::parse(source)?;
    keys(&doc, &["cases"])?;
    let mut names = std::collections::BTreeSet::new();
    doc.get("cases")
        .and_then(Node::as_seq)
        .ok_or("expected a cases list")?
        .iter()
        .map(|case| {
            let name = text(case, "name")?;
            if name.trim().is_empty() || name.contains(['\n', '\r', '\t']) {
                return Err(format!("invalid case name {name:?}"));
            }
            if !names.insert(name.clone()) {
                return Err(format!("duplicate case name {name:?}"));
            }
            read(name.clone(), case).map_err(|e| format!("{name}: {e}"))
        })
        .collect()
}

fn keys(node: &Node, known: &[&str]) -> Result<(), String> {
    let Node::Map(fields) = node else {
        return Err("expected a mapping".into());
    };
    for (key, _) in fields {
        if !known.contains(&key.as_str()) {
            return Err(format!("unknown key {key:?}"));
        }
    }
    Ok(())
}

fn text(case: &Node, key: &str) -> Result<String, String> {
    case.get(key)
        .and_then(Node::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("expected text for {key}"))
}

fn optional_text(case: &Node, key: &str) -> Result<Option<String>, String> {
    case.get(key).map(|_| text(case, key)).transpose()
}

fn expected(case: &Node, allow_file: bool) -> Result<Option<Expected>, String> {
    let Some(e) = case.get("error") else {
        return Ok(None);
    };
    keys(
        e,
        if allow_file {
            &["code", "at", "file"]
        } else {
            &["code", "at"]
        },
    )?;
    let code = text(e, "code")?;
    if code.len() != 7
        || !code
            .strip_prefix("RCL")
            .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!("invalid diagnostic code {code:?}"));
    }
    let (line, column) = position(e)?;
    let file = optional_text(e, "file")?.unwrap_or_else(|| "main.rcl".into());
    Ok(Some(Expected {
        file,
        code,
        line,
        column,
    }))
}

fn position(node: &Node) -> Result<(u32, u32), String> {
    let at = text(node, "at")?;
    let coordinate = |s: &str| s.parse::<u32>().ok().filter(|n| *n > 0);
    at.split_once(':')
        .and_then(|(l, c)| Some((coordinate(l)?, coordinate(c)?)))
        .ok_or_else(|| format!("{at:?} is not a positive line:column"))
}
