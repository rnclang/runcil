//! Programs that hold the cases of a file (conformance/README.md of the
//! specification, section "Built programs"). A case runs as a user runs a
//! scenario: as a built program, in a process of its own.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::{env, fs};

use rcl_conformance::yaml::Node;
use rcl_contract::{Contract, Profile, Profiles, Target};
use rcl_llvm::{Case, LinkMode, Pack, Stop, Tools};
use rcl_plan::{Plan, ResourceStore};
use rcl_project::{Login, Project, Wrapper};
use rcl_toolchain::Toolchain;
use serde_json::Value;

/// How a case of a stage ended.
pub enum Outcome {
    Passed,
    /// Why the result is not that of the case.
    Failed(String),
    /// This machine starts no program of the target of the case.
    OtherTarget,
}

impl Outcome {
    /// The outcome of a program with the link mode `link`, which the reason
    /// of a failure names: a case has to end the same in both modes.
    pub fn of(self, link: LinkMode) -> Self {
        match self {
            Outcome::Failed(reason) => {
                Outcome::Failed(format!("linked as {}: {reason}", link.as_str()))
            }
            other => other,
        }
    }
}

impl From<Option<String>> for Outcome {
    fn from(mismatch: Option<String>) -> Self {
        mismatch.map_or(Outcome::Passed, Outcome::Failed)
    }
}

/// The parts of a case that its program is built from.
#[derive(Default)]
pub struct Source<'a> {
    /// The text of `main.rcl`.
    pub entry: &'a str,
    /// The other files.
    pub files: &'a [(String, String)],
    /// The build target, if the case names one.
    pub target: Option<&'a rcl_conformance::Target>,
    /// The options of a case with an inventory.
    pub hosts: Option<Login>,
}

/// Builds one program for the cases of a file with one target, and runs
/// each case. The outcomes have the order of the cases.
pub fn run_file<T>(
    programs: &Programs,
    file: &str,
    cases: &[T],
    source: impl Fn(&T) -> Source<'_>,
    run: impl Fn(&Program, usize, &T) -> Option<String>,
) -> Vec<Outcome> {
    let mut outcomes: Vec<Outcome> = cases.iter().map(|_| Outcome::OtherTarget).collect();
    for target in &programs.targets() {
        let mut places = Vec::new();
        let mut checked = Vec::new();
        for (place, case) in cases.iter().enumerate() {
            let source = source(case);
            if programs.target(source.target).as_ref() != Some(target) {
                continue;
            }
            match programs.check(&source, target) {
                Ok(case) => {
                    places.push(place);
                    checked.push(case);
                }
                Err(e) => outcomes[place] = Outcome::Failed(e),
            }
        }
        if checked.is_empty() {
            continue;
        }
        let program = programs.build(file, target, &checked);
        for (index, place) in places.into_iter().enumerate() {
            outcomes[place] = match &program {
                Ok(program) => Outcome::from(run(program, index, &cases[place])).of(programs.link),
                Err(e) => {
                    Outcome::Failed(format!("the program was not built: {e}")).of(programs.link)
                }
            };
        }
    }
    outcomes
}

/// The profiles of a run case, which provide everything. A session keeps
/// the name and the kernel of the profile that its setting `os` names
/// (`sessions.md`, section 9). `target` names that of the hosts of a run
/// over an inventory.
fn everything(contracts: &[Contract], target: Option<String>) -> Profiles {
    let program = Profile::all(contracts);
    let named = rcl_contract::profiles()
        .into_iter()
        .map(|profile| Profile {
            contracts: program.contracts.clone(),
            ..profile
        })
        .collect();
    Profiles {
        program,
        named,
        fallback: None,
        target,
    }
}

/// A checked case that the generator can write.
pub struct Checked {
    /// The plan of the case.
    pub plan: Plan,
    store: ResourceStore,
}

/// Builds the programs of a stage and starts them.
pub struct Programs {
    toolchain: Toolchain,
    contracts: Vec<Contract>,
    /// The targets whose programs this machine starts.
    targets: Vec<Target>,
    host: Target,
    work: PathBuf,
    /// Whether the programs work on the machines of the harness.
    scripted: bool,
    /// How the programs are linked.
    link: LinkMode,
}

