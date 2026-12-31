//! Translate a single source line into a private file-editing module. The
//! public apt.repository operation owns an entire deb822 file.
use std::path::PathBuf;

use crate::args::{Arg, Args};
use crate::modules::{Op, found, opt_bool, words_of};
use crate::play::{Play, Reason};
use crate::source::Step;
use crate::typed::Typed;

const EDITOR: &[u8] = include_bytes!("apt-source.rcl");
const URL: &str =
    r"^(https?://[A-Za-z0-9.-]+(:[0-9]+)?(/[-A-Za-z0-9._~+%/]*)?|file:///[-A-Za-z0-9._~+%/]+)$";
const PART: &str = r"^[-A-Za-z0-9._+/]+$";
const KEY: &str = r"^/([-A-Za-z0-9._+]+/)*[-A-Za-z0-9._+]+\.(asc|gpg)$";
const ARCH: &str = "^[a-z0-9-]+$";
/// One value can hold several components, and the line is the same.
const PARTS: &str = r"^[-A-Za-z0-9._+/]+( [-A-Za-z0-9._+/]+)*$";
const FILE: &str = r"^[A-Za-z0-9_-][A-Za-z0-9._-]*$";

/// What stands for an insertion that only the run knows: at the start of a
/// text, at its end and elsewhere. One of them has to give a valid text.
struct Open {
    start: &'static [&'static str],
    end: &'static [&'static str],
    inner: &'static [&'static str],
}

const WORD: Open = Open {
    start: &["x"],
    end: &["x"],
    inner: &["x"],
};
const SUITE: Open = Open {
    end: &["x", "x/", "/"],
    ..WORD
};
const ADDRESS: Open = Open {
    start: &["https://x", "https"],
    end: &["0", "/0"],
    inner: &["0", "/0", "s"],
};
const KEYRING: Open = Open {
    start: &["/k"],
    end: &["k.gpg", "gpg", "/k.gpg"],
    inner: &["k", "/k"],
};

impl Open {
    /// Whether some value of the insertions makes `text` valid.
    fn can_be(&self, text: &str, valid: &dyn Fn(&str) -> bool) -> bool {
        let Some(rest) = text.strip_prefix('\0') else {
            return self.ends(text, valid);
        };
        rest.is_empty()
            || (self.start.iter()).any(|start| self.ends(&format!("{start}{rest}"), valid))
    }

    fn ends(&self, text: &str, valid: &dyn Fn(&str) -> bool) -> bool {
        let inner = |text: &str| {
            let mut inner = self.inner.iter();
            inner.any(|value| valid(&text.replace('\0', value)))
        };
        match text.strip_suffix('\0') {
            Some(rest) => (self.end.iter()).any(|end| inner(&format!("{rest}{end}"))),
            None => inner(text),
        }
    }
}

/// Whether the module can accept a value that the input gives. A role often
/// has an empty default that its caller replaces, and a task without a value
/// often has a condition, so an empty text says nothing. Of the others one
/// valid text is enough. The module checks the text of the run before it
/// changes anything.
fn fits(t: &Typed, open: &Open, valid: &dyn Fn(&str) -> bool) -> bool {
    let mut texts = t.given.texts.iter().filter(|text| !text.is_empty());
    let mut any = false;
    let fits = texts.any(|text| {
        any = true;
        open.can_be(text, valid)
    });
    fits || !any
}

// Use the same name for repeated imports in a play. Exports of different
// roles each get their own relative import.
fn editor(p: &mut Play<'_>) -> Result<String, Reason> {
    let path = "./generated/apt-source.rcl";
    if let Some((_, name)) = p.st.file.imports.iter().find(|(file, _)| file == path) {
        return Ok(name.clone());
    }
    let out = PathBuf::from(&path[2..]);
    if !p.project.claim(&p.out.join(&out), EDITOR, None) {
        return Err("another task already uses generated/apt-source.rcl".into());
    }
    let mut name = p.free_ident("listedSource");
    while p.st.loops.contains(&name) {
        name = p.free_ident("listedSource");
    }
    p.st.embedded.push((out, EDITOR.to_owned()));
    p.st.file.imports.push((path.to_owned(), name.clone()));
    Ok(name)
}

