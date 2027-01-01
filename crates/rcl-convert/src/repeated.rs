//! A loop over the results of an earlier loop: `loop: "{{ r.results }}"`. The
//! scenario goes through `r.iterations`, and takes the element of the first
//! list at the same position.

use crate::jinja::Expr;
use crate::play::{Binding, Found, Play, Reason, Repetition};
use crate::typed::{Kind, Ty, Typed, level};

/// What a loop went through.
#[derive(Debug, Clone)]
pub(crate) struct Source {
    /// The list.
    pub code: String,
    /// The name of its variable in Ansible, under which each result has the
    /// element.
    pub name: String,
    /// The variable of the loop.
    pub element: Binding,
}

/// The element that belongs to one result.
#[derive(Debug, Clone)]
pub(crate) struct Origin {
    name: String,
    value: Typed,
}

/// The variable `r` in `r.results`, also behind `list` and `default([])`,
/// which change nothing there.
fn results_of(e: &Expr) -> Option<&str> {
    match e {
        Expr::Filter(e, name, args) if name == "list" && args.list.is_empty() => results_of(e),
        Expr::Filter(e, name, args)
            if matches!(name.as_str(), "default" | "d")
                && matches!(&args.list[..], [Expr::List(items)] if items.is_empty()) =>
        {
            results_of(e)
        }
        Expr::Attr(base, name) if name == "results" => named(base),
        Expr::Index(base, key) if matches!(&**key, Expr::Str(s) if s == "results") => named(base),
        _ => None,
    }
}

fn named(e: &Expr) -> Option<&str> {
    match e {
        Expr::Name(name) => Some(name),
        _ => None,
    }
}

/// The expression `code` with `value` in the place of the name `ident`.
/// `None` if the name stands inside of a text.
fn replaced(code: &str, ident: &str, value: &str) -> Option<String> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let (mut out, mut quote, mut escaped) = (String::new(), None, false);
    let mut rest = code;
    while let Some(c) = rest.chars().next() {
        let size = rest.find(|c| !word(c)).unwrap_or(rest.len());
        if size > 0 {
            let (name, behind) = rest.split_at(size);
            let field = out.ends_with('.');
            match name == ident && !field {
                true if quote.is_some() => return None,
                true => out.push_str(value),
                false => out.push_str(name),
            }
            (rest, escaped) = (behind, false);
            continue;
        }
        match quote {
            Some(open) if c == open && !escaped => quote = None,
            None if matches!(c, '"' | '\'') => quote = Some(c),
            _ => {}
        }
        escaped = c == '\\' && !escaped;
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    Some(out)
}

impl Play<'_> {
    /// The loop over the results of an earlier one, with the variable `name`.
    /// `None` if `e` is another list, or if the earlier task has become
    /// several steps.
    pub(crate) fn each_result(
        &mut self,
        e: &Expr,
        name: &str,
        line: usize,
    ) -> Result<Option<Repetition>, Reason> {
        let Some(result) = results_of(e) else {
            return Ok(None);
        };
        let Some(Found::Bound(all)) = self.var(result)? else {
            return Ok(None);
        };
        if all.ty != Ty::Result(Kind::Loop) {
            return Ok(None);
        }
        let code = all.ident.clone();
        let source = self.st.sources.get(&code).cloned();
        let task = self.st.registered.get(&code).and_then(|task| task.of_one());
        let (Some(source), Some((mut task, kind))) = (source, task) else {
            return Ok(None);
        };
        if source.code.contains('\n') {
            return Ok(None);
        }
        let position = self.free_ident("position");
        let list = match crate::value::is_name(&source.code) {
            true => source.code,
            false => format!("({})", source.code),
        };
        let place = format!("{list}[{position}]");
        // The condition of the first task reads its own variable.
        if let Some(guard) = &task.command_preview {
            let guard = replaced(guard, &source.element.ident, &place);
            let Some(guard) = guard else {
                return Ok(None);
            };
            task.command_preview = Some(guard);
        }
        let one = self.fresh(name, line, "loop variable");
        self.st.loops.extend([position.clone(), one.clone()]);
        self.st.used.remove(&one);
        self.st.used.remove(&position);
        self.st.registered.insert(one.clone(), task);
        for hidden in [&mut self.st.private, &mut self.st.protected] {
            if hidden.contains(&code) {
                hidden.insert(one.clone());
            } else {
                hidden.remove(&one);
            }
        }
        let element = self.bound(&source.element);
        let value = Typed {
            code: place,
            level: level::ATOM,
            ..element
        };
        let origin = Origin {
            name: source.name,
            value,
        };
        self.st.origins.insert(one.clone(), origin);
        let binding = Binding {
            absent: all.absent,
            secret: all.secret,
            ..Binding::new(one.clone(), Ty::Result(kind))
        };
        self.st.item = Some((name.to_owned(), binding));
        Ok(Some(Repetition {
            clause: format!("{position}, {one} in {code}.iterations"),
            limit: format!("len({code}.iterations) + 1"),
        }))
    }

    /// Whether this file reads the results of a loop that registers `name`.
    pub(crate) fn reads_results(&self, name: &str) -> bool {
        let forms = [
            format!("{name}.results"),
            format!("{name}[\"results\"]"),
            format!("{name}['results']"),
        ];
        let mut lines = self.input.lines.iter();
        lines.any(|line| forms.iter().any(|form| line.contains(form)))
    }

    /// The list of a loop under a name of its own, in front of the step.
    pub(crate) fn named_list(
        &mut self,
        result: &str,
        list: Typed,
        line: usize,
    ) -> Result<Typed, Reason> {
        let name = format!("{result}_items");
        let list = self.closed(list, &name)?;
        let ident = self.fresh(&name, line, "list");
        self.st.ahead.push((ident.clone(), list.to_value()));
        Ok(Typed {
            code: ident,
            level: level::ATOM,
            parts: None,
            ..list
        })
    }

    /// The element of the first loop, if `name` is the field of the result
    /// `code` that has it.
    pub(crate) fn origin(&self, code: &str, name: &str) -> Option<Typed> {
        let origin = self.st.origins.get(code)?;
        (origin.name == name).then(|| origin.value.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::replaced;

    #[test]
    fn a_condition_reads_the_element_of_the_first_loop() {
        for (code, want) in [
            ("item.on and not items", Some("(xs)[n].on and not items")),
            (
                "a.item == \"it\" and item in ['x\\'', y]",
                Some("a.item == \"it\" and (xs)[n] in ['x\\'', y]"),
            ),
            ("len(\"$item\") > 0", None),
            ("\"é\" == item", Some("\"é\" == (xs)[n]")),
        ] {
            assert_eq!(replaced(code, "item", "(xs)[n]").as_deref(), want, "{code}");
        }
    }
}
