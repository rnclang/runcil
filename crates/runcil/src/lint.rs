//! `runcil lint` (design/architecture.md, section 9): the check of each
//! entry file, then the advice of the lint rules on it.

use rcl_diag::{Diagnostic, Severity, Source};
use rcl_lint::{Level, Registry};

use crate::print::message;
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
    let mut code = status::OK;
    let mut failures = source::Failures::default();
    let mut notes = std::collections::HashSet::new();
    for file in files {
        let loaded = file.and_then(|file| Ok((source::load(&file, &target, &options)?, file)));
        let (project, file) = match loaded {
            Ok(loaded) => loaded,
            Err(failure) => {
                code = code.max(failures.add(failure));
                continue;
            }
        };
        if project.excluded() && !named.contains(&file) {
            continue;
        }
        let levels = &project.manifest().lint;
        let level = |name: &str| levels.get(name).copied().unwrap_or_default();
        let result = project.check_with(&contracts, &profiles, &registry);
        let checked = match result {
            Ok(checked) => Some(checked),
            Err(diags) => {
                source::report_project(&project, &file, diags);
                code = code.max(status::INVALID);
                None
            }
        };
        for note in project.notes() {
            let file = source::relative(&project.root().join(&note.file));
            let text = format!("{}:{}: note: {}", file.display(), note.line, note.text);
            // Two scenarios can import the same role.
            if notes.insert(text.clone()) {
                message(&text);
            }
        }
        let parsed = project.entry_syntax();
        // Nobody can follow advice on the text that the converter made.
        if !parsed.diagnostics.is_empty() || project.excluded() || project.is_converted() {
            continue;
        }
        // A rule that needs the check reports nothing when the check fails.
        let runs = |name: &str| rcl_lint::runs(name, level(name), checked.is_some());
        let unit = project.unit(&contracts, checked.as_ref());
        let advice = rcl_lint::lint(&unit, &registry, &runs, Vec::new());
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
