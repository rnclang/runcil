//! The task `kit`: the kit of a host from the Rust distribution
//! (design/architecture.md, section 6.2, of rnclang/rnclang).
//!
//! A kit holds `rust-lld` of the component `rustc`, `llvm-as` of the
//! component `llvm-tools`, the LLVM library of `llvm-tools` that both load,
//! and the license files, from the Rust release of `rust-toolchain.toml`.
//! The programs and the library keep their paths of the distribution: both
//! programs are in `lib/rustlib/<host>/bin/` and look for the library in
//! `../lib`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Result, root};

/// The hosts that have a kit.
const HOSTS: [&str; 4] = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
];

/// The address of the Rust distribution.
const DIST: &str = "https://static.rust-lang.org/dist";

/// The level of zstd for the archive. A fixed level gives the same bytes
/// for the same files.
const ZSTD_LEVEL: &str = "-19";

/// Builds `target/kits/<host>/` and `target/kits/kit-<host>.tar.zst`.
pub fn kit(host: &str) -> Result<()> {
    if !HOSTS.contains(&host) {
        return Err(format!(
            "no kit for {host}; the hosts are {}",
            HOSTS.join(", ")
        ));
    }
    let root = root();
    let rust = rust_version(&root)?;
    let llvm = llvm_version(&rust)?;
    let kits = root.join("target/kits");
    let downloads = kits.join("download");
    fs::create_dir_all(&downloads).map_err(|e| format!("{}: {e}", downloads.display()))?;

    let channel = downloads.join(format!("channel-rust-{rust}.toml"));
    if !channel.is_file() {
        // The manifest gets its name only when it is complete, so a failed
        // download is not taken for the manifest by the next run.
        let url = format!("{DIST}/channel-rust-{rust}.toml");
        let part = downloads.join(format!(
            "channel-rust-{rust}.toml.{}.part",
            std::process::id()
        ));
        let result = rcl_toolchain::download(&url, &part)
            .map_err(|e| e.0)
            .and_then(|_| {
                fs::rename(&part, &channel).map_err(|e| format!("{}: {e}", channel.display()))
            });
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result?;
    }
    let channel =
        fs::read_to_string(&channel).map_err(|e| format!("{}: {e}", channel.display()))?;

    let work = kits.join("work").join(host);
    remove(&work)?;
    fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    let mut roots = BTreeMap::new();
    for (package, dir) in [("rustc", "rustc"), ("llvm-tools-preview", "llvm-tools")] {
        let (url, digest) = component(&channel, package, host)?;
        let name = url.rsplit('/').next().unwrap_or_default().to_owned();
        let file = downloads.join(&name);
        let present =
            file.is_file() && rcl_toolchain::sha256_file(&file).map_err(|e| e.0)? == digest;
        if !present {
            println!("download {url}");
            let got = rcl_toolchain::download(&url, &file).map_err(|e| e.0)?;
            if got != digest {
                let _ = fs::remove_file(&file);
                return Err(format!(
                    "{url} has the digest {got}, and the channel manifest gives {digest}"
                ));
            }
        }
        crate::run(
            Command::new("tar")
                .arg("-xJf")
                .arg(&file)
                .arg("-C")
                .arg(&work),
        )?;
        roots.insert(dir, work.join(format!("{dir}-{rust}-{host}")));
    }
    let rustc = &roots["rustc"];
    let tools = &roots["llvm-tools"];
    let rustc_files = rustc.join("rustc");
    let tools_files = tools.join("llvm-tools-preview");
    let bin = format!("lib/rustlib/{host}/bin");
    let lib = format!("lib/rustlib/{host}/lib");

    // Each file of the kit: its source and its path in the kit.
    let mut files: Vec<(PathBuf, String)> = vec![
        (
            rustc_files.join(&bin).join("rust-lld"),
            format!("{bin}/rust-lld"),
        ),
        (
            tools_files.join(&bin).join("llvm-as"),
            format!("{bin}/llvm-as"),
        ),
        (
            tools.join("LICENSE.TXT"),
            "licenses/llvm/LICENSE.TXT".to_owned(),
        ),
        (
            rustc.join("COPYRIGHT"),
            "licenses/rust/COPYRIGHT".to_owned(),
        ),
        (
            rustc.join("LICENSE-APACHE"),
            "licenses/rust/LICENSE-APACHE".to_owned(),
        ),
        (
            rustc.join("LICENSE-MIT"),
            "licenses/rust/LICENSE-MIT".to_owned(),
        ),
        (
            rustc_files.join("share/doc/rust/COPYRIGHT.html"),
            "licenses/rust/COPYRIGHT.html".to_owned(),
        ),
    ];
    for (dir, prefix) in [
        (tools_files.join(&lib), lib.clone()),
        (
            rustc_files.join("share/doc/rust/licenses"),
            "licenses/rust/licenses".to_owned(),
        ),
    ] {
        // A file that cannot be listed could be a license, so it is an
        // error.
        let mut names = Vec::new();
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|n| format!("{}: the name {n:?} is not UTF-8", dir.display()))?;
            names.push(name);
        }
        names.sort();
        for name in names {
            // The library itself, such as libLLVM.dylib or
            // libLLVM.so.23.1-rust-1.100.1-stable; not the linker script
            // libLLVM-23-rust-1.100.1-stable.so, which nothing loads.
            if prefix == lib && !name.starts_with("libLLVM.") {
                continue;
            }
            files.push((dir.join(&name), format!("{prefix}/{name}")));
        }
    }
    files.sort_by(|a, b| a.1.cmp(&b.1));

    let out = kits.join(host);
    remove(&out)?;
    let mut digests = BTreeMap::new();
    for (source, path) in &files {
        let meta =
            fs::symlink_metadata(source).map_err(|e| format!("{}: {e}", source.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a regular file", source.display()));
        }
        let dest = out.join(path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        fs::copy(source, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        let mode = if meta.permissions().mode() & 0o111 != 0 {
            0o755
        } else {
            0o644
        };
        fs::set_permissions(&dest, fs::Permissions::from_mode(mode))
            .map_err(|e| format!("{}: {e}", dest.display()))?;
        digests.insert(
            path.clone(),
            rcl_toolchain::sha256_file(&dest).map_err(|e| e.0)?,
        );
    }
    let manifest = serde_json::json!({
        "host": host,
        "rust": rust,
        "llvm": llvm,
        "programs": {
            "lld": format!("{bin}/rust-lld"),
            "llvm-as": format!("{bin}/llvm-as"),
        },
        "files": digests,
    });
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())? + "\n";
    fs::write(out.join("kit.json"), text).map_err(|e| format!("{}: {e}", out.display()))?;
    remove(&work)?;

    let archive = archive(host, &out, &kits)?;
    let mut total = 0;
    for (_, path) in &files {
        let size = fs::metadata(out.join(path)).map_or(0, |m| m.len());
        total += size;
        println!("{size:>12}  {path}");
    }
    println!("{total:>12}  kit {host} in {}", out.display());
    let size = fs::metadata(&archive).map_or(0, |m| m.len());
    println!("{size:>12}  {}", archive.display());
    Ok(())
}

/// The Rust release of `rust-toolchain.toml`.
fn rust_version(root: &Path) -> Result<String> {
    let path = root.join("rust-toolchain.toml");
    let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    text.lines()
        .find_map(|l| {
            let value = l.trim().strip_prefix("channel")?.trim().strip_prefix('=')?;
            Some(value.trim().trim_matches('"').to_owned())
        })
        .ok_or_else(|| format!("{} has no channel", path.display()))
}

/// The LLVM version of the Rust release, from `rustc -vV` of the pinned
/// toolchain. Every host of one release has the same LLVM.
fn llvm_version(rust: &str) -> Result<String> {
    let text = crate::run(Command::new("rustc").arg("-vV"))?;
    let value = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key).map(|v| v.trim().to_owned()))
            .ok_or_else(|| format!("rustc -vV has no {key}"))
    };
    let release = value("release:")?;
    if release != rust {
        return Err(format!(
            "rustc is {release}, and rust-toolchain.toml pins {rust}"
        ));
    }
    value("LLVM version:")
}

