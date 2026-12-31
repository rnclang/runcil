//! A changed iteration cannot notify until the entire task has succeeded.
//! Run the loop inside a closed operation and notify on its invocation.

use std::collections::{BTreeMap, BTreeSet};

use rcl_syntax::{Kind, Lexed, StrPart, Token};

use crate::play::{Play, Reason};
use crate::source::{Item, Operation, Param, Prop, Step, Value};
use crate::typed::{Absent, Ty};

/// Collect possible reads, including insertions in text but excluding plain
/// text, field selections and property keys. `args.name` reads a parameter.
/// All generated bindings have unique names. Only names visible in the caller
/// can become parameters.
fn reads<'a>(file: &'a Lexed, tokens: &[Token], out: &mut BTreeSet<&'a str>) {
    for (i, token) in tokens.iter().enumerate() {
        let literal = match &token.kind {
            Kind::Ident => {
                let previous = i.checked_sub(1).map(|p| &tokens[p].kind);
                let key = matches!(
                    previous,
                    Some(Kind::Indent | Kind::Dedent | Kind::Newline | Kind::LBrace | Kind::Comma)
                ) && matches!(tokens.get(i + 1).map(|t| &t.kind), Some(Kind::Colon));
                let argument = previous == Some(&Kind::Dot)
                    && i.checked_sub(2)
                        .is_some_and(|p| file.text(tokens[p].span) == "args");
                if !key && (previous != Some(&Kind::Dot) || argument) {
                    out.insert(file.text(token.span));
                }
                continue;
            }
            Kind::Str(literal) => literal,
            Kind::Block(block) => &block.literal,
            _ => continue,
        };
        for part in &literal.parts {
            match part {
                StrPart::Name { span } => {
                    out.insert(&file.text(*span)[1..]);
                }
                StrPart::Expr { tokens, .. } | StrPart::Fragments { tokens, .. } => {
                    reads(file, tokens, out)
                }
                StrPart::Escape { .. } | StrPart::Text { .. } => {}
            }
        }
    }
}

/// The names that the steps bind themselves: results after `as`, the names of
/// a list comprehension, and keys, among them those of `values`.
fn bound<'a>(file: &'a Lexed, tokens: &[Token], out: &mut BTreeSet<&'a str>) {
    let text = |i: usize| tokens.get(i).map_or("", |t| file.text(t.span));
    let mut names = false;
    for (i, token) in tokens.iter().enumerate() {
        let parts = match &token.kind {
            Kind::Ident => {
                let named = i > 0 && text(i - 1) == "as";
                let key = matches!(tokens.get(i + 1).map(|t| &t.kind), Some(Kind::Colon));
                match text(i) {
                    "for" => names = true,
                    "in" => names = false,
                    name if names || named || key => {
                        out.insert(name);
                    }
                    _ => {}
                }
                continue;
            }
            Kind::Str(literal) => &literal.parts,
            Kind::Block(block) => &block.literal.parts,
            _ => continue,
        };
        for part in parts {
            if let StrPart::Expr { tokens, .. } | StrPart::Fragments { tokens, .. } = part {
                bound(file, tokens, out);
            }
        }
    }
}

