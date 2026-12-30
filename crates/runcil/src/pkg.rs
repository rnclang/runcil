//! The only commands that can fetch third-party project packages.
mod git;
mod install;
mod resolve;

use crate::Failure;
use rcl_project::{
    Dependency, LOCK, Limits, MANIFEST, Manifest, ManifestError, Package, parse_lock,
};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Add,
    Fetch,
    Update,
    Verify,
}

fn errors(file: &str, errors: &[ManifestError]) -> String {
    errors
        .iter()
        .map(|e| format!("{file}:{e}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_package(dir: &Path, limits: Limits) -> Result<Package> {
    let file = dir.join("package.yaml");
    if !file
        .canonicalize()
        .map_err(|_| "missing package.yaml")?
        .starts_with(dir)
        || !file.is_file()
    {
        return Err("package.yaml is outside the package".into());
    }
    let mut data = Vec::new();
    let limit = limits.file.min(limits.project).min(u64::from(u32::MAX));
    fs::File::open(file)
        .and_then(|f| f.take(limit + 1).read_to_end(&mut data))
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > limit {
        return Err("package.yaml exceeds the size limit".into());
    }
    Package::parse(&data).map_err(|e| errors("package.yaml", &e))
}

fn read(path: &Path) -> Result<Option<String>> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => fs::read_to_string(path)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
        Ok(_) => Err(format!("{}: expected a regular file", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

struct Request<'a> {
    root: PathBuf,
    action: Action,
    add: Option<(&'a str, Dependency)>,
}

fn request<'a>(args: &[&'a str]) -> Result<Request<'a>> {
    let (mut root, mut git, mut version, mut path) = (None, None, None, None);
    let mut words = vec![];
    let mut iter = args.iter().copied();
    while let Some(word) = iter.next() {
        let place = match word {
            "--project-root" => &mut root,
            "--git" => &mut git,
            "--version" => &mut version,
            "--path" => &mut path,
            _ if word.starts_with('-') => return Err(format!("unknown option {word}")),
            _ => {
                words.push(word);
                continue;
            }
        };
        let value = iter
            .next()
            .filter(|s| !s.is_empty() && !s.starts_with("--"))
            .ok_or_else(|| format!("{word} needs a value"))?;
        if place.replace(value).is_some() {
            return Err(format!("repeated option {word}"));
        }
    }
    let (action, add) = match words.as_slice() {
        ["add", name] => {
            let source = match (path, git, version) {
                (Some(dir), None, None) => Dependency::Path(dir.into()),
                (None, Some(repo), Some(range)) => Dependency::Git {
                    git: repo.into(),
                    version: range.into(),
                },
                _ => return Err("give either --path or both --git and --version".into()),
            };
            (Action::Add, Some((*name, source)))
        }
        [command @ ("fetch" | "verify" | "update")]
            if path.is_none() && git.is_none() && version.is_none() =>
        {
            (
                match *command {
                    "fetch" => Action::Fetch,
                    "verify" => Action::Verify,
                    _ => Action::Update,
                },
                None,
            )
        }
        _ => return Err("expected add publisher/name, fetch, update or verify".into()),
    };
    let root = Path::new(root.unwrap_or("."))
        .canonicalize()
        .map_err(|e| format!("project root: {e}"))?;
    if !root.is_dir() {
        return Err("the project root must be a directory".into());
    }
    Ok(Request { root, action, add })
}

pub(super) fn run(args: &[&str]) -> std::result::Result<u8, Failure> {
    let Request { root, action, add } = request(args).map_err(Failure::Usage)?;
    let before = read(&root.join(MANIFEST)).map_err(Failure::Input)?;
    if before.is_none() && action != Action::Add {
        return Err(Failure::Input("no runcil.yaml in the project root".into()));
    }
    let mut data = before.clone().unwrap_or_else(|| "language: 1\n".into());
    if let Some((name, source)) = add {
        data = Manifest::adding(&data, name, &source).map_err(Failure::Input)?;
    }
    let mut project =
        Manifest::parse(data.as_bytes()).map_err(|e| Failure::Refused(errors(MANIFEST, &e)))?;
    let lock = read(&root.join(LOCK)).map_err(Failure::Input)?;
    if let Some(text) = &lock {
        project.pins =
            parse_lock(text.as_bytes()).map_err(|e| Failure::Refused(errors(LOCK, &e)))?;
    }
    if action == Action::Verify {
        resolve::resolve(&root, &root, &project, action).map_err(Failure::Error)?;
        return Ok(0);
    }
    let mut work = install::Stage::new(&root).map_err(Failure::Error)?;
    let solution =
        resolve::resolve(&root, work.path(), &project, action).map_err(Failure::Error)?;
    if read(&root.join(MANIFEST)).map_err(Failure::Input)? != before
        || read(&root.join(LOCK)).map_err(Failure::Input)? != lock
    {
        return Err(Failure::Error(
            "the project changed while fetching packages".into(),
        ));
    }
    let new = (action == Action::Add).then_some(data.as_str());
    work.commit(&root, &project.pins, solution, new, lock.is_some())
        .map_err(Failure::Error)?;
    Ok(0)
}
