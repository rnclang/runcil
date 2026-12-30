//! Resolve one release per name across the complete graph. Try newer tags
//! first. A dependency discovered later can rule out an earlier choice.
use super::{Action, Result, git, read_package};
use rcl_project::{
    Dependency, Limits, Manifest, Package, Pin, Pins, digest_directory, local_directory,
    version_matches,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub(super) struct Solution {
    pub pins: Pins,
    pub install: BTreeMap<String, PathBuf>,
    chosen: BTreeMap<String, Dependency>,
    todo: Vec<(String, Dependency)>,
}

struct Solver<'a> {
    root: &'a Path,
    work: &'a Path,
    old: &'a Pins,
    action: Action,
    limits: Limits,
    serial: usize,
}

#[derive(Clone)]
enum Choice {
    Directory(String),
    Installed(Pin),
    Download {
        git: String,
        version: String,
        reference: String,
    },
}

impl Solver<'_> {
    fn choices(&self, name: &str, required: &Dependency) -> Result<Vec<Choice>> {
        let Dependency::Git { git, version } = required else {
            let Dependency::Path(path) = required else {
                unreachable!()
            };
            return Ok(vec![Choice::Directory(
                local_directory(path).map_err(|e| e.to_string())?,
            )]);
        };
        if self.action != Action::Update {
            if let Some(pin) = self.old.get(name) {
                if !pin.satisfies(required) {
                    return Err(
                        "the locked release does not satisfy the manifest. Run runcil pkg update"
                            .into(),
                    );
                }
                let folder = self.root.join(".runcil/packages").join(name);
                if self.action == Action::Verify
                    || folder.try_exists().map_err(|e| e.to_string())?
                {
                    return Ok(vec![Choice::Installed(pin.clone())]);
                }
                return Ok(vec![Choice::Download {
                    git: git.clone(),
                    version: pin.version.clone(),
                    reference: pin.commit.clone(),
                }]);
            }
            if self.action == Action::Verify {
                return Err("no entry in runcil.lock".into());
            }
        }
        let tags = git::releases(self.root, git)?
            .into_iter()
            .filter(|(v, _)| version_matches(version, v))
            .map(|(version, reference)| Choice::Download {
                git: git.clone(),
                version,
                reference,
            })
            .collect::<Vec<_>>();
        if tags.is_empty() {
            return Err(format!("no release tag satisfies {version}"));
        }
        Ok(tags)
    }

    fn select(&mut self, name: &str, choice: Choice, solution: &mut Solution) -> Result<Package> {
        let (dir, selected) = match choice {
            Choice::Directory(path) => {
                let root = self
                    .root
                    .join(path)
                    .canonicalize()
                    .map_err(|e| e.to_string())?;
                if !root.starts_with(self.root) {
                    return Err("package directory outside the project".into());
                }
                (root, None)
            }
            Choice::Installed(pin) => {
                let path = self.root.join(".runcil/packages").join(name);
                if path.canonicalize().map_err(|_| "package is missing")? != path {
                    return Err("expected the installed directory, without links".into());
                }
                let actual = digest_directory(&path).map_err(|e| e.to_string())?;
                if actual != pin.sha256 {
                    return Err("files differ from the digest in runcil.lock".into());
                }
                (path, Some(pin))
            }
            Choice::Download {
                git,
                version,
                reference,
            } => {
                self.serial += 1;
                let tmp = self.work.join(self.serial.to_string());
                let commit = git::fetch(self.root, &git, &reference, &tmp, self.limits)?;
                let dir = tmp.join("files");
                let sha256 = digest_directory(&dir).map_err(|e| e.to_string())?;
                let pin = Pin {
                    git,
                    version,
                    commit,
                    sha256,
                };
                if self.action != Action::Update
                    && self.old.get(name).is_some_and(|old| old != &pin)
                {
                    return Err("download does not match the locked commit and digest".into());
                }
                solution.install.insert(name.into(), dir.clone());
                (dir, Some(pin))
            }
        };
        let manifest = read_package(&dir, self.limits)?;
        if manifest.name != name {
            return Err(format!("package.yaml names {}", manifest.name));
        }
        if let Some(pin) = selected {
            if manifest
                .version
                .as_ref()
                .is_some_and(|version| version != &pin.version)
            {
                return Err("the tag and the version in package.yaml differ".into());
            }
            solution.pins.insert(name.into(), pin);
        }
        Ok(manifest)
    }
}

impl Solution {
    fn accepts(&self, name: &str, source: &Dependency) -> bool {
        match source {
            Dependency::Path(_) => self.chosen.get(name) == Some(source),
            Dependency::Git { .. } => self.pins.get(name).is_some_and(|p| p.satisfies(source)),
        }
    }
}

pub(super) fn resolve(
    root: &Path,
    work: &Path,
    project: &Manifest,
    action: Action,
) -> Result<Solution> {
    let mut limits = Limits::default();
    if let Some(size) = project.max_file_size {
        limits.file = size;
    }
    if let Some(size) = project.max_project_size {
        limits.project = size;
    }
    let mut solver = Solver {
        root,
        work,
        old: &project.pins,
        action,
        limits,
        serial: 0,
    };
    let mut current = Solution {
        todo: project.packages.clone().into_iter().rev().collect(),
        ..Solution::default()
    };
    // An explicit choice stack also bounds recursion on projects with a
    // long chain of dependencies. A cycle rechecks the previous selection.
    let mut alternatives = Vec::new();
    let mut last_error = String::new();
    loop {
        if let Some((name, source)) = current.todo.pop() {
            if current.chosen.contains_key(&name) {
                if current.accepts(&name, &source) {
                    continue;
                }
                last_error = format!("{name}: incompatible sources or version ranges");
            } else {
                match solver.choices(&name, &source) {
                    Ok(choices) => {
                        current.chosen.insert(name.clone(), source);
                        alternatives.push((name, current, choices.into_iter()));
                    }
                    Err(reason) => last_error = format!("{name}: {reason}"),
                }
            }
        } else {
            return Ok(current);
        }
        loop {
            let Some((name, state, mut choices)) = alternatives.pop() else {
                return Err(last_error);
            };
            let Some(choice) = choices.next() else {
                continue;
            };
            current = if choices.len() == 0 {
                state
            } else {
                let next = state.clone();
                alternatives.push((name.clone(), state, choices));
                next
            };
            match solver.select(&name, choice, &mut current) {
                Ok(package) => {
                    current.todo.extend(package.packages.into_iter().rev());
                    break;
                }
                Err(reason) => last_error = format!("{name}: {reason}"),
            }
        }
    }
}
