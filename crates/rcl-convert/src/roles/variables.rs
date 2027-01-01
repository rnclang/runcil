//! The defaults or variables that one role loads from a file or directory.

use std::collections::HashSet;
use std::path::Path;

use crate::args::Arg;
use crate::local::Var;
use crate::play::Input;
use crate::vaults::is_sealed;
use crate::yaml::{Kind, Node};
use crate::{Error, disk, inventory};

use super::Project;

/// Keep the original file and line of each winning definition. All files of
/// a directory form one scope, including references into later files.
pub(super) struct Variables(Vec<(Input, Node)>);

impl Variables {
    /// Read all the chosen files, including definitions that a later file replaces.
    pub(super) fn load(project: &Project, dir: &Path) -> Self {
        let paths = project.or_fail(inventory::role_variable_files(dir));
        let mut files = Vec::new();
        for path in paths {
            if !disk::is_file(&path) {
                project.fail(Error::new(format!(
                    "{}: expected a regular file",
                    path.display()
                )));
                continue;
            }
            let Some((input, node)) = project.load(&path) else {
                project.fail(Error::new(format!(
                    "{}: cannot read the variables of the role",
                    path.display()
                )));
                continue;
            };
            // A sealed file has its own diagnostic from Project::load.
            if !node.is_null()
                && node.entries().is_none()
                && !input.lines.first().is_some_and(|line| is_sealed(line))
            {
                project.fail(Error::at(
                    &input.path,
                    node.line,
                    "the file holds no mapping",
                ));
                continue;
            }
            files.push((input, node));
        }

        // The last file replaces the whole value. Filter before inferring
        // types or scanning for dependencies in the discarded definitions.
        if files.len() > 1 {
            let mut seen = HashSet::new();
            for (_, node) in files.iter_mut().rev() {
                if let Kind::Map(entries) = &mut node.kind {
                    entries.retain(|(key, _)| key.text().is_none_or(|k| seen.insert(k.to_owned())));
                }
            }
        }
        Self(files)
    }

    /// Whether there was no file at all, even an empty one.
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The selected files in the order in which the role reads them.
    pub(super) fn files(&self) -> impl Iterator<Item = &(Input, Node)> {
        self.0.iter()
    }

    /// The surviving definitions with their sources.
    pub(super) fn entries(&self) -> impl Iterator<Item = (&Input, &Node, &Node)> {
        self.files().flat_map(|(input, node)| {
            node.entries()
                .unwrap_or_default()
                .iter()
                .map(move |(key, value)| (input, key, value))
        })
    }

    /// The names the role defines here.
    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.entries().filter_map(|(_, key, _)| key.text())
    }

    /// Collect the inputs for the same dependency analysis as play variables.
    pub(super) fn values(&self) -> Vec<Var> {
        self.entries()
            .map(|(input, k, v)| {
                (
                    input.clone(),
                    k.line,
                    k.text().unwrap_or_default().to_owned(),
                    Arg::of(v),
                )
            })
            .collect()
    }
}
