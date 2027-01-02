//! `runcil convert`: turns Ansible playbooks into Runcil source
//! (`spec/tool.md`, section "convert").

use std::path::{Path, PathBuf};

use crate::output::Set;
use crate::print::message;
use crate::{Failure, status};

/// `runcil convert path... -o dir`.
pub fn convert(args: &[&str]) -> Result<u8, Failure> {
    let mut output = None;
    let mut project_root = None;
    let mut role_dirs = Vec::new();
    let mut collections = Vec::new();
    let mut paths = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((*arg, None), |(k, v)| (k, Some(v)));
        if matches!(key, "--project-root" | "--role-dir" | "--collection") {
            let dir = inline
                .or_else(|| rest.next().copied())
                .filter(|s| !s.is_empty() && !s.starts_with('-'))
                .ok_or_else(|| Failure::Usage(format!("{key} needs a directory")))?;
            if key == "--role-dir" {
                role_dirs.push(PathBuf::from(dir));
            } else if key == "--collection" {
                collections.push(PathBuf::from(dir));
            } else if project_root.replace(Path::new(dir)).is_some() {
                return Err(Failure::Usage("repeated --project-root".into()));
            }
        } else if let Some(dir) = arg.strip_prefix("--output=") {
            output = Some(dir.to_owned());
        } else if matches!(*arg, "-o" | "--output") {
            let dir = rest
                .next()
                .ok_or_else(|| Failure::Usage(format!("{arg} needs a directory")))?;
            output = Some((*dir).to_owned());
        } else if arg.starts_with('-') && *arg != "-" {
            return Err(Failure::Usage(format!("unknown option {arg:?} of convert")));
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    if output.as_ref().is_some_and(String::is_empty) {
        return Err(Failure::Usage("-o needs a directory".to_owned()));
    }
    let output =
        PathBuf::from(output.ok_or_else(|| Failure::Usage("convert needs -o dir".to_owned()))?);
    if paths.is_empty() {
        return Err(Failure::Usage("convert needs a path".to_owned()));
    }
    for path in &paths {
        if !path.exists() {
            return Err(Failure::Input(format!(
                "{}: no such file or directory",
                path.display()
            )));
        }
    }
    let inferred;
    if project_root.is_none() && !(role_dirs.is_empty() && collections.is_empty()) {
        inferred = rcl_project::root_for(&paths[0]).map_err(|e| Failure::Input(e.to_string()))?;
        project_root = Some(inferred.as_path());
    }
    let conversion = match project_root {
        Some(root) => {
            let limits = rcl_project::Limits::default();
            rcl_convert::convert_with_roles(
                root,
                &paths,
                rcl_convert::Limits {
                    file: limits.file,
                    project: limits.project,
                },
                &role_dirs,
                &collections,
            )
        }
        None => rcl_convert::convert(&paths),
    }
    .map_err(|e| Failure::Input(e.to_string()))?;
    // Nothing is written if a file of the result exists already, also as a
    // link that points nowhere.
    if let Some((path, _)) = conversion
        .files
        .iter()
        .find(|(p, _)| output.join(p).symlink_metadata().is_ok())
    {
        return Err(Failure::Input(format!(
            "{}: the file exists already, and convert replaces no file",
            output.join(path).display()
        )));
    }
    // An error leaves nothing of the result, so the command can run again.
    // It is no conversion that is incomplete, so its status is not 1.
    let failed = |path: &Path, e| Failure::Input(format!("{}: {e}", path.display()));
    let project = conversion
        .files
        .iter()
        .any(|(path, _)| path == Path::new("runcil.yaml"));
    let mut set = Set::new(project);
    // The directory exists afterward, also when no file is written.
    set.dir(&output).map_err(|e| failed(&output, e))?;
    for (path, bytes) in &conversion.files {
        let target = output.join(path);
        if let Some(dir) = target.parent() {
            set.dir(dir).map_err(|e| failed(dir, e))?;
        }
        set.file(&target, bytes).map_err(|e| failed(&target, e))?;
    }
    set.keep();
    for line in &conversion.report {
        message(&line.to_string());
    }
    Ok(if conversion.incomplete() {
        status::FAILED
    } else {
        status::OK
    })
}
