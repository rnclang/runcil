//! Projects of the built-in test and documentation commands, and the record
//! directories of the history command.

use std::path::Path;

use super::{Expected, Node, cases, expected, keys, position, text};

/// A project and the expected outcome of one `runcil test` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestCase {
    /// Case name within the file.
    pub name: String,
    /// Project-relative file names and contents.
    pub files: Vec<(String, String)>,
    /// Paths passed after `test`, possibly empty.
    pub paths: Vec<String>,
    /// The expected exit status.
    pub status: i32,
    /// Every failed test, in any order.
    pub failed: Vec<FailedTest>,
    /// The first diagnostic for a project that does not check.
    pub error: Option<Expected>,
}

/// The position and name that identify a failed test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedTest {
    /// Project-relative file name.
    pub file: String,
    /// Line of the test keyword, from 1.
    pub line: u32,
    /// Column of the test keyword, from 1.
    pub column: u32,
    /// Name of the test.
    pub name: String,
}

/// Reads and validates a file of projects for the `test` stage.
pub fn test_cases(path: &Path) -> Result<Vec<TestCase>, String> {
    cases(path, |name, case| {
        keys(
            case,
            &["name", "files", "paths", "status", "failed", "error"],
        )?;
        let Project {
            files,
            paths,
            status,
            error,
        } = project(case)?;
        let mut failed = Vec::new();
        for row in case
            .get("failed")
            .and_then(Node::as_seq)
            .ok_or("expected a list of failed tests")?
        {
            keys(row, &["file", "at", "name"])?;
            let file = text(row, "file")?;
            if !files.iter().any(|(path, _)| path == &file) {
                return Err(format!("unknown project file {file:?}"));
            }
            let (line, column) = position(row)?;
            let name = text(row, "name")?;
            failed.push(FailedTest {
                file,
                line,
                column,
                name,
            });
        }
        if (status == 1) != !failed.is_empty() {
            return Err("only status 1 needs a nonempty failed list".into());
        }
        Ok(TestCase {
            name,
            files,
            paths,
            status,
            failed,
            error,
        })
    })
}

/// A documentation project and the complete expected JSON object when valid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocCase {
    /// Case name within the file.
    pub name: String,
    /// Project-relative file names and contents.
    pub files: Vec<(String, String)>,
    /// Entry selectors, possibly empty.
    pub paths: Vec<String>,
    /// Whether to disclose literal defaults.
    pub show_defaults: bool,
    /// The expected exit status.
    pub status: i32,
    /// The first diagnostic for a project that does not check.
    pub error: Option<Expected>,
    /// Expected public data. A usage string is represented by true.
    pub document: Option<Node>,
}

/// Read projects for the `doc` stage using the path rules of `test`.
pub fn doc_cases(path: &Path) -> Result<Vec<DocCase>, String> {
    cases(path, |name, case| {
        keys(
            case,
            &[
                "name",
                "files",
                "paths",
                "status",
                "showDefaults",
                "error",
                "document",
            ],
        )?;
        let Project {
            files,
            paths,
            status,
            error,
        } = project(case)?;
        if status == 1 {
            return Err("doc cannot have status 1".into());
        }
        let show_defaults = match case.get("showDefaults") {
            Some(Node::Scalar(value)) if value == "true" => true,
            Some(Node::Scalar(value)) if value == "false" => false,
            _ => return Err("expected a boolean showDefaults".into()),
        };
        let document = case.get("document").cloned();
        if (status == 0) != document.is_some() {
            return Err("only a successful doc case needs a document".into());
        }
        if let Some(doc) = &document {
            keys(doc, &["version", "entries", "templates"])?;
            if !matches!(doc.get("version"), Some(Node::Scalar(s)) if s == "1")
                || doc
                    .get("entries")
                    .and_then(Node::as_seq)
                    .is_none_or(<[_]>::is_empty)
                || doc.get("templates").and_then(Node::as_seq).is_none()
            {
                return Err("expected a version 1 document with entries and templates".into());
            }
        }
        Ok(DocCase {
            name,
            files,
            paths,
            show_defaults,
            status,
            error,
            document,
        })
    })
}

