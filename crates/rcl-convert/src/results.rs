//! What a registered name says about a loop and about a failure that the task
//! ignores. There Ansible and Runcil give `failed`, `changed` and `skipped`
//! other values.

use crate::args::Arg;
use crate::jinja::{self, Expr, Op};
use crate::play::{Play, Reason};
use crate::typed::{self, Typed, level};
use crate::value::Scalar;
use crate::yaml::Node;

/// The task that registered a name.
#[derive(Debug, Clone)]
pub(crate) struct Registered {
    looped: bool,
    /// A failure is tolerated.
    tolerated: bool,
    /// What `changed` is after a failure.
    failure: Changed,
}

/// `changed` of a task that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Changed {
    /// False, as in Runcil.
    No,
    /// True if the program ran, whatever its status.
    Ran,
    /// The value of `changed_when`, which Runcil does not evaluate then.
    Asked,
}

impl Registered {
    /// The task `node` with a step of this kind.
    pub fn of(node: &Node, kind: typed::Kind, looped: bool, tolerated: bool) -> Registered {
        let process = kind == typed::Kind::Process;
        let own = node.get("changed_when").map(Arg::of);
        let failure = match own.as_ref().map(Arg::scalar) {
            None if process => Changed::Ran,
            Some(Some(Scalar::Bool(true))) if process => Changed::Ran,
            None | Some(Some(Scalar::Bool(false))) => Changed::No,
            Some(_) => Changed::Asked,
        };
        Registered {
            looped,
            tolerated,
            failure,
        }
    }
}

/// Whether the condition of `until` is false for every module that failed.
/// `register` names the result, and `status` is the status that a request
/// expects.
pub(crate) fn implies_success(condition: &Arg, register: &str, status: Option<&str>) -> bool {
    match condition {
        // A list joins its conditions with `and`.
        Arg::List(items) => items.iter().any(|i| implies_success(i, register, status)),
        a => a
            .literal_text()
            .and_then(|text| jinja::parse(text).ok())
            .is_some_and(|e| succeeded(&e, register, status)),
    }
}

/// Whether `e` is true only for a module that succeeded.
fn succeeded(e: &Expr, register: &str, status: Option<&str>) -> bool {
    let result = |e: &Expr| matches!(e, Expr::Name(n) if n == register);
    let field = |e: &Expr, name: &str| matches!(e, Expr::Attr(r, f) if f == name && result(r));
    let equal = |a: &Expr, b: &Expr| match b {
        Expr::Int(0) if field(a, "rc") => true,
        Expr::Int(n) if field(a, "status") => status == Some(n.to_string().as_str()),
        Expr::Bool(false) => field(a, "failed"),
        _ => false,
    };
    match e {
        Expr::And(a, b) => succeeded(a, register, status) || succeeded(b, register, status),
        Expr::Or(a, b) => succeeded(a, register, status) && succeeded(b, register, status),
        Expr::Op(Op::Eq, a, b) => equal(a, b) || equal(b, a),
        Expr::Test(r, name, _) => {
            matches!(name.as_str(), "succeeded" | "success" | "successful") && result(r)
        }
        Expr::Not(e) => {
            field(e, "failed")
                || matches!(&**e, Expr::Test(r, name, _)
                    if matches!(name.as_str(), "failed" | "failure") && result(r))
        }
        _ => false,
    }
}

impl Play<'_> {
    /// The field `name` of the result `r` where it is not the field of Runcil
    /// with that name.
    pub(crate) fn registered(&mut self, r: &Typed, name: &str) -> Result<Option<Typed>, Reason> {
        if name == "changed" && r.code == "result" && self.st.result_changed.is_some() {
            return Ok(self.st.result_changed.clone());
        }
        let Some(task) = self.st.registered.get(&r.code).cloned() else {
            return Ok(None);
        };
        let code = &r.code;
        Ok(match name {
            // A loop fails with one of its items, also with ignore_errors.
            "failed" if task.looped && task.tolerated => Some(self.some_iteration(code, "failed")),
            // Ansible skips a loop without items.
            "skipped" if task.looped => Some(Typed::test(
                format!("{code}.skipped or len({code}.iterations) == 0"),
                level::OR,
                format!("not {code}.skipped and len({code}.iterations) > 0"),
                level::AND,
            )),
            "changed" if task.tolerated => match task.failure {
                Changed::No => None,
                Changed::Ran if task.looped => {
                    Some(self.some_iteration(code, "exitCode has value"))
                }
                Changed::Ran => Some(Typed::test(
                    format!("{code}.exitCode has value"),
                    level::TEST,
                    format!("not {code}.exitCode has value"),
                    level::NOT,
                )),
                Changed::Asked => {
                    return Err("changed of a task with ignore_errors and changed_when is not converted: Ansible evaluates changed_when after a failure too".into());
                }
            },
            _ => None,
        })
    }

    /// Whether the test holds for an iteration of the result `code`.
    fn some_iteration(&mut self, code: &str, test: &str) -> Typed {
        let i = match &self.st.iteration {
            Some(name) => name.clone(),
            None => self.free_ident("i"),
        };
        self.st.iteration = Some(i.clone());
        let count = format!("len([{i} for {i} in {code}.iterations when {i}.{test}])");
        Typed::test(
            format!("{count} > 0"),
            level::TEST,
            format!("{count} == 0"),
            level::TEST,
        )
    }
}
