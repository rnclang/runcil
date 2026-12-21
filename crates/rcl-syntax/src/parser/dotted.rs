//! Dotted keys are syntax for adjacent entries of one nested block.
//! Keep the real key spans so the checker can point to individual parts.

use std::collections::HashMap;

use super::{ArgValue, Code, Expr, Field, Fields, Ident, Key, Kind, Parser, Property, R, Span};

/// Both ordinary arguments and fields can begin with a dotted name.
pub(super) trait Entry {
    fn name(&self) -> Option<&Ident>;
    fn nested(&mut self) -> Option<&mut Fields>;
    fn extend(&mut self, end: Span);
}

impl Entry for Field {
    fn name(&self) -> Option<&Ident> {
        match &self.key {
            Key::Name(id) => Some(id),
            _ => None,
        }
    }

    fn nested(&mut self) -> Option<&mut Fields> {
        match &mut self.value {
            Expr::Fields(block) if block.dotted => Some(block),
            _ => None,
        }
    }

    fn extend(&mut self, end: Span) {
        self.span = self.span.to(end);
    }
}

impl Entry for crate::ast::GroupPart {
    fn name(&self) -> Option<&Ident> {
        match self {
            Self::Property(prop) => prop.name(),
            _ => None,
        }
    }

    fn nested(&mut self) -> Option<&mut Fields> {
        match self {
            Self::Property(prop) => prop.nested(),
            _ => None,
        }
    }

    fn extend(&mut self, _: Span) {}
}

impl Entry for Property {
    fn name(&self) -> Option<&Ident> {
        match self {
            Property::Arg { name, .. } | Property::Fields { name, .. } => Some(name),
            _ => None,
        }
    }

    fn nested(&mut self) -> Option<&mut Fields> {
        match self {
            Property::Fields { fields: block, .. }
            | Property::Arg {
                value: ArgValue::Fields(block),
                ..
            } if block.dotted => Some(block),
            _ => None,
        }
    }

    // A property's span is computed from its value.
    fn extend(&mut self, _: Span) {}
}

impl Parser<'_> {
    /// Consume the suffix after the first key. Each dot counts toward the
    /// same nesting bound as a block written out in full.
    pub(super) fn key_value(&mut self, dots: bool, block: bool, after: &str) -> R<Expr> {
        let depth = self.depth;
        let result = self.key_value_inner(dots, block, after);
        self.depth = depth;
        result
    }

    fn key_value_inner(&mut self, dots: bool, block: bool, after: &str) -> R<Expr> {
        let mut path = Vec::new();
        while dots && self.peek().kind == Kind::Dot {
            self.enter()?;
            self.bump();
            path.push(self.expect_ident("a key after the dot")?);
        }
        self.expect(Kind::Colon, after)?;
        let mut value = self.value_expr(block)?;
        if !block && self.peek().kind == Kind::Colon {
            self.report(
                Code::UnexpectedToken,
                self.position_of(self.peek()),
                "a line holds one level of fields. Use a dotted key in the enclosing block or indent the nested fields",
            );
            return Err(super::Stop);
        }
        for name in path.into_iter().rev() {
            let span = name.span.to(value.span());
            value = Expr::Fields(Box::new(Fields {
                forward: None,
                line: !value.ends_line(),
                dotted: true,
                fields: vec![Field {
                    key: Key::Name(name),
                    value,
                    span,
                }],
                span,
            }));
        }
        Ok(value)
    }

    /// Group prefixes from the outside in. Equal leaves stay separate for
    /// the duplicate check, which depends on the block's expected type.
    pub(super) fn group_keys<T: Entry>(&mut self, entries: &mut Vec<T>) {
        if !entries.iter_mut().any(|e| e.nested().is_some()) {
            return;
        }
        let mut seen: HashMap<String, (bool, usize)> = HashMap::new();
        let mut grouped: Vec<T> = Vec::with_capacity(entries.len());
        for mut entry in entries.drain(..) {
            let dotted = entry.nested().is_some();
            if let Some(key) = entry.name() {
                let index = grouped.len();
                if let Some(&(was_dotted, previous)) = seen.get(&key.name) {
                    if dotted && was_dotted && previous + 1 == index {
                        let head = &mut grouped[previous];
                        let before = head.nested().expect("dotted prefix");
                        let more = entry.nested().expect("dotted suffix");
                        before.fields.append(&mut more.fields);
                        before.span = before.span.to(more.span);
                        before.line &= more.line;
                        head.extend(more.span);
                        continue;
                    }
                    if was_dotted || dotted {
                        self.report(
                            Code::Repeated,
                            self.position(key.span.start, false),
                            format!("keep the fields of {:?} together under one key", key.name),
                        );
                    }
                }
                seen.insert(key.name.clone(), (dotted, index));
            }
            grouped.push(entry);
        }
        for entry in &mut grouped {
            if let Some(block) = entry.nested() {
                self.group_keys(&mut block.fields);
            }
        }
        *entries = grouped;
    }
}