/// A directory with the records of runs, and what `runcil history` shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryCase {
    /// Case name within the file.
    pub name: String,
    /// The records and other files, by their paths and contents.
    pub files: Vec<(String, String)>,
    /// Arguments after `history`.
    pub argv: Vec<String>,
    /// The ids of the runs that the command shows, in their order, for the
    /// status 0. `None` for the status 2.
    pub runs: Option<Vec<String>>,
    /// Other texts that the command shows, at any place.
    pub shows: Vec<String>,
}

/// Reads a file of cases of the stage `history`.
pub fn history_cases(path: &Path) -> Result<Vec<HistoryCase>, String> {
    cases(path, |name, case| {
        keys(case, &["name", "files", "argv", "status", "runs", "shows"])?;
        let runs = case
            .get("runs")
            .map(|_| strings(case, "runs"))
            .transpose()?;
        match case.get("status") {
            Some(Node::Scalar(s)) if s == "0" && runs.is_some() => {}
            Some(Node::Scalar(s)) if s == "2" && runs.is_none() => {}
            _ => return Err("expected the status 0 with runs, or the status 2".into()),
        }
        let shows = case
            .get("shows")
            .map(|_| strings(case, "shows"))
            .transpose()?;
        if shows.is_some() && runs.is_none() {
            return Err("shows needs the status 0".into());
        }
        Ok(HistoryCase {
            name,
            files: files(case)?,
            argv: strings(case, "argv")?,
            runs,
            shows: shows.unwrap_or_default(),
        })
    })
}

/// Files of Ansible for `runcil convert`, or for the import of a scenario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertCase {
    /// Named role directories in command-line order.
    pub role_dirs: Vec<String>,
    /// Directories with a collection, in command-line order.
    pub collections: Vec<String>,
    /// Case name within the file.
    pub name: String,
    /// The input files, by their paths and contents.
    pub files: Vec<(String, String)>,
    /// The exit status: 0, 1 or 2, and 0, 2 or 3 for a check.
    pub status: i32,
    /// The command.
    pub act: ConvertAct,
}

/// The command of a case of the stage `convert`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConvertAct {
    /// `convert paths... -o out`.
    Convert {
        /// The paths of the command line, before `-o`.
        paths: Vec<String>,
        /// The places that are reported as not converted, as `file:line`, for
        /// the status 0 and 1. `None` for the status 2.
        reported: Option<Vec<String>>,
    },
    /// `check --os=linux` of a scenario that imports files of Ansible.
    Check {
        /// The scenario.
        entry: String,
        /// Every error, as `CODE file:line:column`.
        errors: Vec<String>,
    },
}

