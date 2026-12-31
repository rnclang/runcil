//! Pair each child in a list with the record it came from. A lookup
//! removes the list from its copy of the parent. The filter keeps it.

use crate::args::Arg;
use crate::jinja::{Args, Expr};
use crate::play::{Binding, Found, Play, Reason};
use crate::typed::{Field, Given, Ty, Typed, level};
use crate::value::{Scalar, is_name};

impl Play<'_> {
    pub(crate) fn lookup_pairs(&mut self, input: &Arg, line: usize) -> Result<Typed, Reason> {
        let Arg::List(values) = input else {
            return Err("with_subelements needs a list of arguments".into());
        };
        let [source, field, rest @ ..] = values.as_slice() else {
            return Err("with_subelements needs a list and a field name".into());
        };
        let Some(Scalar::Str(name)) = field.scalar() else {
            return Err("with_subelements needs a literal field name".into());
        };
        let skip = match rest {
            [] => false,
            [Arg::Map(flags)] if flags.is_empty() => false,
            [Arg::Map(flags)]
                if let [(k, v)] = flags.as_slice()
                    && k.string
                    && k.text == "skip_missing"
                    && let Some(Scalar::Bool(skip)) = v.scalar() =>
            {
                *skip
            }
            _ => {
                return Err("only a Boolean skip_missing is converted for with_subelements".into());
            }
        };
        let parents = self.arg(source, None, line)?.present()?;
        self.pairs(parents, name, skip, true)
    }

    pub(crate) fn filter_pairs(
        &mut self,
        source: &Expr,
        args: &Args,
        line: usize,
    ) -> Result<Typed, Reason> {
        let [Expr::Str(name), rest @ ..] = args.list.as_slice() else {
            return Err("subelements needs a literal field name".into());
        };
        let skip = match (rest, args.named.as_slice()) {
            ([], []) => false,
            ([Expr::Bool(skip)], []) => *skip,
            ([], [(k, Expr::Bool(skip))]) if k == "skip_missing" => *skip,
            _ => return Err("only a Boolean skip_missing is converted for subelements".into()),
        };
        let parents = self.expr(source, None, line)?.present()?;
        self.pairs(parents, name, skip, false)
    }

    fn pairs(
        &mut self,
        parents: Typed,
        name: &str,
        skip: bool,
        lookup: bool,
    ) -> Result<Typed, Reason> {
        if !is_name(name) {
            return Err("subelements needs one direct field name".into());
        }
        let Ty::List(element) = &parents.ty else {
            return Err("subelements needs a list of records".into());
        };
        let Ty::Record(fields) = element.as_ref() else {
            return Err("subelements needs records with a list field".into());
        };
        let field = fields
            .iter()
            .find(|f| f.name == name)
            .ok_or_else(|| format!("subelements cannot find a list field named {name}"))?;
        if field.optional && !skip {
            return Err(format!(
                "subelements needs {name} on every record without skip_missing"
            ));
        }
        let child_type = match &field.ty {
            Ty::List(child) => child.as_ref().clone(),
            Ty::Empty => Ty::Str,
            _ => return Err(format!("subelements needs a list in {name}")),
        };

        // Reserve both names while choosing the name of the loop variable.
        let row = self.free_ident("row");
        let child = self.free_ident("child");
        let parent = parents.given.element();
        if !parent.others.is_empty() {
            return Err("subelements needs parent records with string keys".into());
        }
        let children = parent.field(name).element();
        let (record, parent_type, given) = if lookup {
            if fields.iter().any(|f| f.name == "skipped") {
                return Err(
                    "with_subelements over records with a skipped flag is not converted".into(),
                );
            }
            let kept: Vec<_> = fields.iter().filter(|f| f.name != name).cloned().collect();
            if kept.is_empty() || kept.iter().any(|f| f.optional || !is_name(&f.name)) {
                return Err("with_subelements needs a parent with required named fields besides the child list".into());
            }
            let entries = kept
                .iter()
                .map(|f| format!("{0}: {row}.{0}", f.name))
                .collect::<Vec<_>>();
            let given = parent.without_field(name);
            (
                format!("{{{}}}", entries.join(", ")),
                Ty::Record(kept),
                given,
            )
        } else {
            (row.clone(), *element.clone(), parent)
        };

        let list = if field.optional {
            format!("({row}.{name} ?? [])")
        } else {
            format!("{row}.{name}")
        };
        let source = parents.at(level::ATOM);
        let code = format!(
            "flatten([[{{parent: {record}, child: {child}}} for {child} in {list}] for {row} in {source}])"
        );
        let ty = Ty::Record(vec![
            Field {
                name: "parent".into(),
                ty: parent_type,
                optional: false,
            },
            Field {
                name: "child".into(),
                ty: child_type,
                optional: false,
            },
        ]);
        let info = Given::record(vec![("parent".into(), given), ("child".into(), children)]);
        Ok(Typed {
            secret: parents.secret,
            given: Given::list([&info]),
            ..Typed::new(code, Ty::List(Box::new(ty)), level::ATOM)
        })
    }

    /// The pair has two different types. Translate an index at the read
    /// site, keeping the names in the generated record private.
    pub(crate) fn pair_member(&self, base: &Expr, index: &Expr) -> Option<Result<Typed, Reason>> {
        let Expr::Name(name) = base else { return None };
        if self
            .st
            .item
            .as_ref()
            .is_none_or(|(n, b)| n != name || !b.pair)
        {
            return None;
        }
        let Some(Found::Bound(Binding {
            pair: true,
            ty: Ty::Record(fields),
            ident,
            given,
            secret,
            ..
        })) = self.lookup(name)
        else {
            return None;
        };
        let [parent, child] = fields.as_slice() else {
            return None;
        };
        let field = match index {
            Expr::Int(0 | -2) => parent,
            Expr::Int(1 | -1) => child,
            Expr::Neg(n) if **n == Expr::Int(2) => parent,
            Expr::Neg(n) if **n == Expr::Int(1) => child,
            _ => return Some(Err("read a subelements pair at index 0 or 1".into())),
        };
        Some(Ok(Typed {
            secret,
            given: given.field(&field.name),
            ..Typed::new(
                format!("{ident}.{}", field.name),
                field.ty.clone(),
                level::ATOM,
            )
        }))
    }
}