pub(crate) fn repository(
    p: &mut Play<'_>,
    args: &mut Args,
    original: &Arg,
    repo: &str,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let Some((options, source)) = repo.strip_prefix("deb [").and_then(|s| s.split_once("] "))
    else {
        return Err("a signed APT source needs deb [options] URL suite and components".into());
    };
    if repo.contains(['\n', '\r', '#', '\0']) {
        return Err("use one APT source without comments".into());
    }
    let fields = words_of(source);
    let [url, suite, components @ ..] = fields.as_slice() else {
        return Err("an APT source needs a URL and suite".into());
    };
    let options = words_of(options);
    if format!("deb [{}] {}", options.join(" "), fields.join(" ")) != repo {
        return Err("use single spaces between the fields of an APT source".into());
    }
    let mut key = None;
    let mut arch = None;
    for opt in &options {
        match opt.split_once('=') {
            Some(("signed-by", k)) if key.is_none() => key = Some(k),
            Some(("arch", a)) if arch.is_none() => arch = Some(a),
            _ => return Err("use signed-by once and at most one arch for an APT source".into()),
        }
    }
    let key = key.ok_or("the signed APT source needs a keyring path")?;
    let enable = match args.get(&["state"]).as_ref().map(Arg::literal_text) {
        None | Some(Some("present")) => true,
        Some(Some("absent")) => false,
        _ => return Err("the state of an APT source must be present or absent".into()),
    };
    let field = |token: &str| original.clone().reshaped(|_| token.to_owned());
    if key.is_empty() || arch.is_some_and(str::is_empty) {
        return Err("use one absolute .asc or .gpg keyring path and one architecture".into());
    }
    let address = p.open_text(&field(url), line)?;
    let release = p.open_text(&field(suite), line)?;
    let parts = components
        .iter()
        .map(|part| p.open_text(&field(part), line))
        .collect::<Result<Vec<_>, _>>()?;
    let keyring = p.open_text(&field(key), line)?;
    let machine = arch
        .map(|value| p.open_text(&field(value), line))
        .transpose()?;
    let flat = components.is_empty();
    let is_suite = |s: &str| found(PART, s) && s.ends_with('/') == flat;
    if !fits(&address, &ADDRESS, &|s| found(URL, s))
        || !fits(&release, &SUITE, &is_suite)
        || !(parts.iter()).all(|part| fits(part, &WORD, &|s| found(PARTS, s)))
    {
        return Err(
            "use a single APT URL, a suite with components or a flat suite ending in /".into(),
        );
    }
    let is_key = |s: &str| found(KEY, s) && !s.contains("/../") && !s.contains("/./");
    let is_arch = |s: &str| found(ARCH, s);
    if !fits(&keyring, &KEYRING, &is_key)
        || (machine.as_ref()).is_some_and(|value| !fits(value, &WORD, &is_arch))
    {
        return Err(
            "use one absolute .asc or .gpg keyring path and at most one architecture".into(),
        );
    }
    let name = args.get(&["filename"]);
    if name.as_ref().and_then(Arg::literal_text) == Some("") {
        return Err("an APT source needs a simple file name".into());
    }
    let name = name.map(|name| p.open_text(&name, line)).transpose()?;
    let is_name = |s: &str| s.len() <= 250 && found(FILE, s);
    if (name.as_ref()).is_some_and(|name| !fits(name, &WORD, &is_name)) {
        return Err("an APT source needs a simple file name".into());
    }
    let refresh = opt_bool(p, args, &["update_cache", "update-cache"], line)?.unwrap_or(true);
    let retries = args.get(&["update_cache_retries"]);
    let attempts = match retries {
        None => 5,
        Some(n) if refresh => n
            .literal_text()
            .and_then(|v| v.parse::<i64>().ok())
            .filter(|&v| v > 0)
            .ok_or("update_cache_retries must be a positive integer")?,
        Some(_) => return Err("update_cache_retries without update_cache is not converted".into()),
    };
    let mode = if let Some(value) = args.get(&["mode"]) {
        let mode = p.mode(&value, line)?;
        if !enable || !matches!(mode.as_str(), "0o600" | "0o640" | "0o644") {
            return Err(
                "use a literal mode of 0600, 0640 or 0644 when adding an APT source".into(),
            );
        }
        Some(mode)
    } else {
        None
    };
    let alias = editor(p)?;
    let mut step = Step::new(&alias, Some(address.code));
    step.prop("suite", release.code);
    let parts: Vec<_> = parts.into_iter().map(|part| part.code).collect();
    step.prop("components", format!("[{}]", parts.join(", ")));
    step.prop("keyring", keyring.code);
    if let Some(value) = machine {
        step.prop("architecture", value.code);
        if options[0].starts_with("signed-by=") {
            step.prop("keyringFirst", "true");
        }
    }
    if let Some(name) = name {
        step.prop("filename", name.code);
    }
    if let Some(mode) = mode {
        step.prop("createMode", mode);
    }
    if !enable {
        step.prop("enable", "false");
    }
    if !refresh {
        step.prop("refresh", "false");
    } else {
        if attempts != 5 {
            step.prop("attempts", attempts.to_string());
        }
        let delay = if attempts > 1 {
            " Retries wait two seconds each."
        } else {
            ""
        };
        p.note(line, format!("After a source change, apt.refresh records each update attempt in /var/lib/apt/runcil-refresh on the managed machine. A failed mirror stops the update. Preview writes nothing.{delay}"));
    }
    let mut op = Op::host(step);
    op.required = true;
    Ok(vec![op])
}