/// Reads a file of cases of the stage `convert`.
pub fn convert_cases(path: &Path) -> Result<Vec<ConvertCase>, String> {
    cases(path, |name, case| {
        let dirs = |key: &str| {
            if case.get(key).is_none() {
                return Ok(Vec::new());
            }
            let dirs = strings(case, key)?;
            if dirs.is_empty() {
                return Err(format!("expected at least one directory in {key}"));
            }
            for dir in dirs.iter().filter(|dir| *dir != ".") {
                project_path(dir, false)?;
            }
            Ok(dirs)
        };
        let role_dirs = dirs("roleDirs")?;
        let collections = dirs("collections")?;
        if let Some(entry) = case.get("check") {
            keys(
                case,
                &[
                    "name",
                    "files",
                    "roleDirs",
                    "collections",
                    "check",
                    "status",
                    "errors",
                ],
            )?;
            let errors = case.get("errors").map(|_| strings(case, "errors"));
            let errors = errors.transpose()?.unwrap_or_default();
            let status = match case.get("status") {
                Some(Node::Scalar(s)) if (s == "0" || s == "2") && errors.is_empty() => {
                    s.parse().unwrap_or(2)
                }
                Some(Node::Scalar(s)) if s == "3" && !errors.is_empty() => 3,
                _ => return Err("expected the status 0 or 2, or 3 with errors".into()),
            };
            let entry = entry.as_str().ok_or("expected a file to check")?.to_owned();
            return Ok(ConvertCase {
                name,
                role_dirs,
                collections,
                files: files(case)?,
                status,
                act: ConvertAct::Check { entry, errors },
            });
        }
        keys(
            case,
            &[
                "name",
                "files",
                "roleDirs",
                "collections",
                "paths",
                "status",
                "reported",
            ],
        )?;
        let reported = case
            .get("reported")
            .map(|_| strings(case, "reported"))
            .transpose()?;
        let status = match case.get("status") {
            Some(Node::Scalar(s)) if (s == "0" || s == "1") && reported.is_some() => {
                s.parse().unwrap_or(1)
            }
            Some(Node::Scalar(s)) if s == "2" && reported.is_none() => 2,
            _ => return Err("expected the status 0 or 1 with reported, or the status 2".into()),
        };
        Ok(ConvertCase {
            name,
            role_dirs,
            collections,
            files: files(case)?,
            status,
            act: ConvertAct::Convert {
                paths: strings(case, "paths")?,
                reported,
            },
        })
    })
}

fn strings(case: &Node, key: &str) -> Result<Vec<String>, String> {
    case.get(key)
        .and_then(Node::as_seq)
        .ok_or_else(|| format!("expected a list of {key}"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("expected a string in {key}"))
        })
        .collect()
}

struct Project {
    files: Vec<(String, String)>,
    paths: Vec<String>,
    status: i32,
    error: Option<Expected>,
}

/// The files of a case, by paths that stay in its directory.
fn files(case: &Node) -> Result<Vec<(String, String)>, String> {
    let Some(Node::Map(entries)) = case.get("files") else {
        return Err("expected a mapping of project files".into());
    };
    let names: std::collections::BTreeSet<_> =
        entries.iter().map(|(name, _)| name.as_str()).collect();
    let mut files = Vec::new();
    for (file, value) in entries {
        project_path(file, false)?;
        if file
            .match_indices('/')
            .any(|(i, _)| names.contains(&file[..i]))
        {
            return Err(format!("{file:?} is both a file and a directory"));
        }
        files.push((
            file.clone(),
            value.as_str().ok_or("expected file contents")?.to_owned(),
        ));
    }
    Ok(files)
}

fn project(case: &Node) -> Result<Project, String> {
    let files = files(case)?;
    let paths = case
        .get("paths")
        .and_then(Node::as_seq)
        .ok_or("expected a list of paths")?
        .iter()
        .map(|p| {
            let p = p.as_str().ok_or("expected a path")?;
            project_path(p, true)?;
            Ok::<_, String>(p.to_owned())
        })
        .collect::<Result<_, _>>()?;
    let status = match case.get("status") {
        Some(Node::Scalar(s)) if matches!(s.as_str(), "0" | "1" | "2" | "3") => {
            i32::from(s.as_bytes()[0] - b'0')
        }
        _ => return Err("expected a status from 0 to 3".into()),
    };
    let error = expected(case, true)?;
    if (status == 3) != error.is_some() {
        return Err("only status 3 needs a check diagnostic".into());
    }
    if let Some(error) = &error
        && !files.iter().any(|(name, _)| *name == error.file)
    {
        return Err(format!("unknown project file {:?}", error.file));
    }
    Ok(Project {
        files,
        paths,
        status,
        error,
    })
}

// Files are written into an empty directory. Require canonical paths for
// writes. A selector may also name the project root and a missing path.
fn project_path(path: &str, selector: bool) -> Result<(), String> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains(['\0', '\\'])
        || path
            .split('/')
            .any(|part| part == ".." || !selector && matches!(part, "" | "."))
    {
        return Err(format!("invalid project path {path:?}"));
    }
    Ok(())
}
