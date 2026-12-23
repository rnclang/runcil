//! Embeds the contract files, the profiles and the standard modules of the
//! pinned specification: `rnclang/spec/contracts/*.yaml`,
//! `rnclang/spec/profiles/*.yaml`, and the manifests and the modules of
//! the directories of `rnclang/std/`, the prelude among them.
//! `rcl_spec::for_build` fetches the files if they are missing.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let spec = rcl_spec::for_build();
    let mut out = String::new();
    // The files of std/ are named by their paths below it, such as
    // `apt/package.yaml`.
    let mut std_files = Vec::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(spec.join("std"))
        .expect("the specification has std/")
        .map(|e| e.expect("an entry of std/").path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let package = dir
            .file_name()
            .and_then(|n| n.to_str())
            .expect("a name")
            .to_owned();
        for path in files_of(&dir, &["yaml", "rcl"]) {
            let file = path.file_name().and_then(|n| n.to_str()).expect("a name");
            std_files.push((format!("{package}/{file}"), path));
        }
    }
    for (name, dir, extensions) in [
        ("CONTRACTS", "spec/contracts", &["yaml"][..]),
        ("PROFILES", "spec/profiles", &["yaml"][..]),
        ("STD", "std", &[][..]),
    ] {
        let files: Vec<(String, PathBuf)> = if name == "STD" {
            std_files.clone()
        } else {
            files_of(&spec.join(dir), extensions)
                .into_iter()
                .map(|path| {
                    let file = path.file_name().and_then(|n| n.to_str()).expect("a name");
                    (file.to_owned(), path)
                })
                .collect()
        };
        out.clear();
        writeln!(
            out,
            "/// The files of `{dir}/` of the pinned specification: name and text."
        )
        .expect("a string takes text");
        writeln!(out, "pub const {name}: &[(&str, &str)] = &[").expect("a string takes text");
        for (file, path) in files {
            writeln!(out, "    ({file:?}, include_str!({:?})),", path.display())
                .expect("a string takes text");
        }
        writeln!(out, "];").expect("a string takes text");
        let target = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"))
            .join(format!("{}.rs", name.to_lowercase()));
        std::fs::write(&target, &out).unwrap_or_else(|e| panic!("{}: {e}", target.display()));
    }
}

/// The files of a directory with one of `extensions`, sorted by name.
fn files_of(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    let mut files: Vec<PathBuf> = entries
        .map(|e| {
            e.unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
                .path()
        })
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| extensions.contains(&e))
        })
        .collect();
    files.sort();
    files
}
