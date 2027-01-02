//! Projects of Docker Compose: `docker_compose_v2` of `community.docker`.

use crate::args::{Arg, Args};
use crate::modules::{Op, only_off, opt_bool, optional_bool, optional_string, required_path};
use crate::options::{expanded, shown_texts};
use crate::play::{Play, Reason};
use crate::source::{self, Step};
use crate::typed::{Ty, level};

/// The short name of the module that this file converts, for its full name.
/// Ansible does not find it by another one.
pub fn short_name(module: &str) -> Option<&'static str> {
    (module == "community.docker.docker_compose_v2").then_some("docker_compose_v2")
}

/// The step for a call of `docker_compose_v2`. What the step does in another
/// way than Ansible has a note, and an option without a place in it is an
/// error.
pub fn convert(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    let state = args.get(&["state"]);
    let state = match state.as_ref().map(Arg::literal_text) {
        None => "present",
        Some(Some(state @ ("present" | "absent" | "restarted"))) => state,
        Some(Some("stopped")) => {
            return Err("state: stopped is not converted: compose.project keeps the services running or removes them".into());
        }
        Some(_) => {
            return Err("a state that a variable decides is not converted".into());
        }
    };
    let directory = required_path(p, args, &["project_src"], line)?;
    let alias = p.import("std/compose");
    let op = match state {
        "restarted" => "restart",
        _ => "project",
    };
    let mut step = Step::new(&format!("{alias}.{op}"), Some(directory));
    if state == "absent" {
        step.prop("state", "\"absent\"");
    }
    // An empty list is no list for Ansible.
    let files = args.get(&["files"]);
    let files = files.filter(|files| !matches!(files, Arg::List(items) if items.is_empty()));
    let mut empty = false;
    if let Some(files) = &files {
        let (code, texts, list) = names(p, files, line)?;
        if let Some(reason) = texts.iter().find_map(|text| expanded(text)) {
            return Err(format!("a file of the project is not converted: {reason}"));
        }
        // Only a run knows whether a list from a variable has a file.
        empty = list && !matches!(files, Arg::List(_));
        step.prop("files", code);
    }
    let name = args.get(&["project_name"]);
    if empty && name.is_some() && state != "present" {
        return Err(format!(
            "files from a variable are not converted with a project_name and state: {state}: if the list is empty, Ansible works on everything that has the name"
        ));
    }
    if let Some(name) = &name {
        if state == "absent" && p.left_out(name, &Ty::Str, line)?.is_some() {
            return Err("a project_name that can be missing is not converted with state: absent: with a name, Ansible removes everything that has it, and without one only what the files describe".into());
        }
        step.prop("name", p.optional(name, &Ty::Str, line, Play::string)?);
    }
    if let Some(profiles) = args.get(&["profiles"]) {
        step.prop("profiles", names(p, &profiles, line)?.0);
    }
    if let Some(services) = args.get(&["services"]) {
        if state == "absent" {
            return Err("services with state: absent are not converted: compose.project removes the whole project".into());
        }
        step.prop("services", names(p, &services, line)?.0);
    }
    optional_string(p, args, &["cli_context"], "context", &mut step, line)?;
    if state == "present" {
        starts(p, args, &mut step, line)?;
    }
    // Ansible gives --project-name. Without --file, Compose does not read the
    // files then, and works on all that has the name.
    let by_name = name.is_some() && files.is_none();
    if by_name && state == "absent" {
        args.ignore(&["remove_orphans"]);
        step.prop("removeOrphans", "true");
        p.note(
            line,
            "the step also removes the containers of docker compose run, and leaves a network that is not in the files any more: with a project_name Ansible does the opposite".into(),
        );
    } else if state != "restarted" {
        let names = ["remove_orphans"];
        optional_bool(p, args, &names, "removeOrphans", &mut step, line)?;
    }
    match state {
        "absent" => {
            only_off(p, args, &["remove_volumes"], line)?;
            if !by_name {
                p.note(
                    line,
                    "the step removes the services of every profile, and Ansible only those without a profile and those of the profiles that the task names".into(),
                );
            }
        }
        "restarted" => {
            if by_name {
                p.note(
                    line,
                    "with a project_name Ansible restarts every container that has the name, also of a profile that is not named, and fails if there is none. The step restarts only the services of the files, and changes nothing without containers".into(),
                );
            }
            if opt_bool(p, args, &["dependencies"], line)? == Some(false) {
                p.note(
                    line,
                    "a service that depends on a named one with restart: true restarts too, in spite of dependencies: false".into(),
                );
            }
        }
        _ => {
            if opt_bool(p, args, &["dependencies"], line)? == Some(false) {
                return Err("dependencies: false is not converted: the step also starts the services that the named ones need".into());
            }
        }
    }
    if files.is_none() || empty {
        if opt_bool(p, args, &["check_files_existing"], line)? == Some(false) {
            return Err("check_files_existing: false is not converted when files can be empty: the step needs a file with a usual name".into());
        }
        p.note(
            line,
            "with no files listed, Ansible --check stops if the project directory or a default Compose file is missing. Runcil --dry-run can still show the plan".into(),
        );
    }
    // What Ansible does not read in this state, and what it only checks.
    args.ignore(&["check_files_existing"]);
    if state != "present" {
        args.ignore(&[
            "pull",
            "build",
            "recreate",
            "renew_anon_volumes",
            "ignore_build_events",
            "wait",
            "wait_timeout",
            "assume_yes",
            "scale",
        ]);
    }
    if state != "absent" {
        args.ignore(&["remove_volumes", "remove_images"]);
    }
    args.ignore(match state {
        "absent" => &["dependencies"],
        "restarted" => &["remove_orphans"],
        _ => &[],
    });
    p.note(
        line,
        "the step needs Docker Compose 2.29 or later on the machine".into(),
    );
    Ok(vec![Op::host(step)])
}

