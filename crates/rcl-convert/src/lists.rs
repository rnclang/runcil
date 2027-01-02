//! The filters of Jinja2 and Ansible that work on the elements of a list.
//! They become list expressions, such as `[trim(x) for x in names]`.

use crate::jinja::{Args, Expr, Op};
use crate::play::{Play, Reason};
use crate::typed::{Absent, Field, Given, Ty, Typed, level};

/// The name of an element in the expressions for it. No playbook can have it.
pub(crate) const ELEMENT: &str = "the element";

/// The filters of this file.
pub(crate) const FILTERS: [&str; 10] = [
    "map",
    "select",
    "reject",
    "selectattr",
    "rejectattr",
    "flatten",
    "union",
    "intersect",
    "difference",
    "dict2items",
];

/// The operator that a test such as `equalto` stands for.
pub(crate) fn operator(test: &str) -> Option<Op> {
    Some(match test {
        "eq" | "equalto" | "==" => Op::Eq,
        "ne" | "!=" => Op::Ne,
        "lt" | "lessthan" | "<" => Op::Lt,
        "le" | "<=" => Op::Le,
        "gt" | "greaterthan" | ">" => Op::Gt,
        "ge" | ">=" => Op::Ge,
        "in" => Op::In,
        _ => return None,
    })
}

/// The field `path` of an element, such as `name` or `owner.name`.
fn field(path: &str) -> Expr {
    path.split('.').fold(Expr::Name(ELEMENT.into()), |e, name| {
        Expr::Attr(Box::new(e), name.to_owned())
    })
}

/// The first argument, which is the name of a filter, a test or a field, and
/// the other ones.
fn named(filter: &str, args: &[Expr]) -> Result<(String, Args), Reason> {
    match args.split_first() {
        Some((Expr::Str(name), rest)) => {
            let rest = Args {
                list: rest.to_vec(),
                ..Args::default()
            };
            Ok((name.clone(), rest))
        }
        _ => Err(format!(
            "the filter {filter} is converted only with a literal name"
        )),
    }
}

/// The argument that the converter gives to its own `dict2items`: whether the
/// order of the keys ignores the case.
pub(crate) const FOLDED: &str = "folded keys";

/// Only the converter can supply this hint. The space rules out a
/// keyword argument in Jinja.
pub(crate) const PRINT_VALUES: &str = "print values";

