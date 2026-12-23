//! The license texts of `runcil` itself: its own license, and those of what
//! its binary holds. A pack has the texts of what a built program holds.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rcl_toolchain::{Kind, Part, Target};
use serde_json::Value;

use crate::archive::{self, Files};
use crate::{Result, run};

/// The names of files with a license or a notice, in the directory of a
/// crate. A suffix such as `-MIT` or `.txt` follows.
const NOTICES: [&str; 6] = [
    "LICENSE",
    "LICENCE",
    "COPYING",
    "COPYRIGHT",
    "NOTICE",
    "UNLICENSE",
];

/// The repositories of this project. The crates in them have the license of
/// this one, so `LICENSE` covers them.
const OWN: &str = "git+https://github.com/rnclang/";

/// The license texts for `runcil` on `target`, by their names: `LICENSE`,
/// `crates/<name>-<version>/…` for every crate that it links, `rust/…` for
/// the standard library, and `musl/COPYRIGHT` on Linux, which the pack in
/// `parts` has for the same library of the Rust release.
pub fn collect(root: &Path, target: Target, parts: &[Part]) -> Result<Files> {
    let mut files = Files::from([("LICENSE".to_owned(), root.join("LICENSE"))]);
    let sysroot = run(Command::new("rustc")
        .current_dir(root)
        .args(["--print", "sysroot"]))?;
    let doc = Path::new(sysroot.trim()).join("share/doc/rust");
    files.insert(
        "rust/COPYRIGHT-library.html".to_owned(),
        doc.join("COPYRIGHT-library.html"),
    );
    files.extend(archive::tree(&doc.join("licenses"), "rust/licenses/")?);
    if target.name().starts_with("linux/") {
        let pack = parts
            .iter()
            .find(|p| p.kind == Kind::Pack && p.system == target.rust())
            .ok_or_else(|| format!("no pack for {target}"))?;
        files.insert(
            "musl/COPYRIGHT".to_owned(),
            pack.dir.join("licenses/musl/COPYRIGHT"),
        );
    }
    for (name, dir) in crates(root, target)? {
        let before = files.len();
        for (file, path) in archive::tree(&dir, "")? {
            let upper = file.to_uppercase();
            if !file.contains('/') && NOTICES.iter().any(|n| upper.starts_with(n)) {
                files.insert(format!("crates/{name}/{file}"), path);
            }
        }
        if files.len() == before {
            return Err(format!(
                "the crate {name} in {} has no license file",
                dir.display()
            ));
        }
    }
    Ok(files)
}

/// The texts in one, each after a line `==> name <==`, as `runcil licenses`
/// prints those of a pack.
pub fn text(files: &Files) -> Result<Vec<u8>> {
    let mut text = Vec::new();
    for (name, path) in files {
        let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        text.extend_from_slice(format!("==> {name} <==\n\n").as_bytes());
        text.extend_from_slice(&bytes);
        if !bytes.ends_with(b"\n") {
            text.push(b'\n');
        }
        text.push(b'\n');
    }
    Ok(text)
}

/// The crates that `runcil` links on `target`, as `<name>-<version>` with
/// their directories: its normal dependencies, without the crates of this
/// project and without procedural macros, which run in the compiler.
fn crates(root: &Path, target: Target) -> Result<BTreeMap<String, PathBuf>> {
    let text = run(Command::new(env!("CARGO"))
        .current_dir(root)
        .args(["metadata", "--locked", "--format-version", "1"])
        .args(["--filter-platform", target.rust()]))?;
    let meta: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let packages: BTreeMap<&str, &Value> = by_id(&meta["packages"]);
    let nodes = by_id(&meta["resolve"]["nodes"]);
    let start = packages
        .iter()
        .find(|(_, p)| p["name"] == "runcil")
        .map(|(id, _)| *id)
        .ok_or("cargo metadata has no runcil")?;

    let mut out = BTreeMap::new();
    let mut seen = BTreeSet::from([start]);
    let mut todo = vec![start];
    while let Some(id) = todo.pop() {
        for dep in list(&nodes.get(id).copied().unwrap_or(&Value::Null)["deps"]) {
            let normal = list(&dep["dep_kinds"]).iter().any(|k| k["kind"].is_null());
            let Some((id, package)) = dep["pkg"]
                .as_str()
                .and_then(|id| packages.get_key_value(id))
            else {
                continue;
            };
            let proc_macro = list(&package["targets"])
                .iter()
                .any(|t| list(&t["kind"]).iter().any(|k| k == "proc-macro"));
            if !normal || proc_macro || !seen.insert(id) {
                continue;
            }
            todo.push(id);
            let text = |key: &str| package[key].as_str().unwrap_or_default();
            // A crate of the workspace has no source.
            if text("source").is_empty() || text("source").starts_with(OWN) {
                continue;
            }
            let dir = Path::new(text("manifest_path"))
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            out.insert(format!("{}-{}", text("name"), text("version")), dir);
        }
    }
    Ok(out)
}

fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn by_id(values: &Value) -> BTreeMap<&str, &Value> {
    list(values)
        .iter()
        .filter_map(|v| Some((v["id"].as_str()?, v)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A crate without a license text fails here and not first in a release.
    #[test]
    fn every_crate_of_runcil_has_its_license_texts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the root");
        let target = Target::parse("darwin/arm64").expect("a target");
        let files = collect(root, target, &[]).expect("the license texts");
        // Crates of the download and of the archives, which no pack has.
        for name in ["ureq", "tar", "ruzstd", "similar", "base64"] {
            let prefix = format!("crates/{name}-");
            assert!(files.keys().any(|k| k.starts_with(&prefix)), "{name}");
        }
        for path in files.values() {
            let size = fs::metadata(path).map_or(0, |m| m.len());
            assert!(size > 0, "{}", path.display());
        }
        let text = text(&files).expect("the text");
        let text = String::from_utf8_lossy(&text);
        assert!(text.starts_with("==> LICENSE <==\n\n"));
        for name in files.keys() {
            assert!(text.contains(&format!("==> {name} <==\n")), "{name}");
        }

        for target in Target::all() {
            crates(root, target).expect("the crates");
        }
        let linux = Target::parse("linux/amd64").expect("a target");
        let error = collect(root, linux, &[]).expect_err("a Linux binary needs a pack");
        assert_eq!(error, "no pack for linux/amd64");
    }
}
