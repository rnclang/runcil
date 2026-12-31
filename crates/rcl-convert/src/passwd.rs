//! One NSS lookup and the home field of its result.

use crate::args::{Arg, Args};
use crate::jinja::{self, Expr, Piece};
use crate::modules::Op;
use crate::play::{Binding, Found, Play, Reason};
use crate::source::{self, Step};
use crate::typed::{Kind, Ty, Typed, level};

// A dotted key cannot collide with a variable. The scope rules for a
// registered result also apply when a block or a handler flush ends.
const FACT: &str = "ansible_facts.getent_passwd";

fn entry(e: &Expr) -> bool {
    match e {
        Expr::Name(n) => n == "ansible_getent_passwd",
        Expr::Attr(base, n) if matches!(base.as_ref(), Expr::Name(a) if a == "ansible_facts") => {
            n == "getent_passwd"
        }
        _ => false,
    }
}

/// The key of an expression that reads the home directory of an account.
/// String subscripts in the input are attributes in the syntax tree.
pub(crate) fn home(e: &Expr) -> Option<Expr> {
    let Expr::Index(row, field) = e else {
        return None;
    };
    if !matches!(field.as_ref(), Expr::Int(4)) {
        return None;
    }
    match row.as_ref() {
        Expr::Index(base, k) if entry(base) && matches!(k.as_ref(), Expr::Name(_)) => {
            Some(k.as_ref().clone())
        }
        Expr::Attr(base, k) if entry(base) => Some(Expr::Str(k.clone())),
        _ => None,
    }
}

/// A play or role can declare a variable for the home before it reads the
/// account. Evaluate it at the task that uses the variable.
pub(crate) fn deferred(arg: &Arg) -> bool {
    let Some(text) = arg.raw().filter(|s| s.contains("getent_passwd")) else {
        return false;
    };
    matches!(jinja::pieces(text).as_deref(), Ok([Piece::Insert(e)]) if home(e).is_some())
}

impl Play<'_> {
    /// Read the field of the last successful lookup. Recompute the key here
    /// so a different variable binding cannot use the old account.
    pub(crate) fn passwd_home(&mut self, e: &Expr, line: usize) -> Result<Option<Typed>, Reason> {
        let Some(k) = home(e) else { return Ok(None) };
        if self.lookup("ansible_facts").is_some() || self.lookup("ansible_getent_passwd").is_some()
        {
            return Err("a variable shadows the getent passwd fact".into());
        }
        let Some(Found::Bound(query)) = self.lookup(FACT) else {
            return Err("the home directory needs an earlier getent passwd task".into());
        };
        let key = self.expr(&k, Some(&Ty::Str), line)?;
        if key.secret || self.st.passwd_keys.get(&query.ident) != Some(&key.code) {
            return Err(
                "the home directory needs the same key as the preceding getent passwd task".into(),
            );
        }
        let result = query.ident;
        Ok(Some(Typed::new(
            format!(r#"split({result}.text, ":")[5]"#),
            Ty::Str,
            level::ATOM,
        )))
    }

    pub(crate) fn passwd_query(&mut self, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
        let why = "getent needs database passwd and one key";
        if args.get(&["database"]).as_ref().and_then(Arg::literal_text) != Some("passwd") {
            return Err(why.into());
        }
        let input = args.get(&["key"]).ok_or(why)?;
        if !matches!(
            input.scalar(),
            Some(crate::value::Scalar::Str(_) | crate::value::Scalar::Template(_))
        ) {
            return Err(why.into());
        }
        if input.literal_text().is_none() {
            let pieces = jinja::pieces(input.raw().ok_or(why)?).map_err(|_| why)?;
            if !matches!(pieces.as_slice(), [Piece::Insert(Expr::Name(_))]) {
                return Err(why.into());
            }
        }
        let key = self.text_of(&input, line)?;
        if key.secret {
            return Err("getent needs a public account name".into());
        }
        let key = key.code;
        let result = self.free_ident("accountEntry");
        let mut read = Step::new("exec.read", Some(format!(r#"["getent", "passwd", {key}]"#)));
        read.alias = Some(result.clone());
        let name = reject(
            "Expected an account name for getent passwd",
            format!(r"not regex.matches({key}, '^[A-Za-z_][A-Za-z0-9._-]*[$]?$')"),
        );
        let fields = format!(r#"split({result}.text, ":")"#);
        let invalid = reject(
            "Expected one passwd entry for the requested account",
            format!(
                r#"regex.matches({result}.text, '[\r\n]') or len({fields}) != 7 or {fields}[0] != {key} or not startsWith({fields}[5], "/")"#
            ),
        );
        self.st.passwd_keys.insert(result.clone(), key);
        self.bind(
            FACT,
            Binding {
                fact: true,
                ..Binding::new(result, Ty::Result(Kind::Process))
            },
        );
        Ok(vec![
            name,
            Op {
                looks: true,
                ..Op::host(read)
            },
            invalid,
        ])
    }
}

fn reject(message: &str, condition: String) -> Op {
    Op {
        when: Some(Typed::new(condition, Ty::Bool, level::OR)),
        ..Op::plain(Step::new("fail", Some(source::string(message))))
    }
}
