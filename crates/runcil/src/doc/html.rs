//! A single offline page. The only variable attributes are the model's
//! encoded IDs. Everything from the author goes through `Text`.

use std::fmt::{self, Write as _};

use super::model::{Bindings, DefaultValue, Document, Handler, Output, Parameter};

struct Text<'a>(&'a str);

impl fmt::Display for Text<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for c in self.0.chars() {
            match c {
                '&' => out.write_str("&amp;")?,
                '<' => out.write_str("&lt;")?,
                '>' => out.write_str("&gt;")?,
                '"' => out.write_str("&quot;")?,
                '\'' => out.write_str("&#39;")?,
                '\r' => out.write_str("&#13;")?,
                _ => out.write_char(c)?,
            }
        }
        Ok(())
    }
}

pub(super) fn render(document: &Document) -> String {
    let names = document.template_names();
    let mut page = String::from(include_str!("header.html"));
    for entry in &document.entries {
        link(&mut page, &entry.id, &entry.path);
        for operation in &entry.operations {
            let title = format!("{} / {}", entry.path, operation.name);
            link(&mut page, &operation.id, &title);
        }
    }
    if !document.templates.is_empty() {
        page.push_str("</ul>\n<p class=\"label\">Templates</p>\n<ul>\n");
        for t in &document.templates {
            link(&mut page, &t.id, &format!("{} / {}", t.path, t.name));
        }
    }
    page.push_str("</ul>\n</nav>\n<main id=\"content\" tabindex=\"-1\">\n");
    for entry in &document.entries {
        let kind = if entry.usage.is_some() {
            "Scenario"
        } else {
            "Library"
        };
        heading(
            &mut page,
            kind,
            &entry.id,
            &entry.path,
            entry.doc.as_deref(),
        );
        if let Some(usage) = &entry.usage {
            let _ = writeln!(page, r#"<p class="usage"><code>{}</code></p>"#, Text(usage));
        }
        signature(&mut page, &entry.params, entry.output.as_ref());
        bindings(&mut page, &entry.bindings);
        if !entry.tags.is_empty() {
            page.push_str("<p>Tags:");
            for (i, tag) in entry.tags.iter().enumerate() {
                page.push_str(if i == 0 { " " } else { ", " });
                let _ = write!(page, "<code>{}</code>", Text(tag));
            }
            page.push_str(".</p>\n");
        }
        if !entry.imports.is_empty() {
            page.push_str("<h3>Imports</h3>\n");
        }
        for import in &entry.imports {
            let _ = write!(
                page,
                "<p><code>{}</code> as <code>{}</code>.",
                Text(&import.path),
                Text(&import.alias)
            );
            for (i, id) in import.refs.iter().enumerate() {
                if let Some(name) = names.get(id.as_str()) {
                    page.push_str(if i == 0 { " See " } else { ", " });
                    let _ = write!(
                        page,
                        r##"<a href="#{id}"><code>{}.{}</code></a>"##,
                        Text(&import.alias),
                        Text(name)
                    );
                }
            }
            if !import.refs.is_empty() {
                page.push('.');
            }
            page.push_str("</p>\n");
        }
        handlers(&mut page, &entry.handlers);
        page.push_str("</section>\n");
        for operation in &entry.operations {
            heading(
                &mut page,
                "Operation",
                &operation.id,
                &format!("{} / {}", entry.path, operation.name),
                operation.doc.as_deref(),
            );
            signature(&mut page, &operation.params, operation.output.as_ref());
            bindings(&mut page, &operation.bindings);
            handlers(&mut page, &operation.handlers);
            page.push_str("</section>\n");
        }
    }
    for t in &document.templates {
        heading(
            &mut page,
            "Template",
            &t.id,
            &format!("{} / {}", t.path, t.name),
            t.doc.as_deref(),
        );
        signature(&mut page, &t.params, Some(&t.output));
        page.push_str("</section>\n");
    }
    page.push_str("</main>\n</div>\n</body>\n</html>\n");
    page
}

fn bindings(page: &mut String, bindings: &Bindings) {
    if bindings.secrets.is_empty() && bindings.sessions.is_empty() {
        return;
    }
    page.push_str("<h3>Required in <code>using</code></h3>\n<ul>\n");
    for (kind, list) in [
        ("Secret", &bindings.secrets),
        ("Session", &bindings.sessions),
    ] {
        for binding in list {
            let _ = write!(
                page,
                "<li>{kind} <code>{}: {}</code>",
                Text(&binding.name),
                Text(&binding.ty)
            );
            if let Some(doc) = &binding.doc {
                let _ = write!(page, r#"<p class="prose">{}</p>"#, Text(doc));
            }
            page.push_str("</li>\n");
        }
    }
    page.push_str("</ul>\n");
}

fn handlers(page: &mut String, list: &[Handler]) {
    if list.is_empty() {
        return;
    }
    page.push_str("<h3>Handlers</h3>\n<ol>\n");
    for handler in list {
        let _ = write!(
            page,
            "<li><code>{}</code> in <code>{}</code>",
            Text(&handler.name),
            Text(&handler.path)
        );
        if let Some(doc) = &handler.doc {
            let _ = write!(page, r#"<p class="prose">{}</p>"#, Text(doc));
        }
        page.push_str("</li>\n");
    }
    page.push_str("</ol>\n");
}

fn link(page: &mut String, id: &str, title: &str) {
    let _ = writeln!(page, r##"<li><a href="#{id}">{}</a></li>"##, Text(title));
}

fn heading(page: &mut String, kind: &str, id: &str, title: &str, doc: Option<&str>) {
    let _ = writeln!(
        page,
        r#"<section aria-labelledby="{id}">
<p class="label">{kind}</p>
<h2 id="{id}" tabindex="-1">{}</h2>"#,
        Text(title)
    );
    if let Some(text) = doc {
        let _ = writeln!(page, r#"<p class="prose">{}</p>"#, Text(text));
    }
}

fn signature(page: &mut String, params: &[Parameter], output: Option<&Output>) {
    if !params.is_empty() {
        page.push_str("<h3>Parameters</h3>\n<dl>\n");
        for p in params {
            let _ = write!(page, r#"<dt id="{}"><code>{}</code>"#, p.id, Text(&p.name));
            if let Some(option) = &p.option {
                let _ = write!(page, " <code>{}</code>", Text(option));
            }
            let passing = if p.required { "required" } else { "optional" };
            let _ = write!(page, "</dt>\n<dd><code>{}</code>, {passing}", Text(&p.ty));
            if p.positional == Some(true) {
                page.push_str(", positional");
            }
            match &p.default {
                Some(DefaultValue::DefaultRedacted(_)) => page.push_str(", default hidden"),
                Some(DefaultValue::DefaultSource(text)) => {
                    let _ = write!(page, ", default <code>{}</code>", Text(text));
                }
                None => {}
            }
            if let Some(text) = &p.doc {
                let _ = write!(page, r#"<p class="prose">{}</p>"#, Text(text));
            }
            page.push_str("</dd>\n");
        }
        page.push_str("</dl>\n");
    }
    if let Some(output) = output {
        let _ = writeln!(page, "<p>Returns <code>{}</code>.</p>", Text(&output.ty));
    }
}
