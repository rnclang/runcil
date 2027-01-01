//! `runcil lint` (design/architecture.md, section 9): the check of each
//! entry file, then the advice of the lint rules on it.

use std::collections::VecDeque;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rcl_diag::{Diagnostic, Severity, Source};
use rcl_lint::{Finding, Level, Registry};

use crate::print::message;
use crate::source::{self, PROJECT_OPTIONS};
use crate::{Failure, output, status};

/// `runcil lint [options] [path...]`.
pub fn lint(args: &[&str]) -> Result<u8, Failure> {
    let mut options = rcl_project::Options::default();
    let mut target = None;
    let mut os = None;
    let mut deny = false;
    let mut fix = false;
    let mut paths = Vec::new();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        if arg == "--deny" {
            deny = true;
        } else if arg == "--fix" {
            fix = true;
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
    let mut files: VecDeque<_> = source::files(&paths, "lint")?
        .into_iter()
        .map(|file| (file, fix))
        .collect();
    let named = source::named(&paths);
    let target = source::target_or_host(target, "lint")?;
    let contracts = rcl_contract::spec();
    let profiles = source::profiles_of(&target, os)?;
    let registry = Registry::standard();
    let mut code = status::OK;
    let mut failures = source::Failures::default();
    let mut notes = std::collections::HashSet::new();
    while let Some((file, apply)) = files.pop_front() {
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
        let level = |name: &str| {
            let given = levels.get(name).copied();
            given.unwrap_or_else(|| Level::default_of(name))
        };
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
            let text = source::shown(&project, note);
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
        if apply && checked.is_some() && advice.iter().any(|finding| finding.fix.is_some()) {
            match correct(&file, &parsed.source, &advice) {
                Ok(()) => {
                    // Report what remains, at its new position. Never fix twice.
                    files.push_front((Ok(file), false));
                }
                Err(failure) => code = code.max(failures.add(failure)),
            }
            continue;
        }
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

/// Apply only corrections on the selected entry, in source order. Copy the
/// intervening bytes verbatim, including comments and line endings.
fn correct(file: &Path, original: &Source, advice: &[Finding]) -> Result<(), Failure> {
    let text = original.text();
    let mut next = String::with_capacity(text.len());
    let mut at = 0;
    for finding in advice {
        let Some((span, replacement)) = &finding.fix else {
            continue;
        };
        if !original.holds(&finding.at.file) || (span.start as usize) < at {
            return Err(Failure::Input(format!(
                "{}: conflicting lint fixes",
                file.display()
            )));
        }
        next.push_str(&text[at..span.start as usize]);
        next.push_str(replacement);
        at = span.end as usize;
    }
    next.push_str(&text[at..]);
    // A user who selects one file must not change another name for it.
    let metadata = file
        .symlink_metadata()
        .map_err(|e| source::unreadable(file, &e))?;
    if !metadata.is_file() || metadata.nlink() != 1 {
        return Err(Failure::Input(format!(
            "{}: lint --fix needs a regular file without links",
            file.display()
        )));
    }
    let (name, bytes) = source::read(file)?;
    if bytes != text.as_bytes() {
        return Err(Failure::Input(format!(
            "{name}: the source changed after lint checked it"
        )));
    }
    output::rewrite(file, next.as_bytes()).map_err(|e| Failure::Input(format!("{name}: {e}")))?;
    message(&format!("{name}: applied lint fixes"));
    Ok(())
}
