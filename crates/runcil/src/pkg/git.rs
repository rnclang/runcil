//! Fetch a tag or an exact commit into a private bare repository. The files
//! come from the Git objects without a checkout, filters or hooks.
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use rcl_project::{Limits, version_matches};

use super::Result;

fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
            "-c",
            "protocol.ssh.allow=always",
            "-c",
            "protocol.file.allow=always",
        ]);
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(key);
    }
    command
}

fn read(command: &mut Command, args: &[&str]) -> Result<Vec<u8>> {
    let output = command
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("cannot start git: {error}"))?;
    if !output.status.success() {
        // A URL or a helper's standard error may contain credentials.
        return Err(format!(
            "git {} failed with {}",
            args.first().unwrap_or(&"init"),
            output.status
        ));
    }
    Ok(output.stdout)
}

fn source(repo: &str) -> Result<()> {
    if repo.is_empty()
        || repo.starts_with('-')
        || repo.contains("::")
        || repo.chars().any(char::is_control)
    {
        return Err("invalid git source".into());
    }
    Ok(())
}

pub(super) fn releases(root: &Path, repo: &str) -> Result<Vec<(String, String)>> {
    source(repo)?;
    let tags = read(
        &mut git(root),
        &["ls-remote", "--tags", "--refs", "--", repo],
    )?;
    let mut list = Vec::new();
    for line in tags.split(|&b| b == b'\n') {
        let Ok(line) = str::from_utf8(line) else {
            continue;
        };
        let Some((_, tag)) = line.split_once("\trefs/tags/") else {
            continue;
        };
        let version = tag.strip_prefix('v').unwrap_or(tag);
        if version_matches(version, version) {
            list.push((version.to_owned(), format!("refs/tags/{tag}")));
        }
    }
    // Numeric order is independent of the width of the version components.
    list.sort_by(|(a, left), (b, right)| {
        let components = |v: &str| {
            v.split('.')
                .map(|s| (s.len(), s.to_owned()))
                .collect::<Vec<_>>()
        };
        components(b)
            .cmp(&components(a))
            .then_with(|| right.cmp(left))
    });
    Ok(list)
}

pub(super) fn fetch(
    root: &Path,
    repo: &str,
    reference: &str,
    tmp: &Path,
    limits: Limits,
) -> Result<String> {
    source(repo)?;
    let objects = tmp.join("objects.git");
    let files = tmp.join("files");
    fs::create_dir_all(&files).map_err(|e| e.to_string())?;
    read(
        git(root)
            .args(["init", "--quiet", "--bare", "--template="])
            .arg(&objects),
        &[],
    )?;
    let bare = || {
        let mut cmd = git(root);
        cmd.arg("--git-dir").arg(&objects);
        cmd
    };
    read(
        &mut bare(),
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-recurse-submodules",
            "--depth=1",
            "--",
            repo,
            reference,
        ],
    )?;
    let commit = String::from_utf8(read(
        &mut bare(),
        &["rev-parse", "--verify", "FETCH_HEAD^{commit}"],
    )?)
    .map_err(|_| "invalid commit from git")?
    .trim()
    .to_owned();
    if !reference.starts_with("refs/tags/") && commit != reference {
        return Err("git did not return the locked commit".into());
    }
    let tree = read(&mut bare(), &["ls-tree", "-rzl", "--full-tree", &commit])?;
    let mut remaining = limits.project;
    for item in tree.split(|&b| b == 0).filter(|x| !x.is_empty()) {
        let line = str::from_utf8(item).map_err(|_| "a package path is not UTF-8")?;
        let (info, name) = line.split_once('\t').ok_or("invalid tree from git")?;
        let fields = info.split_ascii_whitespace().collect::<Vec<_>>();
        let [mode, "blob", id, size] = fields.as_slice() else {
            return Err("a package may contain only files and directories".into());
        };
        if !matches!(*mode, "100644" | "100755")
            || name.bytes().any(|b| b < 32)
            || name
                .split('/')
                .any(|p| matches!(p, "" | "." | "..") || p.eq_ignore_ascii_case(".git"))
        {
            return Err("a package cannot have links or invalid paths".into());
        }
        let length = size
            .parse::<u64>()
            .map_err(|_| "invalid file size from git")?;
        if length > remaining || length > limits.file {
            return Err("package exceeds the project or file size limit".into());
        }
        remaining -= length;
        let file = files.join(name);
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let writer = fs::File::create_new(&file).map_err(|e| e.to_string())?;
        let status = bare()
            .args(["cat-file", "blob", id])
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() || file.metadata().map_err(|e| e.to_string())?.len() != length {
            return Err("cannot read the full file from git".into());
        }
    }
    Ok(commit)
}
