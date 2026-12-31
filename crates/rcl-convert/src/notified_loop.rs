//! A changed iteration cannot notify until the entire task has succeeded.
//! Run the loop inside a closed operation and notify on its invocation.

use std::collections::{BTreeMap, BTreeSet};

use rcl_syntax::{Kind, Lexed, StrPart, Token};

use crate::play::{Play, Reason};
use crate::source::{Item, Operation, Param, Prop, Step, Value};
use crate::typed::{Absent, Ty};

/// Collect possible reads, including insertions in text but excluding plain
/// text, field selections and property keys. All generated bindings have
/// unique names. Only names visible in the caller can become parameters.
fn reads<'a>(file: &'a Lexed, tokens: &[Token], out: &mut BTreeSet<&'a str>) {
    for (i, token) in tokens.iter().enumerate() {
        let literal = match &token.kind {
            Kind::Ident => {
                let previous = i.checked_sub(1).map(|p| &tokens[p].kind);
                let key = matches!(
                    previous,
                    Some(Kind::Indent | Kind::Dedent | Kind::Newline | Kind::LBrace | Kind::Comma)
                ) && matches!(tokens.get(i + 1).map(|t| &t.kind), Some(Kind::Colon));
                if !key && previous != Some(&Kind::Dot) {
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
        for p in &self.st.file.params {
            if names.contains(p.name.as_str()) {
                inputs.insert(p.name.clone(), (p.ty.clone(), p.secret));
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
        for (name, ty) in variables {
            let param_type = self.type_text(&ty, &name).map_err(|_| unavailable(&name))?;
            inputs.insert(name, (param_type, false));
        }
        Ok(inputs
            .into_iter()
            .map(|(name, (ty, secret))| Param {
                name,
                ty,
                secret,
                doc: Vec::new(),
                default: None,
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
