//! The filter `comment` of Ansible, which writes a text as a comment of a
//! configuration file.

use crate::jinja::{Args, Expr};
use crate::play::Reason;

/// The first line, the decoration of a line and the last line of a style.
const STYLES: [(&str, [&str; 3]); 5] = [
    ("plain", ["", "# ", ""]),
    ("erlang", ["", "% ", ""]),
    ("c", ["", "// ", ""]),
    ("cblock", ["/*", " * ", " */"]),
    ("xml", ["<!--", " - ", "-->"]),
];

/// Whether Python counts a character as a space: also four separators that
/// Unicode does not count.
fn space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `text` as a comment. The arguments have to be literal.
pub(crate) fn comment(text: &str, args: &Args) -> Result<String, Reason> {
    let literal = |e: &Expr| match e {
        Expr::Str(s) => Ok(s.clone()),
        _ => Err("the filter comment is converted only with literal texts as arguments".to_owned()),
    };
    let mut style = None;
    let mut given = Vec::new();
    for (name, value) in &args.named {
        match name.as_str() {
            "style" => style = Some(literal(value)?),
            "beginning" | "prefix" | "decoration" | "postfix" | "end" => {
                given.push((name.as_str(), literal(value)?));
            }
            _ => return Err(format!("{name} of the filter comment is not converted")),
        }
    }
    match args.list.as_slice() {
        [] => {}
        [e] if style.is_none() => style = Some(literal(e)?),
        _ => return Err("the filter comment with these arguments is not converted".into()),
    }
    let style = style.unwrap_or_else(|| "plain".to_owned());
    let Some((_, [beginning, decoration, end])) = STYLES.iter().find(|(name, _)| *name == style)
    else {
        return Err(format!("the filter comment has no style {style}"));
    };
    let get = |name: &str, other: &str| {
        let own = given.iter().find(|(n, _)| *n == name);
        own.map_or(other.to_owned(), |(_, value)| value.clone())
    };
    let decoration = get("decoration", decoration);
    let bare = decoration.trim_end_matches(space);
    let mut out = String::new();
    let beginning = get("beginning", beginning);
    if !beginning.is_empty() {
        out += &beginning;
        out.push('\n');
    }
    let prefix = get("prefix", bare);
    if !prefix.is_empty() {
        out += &prefix;
        if prefix != "\n" {
            out.push('\n');
        }
    }
    let lines = format!(
        "{decoration}{}",
        text.replace('\n', &format!("\n{decoration}"))
    );
    // A line without a text has no space at its end.
    out += &lines.replace(&format!("{decoration}\n"), &format!("{bare}\n"));
    out.push('\n');
    out += &get("postfix", bare);
    let end = get("end", end);
    if !end.is_empty() {
        out.push('\n');
        out += &end;
    }
    Ok(out)
}