impl Programs {
    /// The kit and the packs come from `RUNCIL_TOOLCHAIN`, as for `runcil`.
    /// `RUN` names the targets whose programs this machine starts, such as
    /// `linux/amd64 linux/arm64`. Without it, there is only the target of
    /// this machine.
    ///
    /// `scripted` programs come from the test pack, which is next to the
    /// pack of its target. The variable `RUNCIL_LINK` gives the link mode of
    /// the programs, as for `runcil`. Without it, they are linked fast.
    pub fn new(stage: &str, scripted: bool) -> Self {
        let link = match env::var("RUNCIL_LINK") {
            Ok(mode) => LinkMode::parse(&mode).expect("RUNCIL_LINK is merged or objects"),
            Err(_) => LinkMode::Objects,
        };
        Self::linked(stage, scripted, link)
    }

    /// [`Programs::new`] with the link mode `link`.
    pub fn linked(stage: &str, scripted: bool, link: LinkMode) -> Self {
        let host = Target::host().expect("a machine that is a build target");
        let targets = match env::var("RUN") {
            Ok(names) => names
                .split_whitespace()
                .map(|n| Target::parse(n).unwrap_or_else(|| panic!("RUN: {n} is no build target")))
                .collect(),
            Err(_) => vec![host],
        };
        let work =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{stage}-{}", std::process::id()));
        fs::create_dir(&work).expect("a new directory for the programs");
        Self {
            toolchain: Toolchain::from_env(&work.join("cache"), false)
                .expect("the packs and the kit"),
            contracts: rcl_contract::spec(),
            targets,
            host,
            work,
            scripted,
            link,
        }
    }

    /// The target of this machine.
    pub fn host(&self) -> Target {
        self.host
    }

    /// The target of this machine, and the others whose programs it starts.
    fn targets(&self) -> Vec<Target> {
        let mut targets = vec![self.host];
        targets.extend(self.targets.iter().filter(|t| **t != self.host));
        targets
    }

    /// The target of the program of a case, or `None` if this machine does
    /// not start programs of that target. A case without a target runs on
    /// the target of this machine.
    fn target(&self, target: Option<&rcl_conformance::Target>) -> Option<Target> {
        let Some(target) = target else {
            return Some(self.host);
        };
        self.targets
            .iter()
            .find(|t| t.os() == target.os && t.arch() == target.arch)
            .copied()
    }

    /// Checks a case for `target`. The error says why no program can hold
    /// it: the check rejects it, or the generator does not know a part of
    /// its plan.
    pub fn check(&self, source: &Source<'_>, target: &Target) -> Result<Checked, String> {
        let limits = rcl_project::Limits::default();
        let load = |e| format!("cannot load the project: {e}");
        let checked = |project: &Project, os| {
            project
                .check_profiles(&self.contracts, &everything(&self.contracts, os))
                .map(|checked| checked.plan)
                .map_err(|d| format!("the check failed: {} at {}", d[0].code, d[0].position))
        };
        let mut project =
            Project::memory(source.entry, source.files, target, limits).map_err(load)?;
        let hosts = source.hosts.as_ref().filter(|_| !project.takes_inventory());
        let os = hosts.map(|h| h.os.clone().unwrap_or_else(|| "linux".to_owned()));
        let mut plan = checked(&project, os)?;
        if let Some(login) = hosts {
            let wrapper = Wrapper::new(&plan, login, &[]);
            project = Project::wrapped_memory(&wrapper, source.entry, source.files, target, limits)
                .map_err(load)?;
            let entry = plan;
            plan = checked(&project, None)?;
            wrapper.complete(&entry, &mut plan);
        }
        let store = project.into_resources();
        let checked = Checked { plan, store };
        // One case that the generator refuses must not stop the program of
        // the others.
        rcl_llvm::generate_with_resources(&checked.plan, &self.pack(target)?, &checked.store)
            .map_err(|e| e.to_string())?;
        Ok(checked)
    }

    fn pack(&self, target: &Target) -> Result<Pack, String> {
        let part = self
            .toolchain
            .pack(toolchain_target(target))
            .map_err(|e| e.0)?;
        let mut dir = part.dir.into_os_string();
        if self.scripted {
            dir.push("-test");
        }
        Pack::load(Path::new(&dir)).map_err(|e| e.0)
    }

