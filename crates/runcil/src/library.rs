//! The name and the header of a library (spec/library.md, sections 1 and 2),
//! for `runcil build --emit library`.

use std::path::{Path, PathBuf};

use crate::Failure;
use crate::source::unreadable;

/// The header of the library with the name `NAME`.
const TEMPLATE: &str = include_str!("library.h");

/// A library by the file that a build writes.
pub struct Named {
    /// An identifier of C.
    name: String,
    /// The name of the file.
    pub file: String,
}

impl Named {
    /// The library in the file `output`: its name is that of the file without
    /// `lib` and the ending.
    pub fn of(output: &Path) -> Result<Named, Failure> {
        let file = output.file_name().unwrap_or_default().to_string_lossy();
        let stem = output.file_stem().unwrap_or_default().to_string_lossy();
        let name = stem.strip_prefix("lib").unwrap_or(&stem);
        let wrong = |why: &str| {
            Err(Failure::Usage(format!(
                "{}: the library has the name {name:?}, which {why}: choose another file with -o",
                output.display()
            )))
        };
        let letter = |c: char| c.is_ascii_alphabetic() || c == '_';
        if !name.starts_with(letter) || !name.chars().all(|c| letter(c) || c.is_ascii_digit()) {
            return wrong("is no identifier of C");
        }
        if name == "runcil" {
            return wrong("the header uses itself");
        }
        Ok(Named {
            name: name.to_owned(),
            file: file.into_owned(),
        })
    }

    /// The function that the library exports.
    pub fn symbol(&self) -> String {
        format!("{}_library", self.name)
    }

    /// The path of the header, next to the library.
    pub fn header(&self, output: &Path) -> PathBuf {
        output.with_file_name(format!("{}.h", self.name))
    }

    /// Refuses to replace a file that is no header of a library. Nobody named
    /// it on the command line.
    pub fn check_header(path: &Path) -> Result<(), Failure> {
        let mark = TEMPLATE.lines().next().unwrap_or_default();
        match std::fs::read(path) {
            Ok(bytes) if bytes.starts_with(mark.as_bytes()) => Ok(()),
            Ok(_) => Err(Failure::Input(format!(
                "{}: the header of the library would replace this file, which runcil did not \
                 write: choose another name for the library with -o",
                path.display()
            ))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(unreadable(path, &e)),
        }
    }
}

/// The text of the header of the library that exports `symbol`.
pub fn text(symbol: &str) -> String {
    TEMPLATE.replace("NAME_library", symbol)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_has_the_name_of_its_file() {
        for (file, name) in [
            ("libsite.dylib", "site"),
            ("out/libsite.so", "site"),
            ("web_2.so", "web_2"),
            ("library", "rary"),
            ("_x.so", "_x"),
        ] {
            let named = Named::of(Path::new(file)).ok().expect(file);
            assert_eq!(named.name, name);
            let header = named.header(Path::new(file));
            assert_eq!(header.file_name().unwrap(), &*format!("{name}.h"));
        }
        for file in [
            "lib.so",
            "libdeploy-web.so",
            "lib2x.so",
            "libsite.so.1",
            "libs\u{ef}te.so",
            "libmy site.so",
            "runcil.dylib",
            "libruncil.so",
        ] {
            assert!(Named::of(Path::new(file)).is_err(), "{file}");
        }
    }

    /// The specification has the text of the header for a library `site`.
    #[test]
    fn the_header_is_that_of_the_specification() {
        let spec = std::fs::read_to_string(rcl_spec::dir().join("spec/library.md")).unwrap();
        let (_, rest) = spec.split_once("```c\n").unwrap();
        let (header, _) = rest.split_once("```").unwrap();
        let text = text("site_library");
        let (mark, own) = text.split_once("\n\n").unwrap();
        assert!(mark.starts_with("/*") && mark.ends_with("*/"), "{mark}");
        assert_eq!(own, header);
    }
}
