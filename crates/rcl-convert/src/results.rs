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
    /// The operation of a single iteration, for a task with a loop.
    item_kind: Option<typed::Kind>,
    /// A failure is tolerated.
    tolerated: bool,
    /// `failed_when` says that the task never fails.
    never_fails: bool,
    /// The task is for a system on which Runcil does not run.
    left_out: bool,
    /// The task is not converted, and a `fail` step stands for it.
    gap: bool,
    /// What `changed` is after a failure.
    failure: Changed,
    /// The names of the other steps of the task whose results count.
    pub others: Vec<String>,
    /// The step that looks whether the task has something to do. Where it has
    /// not, the step of the result is skipped and the task is not.
    pub looked: Option<String>,
    /// Original guard of a command skipped only on account of preview.
    pub command_preview: Option<String>,
    /// Ansible performs the task in check mode, so there it is not skipped.
    pub unplanned: bool,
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
    /// Simple previews are the only reason an unconditional command
    /// can have no output. With a task guard or a tolerated failure, keep
    /// the original absence for the paths where the command never started.
    pub fn command_field(&self, field: &str, value: Typed) -> Typed {
        let Some(guard) = &self.command_preview else {
            return value;
        };
        let empty = if field == "exitCode" { "0" } else { "\"\"" };
        let access = &value.code;
        if guard == "true" && !self.tolerated {
            return Typed::new(format!("({access} ?? {empty})"), value.ty, level::ATOM);
        }
        let preview = if guard == "true" {
            "run.dryRun".to_owned()
        } else {
            format!("run.dryRun and {guard}")
        };
        Typed {
            code: format!("({empty} if {preview} else {access})"),
            ..value
        }
    }

    /// A task that is skipped on every system.
    pub fn left_out() -> Registered {
        Registered {
            item_kind: None,
            tolerated: false,
            never_fails: true,
            left_out: true,
            gap: false,
            failure: Changed::No,
            command_preview: None,
            unplanned: false,
            others: Vec::new(),
            looked: None,
        }
    }

    /// A task that is not converted.
    pub fn gap() -> Registered {
        Registered {
            never_fails: false,
            left_out: false,
            gap: true,
            ..Registered::left_out()
        }
    }

    /// The task for one element of its loop, and the kind of its step. `None`
    /// if more than one step gives the result.
    pub fn of_one(&self) -> Option<(Registered, typed::Kind)> {
        let kind = self.item_kind?;
        let plain = self.others.is_empty() && self.looked.is_none() && !self.gap;
        let one = Registered {
            item_kind: None,
            ..self.clone()
        };
        plain.then_some((one, kind))
    }

    /// The step of the task changes nothing, also where it fails, unless the
    /// task `node` says so.
    pub fn never_changes(&mut self, node: &Node) {
        if node.get("changed_when").is_none() {
            self.failure = Changed::No;
        }
    }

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
            item_kind: looped.then_some(kind),
            tolerated,
            never_fails: never_fails(node),
            left_out: false,
            gap: false,
            failure,
            command_preview: None,
            unplanned: false,
            others: Vec::new(),
            looked: None,
        }
    }
}

/// Whether `failed_when` of a task is false for every result.
pub(crate) fn never_fails(node: &Node) -> bool {
    let condition = node.get("failed_when").map(Arg::of);
    condition.is_some_and(|a| match a.scalar() {
        Some(Scalar::Bool(on)) => !on,
        Some(Scalar::Str(s)) => matches!(s.trim(), "false" | "False"),
        _ => false,
    })
}

/// Whether `condition` is true for a program that is not installed. Ansible
/// gives such a task the status 2 and no output.
pub(crate) fn fails_without_program(condition: &Arg, register: &str) -> bool {
    match condition {
        // A list joins its conditions with `and`.
        Arg::List(items) => items.iter().all(|i| fails_without_program(i, register)),
        a => a
            .literal_text()
            .and_then(|text| jinja::parse(text).ok())
            .and_then(|e| not_started(&e, register))
            .is_some_and(|v| v == Known::Bool(true)),
    }
}

/// A value of the result of a program that did not start.
#[derive(Debug, PartialEq)]
enum Known {
    Bool(bool),
    Int(i64),
    Text(String),
    List(Vec<Known>),
}

