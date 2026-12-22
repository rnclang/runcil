//! `runcil lint` (design/architecture.md, section 9): the check of each
//! entry file, then the advice of the lint rules on it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rcl_diag::{Diagnostic, Severity, Source};
use rcl_lint::{Level, Registry};

use crate::source::{self, PROJECT_OPTIONS};
use crate::{Failure, status};

/// `runcil lint [options] [path...]`.
pub fn lint(args: &[&str]) -> Result<u8, Failure> {
    let mut options = rcl_project::Options::default();
    let mut target = None;
    let mut os = None;
    let mut deny = false;
    let mut paths = Vec::new();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        if arg == "--deny" {
            deny = true;
        } else if PROJECT_OPTIONS.contains(&key) || key == "--target" || key == "--os" {
            let value = inline
                .or_else(|| rest.next())
                .ok_or_else(|| Failure::Usage(format!("{key} needs a value")))?;
            if key == "--target" {
                target = Some(source::target_option(value)?);
            } else if key == "--os" {
                os = Some(source::os_option(value)?);
            } else {
                source::project_option(&mut options, key, value)?;
            }
        } else {
            paths.push(arg);
        }
    }
    if paths.is_empty() {
        paths.push(".");
    }
    let files = source::files(&paths, "lint")?;
    let named = source::named(&paths);
    let target = source::target_or_host(target, "lint")?;
    let contracts = rcl_contract::spec();
    let profiles = source::profiles_of(&target, os)?;
    let registry = Registry::standard();
    let mut levels: HashMap<PathBuf, HashMap<String, Level>> = HashMap::new();
    let mut code = status::OK;
    for file in &files {
        let project = rcl_project::Project::load(file, &target, &options)
            .map_err(|e| source::unreadable(file, &e))?;
        if project.excluded() && !named.contains(file) {
            continue;
        }
        let root = project.root().to_path_buf();
        if !levels.contains_key(&root) {
            match manifest(&root)? {
                Some(read) => levels.insert(root.clone(), read),
                None => return Ok(status::USAGE),
            };
        }
        let level = |name: &str| levels[&root].get(name).copied().unwrap_or_default();
        let result = project.check_with(&contracts, &profiles, &registry);
        let checked = result.is_ok();
        if let Err(diags) = result {
            source::report_project(&project, file, diags);
            code = code.max(status::INVALID);
        }
        let parsed = project.entry_syntax();
        if !parsed.diagnostics.is_empty() || project.excluded() {
            continue;
        }
        // A rule that needs the check reports nothing when the check fails.
        let runs = |name: &str| rcl_lint::runs(name, level(name), checked);
        let advice = rcl_lint::lint(parsed, &contracts, &registry, &runs, Vec::new());
        let display: std::sync::Arc<str> = file.to_string_lossy().into();
        let text = Source::new(display.clone(), parsed.source.text());
        for finding in advice {
            let severity = match level(&finding.rule) {
                Level::Error => {
                    code = code.max(status::FAILED);
                    Severity::Error
                }
                _ => Severity::Advice,
            };
            if deny {
                code = code.max(status::FAILED);
            }
            let rule = rcl_lint::code(&finding.rule).expect("a finding of a registered rule");
            let mut at = finding.at;
            at.file = display.clone();
            let message = format!("{} ({})", finding.message, finding.rule);
            let diagnostic = Diagnostic::new(rule, at, message);
            source::report_as(std::slice::from_ref(&diagnostic), &text, severity);
        }
    }
    Ok(code)
}

/// The levels of the lint rules in the manifest of the project with the
/// root `root`, or `None` after its errors are printed.
fn manifest(root: &Path) -> Result<Option<HashMap<String, Level>>, Failure> {
    let path = root.join(rcl_project::MANIFEST);
    let text = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|_| Failure::Input(format!("{}: not UTF-8", path.display())))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Some(HashMap::new())),
        Err(e) => return Err(source::unreadable(&path, &e)),
    };
    match rcl_project::lint_levels(&text) {
        Ok(levels) => Ok(Some(levels)),
        Err(errors) => {
            let name = source::relative(&path);
            for error in errors {
                eprintln!(
                    "{}:{}:{}: error: {}",
                    name.display(),
                    error.line,
                    error.column,
                    error.message
                );
            }
            Ok(None)
        }
    }
}
