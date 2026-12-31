//! Single-directory discovery. Ansible walks in directory order. Sorting
//! the entries, even with the same set of paths, can reorder later tasks.

use crate::args::{Arg, Args};
use crate::jinja::{self, Expr};
use crate::modules::{self, Op};
use crate::play::{Binding, Found, Play, Reason};
use crate::source::{self, Prop, Step};
use crate::typed::{Absent, Kind, Ty, Typed, level};
use crate::value::Scalar;

// The path is never a find expression, even when supplied at run time.
// Only the starting directory can be a symlink. Missing directories have
// no matches. A failure during traversal must not expose a partial list.
const WALK: &str = r#"dir=$1
shift
case "$dir" in
    *//*|*/../*|*/./*|*/..|*/.|*,*) exit 2 ;;
    /*) ;;
    *) exit 2 ;;
esac
if [ ! -d "$dir" ]; then
    printf 'Skipping unavailable directory %s\n' "$dir" >&2
    exit 0
fi
exec find -H "$dir" "$@""#;

/// Patterns are values of -name. Restrict the glob language shared by
/// fnmatch and find, without making the result depend on the target locale.
fn patterns(input: Option<Arg>) -> Result<Vec<String>, Reason> {
    let Some(input) = input else {
        return Ok(Vec::new());
    };
    let items = match input {
        Arg::List(items) => items,
        a => vec![a],
    };
    items
        .iter()
        .map(|a| {
            if let Some(Scalar::Str(s)) = a.scalar()
                && !s.is_empty()
                && !s.contains(['?', '[', ']', '\\', ',', '/', '\0'])
            {
                return Ok(source::string(s));
            }
            Err("find needs literal basename patterns with only * as a wildcard".into())
        })
        .collect()
}

pub(crate) fn find(p: &mut Play<'_>, args: &mut Args, line: usize) -> Result<Vec<Op>, Reason> {
    modules::only_off(
        p,
        args,
        &["recurse", "follow", "use_regex", "get_checksum"],
        line,
    )?;
    if let Some(depth) = args.get(&["depth"])
        && depth.literal_text() != Some("1")
    {
        return Err("find needs depth 1 or no depth".into());
    }
    let kind = match args.get(&["file_type"]) {
        None => "f",
        Some(a) => match a.literal_text() {
            Some("file") => "f",
            Some("directory") => "d",
            _ => return Err("find needs file_type file or directory".into()),
        },
    };
    let root = args
        .get(&["paths", "path", "name"])
        .ok_or("find needs a directory")?;
    let root = match &root {
        Arg::List(values) => match values.as_slice() {
            [one] => one,
            _ => return Err("find needs one directory".into()),
        },
        _ => &root,
    };
    if root.literal_text().is_some_and(|s| {
        s.is_empty()
            || s.contains(',')
            || s.contains("//")
            || s.split('/').any(|part| matches!(part, "." | ".."))
    }) {
        return Err(
            "find needs one absolute directory without dot segments or repeated slashes".into(),
        );
    }
    let path = p.path(root, line)?;
    let mut argv = vec![
        source::string("/bin/sh"),
        source::string("-c"),
        source::string(WALK),
        source::string("discover"),
        path,
    ];
    argv.extend(["-mindepth", "1", "-maxdepth", "1", "-type", kind].map(source::string));
    if modules::opt_bool(p, args, &["hidden"], line)? != Some(true) {
        argv.extend(["!", "-name", ".*"].map(source::string));
    }
    let include = patterns(args.get(&["patterns", "pattern"]))?;
    if !include.is_empty() {
        argv.push(source::string("("));
        for (i, pattern) in include.into_iter().enumerate() {
            if i != 0 {
                argv.push(source::string("-o"));
            }
            argv.extend([source::string("-name"), pattern]);
        }
        argv.push(source::string(")"));
    }
    for exclude in patterns(args.get(&["excludes", "exclude"]))? {
        argv.extend([source::string("!"), source::string("-name"), exclude]);
    }
    argv.push(source::string("-print0"));
    let mut step = Step::new("exec.read", Some(format!("[{}]", argv.join(", "))));
    // A name can contain a newline. A replacement character could be a
    // decoding error. Never feed an altered path to a subsequent task.
    let nul = source::string("\0");
    step.prop(
        "output",
        format!(r#"[path for path in split(result.stdout, {nul}) when path != ""]"#),
    );
    let mut op = Op::host(step);
    op.policy.push(Prop::expr(
        "failedWhen",
        r#"result.exitCode != 0 or regex.matches(result.stdout ?? "", "�")"#,
    ));
    p.note(line, "find needs GNU find on the target and reads entries in directory order. A missing directory gives an empty list. A replacement character in the output stops the step. Where a later task takes a found path, Ansible replaces a variable of the environment such as $HOME in it, and the scenario uses the path as it is".into());
    Ok(vec![op])
}

fn field(e: &Expr) -> Option<(&str, &str)> {
    let (base, member) = match e {
        Expr::Attr(base, name) => (base, name),
        Expr::Index(base, index) => {
            let Expr::Str(name) = index.as_ref() else {
                return None;
            };
            (base, name)
        }
        _ => return None,
    };
    let Expr::Name(n) = base.as_ref() else {
        return None;
    };
    Some((n, member))
}

impl Play<'_> {
    fn discovered(&self, b: &Binding) -> Result<Typed, Reason> {
        if b.secret || self.st.protected.contains(&b.ident) || self.st.private.contains(&b.ident) {
            return Err("the paths of a protected find task are not converted".into());
        }
        if b.absent != Absent::Never || self.st.inside.contains(&b.ident) || b.on_request {
            return Err("reading paths needs a completed find task".into());
        }
        Ok(Typed::new(
            format!("{}.output", b.ident),
            Ty::strings(),
            level::ATOM,
        ))
    }

    /// Keep a list of strings private to a path projection or a task loop.
    /// A partial list of records could silently drop other fields.
    pub(crate) fn found_paths(&self, e: &Expr) -> Option<Result<Typed, Reason>> {
        let (name, "files") = field(e)? else {
            return None;
        };
        let Found::Bound(b) = self.lookup(name)? else {
            return None;
        };
        (b.ty == Ty::Result(Kind::Find)).then(|| self.discovered(&b))
    }

    /// The search or its loop variable when `e` reads one value from it. A
    /// template needs that value as a parameter, together with the filter
    /// that makes paths or a count of the entries.
    pub(crate) fn searched<'e>(&self, e: &'e Expr) -> Option<&'e str> {
        let (read, filtered) = match e {
            Expr::Filter(base, _, _) => (base.as_ref(), true),
            _ => (e, false),
        };
        let (name, member) = field(read)?;
        let Found::Bound(b) = self.lookup(name)? else {
            return None;
        };
        let one = match b.ty {
            Ty::Result(Kind::Find) => filtered == (member == "files"),
            Ty::FileMatch => !filtered,
            _ => false,
        };
        one.then_some(name)
    }

    pub(crate) fn found_filter(
        &self,
        e: &Expr,
        filter: &str,
        args: &jinja::Args,
    ) -> Option<Result<Typed, Reason>> {
        let paths = self.found_paths(e)?;
        match (filter, args.list.as_slice(), args.named.as_slice()) {
            ("map", [], [(k, Expr::Str(v))]) if k == "attribute" && v == "path" => Some(paths),
            ("length" | "count", [], []) => Some(paths.map(count)),
            _ => Some(Err(
                "read find files through a loop, map(attribute='path') or length".into(),
            )),
        }
    }

    pub(crate) fn found_member(&mut self, e: &Expr) -> Option<Result<Typed, Reason>> {
        let (name, member) = field(e)?;
        let Found::Bound(b) = self.lookup(name)? else {
            return None;
        };
        match b.ty {
            Ty::FileMatch if member == "path" => {
                Some(Ok(Typed::new(b.ident, Ty::Str, level::ATOM)))
            }
            Ty::Result(Kind::Find) if member == "matched" => Some(self.discovered(&b).map(count)),
            Ty::Result(Kind::Find) => Some(self.result_field(&self.bound(&b), Kind::Find, member)),
            _ => None,
        }
    }
}

fn count(paths: Typed) -> Typed {
    Typed::new(format!("len({})", paths.code), Ty::Int, level::ATOM)
}
