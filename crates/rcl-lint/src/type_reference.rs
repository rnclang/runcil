//! `RCL7018`: a name that a person can take for a reference to a type
//! (language.md, sections 4.4 and 40.7).

use std::collections::HashSet;

use rcl_diag::Code;
use rcl_syntax::ast::{ArgValue, Body, Decl, Expr, Fields, Ident, Key, ParamEntry};

use crate::Finding;
use crate::tree::Tree;
use crate::visit::{Part, Place, each, elements, roots};

/// A name alone after a key and a key that is an identifier have one
/// reading, whatever types the file declares. The rule points at them when
/// a type has the same name.
pub(crate) fn misleading_type_reference(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    let mut types = HashSet::new();
    let mut params = HashSet::new();
    for decl in &tree.file.declarations {
        match decl {
            Decl::Record(record) => {
                types.insert(record.name.name.as_str());
            }
            Decl::Params(block) => params.extend(block.entries.iter().filter_map(|e| match e {
                ParamEntry::Named(param) => Some(param.span.start),
                ParamEntry::Embed(..) => None,
            })),
            _ => {}
        }
    }
    if types.is_empty() {
        return;
    }
    roots(tree, &mut |part, place| {
        // The rule is about bindings, properties and outputs, not about
        // the default of a parameter or a declaration without an owner.
        if place.owner.is_none_or(|owner| params.contains(&owner)) {
            return;
        }
        let mut names = Names {
            tree,
            types: &types,
            place,
            out,
        };
        match part {
            Part::Block(block) => names.first_key(block, b':'),
            Part::Expr(root) => {
                names.after_key(root);
                each(root, &mut |part| {
                    if let Part::Expr(expr) = part {
                        names.inside(expr);
                    }
                });
            }
            Part::Name(_) => {}
        }
    });
}

/// The names of one value.
struct Names<'t, 'a> {
    tree: &'t Tree<'a>,
    types: &'t HashSet<&'a str>,
    place: &'t Place,
    out: &'t mut Vec<Finding>,
}

impl Names<'_, '_> {
    /// The keys in `expr` itself. The caller visits its parts.
    fn inside(&mut self, expr: &Expr) {
        for element in elements(expr).iter().flat_map(|block| block.values()) {
            if let Expr::Fields(block) = element {
                self.first_key(block, b'-');
            }
        }
        match expr {
            Expr::Fields(block) | Expr::Record(block) => self.values(block),
            Expr::Construct(construct) => match &construct.body {
                Body::Braces(block) | Body::Fields(block) => self.values(block),
                Body::Elements(_) => {}
            },
            Expr::Collect(collect) if !collect.comprehension => match collect.item.as_deref() {
                Some(ArgValue::Expr(item)) => self.after_key(item),
                Some(ArgValue::Fields(block)) => {
                    self.first_key(block, b':');
                    self.values(block);
                }
                None => {}
            },
            _ => {}
        }
    }

    fn values(&mut self, block: &Fields) {
        for field in &block.fields {
            self.after_key(&field.value);
        }
    }

    /// A value: one name directly after a key, or fields on the line of
    /// the key.
    fn after_key(&mut self, value: &Expr) {
        match value {
            Expr::Name(id) if self.before(id) == Some(b':') => self.report(
                id,
                format!(
                    "'{0}' refers to a value, not a type. \
                     Use '{0} {{}}' to construct a typed record.",
                    id.name
                ),
            ),
            Expr::Fields(block) => self.first_key(block, b':'),
            _ => {}
        }
    }

    /// The first key of `block`, if it is an identifier directly after
    /// `mark` on its line and not a part of a dotted key.
    fn first_key(&mut self, block: &Fields, mark: u8) {
        let Some(Key::Name(id)) = block.fields.first().map(|field| &field.key) else {
            return;
        };
        let rest = &self.tree.source.text()[id.span.end as usize..];
        if self.before(id) == Some(mark) && rest.trim_start_matches([' ', '\t']).starts_with(':') {
            self.report(
                id,
                format!(
                    "'{}' is a field name here, not a type. \
                     Quote the field name to make the intent explicit.",
                    id.name
                ),
            );
        }
    }

    /// The last character on the line before `id`, without spaces.
    fn before(&self, id: &Ident) -> Option<u8> {
        self.tree.source.text().as_bytes()[..id.span.start as usize]
            .iter()
            .rfind(|b| !matches!(b, b' ' | b'\t'))
            .copied()
    }

    fn report(&mut self, id: &Ident, message: String) {
        if self.types.contains(id.name.as_str()) {
            self.out.push(self.tree.finding(
                Code::MisleadingTypeReference,
                id.span.start,
                message,
                self.place.owner,
                self.place.property.as_deref(),
            ));
        }
    }
}