/// A list of names, the texts in it that the input shows, and whether the
/// option is a list and no text. Ansible splits a text at its commas.
fn names(
    p: &mut Play<'_>,
    option: &Arg,
    line: usize,
) -> Result<(String, Vec<String>, bool), Reason> {
    let (code, texts, list) = if let Arg::List(items) = option {
        let mut texts = Vec::new();
        for item in items {
            texts.extend(shown_texts(&p.open_text(item, line)?));
        }
        (p.list(option, line, false)?, texts, true)
    } else {
        let value = p.open_arg(option, Some(&Ty::strings()), line)?;
        if matches!(value.ty, Ty::List(_) | Ty::Empty) {
            (
                p.list(option, line, false)?,
                value.given.element().texts,
                true,
            )
        } else {
            // Compose treats the spaces around each comma as part of the name.
            let texts = shown_texts(&value)
                .iter()
                .flat_map(|text| text.split(',').map(str::to_owned))
                .collect();
            let code = if let Some(literal) = option.literal_text() {
                let parts: Vec<_> = literal.split(',').map(source::string).collect();
                format!("[{}]", parts.join(", "))
            } else {
                let text = p.string(option, line)?;
                format!("split({text}, \",\")")
            };
            (code, texts, false)
        }
    };
    if texts.iter().any(String::is_empty) {
        return Err("Compose needs a file, profile or service name in each position. An empty name is not converted".into());
    }
    Ok((code, texts, list))
}

/// The options that only matter where services start.
fn starts(p: &mut Play<'_>, args: &mut Args, step: &mut Step, line: usize) -> Result<(), Reason> {
    if let Some(pull) = args.get(&["pull"]) {
        match pull.literal_text() {
            Some("policy") => {}
            Some(when @ ("always" | "missing" | "never")) => {
                step.prop("pull", source::string(when));
            }
            Some(_) => return Err("pull is always, missing, never or policy".into()),
            None => {
                // The files decide with "policy", as without the argument.
                let when = p.open_text(&pull, line)?;
                let test = when.at(level::SUM);
                let code = format!("null if {test} == \"policy\" else {}", when.at(level::IF));
                step.prop("pull", code);
            }
        }
    }
    let usual = |args: &mut Args, name: &str, usual: &str| {
        let value = args.get(&[name]);
        value.is_none_or(|a| a.literal_text() == Some(usual))
    };
    if !usual(args, "recreate", "auto") {
        return Err("recreate is converted only with auto, which replaces a container that differs from its description: a handler with compose.restart restarts a service whose configuration has changed".into());
    }
    if !usual(args, "build", "policy") {
        return Err(
            "build is converted only with policy: build the image with a step of its own".into(),
        );
    }
    if opt_bool(p, args, &["ignore_build_events"], line)? == Some(false) {
        return Err(
            "ignore_build_events: false is not converted: the image is no part of the project"
                .into(),
        );
    }
    only_off(p, args, &["renew_anon_volumes", "wait", "assume_yes"], line)?;
    // It has no meaning without wait.
    args.ignore(&["wait_timeout"]);
    Ok(())
}
