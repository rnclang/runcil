//! A DEB822 source is one file, including its optional inline public key.
//! No index refresh or controller-side lookup runs during conversion.

use crate::args::{Arg, Args};
use crate::disk;
use crate::jinja::{self, Expr, Piece};
use crate::modules::{Op, opt_bool};
use crate::play::{Play, Reason, source_file};
use crate::source::{self, Prop, Step};
use crate::typed::{Part, text_value};
use crate::value::Scalar;

const MODULE: &str = "deb822_repository";

pub(crate) fn repository(
    p: &mut Play<'_>,
    args: &mut Args,
    line: usize,
) -> Result<Vec<Op>, Reason> {
    let name = args.get(&["name"]).ok_or("deb822_repository needs name")?;
    let name = name
        .literal_text()
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        .ok_or("deb822_repository needs a literal name of lowercase letters, digits and hyphens")?;
    if let Some(state) = args.get(&["state"])
        && state.literal_text() != Some("present")
    {
        return Err("only a present deb822_repository is converted".into());
    }
    let mut parts = Vec::new();
    // Ansible writes fields in order by option name, including the renamed ones.
    for (field, title) in [
        ("architectures", "Architectures"),
        ("components", "Components"),
    ] {
        if let Some(value) = args.get(&[field]) {
            field_list(p, &mut parts, title, &value, line)?;
        }
    }
    if let Some(enabled) = opt_bool(p, args, &["enabled"], line)? {
        let value = if enabled { "yes" } else { "no" };
        parts.push(Part::Text(format!("Enabled: {value}\n")));
    }
    parts.push(Part::Text(format!("X-Repolib-Name: {name}\n")));
    if let Some(key) = args.get(&["signed_by"]) {
        parts.push(Part::Text(signed_by(p, &key)?));
    }
    let suites = args
        .get(&["suites"])
        .ok_or("deb822_repository needs suites")?;
    let types = args.get(&["types"]).unwrap_or_else(|| Arg::string("deb"));
    let uris = args.get(&["uris"]).ok_or("deb822_repository needs uris")?;
    for (title, value) in [("Suites", suites), ("Types", types), ("URIs", uris)] {
        field_list(p, &mut parts, title, &value, line)?;
    }

    let path = source::string(&format!("/etc/apt/sources.list.d/{name}.sources"));
    let mut step = Step::new("file", Some(path));
    step.props.push(Prop {
        key: "content".into(),
        value: text_value(&parts),
    });
    let mode = match args.get(&["mode"]) {
        Some(a) => p.mode(&a, line)?,
        None => "0o644".into(),
    };
    step.prop("mode", mode);
    Ok(vec![Op::host(step)])
}

/// Only the release fact can vary at run time. A general text parameter
/// could add another field or change how a scalar is split into a list.
fn field_list(
    p: &mut Play<'_>,
    parts: &mut Vec<Part>,
    title: &str,
    value: &Arg,
    line: usize,
) -> Result<(), Reason> {
    let error = || format!("the {title} of {MODULE} need single-line texts");
    let items = match value {
        Arg::List(list) => list.as_slice(),
        _ => std::slice::from_ref(value),
    };
    if items.is_empty() {
        return Err(error());
    }
    parts.push(Part::Text(format!("{title}:")));
    for item in items {
        let raw = item.raw().ok_or_else(error)?;
        if raw.is_empty() || raw.trim() != raw || raw.contains([',', '\n', '\r', '\0']) {
            return Err(error());
        }
        if title == "Types" && !matches!(raw, "deb" | "deb-src") {
            return Err("the types of deb822_repository are deb and deb-src".into());
        }
        parts.push(Part::Text(" ".into()));
        match item.scalar() {
            Some(Scalar::Str(s)) => parts.push(Part::Text(s.clone())),
            Some(Scalar::Template(s)) if matches!(title, "Suites" | "URIs") => {
                let pieces = jinja::pieces(s).map_err(|_| error())?;
                if !pieces.iter().all(|piece| match piece {
                    Piece::Text(_) => true,
                    Piece::Insert(Expr::Name(n)) => n == "ansible_distribution_release" && p.lookup(n).is_none(),
                    Piece::Insert(Expr::Attr(base, field)) => field == "distribution_release"
                        && matches!(base.as_ref(), Expr::Name(n) if n == "ansible_facts" && p.lookup(n).is_none()),
                    _ => false,
                }) {
                    return Err(format!("only the distribution release is converted in {title} of {MODULE}"));
                }
                let t = p.text_of(item, line)?;
                parts.extend(p.open(item, t)?.into_parts()?);
            }
            _ => return Err(error()),
        }
    }
    parts.push(Part::Text("\n".into()));
    Ok(())
}

fn signed_by(p: &Play<'_>, key: &Arg) -> Result<String, Reason> {
    if let Some(path) = key.literal_text()
        && path.starts_with('/')
        && !path.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Ok(format!("Signed-By: {path}\n"));
    }
    let why = "signed_by needs an absolute keyring path or a literal file lookup of an armored public key";
    let Some(Scalar::Template(s)) = key.scalar() else {
        return Err(why.into());
    };
    let pieces = jinja::pieces(s).map_err(|_| why)?;
    let [Piece::Insert(Expr::Call(fun, args))] = pieces.as_slice() else {
        return Err(why.into());
    };
    let [Expr::Str(plugin), Expr::Str(file)] = args.list.as_slice() else {
        return Err(why.into());
    };
    if !matches!(fun.as_ref(), Expr::Name(n) if n == "lookup")
        || !args.named.is_empty()
        || !matches!(plugin.as_str(), "file" | "ansible.builtin.file")
    {
        return Err(why.into());
    }
    let path = source_file(&p.search(), "files", file).ok_or(why)?;
    let text = disk::text(&path).map_err(|_| why)?;
    let mut lines = text.trim().lines().map(str::trim);
    if lines.next() != Some("-----BEGIN PGP PUBLIC KEY BLOCK-----")
        || lines.next_back() != Some("-----END PGP PUBLIC KEY BLOCK-----")
        || !lines.clone().any(|line| !line.is_empty())
        || lines.any(|line| line.starts_with("-----"))
    {
        return Err(why.into());
    }
    let mut field = String::from("Signed-By:\n");
    for line in text.trim().lines().map(str::trim) {
        field.push_str("    ");
        field.push_str(if line.is_empty() { "." } else { line });
        field.push('\n');
    }
    Ok(field)
}