/// The address and the SHA-256 of the archive `.tar.xz` of a component for
/// a host, from the channel manifest.
fn component(channel: &str, package: &str, host: &str) -> Result<(String, String)> {
    let header = format!("[pkg.{package}.target.{host}]");
    let mut lines = channel.lines().skip_while(|l| l.trim() != header);
    if lines.next().is_none() {
        return Err(format!("the channel manifest has no {header}"));
    }
    let mut url = None;
    let mut digest = None;
    for line in lines.take_while(|l| !l.starts_with('[')) {
        if let Some((key, value)) = line.split_once('=') {
            let value = value.trim().trim_matches('"').to_owned();
            match key.trim() {
                "xz_url" => url = Some(value),
                "xz_hash" => digest = Some(value),
                _ => {}
            }
        }
    }
    match (url, digest) {
        (Some(url), Some(digest)) => Ok((url, digest)),
        _ => Err(format!(
            "{header} of the channel manifest has no xz_url or xz_hash"
        )),
    }
}

/// Writes `kit-<host>.tar.zst` of the directory `dir` into `kits`: the
/// files in the order of their paths, without times and owners, each with
/// the mode 0755 or 0644, compressed at a fixed level.
fn archive(host: &str, dir: &Path, kits: &Path) -> Result<PathBuf> {
    let tar_path = kits.join(format!("kit-{host}.tar"));
    let out = kits.join(format!("kit-{host}.tar.zst"));
    let mut paths = Vec::new();
    walk(dir, dir, &mut paths)?;
    paths.sort();
    let file = File::create(&tar_path).map_err(|e| format!("{}: {e}", tar_path.display()))?;
    let mut tar = tar::Builder::new(file);
    for path in &paths {
        let source = dir.join(path);
        let meta = fs::metadata(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(meta.len());
        header.set_mode(meta.permissions().mode() & 0o777);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        let reader = File::open(&source).map_err(|e| format!("{}: {e}", source.display()))?;
        tar.append_data(&mut header, path, reader)
            .map_err(|e| format!("{}: {e}", tar_path.display()))?;
    }
    tar.into_inner()
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("{}: {e}", tar_path.display()))?;
    crate::run(
        Command::new("zstd")
            .args(["-q", ZSTD_LEVEL, "-f", "--rm"])
            .arg(&tar_path)
            .arg("-o")
            .arg(&out),
    )?;
    Ok(out)
}

/// The paths of the files below `dir`, relative to `base`.
fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_dir() {
            walk(base, &path, out)?;
        } else {
            let relative = path.strip_prefix(base).map_err(|e| e.to_string())?;
            out.push(relative.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

/// Removes a directory if it exists.
fn remove(dir: &Path) -> Result<()> {
    rcl_toolchain::remove(dir).map_err(|e| format!("{}: {e}", dir.display()))
}
