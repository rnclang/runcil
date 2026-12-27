//! Markdown tables with generated anchors. Author text is plain text.

use std::fmt::Write as _;

use super::model::{Bindings, DefaultValue, Document, Handler, Output, Parameter};

pub(super) fn render(document: &Document) -> String {
    let names = document.template_names();
    let mut out = String::from("# Runcil reference\n");
    for entry in &document.entries {
        heading(&mut out, "##", &entry.id, &entry.path, entry.doc.as_deref());
        if let Some(usage) = &entry.usage {
            // The positional placeholder is ours. Only the path comes from the author.
            let line = if entry.path.contains(['<', '>', '|', '\n', '\r']) {
                escaped_code(usage)
            } else {
                span(usage)
            };
            let _ = writeln!(out, "\n{line}");
        }
        signature(&mut out, &entry.params, entry.output.as_ref());
        bindings(&mut out, &entry.bindings);
        if !entry.tags.is_empty() {
            let tags: Vec<_> = entry.tags.iter().map(|tag| code(tag)).collect();
            let _ = writeln!(out, "\nTags: {}.", tags.join(", "));
        }
        for import in &entry.imports {
            let _ = write!(
                out,
                "\nImports {} as {}.",
                code(&import.path),
                code(&import.alias)
            );
            let mut first = true;
            for id in &import.refs {
                if let Some(name) = names.get(id.as_str()) {
                    out.push_str(if first { " See " } else { ", " });
                    first = false;
                    let label = code(&format!("{}.{name}", import.alias));
                    let _ = write!(out, "[{label}](#{id})");
                }
            }
            if !first {
                out.push('.');
            }
            out.push('\n');
        }
        handlers(&mut out, &entry.handlers);
        for operation in &entry.operations {
            let doc = operation.doc.as_deref();
            heading(&mut out, "###", &operation.id, &operation.name, doc);
            signature(&mut out, &operation.params, operation.output.as_ref());
            bindings(&mut out, &operation.bindings);
            handlers(&mut out, &operation.handlers);
        }
    }
    for t in &document.templates {
        heading(
            &mut out,
            "##",
            &t.id,
            &format!("{} / {}", t.path, t.name),
            t.doc.as_deref(),
        );
        signature(&mut out, &t.params, Some(&t.output));
    }
    out
}

fn bindings(out: &mut String, bindings: &Bindings) {
    if bindings.secrets.is_empty() && bindings.sessions.is_empty() {
        return;
    }
    out.push_str(
        "\n| Required in `using` | Name | Type | Description |\n| --- | --- | --- | --- |\n",
    );
    for (kind, list) in [
        ("Secret", &bindings.secrets),
        ("Session", &bindings.sessions),
    ] {
        for binding in list {
            let _ = writeln!(
                out,
                "| {kind} | {} | {} | {} |",
                code(&binding.name),
                code(&binding.ty),
                binding.doc.as_deref().map_or_else(|| "—".to_owned(), prose)
            );
        }
    }
}

fn handlers(out: &mut String, list: &[Handler]) {
    if list.is_empty() {
        return;
    }
    out.push_str("\n| Handler | Defined in | Description |\n| --- | --- | --- |\n");
    for handler in list {
        let _ = writeln!(
            out,
            "| {} | {} | {} |",
            code(&handler.name),
            code(&handler.path),
            handler.doc.as_deref().map_or_else(|| "—".to_owned(), prose)
        );
    }
}

fn heading(out: &mut String, level: &str, id: &str, title: &str, doc: Option<&str>) {
    let _ = writeln!(out, "\n<a id=\"{id}\"></a>\n{level} {}", prose(title));
    if let Some(text) = doc {
        let _ = writeln!(out, "\n{}", prose(text));
    }
}

fn signature(out: &mut String, params: &[Parameter], output: Option<&Output>) {
    if !params.is_empty() {
        out.push_str("\n| Name | Option | Type | Passing | Default | Description |\n| --- | --- | --- | --- | --- | --- |\n");
    }
    for p in params {
        let passing = if p.required { "required" } else { "optional" };
        let positional = if p.positional == Some(true) {
            ", positional"
        } else {
            ""
        };
        let default = match &p.default {
            Some(DefaultValue::DefaultSource(text)) => code(text),
            Some(DefaultValue::DefaultRedacted(_)) => "hidden".to_owned(),
            None => "—".to_owned(),
        };
        let _ = writeln!(
            out,
            "| <a id=\"{}\"></a>{} | {} | {} | {passing}{positional} | {default} | {} |",
            p.id,
            code(&p.name),
            p.option.as_deref().map_or_else(|| "—".to_owned(), code),
            code(&p.ty),
            p.doc.as_deref().map_or_else(|| "—".to_owned(), prose)
        );
    }
    if let Some(result) = output {
        let _ = writeln!(out, "\nReturns {}.", code(&result.ty));
    }
}

/// Encode syntax characters as references, including URL and table
/// punctuation. Only the renderer can add a physical line break or a link.
fn prose(text: &str) -> String {
    let mut out = String::new();
    for (i, c) in text.char_indices() {
        match c {
            '\n' => out.push_str("<br>"),
            ' ' if i == 0 || text.as_bytes()[i - 1] == b' ' => out.push_str("&#32;"),
            '.' if text.as_bytes()[..i]
                .last_chunk::<3>()
                .is_some_and(|s| s.eq_ignore_ascii_case(b"www"))
                || text[..i].bytes().last().is_some_and(|b| b.is_ascii_digit()) =>
            {
                out.push_str("&#46;")
            }
            ',' | '.' | '/' | ' ' => out.push(c),
            _ if c.is_ascii_punctuation() || c.is_control() => {
                let _ = write!(out, "&#{};", u32::from(c));
            }
            _ => out.push(c),
        }
    }
    out
}

fn code(text: &str) -> String {
    // A code span in a table is still subject to the table parser. For
    // literal pipes or multiline file names use escaped text in a code tag.
    if text.contains(['<', '>', '|', '\n', '\r']) {
        return escaped_code(text);
    }
    span(text)
}

fn escaped_code(text: &str) -> String {
    format!("<code>{}</code>", prose(text))
}

fn span(text: &str) -> String {
    let ticks = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(ticks + 1);
    let pad = if text.starts_with(['`', ' ']) || text.ends_with(['`', ' ']) {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{text}{pad}{fence}")
}
