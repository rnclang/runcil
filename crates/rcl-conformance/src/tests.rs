//! Projects of the built-in test command.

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
        let Some(Node::Map(entries)) = case.get("files") else {
            return Err("expected a mapping of test files".into());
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
        let mut failed = Vec::new();
        let file_in_project = |file: &str| {
            if !names.contains(file) {
                return Err(format!("unknown project file {file:?}"));
            }
            Ok(())
        };
        for row in case
            .get("failed")
            .and_then(Node::as_seq)
            .ok_or("expected a list of failed tests")?
        {
            keys(row, &["file", "at", "name"])?;
            let file = text(row, "file")?;
            file_in_project(&file)?;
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
        let error = expected(case, true)?;
        if (status == 3) != error.is_some() {
            return Err("only status 3 needs a check diagnostic".into());
        }
        if let Some(error) = &error {
            file_in_project(&error.file)?;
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
