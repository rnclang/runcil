//! Generate one document after all entries and imports have passed the check.

mod html;
mod markdown;
mod model;

use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::{Failure, source, status};

#[derive(Default)]
enum Format {
    #[default]
    Markdown,
    Json,
    Html,
}

#[derive(Default)]
struct Options<'a> {
    project: rcl_project::Options,
    target: Option<rcl_contract::Target>,
    os: Option<String>,
    paths: Vec<&'a str>,
    format: Format,
    output: Option<&'a str>,
    show_defaults: bool,
}

fn options<'a>(args: &[&'a str]) -> Result<Options<'a>, Failure> {
    let mut options = Options::default();
    let mut seen = HashSet::new();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(k, v)| (k, Some(v)));
        if !key.starts_with('-') {
            options.paths.push(arg);
            continue;
        }
        if !seen.insert(key) {
            return Err(Failure::Usage(format!("repeated option {key}")));
        }
        let mut value = || {
            inline
                .or_else(|| rest.next().filter(|v| !v.starts_with('-') || *v == "-"))
                .filter(|v| !v.is_empty())
                .ok_or_else(|| Failure::Usage(format!("{key} needs a value")))
        };
        match key {
            "--show-defaults" if inline.is_none() => options.show_defaults = true,
            "--format" => {
                options.format = match value()? {
                    "md" => Format::Markdown,
                    "json" => Format::Json,
                    "html" => Format::Html,
                    other => {
                        return Err(Failure::Usage(format!(
                            "unknown documentation format {other:?}"
                        )));
                    }
                }
            }
            "-o" => options.output = Some(value()?),
            "--target" => options.target = Some(source::target_option(value()?)?),
            "--os" => options.os = Some(source::os_option(value()?)?),
            k if source::PROJECT_OPTIONS.contains(&k) => {
                source::project_option(&mut options.project, k, value()?)?
            }
            _ => return Err(Failure::Usage(format!("unknown option {arg:?} of doc"))),
        }
    }
    if options.paths.is_empty() {
        options.paths.push(".");
    }
    Ok(options)
}

pub fn doc(args: &[&str]) -> Result<u8, Failure> {
    let options = options(args)?;
    let paths = source::files(&options.paths, "doc")?;
    if paths.is_empty() {
        return Err(Failure::Input("doc found no .rcl files".into()));
    }
    let named = source::named(&options.paths);
    let target = source::target_or_host(options.target, "doc")?;
    let contracts = rcl_contract::spec();
    let profiles = source::profiles_of(&target, options.os.clone())?;
    let mut selected = false;
    let mut selection = model::Selection::default();
    let mut root: Option<PathBuf> = None;
    let mut visited = HashSet::new();
    let mut invalid = false;
    for path in paths {
        if !visited.insert(path.clone()) {
            continue;
        }
        let named = named.contains(&path);
        let (project, checked) = match source::entry(
            &path,
            &target,
            named,
            &options.project,
            &contracts,
            &profiles,
        )? {
            source::Entry::Valid(valid) => *valid,
            source::Entry::Invalid => {
                invalid = true;
                continue;
            }
            source::Entry::LeftOut => continue,
        };
        selected = true;
        if root.as_deref().is_some_and(|p| p != project.root()) {
            return Err(Failure::Input(
                "doc needs one project root. Set --project-root to the common directory".into(),
            ));
        }
        root.get_or_insert_with(|| project.root().to_owned());
        selection
            .add(&project, &checked, options.show_defaults)
            .map_err(|why| Failure::Input(format!("{}: {why}", project.entry())))?;
    }
    if invalid {
        return Ok(status::INVALID);
    }
    if !selected {
        return Err(Failure::Input(
            "doc found no .rcl files for the build target".into(),
        ));
    }
    let document = selection.finish();
    let text = match options.format {
        Format::Markdown => markdown::render(&document),
        Format::Html => html::render(&document),
        Format::Json => {
            let mut json = serde_json::to_string_pretty(&document)
                .map_err(|e| Failure::Input(e.to_string()))?;
            json.push('\n');
            json
        }
    };
    match options.output {
        None | Some("-") => {
            let mut out = io::stdout().lock();
            out.write_all(text.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|e| Failure::Input(format!("standard output: {e}")))?;
        }
        Some(path) => {
            publish(Path::new(path), &text).map_err(|e| Failure::Input(format!("{path}: {e}")))?
        }
    }
    Ok(status::OK)
}

/// Only a successful create gives us a temporary file to remove. A hard
/// link publishes the complete contents in one operation and never replaces
/// a destination, even if another writer created it during generation.
fn publish(path: &Path, text: &str) -> io::Result<()> {
    let temp = path.with_file_name(format!(".runcil-doc-{}.tmp", crate::build::unique_name()));
    let mut file = fs::File::create_new(&temp)?;
    let result = file.write_all(text.as_bytes());
    drop(file);
    let result = result.and_then(|()| fs::hard_link(&temp, path));
    let cleanup = fs::remove_file(temp);
    result.and(cleanup)
}
