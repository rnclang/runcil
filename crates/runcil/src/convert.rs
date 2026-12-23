//! `runcil convert`: turns Ansible playbooks into Runcil source
//! (`spec/tool.md`, section "convert").

use std::path::PathBuf;

use crate::{Failure, status};

/// `runcil convert path... -o dir`.
pub fn convert(args: &[&str]) -> Result<u8, Failure> {
    let mut output = None;
    let mut paths = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if let Some(dir) = arg.strip_prefix("--output=") {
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
    let conversion = rcl_convert::convert(&paths).map_err(|e| Failure::Input(e.0))?;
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
    // The directory exists afterward, also when no file is written.
    std::fs::create_dir_all(&output)
        .map_err(|e| Failure::Error(format!("{}: {e}", output.display())))?;
    for (path, bytes) in &conversion.files {
        let target = output.join(path);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| Failure::Error(format!("{}: {e}", dir.display())))?;
        }
        // create_new keeps a file that appeared after the check.
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .and_then(|mut file| std::io::Write::write_all(&mut file, bytes))
            .map_err(|e| Failure::Error(format!("{}: {e}", target.display())))?;
    }
    for line in &conversion.report {
        eprintln!("{line}");
    }
    Ok(if conversion.incomplete() {
        status::FAILED
    } else {
        status::OK
    })
}