    /// Builds the program of `cases` for `target` with one link. Its cases
    /// have the numbers of their places in `cases`.
    pub fn build(&self, name: &str, target: &Target, cases: &[Checked]) -> Result<Program, String> {
        let parts = self
            .toolchain
            .resolve(toolchain_target(target))
            .map_err(|e| e.0)?;
        let program = |name| {
            parts
                .kit
                .program(name)
                .ok_or(format!("the kit has no {name}"))
        };
        let tools = Tools {
            llvm_as: program("llvm-as")?,
            lld: program("lld")?,
        };
        let pack = self.pack(target)?;
        let cases: Vec<Case<'_>> = cases
            .iter()
            .map(|c| Case {
                plan: &c.plan,
                store: &c.store,
            })
            .collect();
        let ir = rcl_llvm::generate_cases(&cases, &pack).map_err(|e| e.0)?;
        let dir = self
            .work
            .join(format!("{name}-{}-{}", target.os(), target.arch()));
        fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path =
            rcl_llvm::build(&ir, &pack, &tools, self.link, Stop::Program, &dir).map_err(|e| e.0)?;
        let emulator =
            (*target != self.host && target.to_string() == "linux/arm64").then_some("qemu-aarch64");
        Ok(Program { path, emulator })
    }
}

impl Drop for Programs {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.work);
    }
}

fn toolchain_target(target: &Target) -> rcl_toolchain::Target {
    rcl_toolchain::Target::parse(&target.to_string()).expect("a target of the packs")
}

/// A program of cases.
pub struct Program {
    path: PathBuf,
    /// The program that starts it on a machine with another architecture.
    emulator: Option<&'static str>,
}

impl Program {
    /// A new directory for the files of the case `index`.
    pub fn directory(&self, index: usize) -> Result<PathBuf, String> {
        let dir = self.path.with_extension(format!("case-{index}"));
        fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(dir)
    }

    /// The command of a case, which reports its events as `events`, `json`
    /// or `text`.
    pub fn command(&self, events: &str) -> Command {
        let mut command = match self.emulator {
            Some(emulator) => {
                let mut command = Command::new(emulator);
                command.arg(&self.path);
                command
            }
            None => Command::new(&self.path),
        };
        command
            .args(["--events", events])
            .env("RUNCIL_HISTORY", "off")
            .env_remove("RUNCIL_WORLD");
        command
    }

    /// Starts the case `index` with `args` and waits for its end.
    pub fn run(&self, index: usize, args: &Value, options: &[&str]) -> Result<Output, String> {
        let mut child = self
            .command("json")
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("the program did not start: {e}"))?;
        let request = serde_json::json!({"case": index, "args": args}).to_string();
        // A program that ends early closes its input. Its status says why.
        let _ = child
            .stdin
            .take()
            .expect("a piped input")
            .write_all(request.as_bytes());
        child.wait_with_output().map_err(|e| e.to_string())
    }
}

/// The error of the event `end`: its code and its position.
pub fn error(output: &Output) -> Option<(String, String)> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let end = stderr
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["event"] == "end")?;
    let error = &end["error"];
    Some((
        error["code"].as_str()?.to_owned(),
        error["at"].as_str()?.to_owned(),
    ))
}

/// The output of the scenario in the notation of values.md, section 16. A
/// scenario without an output writes nothing.
pub fn value(output: &Output) -> Result<Value, String> {
    if output.stdout.is_empty() {
        return Ok(serde_json::json!({"$missing": true}));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .strip_suffix('\n')
        .filter(|line| !line.contains('\n'))
        .ok_or_else(|| format!("expected one line of output, got {text:?}"))?;
    serde_json::from_str(line).map_err(|e| format!("{e} in the output {line:?}"))
}

/// A value of a case as the JSON of the same notation.
pub fn notation(node: &Node) -> Value {
    match node {
        Node::Text(text) => Value::from(text.as_str()),
        Node::Scalar(text) => match text.as_str() {
            "" | "~" | "null" => Value::Null,
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => text
                .parse::<i64>()
                .map_or_else(|_| Value::from(text.as_str()), Value::from),
        },
        Node::Seq(items) => items.iter().map(notation).collect(),
        Node::Map(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value)| (key.clone(), notation(value)))
                .collect(),
        ),
    }
}
