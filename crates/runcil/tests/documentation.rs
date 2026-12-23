//! Every example in the README and in docs/ passes `runcil check` and
//! `runcil fmt --check`, so a change of the language cannot leave an old
//! form in them. An example is a code block with the language `rcl`. It
//! stands alone: it imports and reads no other file.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The README and the files of docs/, relative to the repository.
fn pages(root: &Path) -> Vec<PathBuf> {
    let mut pages = vec![PathBuf::from("README.md")];
    for entry in fs::read_dir(root.join("docs")).expect("read docs/") {
        let name = entry.expect("an entry").file_name();
        let page = Path::new("docs").join(name);
        if page.extension().is_some_and(|e| e == "md") {
            pages.push(page);
        }
    }
    pages.sort();
    pages
}

/// The examples of a page, each with the line of its first line.
fn examples(text: &str) -> Vec<(usize, String)> {
    let mut examples = Vec::new();
    let mut open = false;
    for (i, line) in text.lines().enumerate() {
        match line {
            "```rcl" => {
                examples.push((i + 2, String::new()));
                open = true;
            }
            "```" => open = false,
            _ if open => {
                let (_, example) = examples.last_mut().expect("an open example");
                *example += line;
                example.push('\n');
            }
            // Another form of the fence would hide an example.
            _ => assert!(!line.contains("```rcl"), "line {}: {line}", i + 1),
        }
    }
    examples
}

#[test]
fn every_example_of_the_documentation_is_valid() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("documentation-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let mut problems = String::new();
    for page in pages(&root) {
        let text = fs::read_to_string(root.join(&page)).expect("read a page");
        for (line, example) in examples(&text) {
            fs::write(dir.join("example.rcl"), example).expect("write");
            for command in [&["check"][..], &["fmt", "--diff"]] {
                let out = Command::new(env!("CARGO_BIN_EXE_runcil"))
                    .args(command)
                    .arg("example.rcl")
                    .current_dir(&dir)
                    .output()
                    .expect("start runcil");
                if !out.status.success() || !out.stdout.is_empty() {
                    problems += &format!(
                        "{}:{line}: runcil {}\n{}{}\n",
                        page.display(),
                        command.join(" "),
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                }
            }
        }
    }
    fs::remove_dir_all(&dir).expect("remove");
    assert!(problems.is_empty(), "{problems}");
}

/// The README shows the scenario of examples/motd.rcl and calls it by its
/// name, so a reader can run what the page shows. This also proves that the
/// search above finds an example.
#[test]
fn the_readme_shows_the_example_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let readme = fs::read_to_string(root.join("README.md")).expect("read the README");
    let file = fs::read_to_string(root.join("examples/motd.rcl")).expect("read the example");
    assert!(
        examples(&readme).iter().any(|(_, e)| *e == file),
        "README.md does not show examples/motd.rcl"
    );
}
