//! `runcil inventory args`: the arguments that an inventory gives one host
//! for a scenario, as an argument file.
//!
//! The rules are those of a run over the inventory (inventory.md of
//! rnclang/rnclang, sections 2.3 and 5.3), and a program of the runtime
//! follows them. So this command builds a small program and reads its output.

use std::path::{Path, PathBuf};

use rcl_llvm::LinkMode;
use rcl_toolchain::Target;
use serde::Deserialize;

use crate::build::link_mode;
use crate::print::message;
use crate::run::Program;
use crate::{Failure, source, status};

/// The command line.
struct Options {
    inventory: String,
    host: String,
    json: bool,
    os: Option<String>,
    offline: bool,
    no_cache: bool,
    project: rcl_project::Options,
    path: PathBuf,
}

/// The output of the program. Each list has an entry if the inventory has
/// the host.
#[derive(Deserialize)]
struct Answer {
    names: Vec<Vec<String>>,
    text: Vec<String>,
}

/// `runcil inventory`.
pub fn inventory(args: &[&str]) -> Result<u8, Failure> {
    match args {
        ["args", rest @ ..] => arguments(&options(rest)?),
        [] => Err(Failure::Usage("inventory needs the command args".into())),
        [other, ..] => Err(Failure::Usage(format!(
            "unknown command {other:?} of inventory"
        ))),
    }
}

fn arguments(options: &Options) -> Result<u8, Failure> {
    let target = Target::host()?;
    let language = source::target_or_host(None, "inventory args")?;
    let Some(input) = source::host_arguments(
        &options.path,
        &language,
        &options.project,
        options.os.clone(),
        options.json,
    )?
    else {
        return Ok(status::INVALID);
    };
    let program = Program {
        target,
        link: link_mode(None, LinkMode::Objects)?,
        offline: options.offline,
        no_cache: options.no_cache,
        progress: true,
        file: None,
    };
    let output = program.output(
        "runcil inventory args",
        &[
            "--no-history",
            "--events=json",
            "--inventory",
            &options.inventory,
            "--host",
            &options.host,
        ],
        |pack| rcl_llvm::generate_with_resources(&input.plan, pack, &input.store),
    )?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        // The position of the error is one of a source that nobody sees.
        let error = text.lines().last().and_then(failure);
        return Err(match (output.status.code(), error) {
            (Some(2), _) => Failure::Refused(text.trim_end().to_owned()),
            (_, Some(error)) => {
                Failure::Error(format!("{}: {}: {error}", options.inventory, options.host))
            }
            _ => Failure::Error(text.trim_end().to_owned()),
        });
    }
    let answer: Answer = serde_json::from_slice(&output.stdout)
        .map_err(|e| Failure::Error(format!("the program of the inventory: {e}")))?;
    let (Some(names), Some(text)) = (answer.names.first(), answer.text.first()) else {
        return Err(Failure::Input(format!(
            "{}: the inventory has no host {}",
            options.inventory, options.host
        )));
    };
    let missing: Vec<&str> = (input.required.iter())
        .filter(|name| !names.contains(name))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        message(&format!(
            "runcil: {}: no value for {}, which the scenario requires: a run has to get it in \
             another way",
            options.host,
            missing.join(", ")
        ));
    }
    let end = if text.ends_with('\n') { "" } else { "\n" };
    crate::print(&format!("{text}{end}"))
}

/// The error of a run from its event `end`.
fn failure(line: &str) -> Option<String> {
    let event: serde_json::Value = serde_json::from_str(line).ok()?;
    let error = event.get("error")?;
    let (code, message) = (
        error.get("code")?.as_str()?,
        error.get("message")?.as_str()?,
    );
    Some(format!("{code} {message}"))
}

fn options(args: &[&str]) -> Result<Options, Failure> {
    let (mut inventory, mut host, mut os, mut json) = (None, None, None, None);
    let mut offline = false;
    let mut no_cache = false;
    let mut project = rcl_project::Options {
        only_own_manifest: true,
        ..Default::default()
    };
    let mut paths = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (*arg, None),
        };
        let mut value = || {
            inline
                .or_else(|| rest.next().copied())
                .ok_or_else(|| Failure::Usage(format!("{name} needs a value")))
        };
        let once = |old: bool| match old {
            true => Err(Failure::Usage(format!("{name} is given twice"))),
            false => Ok(()),
        };
        match name {
            "--inventory" => once(inventory.replace(value()?.to_owned()).is_some())?,
            "--host" => once(host.replace(value()?.to_owned()).is_some())?,
            "--os" => once(os.replace(source::os_option(value()?)?).is_some())?,
            "--format" => {
                let is_json = match value()? {
                    "yaml" => false,
                    "json" => true,
                    other => {
                        return Err(Failure::Usage(format!(
                            "--format {other:?} is neither yaml nor json"
                        )));
                    }
                };
                once(json.replace(is_json).is_some())?;
            }
            "--offline" if inline.is_none() => offline = true,
            "--no-cache" if inline.is_none() => no_cache = true,
            key if source::PROJECT_OPTIONS.contains(&key) => {
                source::project_option(&mut project, key, value()?)?;
            }
            a if a.starts_with('-') && a != "-" => {
                return Err(Failure::Usage(format!(
                    "unknown option {arg:?} of inventory args"
                )));
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    let needs = |what: &str| Failure::Usage(format!("inventory args needs {what}"));
    let [path] = &paths[..] else {
        return Err(needs("the path of one scenario"));
    };
    if rcl_project::is_ansible(Path::new(path)) {
        return Err(Failure::Input(format!(
            "{}: a file of Ansible has no parameters of a scenario",
            path.display()
        )));
    }
    Ok(Options {
        inventory: inventory.ok_or_else(|| needs("--inventory"))?,
        host: host.ok_or_else(|| needs("--host"))?,
        json: json.unwrap_or(false),
        os,
        offline,
        no_cache,
        project,
        path: path.clone(),
    })
}
