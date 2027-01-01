//! The stages of the pinned specification that this repository runs: syntax,
//! check, evaluate, run, lint, tool, test, doc, history and convert. Each stage owns
//! its part of the list of expected failures.

mod collector;
mod evaluate;
mod guarded;
mod mutated;
mod program;
mod random;
mod run;
mod secrets;
mod sources;
mod streams;
mod tool;
mod trace;
mod unknown;
mod world;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rcl_conformance::{CheckCase, Expected, LintCase, SyntaxCase, check_cases, syntax_cases};
use rcl_contract::{Contract, Profile, Profiles};
use rcl_diag::Diagnostic;
use rcl_llvm::LinkMode;
use rcl_project::{MANIFEST, Manifest};

use program::{Outcome, Programs};

#[global_allocator]
static ALLOCATOR: guarded::Counting = guarded::Counting;

const FAILURES: &str = include_str!("../../../../conformance/expected-failures.txt");

struct Results {
    pending: BTreeSet<String>,
    problems: Vec<String>,
    total: usize,
    failed: usize,
    other_target: usize,
    observed: Vec<(String, &'static str)>,
}

impl Results {
    fn new(stage: &str, failures: &str) -> Self {
        let mut pending = BTreeSet::new();
        for line in failures
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
        {
            let mut fields = line.split('\t');
            let file = fields.next().expect("a stage and file");
            let name = fields.next().expect("a path and name separated by a tab");
            let issue = fields.next().unwrap_or_default();
            assert!(fields.next().is_none(), "too many fields in {line:?}");
            let (part, path) = file.split_once('/').expect("a stage and file");
            assert!(
                matches!(
                    part,
                    "syntax"
                        | "check"
                        | "evaluate"
                        | "run"
                        | "lint"
                        | "tool"
                        | "test"
                        | "doc"
                        | "history"
                        | "convert"
                ),
                "unknown stage in {line:?}"
            );
            assert!(
                path.ends_with(".yaml") && path != "slice1.yaml" && !name.is_empty(),
                "invalid expected failure {line:?}"
            );
            assert!(
                issue.split_once('#').is_some_and(|(repo, number)| {
                    repo.starts_with("rnclang/") && number.parse::<u32>().is_ok()
                }),
                "a line ends with the issue that makes the case pass: {line:?}"
            );
            if part == stage {
                assert!(
                    pending.insert(format!("{file}\t{name}")),
                    "duplicate expected failure {line:?}"
                );
            }
        }
        Self {
            pending,
            problems: vec![],
            total: 0,
            failed: 0,
            other_target: 0,
            observed: Vec::new(),
        }
    }

    fn observe(&mut self, file: &str, name: &str, outcome: Outcome) {
        let id = format!("{file}\t{name}");
        self.total += 1;
        let status = match &outcome {
            Outcome::Passed => "passed",
            Outcome::Failed(_) => "failed",
            Outcome::OtherTarget => "other-target",
        };
        self.observed.push((id.clone(), status));
        let known = self.pending.remove(&id);
        let mismatch = match outcome {
            Outcome::Passed => None,
            Outcome::Failed(reason) => Some(reason),
            Outcome::OtherTarget => {
                self.other_target += 1;
                return;
            }
        };
        if mismatch.is_some() {
            self.failed += 1;
        }
        match (known, mismatch) {
            (true, Some(reason)) => println!("{id}\t{reason}"),
            (false, Some(reason)) => self.problems.push(format!("{id}\t{reason}")),
            (true, None) => self
                .problems
                .push(format!("{id}\texpected a known failure, got a pass")),
            _ => {}
        }
    }