/// The value of `e` for the result `register` of a program that did not
/// start, or `None` where this is not clear.
fn not_started(e: &Expr, register: &str) -> Option<Known> {
    let of = |e: &Expr| not_started(e, register);
    let truth = |e: &Expr| match not_started(e, register)? {
        Known::Bool(b) => Some(b),
        _ => None,
    };
    let result = |e: &Expr| matches!(e, Expr::Name(n) if n == register);
    Some(match e {
        Expr::Int(n) => Known::Int(*n),
        Expr::Str(s) => Known::Text(s.clone()),
        Expr::Bool(b) => Known::Bool(*b),
        Expr::List(items) => Known::List(items.iter().map(of).collect::<Option<_>>()?),
        Expr::Attr(r, field) if result(r) => match field.as_str() {
            "rc" => Known::Int(2),
            "stdout" | "stderr" => Known::Text(String::new()),
            "failed" => Known::Bool(true),
            "changed" => Known::Bool(false),
            _ => return None,
        },
        Expr::Test(r, name, _) if result(r) => match name.as_str() {
            "failed" | "failure" => Known::Bool(true),
            "succeeded" | "success" | "successful" | "changed" | "skipped" => Known::Bool(false),
            _ => return None,
        },
        Expr::Not(e) => Known::Bool(!truth(e)?),
        Expr::And(a, b) => match (truth(a), truth(b)) {
            (Some(false), _) | (_, Some(false)) => Known::Bool(false),
            (a, b) => Known::Bool(a? && b?),
        },
        Expr::Or(a, b) => match (truth(a), truth(b)) {
            (Some(true), _) | (_, Some(true)) => Known::Bool(true),
            (a, b) => Known::Bool(a? || b?),
        },
        Expr::Op(op, a, b) => {
            let within = |a: &Known, b: &Known| match (a, b) {
                (a, Known::List(items)) => Some(items.contains(a)),
                (Known::Text(a), Known::Text(b)) => Some(b.contains(a.as_str())),
                _ => None,
            };
            let (a, b) = (of(a)?, of(b)?);
            Known::Bool(match (op, &a, &b) {
                (Op::Eq, a, b) => a == b,
                (Op::Ne, a, b) => a != b,
                (Op::Lt, Known::Int(a), Known::Int(b)) => a < b,
                (Op::Le, Known::Int(a), Known::Int(b)) => a <= b,
                (Op::Gt, Known::Int(a), Known::Int(b)) => a > b,
                (Op::Ge, Known::Int(a), Known::Int(b)) => a >= b,
                (Op::In, a, b) => within(a, b)?,
                (Op::NotIn, a, b) => !within(a, b)?,
                _ => return None,
            })
        }
        _ => return None,
    })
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

/// The field `name` of a task with several steps, of which `code` is the last.
fn together(task: &Registered, code: &str, name: &str) -> Typed {
    if name == "failed" && task.never_fails {
        return Typed::bool(false);
    }
    let names = || task.others.iter().map(String::as_str).chain([code]);
    let join = |form: &dyn Fn(&str) -> String, by: &str| {
        let parts: Vec<String> = names().map(form).collect();
        parts.join(by)
    };
    match name {
        "changed" => Typed::test(
            join(&|n| format!("{n}.changed == true"), " or "),
            level::OR,
            join(&|n| format!("{n}.changed != true"), " and "),
            level::AND,
        ),
        // The task is skipped if all its steps are. Ansible skips a loop
        // without items.
        "skipped" if task.item_kind.is_some() => Typed::test(
            format!(
                "{} or len({code}.iterations) == 0",
                join(&|n| format!("{n}.skipped"), " and ")
            ),
            level::OR,
            format!(
                "({}) and len({code}.iterations) > 0",
                join(&|n| format!("not {n}.skipped"), " or ")
            ),
            level::AND,
        ),
        "skipped" => Typed::test(
            join(&|n| format!("{n}.skipped"), " and "),
            level::AND,
            join(&|n| format!("not {n}.skipped"), " or "),
            level::OR,
        ),
        _ => Typed::test(
            join(&|n| format!("{n}.failed"), " or "),
            level::OR,
            join(&|n| format!("not {n}.failed"), " and "),
            level::AND,
        ),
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
        if task.left_out {
            return match name {
                "changed" | "failed" => Ok(Some(Typed::bool(false))),
                "skipped" => Ok(Some(Typed::bool(true))),
                _ => Err(format!(
                    "the task that registers the result is left out, because Runcil does not run on its systems, so {name} has no value"
                )),
            };
        }
        if task.gap && !matches!(name, "changed" | "failed" | "skipped") {
            return Err(format!(
                "the task that registers the result is not converted, so {name} has no value"
            ));
        }
        if name == "skipped"
            && let Some(looked) = &task.looked
        {
            return Ok(Some(Typed::test(
                format!("{looked}.skipped"),
                level::ATOM,
                format!("not {looked}.skipped"),
                level::NOT,
            )));
        }
        if name == "skipped"
            && task.unplanned
            && let Some(guard) = &task.command_preview
        {
            if task.item_kind.is_some() {
                return Err(
                    "skipped of a repeated step that a preview leaves out is not converted".into(),
                );
            }
            let planned = if guard == "true" {
                "run.dryRun".to_owned()
            } else {
                format!("(run.dryRun and {guard})")
            };
            return Ok(Some(Typed::test(
                format!("{code}.skipped and not {planned}"),
                level::AND,
                format!("not {code}.skipped or {planned}"),
                level::OR,
            )));
        }
        if !task.others.is_empty() && matches!(name, "changed" | "failed" | "skipped") {
            return Ok(Some(together(&task, code, name)));
        }
        Ok(match name {
            "failed" if task.never_fails => Some(Typed::bool(false)),
            // A loop fails with one of its items, also with ignore_errors.
            "failed" if task.item_kind.is_some() && task.tolerated => {
                Some(self.some_iteration(code, "failed"))
            }
            // Ansible skips a loop without items.
            "skipped" if task.item_kind.is_some() => Some(Typed::test(
                format!("{code}.skipped or len({code}.iterations) == 0"),
                level::OR,
                format!("not {code}.skipped and len({code}.iterations) > 0"),
                level::AND,
            )),
            "changed" if task.tolerated && !task.never_fails => match task.failure {
                Changed::No => None,
                Changed::Ran if task.item_kind.is_some() => {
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

    /// Project only known fields. The iteration result itself has different
    /// fields from an Ansible dictionary and must never escape as one.
    pub(crate) fn loop_projection(
        &mut self,
        e: &Expr,
        args: &jinja::Args,
    ) -> Result<Option<Typed>, Reason> {
        let base = match e {
            Expr::Attr(base, name) if name == "results" => base,
            Expr::Index(base, key) if matches!(key.as_ref(), Expr::Str(s) if s == "results") => {
                base
            }
            _ => return Ok(None),
        };
        let Expr::Name(name) = base.as_ref() else {
            return Ok(None);
        };
        let Some(crate::play::Found::Bound(binding)) = self.lookup(name) else {
            return Ok(None);
        };
        if binding.ty != typed::Ty::Result(typed::Kind::Loop) {
            return Ok(None);
        }
        let code = binding.ident;
        let Some(task) = self.st.registered.get(&code) else {
            return Ok(None);
        };
        let [(key, Expr::Str(field))] = &args.named[..] else {
            return Ok(None);
        };
        if key != "attribute" || !args.list.is_empty() {
            return Ok(None);
        }
        if self.st.private.contains(&code) || self.st.protected.contains(&code) || binding.secret {
            return Err("the fields of a protected loop are not converted".into());
        }
        // A task guard or a tolerated failure can leave a result without
        // the field. A command skipped only in preview still has empty
        // output and exit status zero in Ansible.
        if task.tolerated
            || task.never_fails
            || !task.others.is_empty()
            || task.looked.is_some()
            || match &task.command_preview {
                Some(guard) => guard != "true",
                None => binding.absent != typed::Absent::Never,
            }
        {
            return Err("a skipped or failed loop item can lack the requested field".into());
        }
        let Some(kind) = task.item_kind else {
            return Ok(None);
        };
        let preview = task.command_preview.is_some();
        let i = self.iteration();
        let (body, ty) = match (kind, field.as_str()) {
            (typed::Kind::Stat, "stat.exists") => {
                (format!("{i}.output has value"), typed::Ty::Bool)
            }
            (typed::Kind::Process, "stdout") if preview => {
                (format!("{i}.text ?? \"\""), typed::Ty::Str)
            }
            (typed::Kind::Process, "rc") if preview => {
                (format!("{i}.exitCode ?? 0"), typed::Ty::Int)
            }
            _ => return Ok(None),
        };
        Ok(Some(Typed::new(
            format!("[{body} for {i} in {code}.iterations]"),
            typed::Ty::List(Box::new(ty)),
            level::ATOM,
        )))
    }

    /// The name of an element in a list that the converter computes.
    pub(crate) fn iteration(&mut self) -> String {
        let i = match &self.st.iteration {
            Some(name) => name.clone(),
            None => self.free_ident("i"),
        };
        self.st.iteration = Some(i.clone());
        i
    }

    /// Whether the test holds for an iteration of the result `code`.
    fn some_iteration(&mut self, code: &str, test: &str) -> Typed {
        let i = self.iteration();
        let count = format!("len([{i} for {i} in {code}.iterations when {i}.{test}])");
        Typed::test(
            format!("{count} > 0"),
            level::TEST,
            format!("{count} == 0"),
            level::TEST,
        )
    }
}
