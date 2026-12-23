//! What a registered name says about a loop and about a failure that the task
//! ignores. There Ansible and Runcil give `failed`, `changed` and `skipped`
//! other values.

use crate::args::Arg;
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

impl Play<'_> {
    /// The field `name` of the result `r` where it is not the field of Runcil
    /// with that name.
    pub(crate) fn registered(&mut self, r: &Typed, name: &str) -> Result<Option<Typed>, Reason> {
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
