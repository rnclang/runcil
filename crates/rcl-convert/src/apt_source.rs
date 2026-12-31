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
const FILE: &str = r"^[A-Za-z0-9_-][A-Za-z0-9._-]*$";

/// Whether the module accepts the text, as far as the input gives it. A text
/// that only the run knows is checked there, but no value of an insertion can
/// repair the text around it. `marks` are the characters of the pattern that
/// are neither letters nor digits.
fn fits(t: &Typed, pattern: &str, marks: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || marks.contains(c);
    t.given.texts.iter().all(|text| {
        if text.contains('\0') {
            text.chars().all(|c| c == '\0' || allowed(c))
        } else {
            found(pattern, text)
        }
    })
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
    // The end of a text that only the run knows is open.
    let flat = |s: &String| s.ends_with('/') == components.is_empty();
    if !fits(&address, URL, "-._+/~%:")
        || !fits(&release, PART, "-._+/")
        || !parts.iter().all(|part| fits(part, PART, "-._+/"))
        || !(release.given.texts.iter()).all(|s| s.ends_with('\0') || flat(s))
    {
        return Err(
            "use a single APT URL, a suite with components or a flat suite ending in /".into(),
        );
    }
    let climbs = |s: &String| s.contains("/../") || s.contains("/./");
    if !fits(&keyring, KEY, "-._+/")
        || keyring.given.texts.iter().any(climbs)
        || machine
            .as_ref()
            .is_some_and(|value| !fits(value, ARCH, "-"))
    {
        return Err(
            "use one absolute .asc or .gpg keyring path and at most one architecture".into(),
        );
    }
    let name = args
        .get(&["filename"])
        .map(|name| p.open_text(&name, line))
        .transpose()?;
    if name.as_ref().is_some_and(|name| {
        !fits(name, FILE, "-._") || name.given.texts.iter().any(|s| s.len() > 250)
    }) {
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
