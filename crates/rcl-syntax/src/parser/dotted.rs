//! Dotted keys are syntax for adjacent entries of one nested block.
//! Keep the real key spans so the checker can point to individual parts.

use std::collections::HashMap;

use super::{
    ArgValue, Code, Expr, Field, Fields, Ident, Key, Kind, Parser, Place, Property, R, Span,
};

/// Both ordinary arguments and fields can begin with a dotted name.
pub(crate) trait Entry {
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
    pub(super) fn key_value(&mut self, dots: bool, place: Place, after: &str) -> R<Expr> {
        let depth = self.depth;
        let result = self.key_value_inner(dots, place, after);
        self.depth = depth;
        result
    }

    fn key_value_inner(&mut self, dots: bool, place: Place, after: &str) -> R<Expr> {
        let path = if dots {
            self.dotted_path()?
        } else {
            Vec::new()
        };
        self.expect(Kind::Colon, after)?;
        let value = self.value_expr(place)?;
        if place == Place::Line && self.peek().kind == Kind::Colon {
            self.report(
                Code::UnexpectedToken,
                self.position_of(self.peek()),
                "a line holds one level of fields. Use a dotted key in the enclosing block or indent the nested fields. A typed record on a line has braces",
            );
            return Err(super::Stop);
        }
        Ok(nest(path, value))
    }

    /// The parts of a dotted key after its first name. Each dot counts
    /// toward the bound of nesting; the caller restores the depth.
    pub(super) fn dotted_path(&mut self) -> R<Vec<Ident>> {
        let mut path = Vec::new();
        while self.peek().kind == Kind::Dot {
            self.enter()?;
            self.bump();
            path.push(self.expect_ident("a key after the dot")?);
        }
        Ok(path)
    }

    /// Group prefixes from the outside in, and report keys of one block
    /// that are not kept together.
    pub(super) fn group_keys<T: Entry>(&mut self, entries: &mut Vec<T>) {
        let mut errors = Vec::new();
        merge_keys(entries, &mut errors);
        for (span, message) in errors {
            self.report(Code::Repeated, self.position(span.start, false), message);
        }
    }
}

/// Groups dotted keys with the same first part that stand next to each
/// other, from the outside in. A key that another entry separates from the
/// earlier ones, or a key that is also written whole, goes to `errors`.
/// Equal leaves stay separate for the duplicate check, which depends on
/// the block's expected type.
pub(crate) fn merge_keys<T: Entry>(entries: &mut Vec<T>, errors: &mut Vec<(Span, String)>) {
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
                    errors.push((
                        key.span,
                        format!("keep the fields of {:?} together under one key", key.name),
                    ));
                }
            }
            seen.insert(key.name.clone(), (dotted, index));
        }
        grouped.push(entry);
    }
    for entry in &mut grouped {
        if let Some(block) = entry.nested() {
            merge_keys(&mut block.fields, errors);
        }
    }
    *entries = grouped;
}

/// Wraps `value` in one dotted block for each name of `path`, from the
/// inside out.
pub(super) fn nest(path: Vec<Ident>, mut value: Expr) -> Expr {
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
    value
}