impl Play<'_> {
    /// Pass only typed values. Capturing a previous step's result or a
    /// protected binding as an ordinary parameter would change its meaning.
    fn task_inputs(&mut self, body: &[Item]) -> Result<Vec<Param>, Reason> {
        let mut text = String::new();
        self.st.file.items(&mut text, 0, body);
        let file = rcl_syntax::lex("loop.rcl", text.as_bytes());
        if !file.diagnostics.is_empty() {
            return Err("cannot identify the inputs of this loop".into());
        }
        let mut names = BTreeSet::new();
        reads(&file, &file.tokens, &mut names);
        let mut inputs = BTreeMap::new();
        let unavailable =
            |name: &str| format!("the input {name} cannot be passed to a loop that notifies");
        for name in &names {
            if self.st.registered.contains_key(*name)
                || self.st.stat_details.values().any(|id| id == name)
                || self.st.protected.contains(*name)
                || self.st.private.contains(*name)
                || self.st.systemd.as_deref() == Some(*name)
                || self.st.manager.as_deref() == Some(*name)
                    && !self.st.file.params.iter().any(|p| p.name == *name)
            {
                return Err(unavailable(name));
            }
        }
        // A loop may read the host details of the play. Pass the original
        // snapshot even when the call uses a different session.
        if let Some(name) = &self.st.facts
            && names.contains(name.as_str())
        {
            inputs.insert(name.clone(), ("HostFacts".into(), false));
        }
        // A parameter that the caller leaves out is left out here too.
        let mut defaults = BTreeMap::new();
        for p in &self.st.file.params {
            if names.contains(p.name.as_str()) {
                inputs.insert(p.name.clone(), (p.ty.clone(), p.secret));
                if self.can_miss(&p.name)
                    && let Some(default) = &p.default
                {
                    defaults.insert(p.name.clone(), default.clone());
                }
            }
        }
        // Those of a role that the file takes over have no declaration here.
        for take in &self.st.takes {
            if self.can_miss(&take.ident)
                && let Some(default) = &take.default
            {
                let known = defaults.entry(take.ident.clone());
                known.or_insert_with(|| default.clone());
            }
        }
        let mut variables = BTreeMap::new();
        for b in self.st.scopes.iter().flat_map(|scope| scope.values()) {
            // The output of a module is a field of its result, and only a
            // name can be a parameter.
            if let Some((result, _)) = b.ident.split_once('.')
                && names.contains(result)
            {
                return Err(unavailable(result));
            }
            if !names.contains(b.ident.as_str()) || inputs.contains_key(&b.ident) {
                continue;
            }
            if b.secret
                || b.on_request
                || !matches!(b.absent, Absent::Never)
                || matches!(b.ty, Ty::Result(_))
            {
                return Err(unavailable(&b.ident));
            }
            variables.insert(b.ident.clone(), b.ty.clone());
        }
        // Every other name of the scenario stays outside of the operation.
        let mut own = BTreeSet::new();
        bound(&file, &file.tokens, &mut own);
        let file = &self.st.file;
        for name in &names {
            let known = inputs.contains_key(*name)
                || variables.contains_key(*name)
                || own.contains(name)
                || self.st.loops.contains(*name)
                || file.imports.iter().any(|(_, alias)| alias == name)
                || file.sessions.iter().any(|(session, _)| session == name)
                || file.templates.iter().any(|t| t.name == *name);
            if !known && self.st.used.contains(*name) {
                return Err(unavailable(name));
            }
        }
        for (name, ty) in variables {
            let param_type = self.type_text(&ty, &name).map_err(|_| unavailable(&name))?;
            inputs.insert(name, (param_type, false));
        }
        Ok(inputs
            .into_iter()
            .map(|(name, (ty, secret))| Param {
                default: defaults.get(&name).cloned(),
                name,
                ty,
                secret,
                doc: Vec::new(),
            })
            .collect())
    }

    /// Keep tags, the session, failure tolerance and notification on the
    /// caller. The operation must see every failed item to judge the task.
    pub(crate) fn loop_call(
        &mut self,
        body: Vec<Item>,
        mut call: Step,
        line: usize,
    ) -> Result<Vec<Item>, Reason> {
        let params = self.task_inputs(&body)?;
        let name = self.free_ident("runItems");
        self.st
            .names
            .insert(name.clone(), (self.input.path.to_string(), line));
        call.head.clone_from(&name);
        for (secret, key) in [(true, "using"), (false, "args")] {
            let entries: Vec<_> = params
                .iter()
                .filter(|p| p.secret == secret)
                .map(|p| {
                    let source = if self.st.facts.as_ref() == Some(&p.name) {
                        format!("{}.output", p.name)
                    } else if self.can_miss(&p.name) {
                        format!("args.{}", p.name)
                    } else {
                        p.name.clone()
                    };
                    Prop::expr(&p.name, source)
                })
                .collect();
            if !entries.is_empty() {
                call.props.insert(
                    0,
                    Prop {
                        key: key.into(),
                        value: Value::Block(entries),
                    },
                );
            }
        }
        self.st
            .file
            .operations
            .push(Operation { name, params, body });
        Ok(vec![Item::Step(call)])
    }
}