    fn finish(mut self, stage: &str) {
        for missing in self.pending {
            self.problems.push(format!(
                "{missing}\texpected a known failure, found no case"
            ));
        }
        assert!(self.total > 0, "{stage} has no cases");
        println!(
            "{stage}: {} cases, {} passed, {} failed, {} for a target of another machine",
            self.total,
            self.total - self.failed - self.other_target,
            self.failed,
            self.other_target
        );
        assert!(
            self.problems.is_empty(),
            "{} unexpected results:\n{}",
            self.problems.len(),
            self.problems.join("\n")
        );
    }
}

/// The files with the cases of a stage.
fn case_files(part: &str) -> Vec<PathBuf> {
    let dir = rcl_spec::dir().join("conformance").join(part);
    let mut files = fs::read_dir(&dir)
        .expect("a stage directory")
        .map(|entry| entry.expect("a case file").path())
        .filter(|p| p.extension().is_some_and(|s| s == "yaml"))
        .collect::<Vec<_>>();
    files.sort();
    files
}

/// Runs every case of a stage on its own.
fn stage<T>(
    part: &str,
    read: fn(&Path) -> Result<Vec<T>, String>,
    mut check: impl FnMut(&T) -> (&str, Option<String>),
) {
    stage_files(part, read, |_, cases| {
        cases
            .iter()
            .map(|case| {
                let (name, mismatch) = check(case);
                (name.to_owned(), mismatch.into())
            })
            .collect()
    });
}

/// Runs the cases of a stage by their files. `run` gets the name of a file
/// without its extension, and gives the name and the outcome of each case.
fn stage_files<T>(
    part: &str,
    read: fn(&Path) -> Result<Vec<T>, String>,
    mut run: impl FnMut(&str, &[T]) -> Vec<(String, Outcome)>,
) {
    let mut results = Results::new(part, FAILURES);
    for path in case_files(part) {
        let file = format!("{part}/{}", path.file_name().unwrap().to_str().unwrap());
        let cases = read(&path).unwrap_or_else(|e| panic!("{e}"));
        assert!(!cases.is_empty(), "empty case file {file}");
        let stem = path.file_stem().unwrap().to_str().unwrap();
        for (name, outcome) in run(stem, &cases) {
            results.observe(&file, &name, outcome);
        }
    }
    if let Some(dir) = std::env::var_os("RUNCIL_CASE_REPORT") {
        record_stage(Path::new(&dir), part, &results.observed);
    }
    results.finish(part);
}

/// Release builds run this suite natively on each host. A report lists every
/// identity, even when the case runs on another machine or is a known failure.
fn record_stage(dir: &Path, stage: &str, cases: &[(String, &str)]) {
    use std::env::{self, consts};
    assert!(
        env::var_os("RUNCIL_SPEC_DIR").is_none(),
        "use the pinned specification"
    );
    assert!(
        env::var_os("RUN").is_none(),
        "use the native host without emulation"
    );
    let os = match consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    let spec = include_str!("../../../../spec.lock")
        .lines()
        .find_map(|line| line.strip_prefix("commit "))
        .expect("pinned specification");
    let commit = env::var("RUNCIL_CASE_COMMIT").expect("the checkout of the test suite");
    let report = serde_json::json!({
        "stage": stage,
        "host": format!("{os}/{arch}"),
        "spec": spec,
        "commit": commit,
        "cases": cases,
    });
    let target =
        fs::File::create_new(dir.join(format!("{stage}.json"))).expect("a new stage report");
    serde_json::to_writer(target, &report).expect("write the stage report");
}

fn diagnostic(want: Option<&Expected>, got: Option<&Diagnostic>) -> Option<String> {
    same(want, got.map(|e| format!("{} at {}", e.code, e.position)))
}

/// `got` is the code and the place of the first error.
fn same(want: Option<&Expected>, got: Option<String>) -> Option<String> {
    let expected = want
        .map(|e| format!("{} at {}:{}:{}", e.code, e.file, e.line, e.column))
        .unwrap_or_else(|| "acceptance".into());
    let actual = got.unwrap_or_else(|| "acceptance".into());
    (expected != actual).then(|| format!("expected {expected}, got {actual}"))
}

fn syntax(case: &SyntaxCase) -> Option<String> {
    let parsed = rcl_syntax::parse("main.rcl", case.source.as_bytes());
    if let Some(reason) = diagnostic(case.error.as_ref(), parsed.diagnostics.first()) {
        return Some(reason);
    }
    let want = case.formatted.as_ref()?;
    let format = |source: &str| rcl_fmt::format("main.rcl", source.as_bytes());
    let once = match format(&case.source) {
        Ok(s) if s == *want => s,
        Ok(s) => return Some(format!("expected {want:?}, got {s:?}")),
        Err(d) => return Some(format!("expected {want:?}, got {d:?}")),
    };
    match format(&once) {
        Ok(twice) if twice == once => None,
        other => Some(format!(
            "expected {once:?} after reformatting, got {other:?}"
        )),
    }
}

fn check(case: &CheckCase, standard: &[Contract]) -> Option<String> {
    let mut contracts = standard.to_vec();
    contracts.extend_from_slice(&case.contracts);
    // A case without a target has the same result for every target.
    let target = match &case.target {
        Some(t) => match rcl_contract::Target::new(&t.os, &t.arch) {
            Some(target) => target,
            None => return Some(format!("{}/{} is not a build target", t.os, t.arch)),
        },
        None => rcl_contract::Target::new("linux", "amd64").expect("a build target"),
    };
    let profiles = if let Some(named) = &case.profiles {
        // A name that the case does not give has the profile of the
        // specification.
        let mut named = named.clone();
        for profile in rcl_contract::profiles() {
            if !named.iter().any(|p| p.name == profile.name) {
                named.push(profile);
            }
        }
        let Some(program) = named.iter().find(|p| p.name == target.os()).cloned() else {
            return Some(format!("no profile for {}", target.os()));
        };
        Profiles {
            program,
            named,
            fallback: None,
            target: case.os.clone(),
        }
    } else {
        let profile = case
            .profile
            .clone()
            .unwrap_or_else(|| Profile::all(&contracts));
        Profiles::single(profile)
    };
    // An error of the project comes before those of the sources.
    let manifest = case.files.iter().find(|(name, _)| name == MANIFEST);
    if let (Some(tool), Some((_, text))) = (&case.tool, manifest)
        && let Err(errors) = Manifest::parse_for(text.as_bytes(), Some(tool))
    {
        let error = &errors[0];
        let code = error
            .code
            .map_or("an error".into(), |code| code.to_string());
        let got = format!("{code} at {MANIFEST}:{}:{}", error.line, error.column);
        return same(case.error.as_ref(), Some(got));
    }
    let project = match rcl_project::Project::memory(
        &case.source,
        &case.files,
        &target,
        rcl_project::Limits::default(),
    ) {
        Ok(project) => project,
        Err(error) => return Some(format!("cannot load the project: {error}")),
    };
    let got = project.check_profiles(&contracts, &profiles);
    // The generator and the runtime read every plan that the checker
    // accepts, so an accepted case must give a valid plan.
    if let Ok(checked) = &got
        && let Err(error) = checked.plan.validate()
    {
        return Some(format!("the plan is invalid: {error}"));
    }
    let error = got.as_ref().err().and_then(|d| d.first());
    diagnostic(case.error.as_ref(), error)
}

/// A lint case runs the rules of the case and the registered rules that it
/// names, and applies the lint annotations of the entry file. A case that
/// names a registered rule that runcil does not implement yet fails.
fn lint(case: &LintCase, standard: &[Contract]) -> Option<String> {
    use rcl_lint::{Finding, Level, Registry, UNUSED};
    let mut contracts = standard.to_vec();
    contracts.extend_from_slice(&case.contracts);
    let profile = Profile::all(&contracts);
    let target = match &case.target {
        Some(t) => rcl_contract::Target::new(&t.os, &t.arch)?,
        None => rcl_contract::Target::new("linux", "amd64").expect("a build target"),
    };
    let standard_rules = Registry::standard();
    let mut fixtures = Vec::new();
    for rule in &case.rules {
        if rule.name == UNUSED {
            continue;
        }
        if standard_rules.names(&rule.name) {
            if rule.level != "off" && rcl_lint::rule(&rule.name).is_none() {
                return Some(format!("the rule {} is not implemented", rule.name));
            }
        } else {
            fixtures.push(rule.name.clone());
        }
    }
    let registry = Registry::with(fixtures.iter().cloned());
    let project = match rcl_project::Project::memory(
        &case.source,
        &case.files,
        &target,
        rcl_project::Limits::default(),
    ) {
        Ok(project) => project,
        Err(error) => return Some(format!("cannot load the project: {error}")),
    };
    let result = project.check_with(&contracts, &Profiles::single(profile), &registry);
    let error = result.as_ref().err().and_then(|d| d.first());
    if let Some(reason) = diagnostic(case.error.as_ref(), error) {
        return Some(reason);
    }
    let parsed = project.entry_syntax();
    let mut got = Vec::new();
    if parsed.diagnostics.is_empty() && !project.excluded() {
        let checked = result.is_ok();
        let level = |name: &str| match case.rules.iter().find(|r| r.name == name) {
            Some(rule) => rule.level.parse().unwrap_or(Level::Advice),
            None if name == UNUSED => Level::Advice,
            None => Level::Off,
        };
        // A rule of the case runs as a registered rule with its needs.
        let runs = |name: &str| match case.rules.iter().find(|r| r.name == name) {
            Some(rule) if fixtures.contains(&rule.name) => {
                level(name) != Level::Off && (checked || !rule.needs_check)
            }
            _ => rcl_lint::runs(name, level(name), checked),
        };
        let unit = project.unit(&contracts, result.as_ref().ok());
        let owners = rcl_lint::owners(&unit);
        let findings: Vec<Finding> = case
            .rules
            .iter()
            .filter(|rule| fixtures.contains(&rule.name) && runs(&rule.name))
            .flat_map(|rule| {
                rule.reports.iter().flatten().map(|&(line, column)| {
                    let (owner, property) = rcl_lint::locate(&owners, &parsed.source, line, column);
                    Finding {
                        rule: rule.name.clone(),
                        at: rcl_diag::Position {
                            file: "main.rcl".into(),
                            line,
                            column,
                            offset: 0,
                        },
                        message: String::new(),
                        owner,
                        property,
                        fix: None,
                    }
                })
            })
            .collect();
        got = rcl_lint::lint(&unit, &registry, &runs, findings)
            .into_iter()
            .map(|f| (f.rule, f.at.line, f.at.column))
            .collect();
    }
    (got != case.advice).then(|| format!("expected the advice {:?}, got {got:?}", case.advice))
}

#[test]
fn syntax_cases_of_the_specification() {
    stage("syntax", syntax_cases, |case| (&case.name, syntax(case)));
}

/// The cases of the stage `check` in the order of its files.
fn all_check_cases() -> Vec<CheckCase> {
    let read = |path: &PathBuf| check_cases(path).unwrap_or_else(|e| panic!("{e}"));
    case_files("check").iter().flat_map(read).collect()
}

#[test]
fn check_cases_of_the_specification() {
    let limits = guarded::Limits {
        mebibytes: 2048,
        time: Duration::from_secs(60),
    };
    let count = all_check_cases().len();
    let mut outcomes = guarded::run("check_worker", count, limits).into_iter();
    stage_files("check", check_cases, |_, cases| {
        let names = cases.iter().map(|case| case.name.clone());
        names.zip(&mut outcomes).collect()
    });
}

#[test]
fn check_worker() {
    let contracts = rcl_contract::spec();
    guarded::worker(all_check_cases, |case| check(case, &contracts));
}

/// A case without an end is one failed case, and the next one has its
/// result.
#[test]
fn a_case_over_a_limit_fails_alone() {
    let reasons = |worker, count, seconds| -> Vec<Option<String>> {
        let limits = guarded::Limits {
            mebibytes: 256,
            time: Duration::from_secs(seconds),
        };
        let outcomes = guarded::run(worker, count, limits).into_iter();
        let reason = |outcome| match outcome {
            Outcome::Passed => None,
            Outcome::Failed(reason) => Some(reason),
            Outcome::OtherTarget => unreachable!("a check has no other target"),
        };
        outcomes.map(reason).collect()
    };
    // A slow machine needs seconds to fill the memory, so only the case that
    // has no end gets a short time.
    assert_eq!(
        reasons("limited_worker", 4, 120),
        [
            None,
            Some("the case needs more than 256 MiB".to_owned()),
            Some("the process of the case ended with exit status: 3".to_owned()),
            Some("a mismatch".to_owned()),
        ]
    );
    assert_eq!(
        reasons("endless_worker", 2, 5),
        [Some("the case takes more than 5s".to_owned()), None]
    );
}

#[test]
fn limited_worker() {
    let cases = || vec!["pass", "memory", "end", "mismatch"];
    guarded::worker(cases, |case| match *case {
        "pass" => None,
        "memory" => {
            let mut taken = Vec::new();
            loop {
                taken.push(vec![1_u8; 1 << 20]);
            }
        }
        "end" => std::process::exit(3),
        reason => Some(format!("a {reason}")),
    });
}

#[test]
fn endless_worker() {
    guarded::worker(
        || vec![true, false],
        |endless| {
            if *endless {
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
            None
        },
    );
}

#[test]
fn lint_cases_of_the_specification() {
    let contracts = rcl_contract::spec();
    stage("lint", rcl_conformance::lint_cases, |case| {
        (&case.name, lint(case, &contracts))
    });
}

#[test]
fn evaluate_cases_of_the_specification() {
    let programs = Programs::new("evaluate", false);
    stage_files(
        "evaluate",
        rcl_conformance::evaluate_cases,
        |file, cases| {
            let names = cases.iter().map(|case| case.name.clone());
            names.zip(evaluate::file(&programs, file, cases)).collect()
        },
    );
}

#[test]
fn run_cases_of_the_specification() {
    let start = Instant::now();
    let programs = Programs::new("run", true);
    stage_files("run", rcl_conformance::run_cases, |file, cases| {
        let names = cases.iter().map(|case| case.name.clone());
        names.zip(run::file(&programs, file, cases)).collect()
    });
    println!("run: {:.1} s", start.elapsed().as_secs_f64());
}

/// A program behaves the same in both link modes (design/architecture.md,
/// section 4.3). A link as `merged` takes seconds, so a pull request has one
/// program with cases from all files, and the nightly job runs all cases
/// with `RUNCIL_LINK=merged`.
#[test]
fn a_sample_of_the_run_cases_of_the_specification_passes_as_merged() {
    const SAMPLE: usize = 40;
    let mut cases = Vec::new();
    for path in case_files("run") {
        let file = path.file_name().unwrap().to_str().unwrap().to_owned();
        for mut case in rcl_conformance::run_cases(&path).unwrap_or_else(|e| panic!("{e}")) {
            let known = FAILURES.contains(&format!("run/{file}\t{}\t", case.name));
            if !known && case.target.is_none() {
                case.name = format!("run/{file}\t{}", case.name);
                cases.push(case);
            }
        }
    }
    let count = cases.len();
    assert!(count > SAMPLE, "only {count} cases");
    let sample: Vec<_> = (0..SAMPLE)
        .map(|n| cases[n * count / SAMPLE].clone())
        .collect();
    let programs = Programs::linked("sample", true, LinkMode::Merged);
    let problems: Vec<String> = sample
        .iter()
        .zip(run::file(&programs, "sample", &sample))
        .filter_map(|(case, outcome)| match outcome {
            Outcome::Failed(reason) => Some(format!("{}\t{reason}", case.name)),
            Outcome::Passed | Outcome::OtherTarget => None,
        })
        .collect();
    println!("run: {SAMPLE} of {count} cases linked as merged");
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The examples of the repository with a file `cases.yaml`: run cases of
/// the `main.rcl` next to it, which every case holds as its source. Every
/// case passes.
#[test]
fn run_cases_of_the_examples() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let programs = Programs::new("examples", true);
    let mut dirs = fs::read_dir(&root)
        .expect("the directory examples")
        .map(|entry| entry.expect("an example").path())
        .filter(|dir| dir.join("cases.yaml").is_file())
        .collect::<Vec<_>>();
    dirs.sort();
    let mut passed = 0;
    let mut problems = Vec::new();
    for dir in &dirs {
        let name = dir.file_name().unwrap().to_str().unwrap();
        let source = fs::read_to_string(dir.join("main.rcl")).expect("main.rcl of the example");
        let cases =
            rcl_conformance::run_cases(&dir.join("cases.yaml")).unwrap_or_else(|e| panic!("{e}"));
        for case in &cases {
            assert_eq!(
                case.source, source,
                "{name}: {} holds main.rcl as its source",
                case.name
            );
        }
        for (case, outcome) in cases.iter().zip(run::file(&programs, name, &cases)) {
            match outcome {
                Outcome::Passed => passed += 1,
                Outcome::Failed(reason) => {
                    problems.push(format!("{name}\t{}\t{reason}", case.name))
                }
                Outcome::OtherTarget => {}
            }
        }
    }
    println!(
        "examples: {} directories, {passed} cases passed",
        dirs.len()
    );
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(passed > 0, "no example has run cases");
}

#[test]
fn no_output_of_a_program_shows_a_secret() {
    secrets::walk();
}

/// The nightly job sets `RCL_SEED`, so that every run has new expressions.
/// The seed of a failed run gives the same expressions again.
#[test]
#[ignore = "the nightly job runs it"]
fn random_expressions_have_the_kinds_of_their_types() {
    let programs = Programs::new("random", false);
    random::check(&programs, seed(), 1000);
}

/// The check and the generator read sources of anybody. The seed and the
/// number of the source of a failed run give the same source again.
#[test]
#[ignore = "the nightly job runs it"]
fn random_changes_of_sources_break_nothing() {
    guarded::on_check_stack(|| {
        let mut cases = all_check_cases();
        // The programs have the contracts and the profiles of the specification.
        cases.retain(|case| case.ok && case.contracts.is_empty() && case.std.is_empty());
        let programs = Programs::new("mutated", false);
        mutated::check(&programs, &cases, seed(), 20_000);
    });
}

fn seed() -> u64 {
    let seed = std::env::var("RCL_SEED").map_or(1, |s| s.parse().expect("RCL_SEED is a number"));
    println!("RCL_SEED={seed}");
    seed
}

#[test]
fn an_expression_that_reads_an_unknown_value_is_unknown() {
    unknown::check(&Programs::new("unknown", false));
}

#[test]
fn tool_cases_of_the_specification() {
    let cli = tool::Runner::new("tool");
    stage("tool", rcl_conformance::tool_cases, |case| {
        (&case.name, cli.check(case))
    });
}

#[test]
fn documentation_projects_of_the_specification() {
    let cli = tool::Runner::new("doc");
    stage("doc", rcl_conformance::doc_cases, |case| {
        (&case.name, cli.documentation(case))
    });
}

#[test]
fn test_projects_of_the_specification() {
    let cli = tool::Runner::new("test");
    stage("test", rcl_conformance::test_cases, |case| {
        (&case.name, cli.project(case))
    });
}

#[test]
fn history_cases_of_the_specification() {
    let cli = tool::Runner::new("history");
    stage("history", rcl_conformance::history_cases, |case| {
        (&case.name, cli.history(case))
    });
}

#[test]
fn convert_cases_of_the_specification() {
    let cli = tool::Runner::new("convert");
    stage("convert", rcl_conformance::convert_cases, |case| {
        (&case.name, cli.convert(case))
    });
}

#[test]
fn a_new_failure_an_unexpected_pass_and_a_removed_case_all_fail_the_suite() {
    let mut results = Results::new(
        "syntax",
        "syntax/file.yaml\told\trnclang/runcil#1\nsyntax/file.yaml\tremoved\trnclang/runcil#1\n",
    );
    results.observe("syntax/file.yaml", "old", Outcome::Passed);
    results.observe(
        "syntax/file.yaml",
        "new",
        Outcome::Failed("expected acceptance, got an error".into()),
    );
    assert_eq!(results.problems.len(), 2);
    assert!(results.pending.contains("syntax/file.yaml\tremoved"));
}
