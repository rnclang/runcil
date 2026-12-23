//! Run one native suite for all selected test declarations (spec/tool.md).

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rcl_llvm::{LinkMode, TestFile};
use rcl_toolchain::Target;

use crate::build::{link_mode, parse_link};
use crate::run::Program;
use crate::secrets::Sources;
use crate::{Failure, source, status};

/// Check every entry before building anything. Only a selected entry
/// contributes tests, even when a template comes from another file.
pub fn test(args: &[&str]) -> Result<u8, Failure> {
    let mut link = None;
    let mut target = None;
    let mut os = None;
    let mut offline = false;
    let mut no_cache = false;
    let mut project = rcl_project::Options::default();
    let mut paths = Vec::new();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        let mut value = || {
            inline
                .or_else(|| rest.next())
                .ok_or_else(|| Failure::Usage(format!("{key} needs a value")))
        };
        match key {
            "--help" | "-h" if inline.is_none() => {
                print!("{}", crate::help("test"));
                return Ok(status::OK);
            }
            "--version" if inline.is_none() => return crate::version(&[]),
            "--link" => link = Some(parse_link(value()?)?),
            "--target" => target = Some(source::target_option(value()?)?),
            "--os" => os = Some(source::os_option(value()?)?),
            "--offline" if inline.is_none() => offline = true,
            "--no-cache" if inline.is_none() => no_cache = true,
            k if source::PROJECT_OPTIONS.contains(&k) => {
                source::project_option(&mut project, k, value()?)?
            }
            _ => paths.push(arg),
        }
    }
    let link = link_mode(link, LinkMode::Objects)?;
    if paths.is_empty() {
        paths.push(".");
    }
    let named = source::named(&paths);
    let paths = source::files(&paths, "test")?;
    let target = source::target_or_host(target, "test")?;
    let cwd = std::env::current_dir().map_err(|e| source::unreadable(Path::new("."), &e))?;
    let contracts = rcl_contract::spec();
    let profiles = source::profiles_of(&target, os)?;
    let mut visited = HashSet::new();
    let mut selected = HashSet::new();
    let mut inputs = Vec::new();
    let mut invalid = false;
    for path in paths {
        // Overlapping directories should not repeat source diagnostics.
        if !visited.insert(cwd.join(&path)) {
            continue;
        }
        let named = named.contains(&path);
        let input = match source::entry(&path, &target, named, &project, &contracts, &profiles)? {
            source::Entry::Valid(valid) => source::Input::from(*valid),
            source::Entry::Invalid => {
                invalid = true;
                continue;
            }
            source::Entry::LeftOut => continue,
        };
        let checked = input.checked;
        if checked.tests.is_empty() {
            continue;
        }
        // Check each module with its own relative imports. Select tests by
        // physical file, keeping the first path for reports (tool.md, test).
        let metadata = path.metadata().map_err(|e| source::unreadable(&path, &e))?;
        if selected.insert((metadata.dev(), metadata.ino())) {
            inputs.push((checked, input.store, prefix(&cwd, &input.root)));
        }
    }
    if invalid {
        return Ok(status::INVALID);
    }
    if inputs.is_empty() {
        return Ok(status::OK);
    }
    let files: Vec<_> = inputs
        .iter()
        .map(|(checked, store, prefix)| TestFile {
            store,
            plan: &checked.plan,
            tests: &checked.tests,
            prefix,
        })
        .collect();
    Program {
        target: Target::host()?,
        link,
        offline,
        no_cache,
        progress: true,
    }
    .execute(
        "runcil test",
        &[],
        None,
        |pack| rcl_llvm::generate_tests(&files, pack),
        || Ok(Sources::default()),
    )
}

/// Report names relative to the working directory. Avoid embedding the
/// absolute path to the checkout in a cached suite.
fn prefix(cwd: &Path, root: &Path) -> String {
    let mut up = PathBuf::new();
    for dir in cwd.ancestors() {
        if let Ok(rest) = root.strip_prefix(dir) {
            if !rest.as_os_str().is_empty() {
                up.push(rest);
            }
            break;
        }
        up.push("..");
    }
    up.to_string_lossy().into_owned()
}