impl Play<'_> {
    pub(crate) fn list_filter(
        &mut self,
        e: &Expr,
        filter: &str,
        args: &Args,
        line: usize,
    ) -> Result<Typed, Reason> {
        if filter == "dict2items" {
            return self.items_of(e, args, line, false);
        }
        let texts = Ty::strings();
        let list = self.expr(e, Some(&texts), line)?.present()?;
        if list.ty == Ty::Empty && !matches!(filter, "union") {
            return Ok(list);
        }
        let Ty::List(element) = list.ty.clone() else {
            return Err(format!("the filter {filter} is converted only for a list"));
        };
        let x = Expr::Name(ELEMENT.into());
        match filter {
            "map" => {
                let (body, name) = self.each_element(&list, |p| p.mapped(&x, args, line))?;
                if body.code == name {
                    return Ok(list);
                }
                let code = format!("[{} for {name} in {}]", body.code, list.at(level::OR));
                Ok(Typed {
                    secret: list.secret || body.secret,
                    given: Given::list([&body.given]),
                    ..Typed::new(code, Ty::List(Box::new(body.ty)), level::ATOM)
                })
            }
            "select" | "reject" | "selectattr" | "rejectattr" => {
                if !args.named.is_empty() {
                    return Err(format!(
                        "the filter {filter} with named arguments is not converted"
                    ));
                }
                let (x, args) = if filter.ends_with("attr") {
                    let (path, args) = named(filter, &args.list)?;
                    (field(&path), args)
                } else {
                    (x, args.clone())
                };
                let (test, name) = self.each_element(&list, |p| {
                    if args.list.is_empty() {
                        return p.truth(&x, line);
                    }
                    let (test, args) = named(filter, &args.list)?;
                    p.is(&x, &test, &args, line)
                })?;
                let test = if filter.starts_with("reject") {
                    test.negated()
                } else {
                    test
                };
                let code = format!(
                    "[{name} for {name} in {} when {}]",
                    list.at(level::OR),
                    test.code
                );
                Ok(Typed {
                    secret: list.secret,
                    given: list.given.clone(),
                    ..Typed::new(code, list.ty, level::ATOM)
                })
            }
            "flatten" => {
                let levels = match (args.list.as_slice(), args.named.as_slice()) {
                    ([], []) => i64::MAX,
                    ([Expr::Int(n)], []) => *n,
                    ([], [(name, Expr::Int(n))]) if name == "levels" => *n,
                    _ => {
                        return Err(
                            "the filter flatten with these arguments is not converted".into()
                        );
                    }
                };
                let (mut code, mut ty) = (list.code.clone(), list.ty.clone());
                let mut given = list.given.clone();
                let mut left = levels;
                while let Ty::List(inner) = &ty
                    && matches!(**inner, Ty::List(_))
                    && left > 0
                {
                    code = format!("flatten({code})");
                    ty = (**inner).clone();
                    // The known texts follow the same list levels as the type.
                    given = given.element();
                    left -= 1;
                }
                // Ansible skips these strings even at depth zero. A depth
                // limit can leave inner lists whose contents it never visits.
                if ty == texts {
                    if left == levels {
                        code = list.at(level::OR);
                    }
                    let name = self.free_ident("x");
                    self.st.used.remove(&name);
                    code = format!(
                        r#"[{name} for {name} in {code} when {name} not in ["null", "None"]]"#
                    );
                } else if left == levels {
                    return Ok(list);
                }
                Ok(Typed {
                    given,
                    secret: list.secret,
                    ..Typed::new(code, ty, level::ATOM)
                })
            }
            _ => {
                let ([other], []) = (args.list.as_slice(), args.named.as_slice()) else {
                    return Err(format!("the filter {filter} needs one list"));
                };
                if !matches!(*element, Ty::Str | Ty::Int) {
                    return Err(format!(
                        "{filter} is converted only for lists of texts or integers"
                    ));
                }
                let other = self.expr(other, Some(&list.ty), line)?.present()?;
                if list.ty.same(&other.ty).is_none() {
                    return Err(format!("the lists of {filter} have different types"));
                }
                self.reads_text(&list.given, true)?;
                self.reads_text(&other.given, true)?;
                self.note(line, format!(
                    "{filter} keeps the order of the elements, and Ansible gives them in any order"
                ));
                let (a, b) = (list.at(level::OR), other.at(level::SUM));
                let name = self.free_ident("x");
                self.st.used.remove(&name);
                let code = match filter {
                    "union" => format!("unique(concat({}, {}))", list.code, other.code),
                    "intersect" => format!("unique([{name} for {name} in {a} when {name} in {b}])"),
                    _ => format!("unique([{name} for {name} in {a} when {name} not in {b}])"),
                };
                Ok(Typed {
                    secret: list.secret || other.secret,
                    ..Typed::new(code, list.ty, level::ATOM)
                })
            }
        }
    }

    /// The value of the filter `map` for the element `x`.
    fn mapped(&mut self, x: &Expr, args: &Args, line: usize) -> Result<Typed, Reason> {
        let mut path = None;
        let mut default = None;
        for (name, value) in &args.named {
            match (name.as_str(), value) {
                ("attribute", Expr::Str(s)) if args.list.is_empty() => path = Some(s),
                ("default", value) if args.list.is_empty() => default = Some(value.clone()),
                _ => return Err(format!("{name} of the filter map is not converted")),
            }
        }
        let value = match (path, default) {
            (Some(path), None) => self.expr(&field(path), None, line)?,
            (Some(path), Some(default)) => {
                let args = Args {
                    list: vec![default],
                    ..Args::default()
                };
                self.filter(&field(path), "default", &args, None, line)?
            }
            (None, _) => {
                let (filter, args) = named("map", &args.list)?;
                self.filter(x, &filter, &args, None, line)?
            }
        };
        let value = value.present()?;
        if matches!(value.ty, Ty::Empty) {
            return Err("the elements of the filter map have no type".into());
        }
        Ok(value)
    }

    /// Runs `f` where the name of an element of `list` is bound, and gives the
    /// name that it has in the scenario.
    fn each_element(
        &mut self,
        list: &Typed,
        f: impl FnOnce(&mut Self) -> Result<Typed, Reason>,
    ) -> Result<(Typed, String), Reason> {
        let Ty::List(ty) = &list.ty else {
            return Err("a value that is no list has no elements".into());
        };
        let element = ((**ty).clone(), list.given.element());
        self.with_local(ELEMENT, element, |p, own| Ok((f(p)?, own.to_owned())))
    }

    /// The order of a map can differ from the input order.
    pub(crate) fn note_key_order(&mut self, map: &Typed, line: usize) {
        self.note(line, format!("the entries of {} come in the order of their keys, and Ansible keeps the order of the input", map.code));
    }

    /// Known keys follow the input unless the loop asked for a sort.
    pub(crate) fn map_keys(&mut self, map: &Typed, folded: Option<bool>, line: usize) -> String {
        let Some(keys) = map.given.keys() else {
            self.note_key_order(map, line);
            return format!("keys({})", map.code);
        };
        let mut keys: Vec<_> = keys.collect();
        match folded {
            None => {}
            Some(true) => keys.sort_by_key(|key| key.to_lowercase()),
            Some(false) => keys.sort(),
        }
        let keys: Vec<_> = keys.into_iter().map(crate::source::string).collect();
        format!("[{}]", keys.join(", "))
    }

    /// The filter `dict2items` for a map.
    fn items_of_map(
        &mut self,
        map: &Typed,
        value: &Ty,
        folded: Option<bool>,
        line: usize,
    ) -> Result<Typed, Reason> {
        let other = value
            .entry_default()
            .ok_or("the value type of this mapping is not converted by dict2items")?;
        let keys = self.map_keys(map, folded, line);
        let x = self.iteration();
        let field = |name: &str, ty: Ty| Field {
            name: name.into(),
            ty,
            optional: false,
        };
        let item = Ty::Record(vec![field("key", Ty::Str), field("value", value.clone())]);
        Ok(Typed {
            secret: map.secret,
            given: map.given.entries(),
            ..Typed::new(
                format!(
                    "[{{key: {x}, value: {}[{x}] ?? {other}}} for {x} in {keys}]",
                    map.at(level::ATOM),
                ),
                Ty::List(Box::new(item)),
                level::ATOM,
            )
        })
    }

    /// The filter `dict2items`. A loop can guard its input with `is defined`.
    pub(crate) fn items_of(
        &mut self,
        e: &Expr,
        args: &Args,
        line: usize,
        guarded: bool,
    ) -> Result<Typed, Reason> {
        let (print_only, named) = match args.named.as_slice() {
            [(name, Expr::Bool(true)), rest @ ..] if name == PRINT_VALUES => (true, rest),
            named => (false, named),
        };
        let folded = match named {
            [] => None,
            [(name, Expr::Bool(folded))] if name == FOLDED => Some(*folded),
            _ => return Err("the filter dict2items with arguments is not converted".into()),
        };
        if !args.list.is_empty() {
            return Err("the filter dict2items with arguments is not converted".into());
        }
        let mut map = self.expr(e, None, line)?;
        // The loop reads the keys before the step can test its condition.
        if guarded && matches!(map.ty, Ty::Map(_)) && matches!(map.absent, Absent::Undefined(_)) {
            map.absent = Absent::Null("{}");
        }
        let mut map = map.present()?;
        if let Ty::Map(value) = &map.ty {
            return self.items_of_map(&map, value, folded, line);
        }
        let Ty::Record(fields) = &map.ty else {
            return Err(
                "dict2items is converted only for a mapping whose keys the input gives".into(),
            );
        };
        // A task variable can be a whole record literal. Bind it once in
        // the expression, even if several fields read the same variable.
        let literal = (matches!(e, Expr::Name(_)) && fields.len() > 1 && map.code.starts_with('{'))
            .then(|| std::mem::replace(&mut map.code, self.iteration()));
        let mut ty: Option<Ty> = None;
        let mut values = Vec::new();
        let print = print_only
            && fields
                .iter()
                .all(|field| matches!(field.ty, Ty::Str | Ty::Int | Ty::Bool))
            && fields.windows(2).any(|pair| pair[0].ty != pair[1].ty);
        // A list can unify records with different input orders into the
        // first record's type. A stable sort still needs that input order
        // when two keys compare equal, for example `a` and `A` in dictsort.
        let mut fields: Vec<&Field> = fields.iter().collect();
        let known = map
            .given
            .keys()
            .is_some_and(|keys| keys.eq(fields.iter().map(|f| f.name.as_str())));
        match folded {
            None if fields.len() > 1 && !known => {
                return Err("the input order of the record keys is unknown".into());
            }
            None => {}
            Some(true) => {
                fields.sort_by_key(|f| f.name.to_lowercase());
                if !known
                    && fields
                        .windows(2)
                        .any(|p| p[0].name.to_lowercase() == p[1].name.to_lowercase())
                {
                    return Err(
                        "dictsort needs the input order of keys that differ only in case".into(),
                    );
                }
            }
            Some(false) => fields.sort_by_key(|f| &f.name),
        }
        for f in fields {
            let mut value = self.record_field(&map, f)?.present()?;
            if print {
                value = Typed {
                    secret: value.secret,
                    ..Typed::joined(value.into_parts()?)
                };
            }
            let common = match &ty {
                None => Some(value.ty.clone()),
                Some(ty) => ty.common(&value.ty),
            };
            ty = Some(common.ok_or("the values of dict2items have different types")?);
            values.push((f.name.clone(), value));
        }
        let Some(ty) = ty else {
            return Err("dict2items of an empty mapping is not converted".into());
        };
        let ty = ty.closed();
        let hint = match e {
            Expr::Name(name) | Expr::Attr(_, name) => name.as_str(),
            _ => "value",
        };
        let given = values.iter().map(|(k, v)| (k.clone(), v.given.clone()));
        let given = Given::record(given.collect()).entries();
        let mut items = Vec::new();
        for (name, value) in values {
            let code = match ty.varies() {
                true => self.widened(&value, &ty, hint)?,
                false => value.code,
            };
            items.push(format!(
                "{{key: {}, value: {code}}}",
                crate::source::string(&name),
            ));
        }
        let field = |name: &str, ty: Ty| Field {
            name: name.into(),
            ty,
            optional: false,
        };
        let item = Ty::Record(vec![field("key", Ty::Str), field("value", ty)]);
        let items = format!("[{}]", items.join(", "));
        let code = match literal {
            Some(record) => format!("flatten([{items} for {} in [{record}]])", map.code),
            None => items,
        };
        Ok(Typed {
            secret: map.secret,
            absent: Absent::Never,
            given,
            ..Typed::new(code, Ty::List(Box::new(item)), level::ATOM)
        })
    }
}
