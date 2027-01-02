//! The conversion of one play into one scenario file: its variables,
//! handlers and tasks, and the keywords of tasks and blocks.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::args::{Arg, Args};
use crate::become_user::{Ask, Elevation};
use crate::disk;
use crate::expr::both;
use crate::flush::{Flushing, Known, Segment, Waiting, distinct, meta_of, pass_on};
use crate::jinja::{self, Expr, Piece};
use crate::listeners::{Call, drained, lost, topics};
use crate::local::connection;
use crate::modules::{self, Op};
use crate::options::joined_and;
use crate::results::{Registered, fails_without_program, implies_success, never_fails};
use crate::roles::{Give, Outer, Project, Take};
use crate::source::{self, File, Group, Handler, Item, Param, Prop, Step, Value};
use crate::typed::{self, Absent, Given, Part, Ty, Typed, level};
use crate::uses::{self, Uses};
use crate::value::{self, Scalar};
use crate::yaml::Node;
use crate::{Kind, Line};

/// Why something was not converted.
pub type Reason = String;

/// Where an observation made at the start of the play comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum FactSource {
    #[default]
    Observe,
    FromCaller,
    Unavailable,
}

/// The reason of a value that reads a variable of the play that is not
/// converted yet.
pub(crate) const WAIT: &str = "\u{0}wait";

/// The reason of a variable whose value reads itself.
pub(crate) const CYCLE: &str = "the variables of the task refer to each other in a cycle";

/// A loop over the positions of one list. The data binding belongs to
/// the same task as the position, including when a template hides a name.
#[derive(Clone, Debug)]
pub(crate) struct Position {
    list: String,
    code: String,
    value: String,
}

/// The index list must start at zero and end at exactly the list length.
/// A bare range cannot be stored as the value of an Ansible loop.
fn positions(e: &Expr) -> Option<&str> {
    let Expr::Filter(range, list, outer) = e else {
        return None;
    };
    if list != "list" || !outer.list.is_empty() || !outer.named.is_empty() {
        return None;
    }
    let Expr::Call(f, args) = range.as_ref() else {
        return None;
    };
    if !matches!(f.as_ref(), Expr::Name(n) if n == "range") || !args.named.is_empty() {
        return None;
    }
    let end = match args.list.as_slice() {
        [end] | [Expr::Int(0), end] | [Expr::Int(0), end, Expr::Int(1)] => end,
        _ => return None,
    };
    let Expr::Filter(base, length, inner) = end else {
        return None;
    };
    if !matches!(length.as_str(), "length" | "count")
        || !inner.list.is_empty()
        || !inner.named.is_empty()
    {
        return None;
    }
    let Expr::Name(name) = base.as_ref() else {
        return None;
    };
    Some(name)
}

/// A name of the scenario.
#[derive(Debug, Clone)]
pub(crate) struct Binding {
    pub(crate) position: Option<Box<Position>>,
    /// A parent and a child, read by their positions in the source pair.
    pub(crate) pair: bool,
    pub ident: String,
    pub ty: Ty,
    /// The original type of a plain YAML value, before conversion.
    pub yaml_type: Option<&'static str>,
    /// Whether the name can have no value.
    pub absent: Absent,
    /// The text of the value, if the input gives it.
    pub known: Option<String>,
    /// The texts that the value can have.
    pub given: Given,
    pub secret: bool,
    /// `register` or `set_fact` gave the name. Ansible prefers it to the
    /// `vars` of a task or a block.
    pub fact: bool,
    /// Only a `set_fact` with a condition gave the name its value, so it can
    /// have the one from before.
    pub partly: bool,
    /// A task with the tag `never` gave the name, so a run without `--tags`
    /// does not have it.
    pub(crate) on_request: bool,
}

impl Binding {
    /// The name of a secret.
    pub fn secret(ident: String) -> Binding {
        Binding {
            secret: true,
            ..Binding::new(ident, Ty::Str)
        }
    }

    /// The name of a parameter that a module takes.
    pub fn of(take: &Take) -> Binding {
        Binding {
            yaml_type: take.default_yaml_type,
            absent: if take.nullable {
                Absent::Undefined(take.name.clone())
            } else {
                Absent::Never
            },
            given: take.given.clone(),
            ..Binding::new(take.ident.clone(), take.ty.clone())
        }
    }

    /// The name of a value that a task gives.
    pub fn fact(ident: String, t: Typed) -> Binding {
        Binding {
            known: t.known,
            given: t.given,
            secret: t.secret,
            fact: true,
            ..Binding::new(ident, t.ty)
        }
    }

    pub(crate) fn new(ident: String, ty: Ty) -> Binding {
        Binding {
            ident,
            ty,
            position: None,
            pair: false,
            yaml_type: None,
            absent: Absent::Never,
            known: None,
            given: Given::default(),
            secret: false,
            fact: false,
            partly: false,
            on_request: false,
        }
    }
}

/// What a name means where it is read.
pub(crate) enum Found {
    /// A variable whose value is put in: one of the task or of a block around
    /// it, or one of the play that reads a variable with another value here.
    Value(Arg),
    /// A name of the scenario.
    Bound(Binding),
    /// A name that a group or a module around another step keeps: the reason
    /// why it has no value here.
    Hidden(String),
}

/// The first place each step tag occurs, including steps in called modules.
pub(crate) type StepTags = BTreeMap<String, (Rc<str>, usize)>;

/// The state that a task changes. A task that is not converted leaves it
/// as it was.
#[derive(Debug, Clone, Default)]
pub struct State {
    /// The declarations of the file.
    pub file: File,
    /// The report lines of the play.
    pub lines: Vec<Line>,
    /// The files of `@embed` and of templates: the path below the output and
    /// the bytes.
    pub embedded: Vec<(PathBuf, Vec<u8>)>,
    pub(crate) scopes: Vec<HashMap<String, Binding>>,
    pub(crate) hidden: HashMap<String, String>,
    pub(crate) used: HashSet<String>,
    pub(crate) vars: Vec<(String, Arg)>,
    pub(crate) item: Option<(String, Binding)>,
    /// The task has `no_log`.
    pub(crate) quiet: bool,
    /// The values of `include_vars` that only facts of the system choose. They
    /// are the same for each item of a loop.
    pub(crate) steady: HashSet<String>,
    /// The name for the results of the task, if a later loop goes through
    /// them. Its own list needs a name then.
    pub(crate) awaited: Option<String>,
    /// The values that stand in front of the step of the task.
    pub(crate) ahead: Vec<(String, Value)>,
    /// What the loop of the task goes through, and the same for the tasks
    /// whose results have a name.
    pub(crate) source: Option<crate::repeated::Source>,
    pub(crate) sources: HashMap<String, crate::repeated::Source>,
    /// The element of an earlier loop that belongs to a result.
    pub(crate) origins: HashMap<String, crate::repeated::Origin>,
    /// The name of the result that each item of the loop registers.
    pub(crate) repeated: Option<String>,
    /// Template loops inside the task. Their names take precedence even over
    /// the task item. Other names still see the enclosing task.
    local_depth: usize,
    /// The names of all loops of the file. No import can have one of them.
    pub(crate) loops: HashSet<String>,
    /// The tags of the file: the symbol and the text of the input.
    pub(crate) tags: HashMap<String, String>,
    /// The task that is converted has the tag `never`.
    on_request: bool,
    /// A module that the file invokes can fail after it has notified handlers
    /// that are lost with it.
    pub(crate) loses: bool,
    /// The same for handlers that go to the caller of this file.
    pub(crate) passes: bool,
    /// Tags of the steps in the file and in every module it invokes.
    pub(crate) step_tags: StepTags,
    /// The notes for a file in which a task has a tag.
    if_tagged: Vec<Line>,
    /// The parameters of the file, for the callers of a module.
    pub(crate) takes: Vec<Take>,
    /// Type requirements of nested modules for names this file does not set.
    pub(crate) inherited_type_checks: Vec<(String, &'static str)>,
    /// The roles that the file invokes, with their variables.
    pub(crate) ran: Vec<crate::roles::RoleInvocation>,
    /// The module that the last call of each role and each file of tasks took,
    /// also inside of the modules.
    pub(crate) took: HashMap<PathBuf, Rc<crate::roles::Module>>,
    /// The parts of the values of the play that are texts with insertions, by
    /// the name of the scenario.
    pub(crate) parts: HashMap<String, Vec<Part>>,
    /// The references that have a value where the expression stands.
    pub(crate) known: Vec<String>,
    /// The parameter for the host of the inventory.
    pub(crate) host: Option<String>,
    /// The parameters whose defaults are the variables of a local play. They
    /// win over the default that a role has.
    pub(crate) local: HashSet<String>,
    /// The values that stand for defaults of parameters.
    computed: Vec<String>,
    /// The places of the names of the file.
    pub(crate) names: source::Names,
    /// The name of the step `facts` that the play needs.
    pub(crate) facts: Option<String>,
    /// A comparison had the name of a system or of a connection that Runcil
    /// does not have.
    pub(crate) foreign: bool,
    /// Where this play or role can get observations from the start of the play.
    pub(crate) gathering: FactSource,
    /// A subset can omit the kernel release even if gathering is enabled.
    pub(crate) gather_subset: bool,
    /// A role receives the kernel release as a parameter from its caller.
    pub(crate) kernel_release: Option<String>,
    /// OS identifiers from the observation at the start of the play.
    pub(crate) system_ids: BTreeMap<crate::system_text::SystemName, String>,
    /// Textual names used by tasks, one lookup per field.
    pub(crate) system_names: BTreeMap<crate::system_text::SystemName, String>,
    /// One package manager observation per play, passed to included modules.
    pub(crate) manager: Option<String>,
    /// The name of the step that finds systemd.
    pub(crate) systemd: Option<String>,
    /// The text that is converted holds a secret.
    pub(crate) sensitive: bool,
    /// Arithmetic in an arm of a conditional may never run.
    pub(crate) arithmetic: crate::arithmetic::Arithmetic,
    /// A JSON request must distinguish strings from the original scalars.
    pub(crate) in_json_body: bool,
    /// The environment of the task has a secret.
    pub(crate) fed: bool,
    /// The results of the processes that got a secret: their output is one.
    pub(crate) protected: HashSet<String>,
    /// The results of the tasks with `no_log`: every field of theirs is a
    /// secret.
    pub(crate) private: HashSet<String>,
    /// The values of `set_fact` with `no_log`, which stay in their module.
    pub(crate) unshown: HashSet<String>,
    /// The facts whose value is a literal.
    pub(crate) fixed_facts: HashSet<String>,
    /// Additional metadata keyed by the scoped alias of fs.stat.
    pub(crate) stat_details: HashMap<String, String>,
    /// The condition that is converted belongs to `assert`.
    pub(crate) asserting: bool,
    /// The template that is being converted.
    pub(crate) render: Option<crate::template::Render>,
    /// The parameters that only `default(omit)` reads.
    pub(crate) omitted: HashSet<String>,
    /// The parameters whose default comes from the filter `default`.
    pub(crate) assumed: HashSet<String>,
    /// The values in commands that have a note, which stands once in a file.
    pub(crate) one_word: HashSet<String>,
    /// The values that `quote` puts between quotes, by their expression with
    /// `quote.sh`: the expression without it, and its precedence.
    pub(crate) quoted: HashMap<String, (String, u8)>,
    /// The values of the play that read other variables, by the name of the
    /// scenario. Ansible evaluates such a value where it is used.
    lazy: HashMap<String, Lazy>,
    /// How many elements the lists of the play have that the input writes out.
    pub(crate) sizes: HashMap<String, usize>,
    /// The modules whose handlers run before those of the file, and have a
    /// note.
    pub(crate) mixed: HashSet<String>,
    /// The handlers that were notified and did not run yet.
    pub(crate) notified: Vec<Waiting>,
    /// What a later static role can change about a pending notification.
    pub(crate) role_handlers: crate::listeners::RoleHandlers,
    /// Literal handlers available to the next static role only.
    pub(crate) previous: Rc<[Known]>,
    /// The modules with `flush_handlers` before which handlers wait.
    pub(crate) flushing: Vec<Flushing>,
    /// The handlers that a group around the tasks before `flush_handlers` has.
    pub(crate) grouped: HashSet<String>,
    /// The file has `flush_handlers`, also as its last task.
    pub(crate) flushes: bool,
    pub(crate) flushed_last: bool,
    /// Names that tasks in this role supply.
    pub(crate) task_names: HashSet<String>,
    /// The results that tasks of the play or the role register.
    pub(crate) result_names: HashSet<String>,
    /// The lookup key of each getent passwd result, by its step name.
    pub(crate) passwd_keys: HashMap<String, String>,
    /// Variables to expand at each use, by their unique identifiers.
    deferred: HashMap<String, Arg>,
    /// The tasks behind the results, by the names of the scenario.
    pub(crate) registered: HashMap<String, Registered>,
    /// The name of an iteration in an expression about a loop.
    pub(crate) iteration: Option<String>,
    /// What `changed` of `result` is in a condition after a try, where the
    /// field of Runcil has another value.
    pub(crate) result_changed: Option<Typed>,
    /// The defaults of the role that are values, because they read a secret.
    pub(crate) fixed: Vec<String>,
    /// The variables that a `set_fact` leaves as they are where they have a
    /// value, with the file and the line of the task.
    pub(crate) left: HashSet<(String, String, usize)>,
    /// The names of the scenario that `include_vars` gave.
    pub(crate) included: HashSet<String>,
    /// Variables of the play that are not converted yet: a value that reads
    /// one waits for it.
    pub(crate) pending: HashSet<String>,
    /// A repository of APT was added since the index of the packages was read.
    /// `apt_repository` refreshes the index itself, and `apt.repository`
    /// leaves that to `package`.
    pub stale_index: bool,
    /// How many tasks of the file and of its modules are not converted.
    pub gaps: usize,
    /// The parameters of roles whose defaults only the role computes.
    pub(crate) inside: HashSet<String>,
    /// The variables without which a step in front of the task fails.
    pub(crate) required: Vec<String>,
    /// How often the task has put in the value of a variable: a cycle of
    /// variables ends at the limit.
    pub(crate) expansions: usize,
    /// The variables whose values stand in each other where the expression is
    /// converted.
    pub(crate) open: Vec<String>,
    /// The conditions of the task as the file has them, and whether a block
    /// or something else around it has one.
    pub(crate) tests: Vec<String>,
    pub(crate) conditional: bool,
}

/// A name read by an expression and its binding at the time. A gathered
/// fact has no variable binding until the play or a task supplies one.
pub(crate) type Reads = Vec<(String, Option<String>)>;

/// A value of the play that reads other variables.
#[derive(Debug, Clone)]
struct Lazy {
    value: Arg,
    /// It is the default of a parameter, which the caller can replace.
    default: bool,
    /// The variables that it reads, and the names of the scenario that they
    /// had where the value was converted.
    reads: Reads,
}

/// A limit for a list whose size nothing can show. No list is that long.
const NO_LIMIT: &str = "1000000000";

/// The binding of a repeated step and a limit that no list of this size
/// can reach, even when every item fails.
pub(crate) struct Repetition {
    pub(crate) clause: String,
    pub(crate) limit: String,
}

/// The keywords that a block or a task gives to the tasks inside it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Inherit {
    pub when: Vec<Typed>,
    /// What the conditions of the groups around the task tell.
    pub known: Vec<String>,
    /// The names that the conditions in `when` read, also through the values
    /// of other variables. Ansible evaluates the condition of a block for
    /// each task, with the variables of the task.
    pub reads: Vec<String>,
    pub elevation: Elevation,
    /// Resolve an inherited condition in the task's own variable scope.
    pub ignore_errors: Option<Arg>,
    /// A block around the task has `delegate_to: localhost`.
    pub local: bool,
    /// How many hosts run a task of the block at the same time.
    pub throttle: Option<i64>,
    /// The tags that Ansible gives the task: its own and those of the blocks
    /// and of the play, the nearest first.
    pub tags: Vec<String>,
    /// The tags that the file and the groups around the step pass down.
    pub passed: Vec<String>,
    /// The task stands in `rescue` or `always`, where no tag can stand.
    pub hook: bool,
    /// The task stands in a handler, where Ansible reads no tags.
    pub handler: bool,
    /// Nothing follows the task before the handlers of the file run.
    pub last: bool,
    /// A block or a file of tasks around the task has a condition.
    pub conditional: bool,
    /// A block around the task has `rescue`, so the play goes on after a
    /// failure.
    pub rescued: bool,
    /// `no_log`: nothing shows what the task gets and gives.
    pub hidden: bool,
    pub env: Vec<(String, Arg)>,
    /// A block around the task gives an environment.
    block_env: bool,
    pub vars: Vec<(String, Arg)>,
}

impl Inherit {
    /// The keywords for the tasks of a role: its handlers run after them.
    pub fn to_the_end() -> Inherit {
        Inherit {
            last: true,
            ..Inherit::default()
        }
    }

    /// The symbols of `@tags` before a step or a group: what nothing around it
    /// passes down. Only a tag of its own list opens the gate of `never`, so a
    /// step with `never` gets all its tags in its list.
    pub fn own_tags(&self) -> Vec<String> {
        let never = |tags: &[String]| tags.iter().any(|t| t == "never");
        let gate = never(&self.tags) && !never(&self.passed);
        self.tags
            .iter()
            .filter(|t| gate || !self.passed.contains(t))
            .cloned()
            .collect()
    }

    pub fn on_request(&self) -> bool {
        self.tags.iter().any(|t| t == "never")
    }
}

/// Whether a step can fail after another one has notified a handler. The
/// scope of the handlers fails with it, and they stay pending. `given`: the
/// handlers that a module gives to its caller count too. They are lost if the
/// scope of these steps runs them itself.
pub(crate) fn fails_later(items: &[Item], given: bool) -> bool {
    fn walk(items: &[Item], given: bool, notified: &mut bool, fatal: bool) -> bool {
        let mut lost = false;
        for item in items {
            match item {
                Item::Step(step) => {
                    lost |= fatal && *notified && step.head != "message";
                    let gives = given && step.get(crate::flush::DEFER).is_some();
                    *notified |= gives || step.get("notify").is_some();
                }
                Item::Group(group) => {
                    // A failure that the group tolerates ends no scope.
                    let always = |p: &Prop| matches!(&p.value, Value::Expr(v) if v == "true");
                    let tolerates = group.props.iter().any(|p| match &p.value {
                        Value::Block(list) if p.key == "policy" => {
                            list.iter().any(|p| p.key == "allowFail" && always(p))
                        }
                        _ => p.key == "policy.allowFail" && always(p),
                    });
                    // The handlers of a group run at its end.
                    let own = !group.handlers.is_empty() || group.runs;
                    let mut inside = *notified;
                    lost |= walk(&group.steps, given, &mut inside, fatal && !tolerates);
                    lost |= walk(&group.on_failure, given, &mut inside, fatal);
                    lost |= walk(&group.always, given, &mut inside, fatal);
                    if !own {
                        *notified = inside;
                    }
                }
                _ => {}
            }
        }
        lost
    }
    walk(items, given, &mut false, true)
}

/// Whether a group that runs handlers itself, as `flush_handlers` makes it,
/// can fail after a notification.
fn loses_handlers(item: &Item) -> bool {
    matches!(item, Item::Group(group)
        if (!group.handlers.is_empty() || group.runs) && fails_later(&group.steps, true)
            || group.steps.iter().any(loses_handlers))
}

/// The loop keywords that bind an item during conversion.
pub(crate) const LOOPS: [&str; 5] = [
    "loop",
    "with_items",
    "with_list",
    "with_dict",
    "with_subelements",
];

/// Read a single mapping expression just as a loop with dict2items.
/// The use analysis and the conversion must see the same filter.
pub(crate) fn dict_items(node: &Node) -> Result<Expr, Reason> {
    let expr = loop_input(node)?
        .ok_or("with_dict needs a single mapping expression such as {{ labels }}")?;
    Ok(Expr::Filter(
        Box::new(expr),
        "dict2items".into(),
        jinja::Args::default(),
    ))
}

/// Read a value that consists of one insertion, without text or statements.
fn loop_input(node: &Node) -> Result<Option<Expr>, Reason> {
    let Some(Scalar::Template(text)) = value::scalar(node) else {
        return Ok(None);
    };
    // A block can also parse as one insertion. Its result need not be a map.
    if jinja::has_statements(&text) {
        return Ok(None);
    }
    let mut pieces = jinja::pieces(&text).map_err(|e| e.0)?.into_iter();
    let (Some(Piece::Insert(expr)), None) = (pieces.next(), pieces.next()) else {
        return Ok(None);
    };
    Ok(Some(expr))
}

/// Every possible value of a mode read directly from a loop item. A
/// computed field or an open list could introduce a value absent from
/// the table, which would silently omit the permission.
fn item_modes(list: &Node, name: &str, mode: &Node) -> Option<BTreeSet<String>> {
    let Expr::Attr(base, field) = loop_input(mode).ok()?? else {
        return None;
    };
    if !matches!(*base, Expr::Name(ref n) if n == name) {
        return None;
    }
    list.items()?
        .iter()
        .map(|item| match value::scalar(item.get(&field)?)? {
            Scalar::Str(s) => Some(s),
            _ => None,
        })
        .collect()
}

/// The keywords of a task that are converted.
const TASK_KEYS: [&str; 26] = [
    "name",
    "when",
    "loop",
    "loop_control",
    "with_items",
    "with_list",
    "with_dict",
    "with_subelements",
    "register",
    "notify",
    "become",
    "become_user",
    "become_method",
    "ignore_errors",
    "failed_when",
    "changed_when",
    "retries",
    "delay",
    "until",
    "tags",
    "vars",
    "environment",
    "args",
    "delegate_to",
    "check_mode",
    "no_log",
];

/// The other keywords of a task, block or play of Ansible: they are
/// reported where they stand.
const OTHER_KEYS: [&str; 30] = [
    "action",
    "any_errors_fatal",
    "async",
    "become_exe",
    "become_flags",
    "collections",
    "connection",
    "debugger",
    "delegate_facts",
    "diff",
    "ignore_unreachable",
    "local_action",
    "module_defaults",
    "poll",
    "port",
    "remote_user",
    "run_once",
    "throttle",
    "timeout",
    "listen",
    "max_fail_percentage",
    "serial",
    "strategy",
    "order",
    "force_handlers",
    "vars_files",
    "vars_prompt",
    "gather_subset",
    "gather_timeout",
    "fact_path",
];

/// Whether `key` is a keyword of a task or a block.
pub(crate) fn is_keyword(key: &str) -> bool {
    TASK_KEYS.contains(&key) || OTHER_KEYS.contains(&key)
}

/// Why a keyword is not converted, where the language has nothing like it.
pub(crate) fn keyword_reason(key: &str) -> String {
    match key {
        "async" | "poll" => {
            "async and poll are not converted: Runcil has no tasks in the background".into()
        }
        "run_once" => {
            "run_once is not converted: the linear strategy runs it once per batch and can share its \
             result with the other hosts in that batch"
                .into()
        }
        "throttle" => "throttle is converted on a task or a block: write it on the tasks".into(),
        "serial" => "serial is not converted: preserve the host order and finish each batch \
                     before starting the next. A worker limit alone does not do this"
            .into(),
        "strategy" => {
            "strategy is not converted: review when each host can advance to the next task".into()
        }
        "order" => "order is not converted: preserve the order of the selected hosts".into(),
        "max_fail_percentage" | "any_errors_fatal" => {
            format!(
                "{key} is not converted: review which failures stop the batch and the rest of the play"
            )
        }
        "delegate_to" => "delegate_to is converted only with localhost, on a task or a block: for \
                          another host declare an ssh session and write the step on it"
            .into(),
        "local_action" => {
            "local_action needs a single file, copy or wait_for task with a literal module name and no other action or delegation".into()
        }
        "vars_files" => "vars_files is not converted: give the values as parameters".into(),
        "vars_prompt" => "vars_prompt is not converted: give the values as parameters".into(),
        k if k.starts_with("with_") => format!("the loop {k} is not converted"),
        k => format!("the keyword {k} is not converted"),
    }
}

/// The variables that Ansible gives and a scenario has not.
pub(crate) fn magic(name: &str) -> bool {
    name.starts_with("ansible_")
        || matches!(
            name,
            "inventory_hostname"
                | "inventory_hostname_short"
                | "inventory_dir"
                | "inventory_file"
                | "hostvars"
                | "groups"
                | "group_names"
                | "play_hosts"
                | "playbook_dir"
                | "role_name"
                | "role_path"
                | "omit"
                | "environment"
                | "lookup"
                | "query"
                | "item"
        )
}

/// Words that a scenario cannot use as names of values, parameters,
/// handlers or sessions.
pub(crate) const RESERVED: [&str; 77] = [
    "true",
    "false",
    "null",
    "as",
    "not",
    "and",
    "or",
    "if",
    "else",
    "is",
    "has",
    "in",
    "missing",
    "present",
    "match",
    "new",
    "when",
    "for",
    "each",
    "collect",
    "import",
    "primary",
    "param",
    "params",
    "secret",
    "session",
    "type",
    "values",
    "sessions",
    "defaults",
    "handler",
    "template",
    "test",
    "operation",
    "group",
    "embed",
    "output",
    "outputs",
    "include",
    "slot",
    "fill",
    "trait",
    "use",
    "args",
    "run",
    "target",
    "local",
    "sudo",
    "ssh",
    "result",
    "help",
    "version",
    "args_file",
    "events",
    "verbose",
    "secret_env",
    "secret_file",
    "secret_fd",
    "dry_run",
    "exit_code",
    "inventory",
    "limit",
    "forks",
    "max_failures",
    "run_handlers",
    "tags",
    "skip_tags",
    "list_tags",
    "history",
    "no_history",
    "otlp",
    "progress",
    "reconnect_timeout",
    "run_label",
    "describe",
    "secrets_fd",
    "steps",
];

/// The words of a name as the option of a parameter has them: `dbUrl` and
/// `db_url` are both `--db-url`.
fn option_words(name: &str) -> String {
    let mut out = String::new();
    let mut small = false;
    for c in name.chars() {
        if c.is_ascii_uppercase() && small {
            out.push('_');
        }
        small = c.is_ascii_lowercase() || c.is_ascii_digit();
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// An identifier for `name`: letters, digits and single underscores, not
/// at the ends, and no reserved word.
pub(crate) fn ident(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let mut out = out.trim_matches('_').to_owned();
    if out.is_empty() {
        out = "value".to_owned();
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert_str(0, "v_");
    }
    out
}

/// A file of the input: its path, as the report names it, and its lines, for
/// the comments of what is not converted.
#[derive(Debug, Clone)]
pub struct Input {
    pub path: Rc<str>,
    pub lines: Rc<[String]>,
}

impl Input {
    /// The file `path` with this text.
    pub fn new(path: &str, text: &str) -> Input {
        Input {
            path: path.into(),
            lines: text
                .lines()
                .map(|line| line.replace(source::MARK, "\\u{1}"))
                .collect(),
        }
    }
}

/// The name of the parameter for a variable, or of a declaration for a file,
/// if no other name of the scenario is the same.
pub(crate) fn param_ident(name: &str) -> String {
    let base = ident(name);
    if RESERVED.contains(&base.as_str()) {
        format!("{base}_var")
    } else {
        base
    }
}

/// One play, one role or one file of tasks being converted: each becomes a
/// file of the result.
pub struct Play<'a> {
    /// What the files of the conversion share.
    pub(crate) project: &'a Project,
    /// The file of the input that is being read.
    pub(crate) input: Input,
    /// The directory of the playbook or of the role, where `files/` is.
    pub(crate) dir: PathBuf,
    /// Distinct source directories can feed one file when roles share a handler.
    pub(crate) embedded_dir: PathBuf,
    /// The directory of the file of the result, below the output directory.
    pub(crate) out: PathBuf,
    /// What the caller of a module knows about the variables.
    pub(crate) outer: Outer,
    /// The words of the values that `no_log` hides, while a task with it is
    /// converted: no line of the report and no `fail` step names one.
    pub(crate) hushed: HashSet<String>,
    /// What the handler that is converted cannot notify: [`Known::closing`].
    pub(crate) closing: Vec<String>,
    /// The values of a map of strings are written as texts, also if all of
    /// them are numbers: `combine` joins the map with others.
    pub(crate) texts: bool,
    /// Resolving a file depended on this caller. Keep the dependency even
    /// when a failed task rolls back the state and emits a diagnostic.
    pub(crate) scoped_source: bool,
    /// The roles that the tasks call, by the names that they have there.
    pub(crate) finds: Vec<crate::roles::Find>,
    /// The state.
    pub st: State,
    pub(crate) handlers: Vec<crate::flush::Known>,
    /// The keywords of the play for its handlers.
    pub(crate) handler_inherit: Inherit,
    /// The tasks of the last list since a handler was notified.
    pub(crate) segment: Option<Segment>,
    /// How the expressions of the play read each variable.
    pub(crate) uses: HashMap<String, Uses>,
    /// See [`crate::plays::Early`].
    pub(crate) early: crate::plays::Early,
    /// See [`crate::plays::Changes`].
    pub(crate) changes: crate::plays::Changes,
    /// A handler is being converted.
    pub(crate) in_handler: bool,
    /// The variables that the handlers of the file read.
    pub(crate) late: BTreeSet<String>,
    /// What was set around the first run of each role.
    pub(crate) runs: crate::plays::Runs,
    /// The variables that its tasks read, or those of a module that has no
    /// default for them.
    pub(crate) direct: HashSet<String>,
    /// The variables for which a role in it has a default of its own, with
    /// these defaults.
    pub(crate) shadowed: HashMap<String, BTreeSet<String>>,
    /// The variables that a task reads with a default of its own, or tests,
    /// after an included role with a default for them. The task needs to know
    /// whether the caller has a value.
    pub(crate) guarded: HashSet<String>,
    /// The roles that give a default to the whole play, by the variable and by
    /// their directories, each with its name and the shape of a constant
    /// default. Only a play has them.
    pub(crate) exposed: HashMap<String, BTreeMap<PathBuf, (String, Option<String>)>>,
    /// The parameters with the default of another role than the one that a
    /// read in this file gets in Ansible, and the reasons for the report.
    pub(crate) unsure: HashMap<String, Reason>,
    /// The variables that the modules set, also where their callers give them.
    pub(crate) nested: BTreeSet<String>,
    /// The variables of the includes whose tasks stand in this file, around
    /// the task that is converted. They win over `set_fact`.
    pub(crate) placed: Vec<String>,
    /// The words in the files of the play or of the role, by their paths.
    pub(crate) words: HashMap<String, HashSet<String>>,
    /// How often each of these words stands in the file.
    pub(crate) counts: HashMap<String, HashMap<String, usize>>,
    /// The directory of the tasks of the role.
    pub(crate) tasks_dir: Option<PathBuf>,
    /// The file that `tasks_from` names, if the role has one.
    pub(crate) entry: Option<PathBuf>,
    /// The directories where roles are.
    pub(crate) role_dirs: Vec<PathBuf>,
    /// The variables that are being converted are defaults of a role.
    pub(crate) defaults: bool,
    /// The value that is being converted goes to a parameter of a module,
    /// which has a type.
    pub(crate) typed: bool,
    /// The variables with different defaults in several roles, and why
    /// nothing outside of these roles can read them.
    pub(crate) clash: HashMap<String, Reason>,
    /// The types of the plain values that this file sets.
    pub(crate) literals: HashMap<String, Ty>,
    /// The handlers of the file and of the roles that it runs, with their
    /// texts.
    pub(crate) known_handlers: Vec<(String, String)>,
    /// The steps of the file by the user that they need. A task that is not
    /// converted stays here: where the file is invoked again, it can be right.
    pub(crate) asks: Vec<Ask>,
    /// The directory of the role that is converted.
    pub(crate) role: Option<PathBuf>,
    /// What its tasks notify, also those of the modules that it invokes.
    pub(crate) calls: Vec<Call>,
    /// The defaults of the roles that it runs, and of the roles in them, that
    /// nothing outside of the file can replace.
    pub(crate) kept: Vec<String>,
    /// The names in the modules that it invokes that are results of tasks.
    pub(crate) results: HashSet<String>,
    /// See [`crate::roles::Chosen`].
    pub(crate) chosen: Vec<crate::roles::Chosen>,
    /// Permissions in this module or one it calls depend on the caller's values.
    pub(crate) caller_modes: BTreeSet<String>,
    /// A source file stands beside the tasks of a role, so the roles that
    /// call it matter.
    pub(crate) by_caller: bool,
    /// The names that it reads as facts or host fields because nothing defines them here,
    /// also those of the modules that it invokes.
    pub(crate) observed: BTreeSet<String>,
    /// The defaults of the role, or of a role in it, that became secrets
    /// because the caller has one.
    pub(crate) sealed: Vec<String>,
    /// For a module, what its caller knows: see [`crate::roles::Outer`].
    pub(crate) known: String,
    /// The variables that a filter `default` or a test for a value reads, also
    /// in the modules that it invokes.
    pub(crate) asked: HashSet<String>,
    /// The defaults of roles that the play gets from the calls in this file.
    pub(crate) published: crate::roles::precedence::Published,
    /// The roles with handlers that this file calls, each with the variables
    /// that the calls give.
    pub(crate) called: HashMap<PathBuf, HashSet<String>>,
    /// Those with a note that their handlers run for each call.
    pub(crate) repeated_handlers: HashSet<PathBuf>,
    /// The roles whose handlers wait here, each with its name.
    pub(crate) waits: BTreeMap<PathBuf, String>,
    /// The names for which a role inside of an invoked one has a value.
    pub(crate) inner_values: HashSet<String>,
    /// The variables of this role and of those on which it depends.
    pub(crate) exports: crate::roles::precedence::Published,
    /// The variables that a condition compares, also in the modules that this
    /// file invokes.
    pub(crate) compared: HashSet<String>,
    /// The variables that a test reads as a text, which is true unless it is
    /// empty, also in the modules that this file invokes. `false` and 0 are
    /// not true in Ansible, and the texts of them are.
    pub(crate) weighed: HashSet<String>,
    /// The variables with a Boolean or a number that go to such a text, where
    /// the value has to be true. Also in the modules that this file invokes.
    pub(crate) nonzero: HashSet<String>,
    /// The hosts of the play. A module does not know them.
    pub(crate) targets: Option<crate::roles::Targets>,
    /// The variables that a task with `no_log` reads or sets, also in the
    /// modules that this file invokes.
    pub(crate) protects: BTreeSet<String>,
    /// The types of the variables for which an invoked role has a default, and
    /// this file had no value.
    pub(crate) left: HashMap<String, Ty>,
    /// Those with another type in each of several roles.
    pub(crate) mixed: HashSet<String>,
    /// The roles that compute their default for a variable from others, where
    /// this file had no value.
    pub(crate) computed_in: HashMap<String, String>,
    /// The variables that the caller of this module has and cannot give.
    pub(crate) withheld: HashSet<String>,
    /// The names in the `vars` of this role.
    pub(crate) role_vars: HashSet<String>,
    /// What its defaults and its `vars` read.
    pub(crate) role_reads: HashMap<String, crate::roles::Reads>,
    /// The variables in [`Early`] whose first read can get the value of the
    /// last item, where the file runs in a loop.
    pub(crate) stale: HashSet<String>,
    /// Why the play has no value for a variable that Ansible takes from the
    /// `vars` of a role. They win over the variables of the play.
    pub(crate) over: HashMap<String, Reason>,
    /// The same for the defaults of roles, which lose against every other
    /// value.
    pub(crate) under: HashMap<String, Reason>,
}

impl<'a> Play<'a> {
    /// A play of the file `input`.
    pub fn new(project: &'a Project, input: Input, dir: &Path, out: &Path) -> Play<'a> {
        let st = State {
            scopes: vec![HashMap::new()],
            ..State::default()
        };
        Play {
            project,
            input,
            dir: dir.to_owned(),
            embedded_dir: PathBuf::new(),
            out: out.to_owned(),
            outer: Outer::default(),
            hushed: HashSet::new(),
            closing: Vec::new(),
            texts: false,
            // Named dependencies can differ between calling playbooks.
            scoped_source: crate::disk::roles_by_caller(),
            finds: Vec::new(),
            st,
            handlers: Vec::new(),
            handler_inherit: Inherit::default(),
            segment: None,
            uses: HashMap::new(),
            early: HashMap::new(),
            changes: crate::plays::Changes::default(),
            in_handler: false,
            late: BTreeSet::new(),
            runs: HashMap::new(),
            direct: HashSet::new(),
            shadowed: HashMap::new(),
            guarded: HashSet::new(),
            exposed: HashMap::new(),
            unsure: HashMap::new(),
            nested: BTreeSet::new(),
            placed: Vec::new(),
            words: HashMap::new(),
            counts: HashMap::new(),
            tasks_dir: None,
            entry: None,
            role_dirs: vec![dir.join("roles"), dir.to_owned()],
            defaults: false,
            typed: false,
            clash: HashMap::new(),
            literals: HashMap::new(),
            known_handlers: Vec::new(),
            asks: Vec::new(),
            role: None,
            calls: Vec::new(),
            kept: Vec::new(),
            results: HashSet::new(),
            sealed: Vec::new(),
            known: String::new(),
            asked: HashSet::new(),
            published: BTreeMap::new(),
            exports: BTreeMap::new(),
            compared: HashSet::new(),
            weighed: HashSet::new(),
            nonzero: HashSet::new(),
            targets: None,
            protects: BTreeSet::new(),
            left: HashMap::new(),
            mixed: HashSet::new(),
            computed_in: HashMap::new(),
            withheld: HashSet::new(),
            role_vars: HashSet::new(),
            role_reads: HashMap::new(),
            stale: HashSet::new(),
            over: HashMap::new(),
            under: HashMap::new(),
            called: HashMap::new(),
            repeated_handlers: HashSet::new(),
            waits: BTreeMap::new(),
            inner_values: HashSet::new(),
            chosen: Vec::new(),
            caller_modes: BTreeSet::new(),
            by_caller: false,
            observed: BTreeSet::new(),
        }
    }

    pub fn note(&mut self, line: usize, text: String) {
        self.line(line, Kind::Note, text);
    }

    /// A note for a file in which a task has a tag, before or after this line.
    pub(crate) fn note_if_tagged(&mut self, line: usize, text: String) {
        self.st.if_tagged.push(Line {
            file: self.input.path.to_string(),
            line,
            kind: Kind::Note,
            text,
        });
    }

    pub(crate) fn report(&mut self, line: usize, text: String) {
        self.line(line, Kind::NotConverted, text);
    }

    /// Adds a line to the report, once: a handler can stand in several groups.
    fn line(&mut self, line: usize, kind: Kind, text: String) {
        let text = self.discreet(text);
        let line = Line {
            file: self.input.path.to_string(),
            line,
            kind,
            text,
        };
        if !self.st.lines.contains(&line) {
            self.st.lines.push(line);
        }
    }

    /// Starts to keep the values of `node` out of the report if `no_log` holds
    /// for it. The result is for the end of the task: the words that were
    /// kept out before.
    pub(crate) fn hush(&mut self, node: &Node, inh: &Inherit) -> HashSet<String> {
        let before = self.hushed.clone();
        let own = node
            .get("no_log")
            .is_some_and(|n| !matches!(n.text(), Some("no" | "false" | "False" | "No")));
        if inh.hidden || own {
            // These keywords hold no value that the task works with.
            const NAMES: [&str; 6] = ["name", "register", "notify", "listen", "tags", "no_log"];
            for (key, value) in node.entries().unwrap_or_default() {
                if !key.text().is_some_and(|k| NAMES.contains(&k)) {
                    words_of(value, &mut self.hushed);
                }
            }
        }
        before
    }

    /// `text`, or a text in its place if it names a value that is hidden.
    pub(crate) fn discreet(&self, text: String) -> String {
        // A general note names no value, whatever its words.
        let general = crate::modules::GENERAL.contains(&text.as_str());
        if general || !words(&text).any(|word| self.hushed.contains(word)) {
            return text;
        }
        "this text can name a value that no_log hides, so it is not shown: \
         convert a copy of the task without no_log to read it"
            .into()
    }

    /// A new identifier of the file for `name`.
    pub fn fresh(&mut self, name: &str, line: usize, what: &str) -> String {
        let base = ident(name);
        // __user leaves the name user to a variable that has it.
        let taken = base != name && self.words.values().any(|w| w.contains(&base));
        let mut candidate = base.clone();
        let mut n = 1;
        while RESERVED.contains(&candidate.as_str())
            || self.st.used.contains(&candidate)
            || self.project.is_key(&candidate)
            || self.option_taken(&candidate)
            || taken && candidate == base
        {
            n += 1;
            candidate = if RESERVED.contains(&base.as_str()) && n == 2 {
                format!("{base}_var")
            } else {
                format!("{base}_{n}")
            };
        }
        self.st.used.insert(candidate.clone());
        // An earlier loop over results can have had the name.
        self.st.origins.remove(&candidate);
        let place = (self.input.path.to_string(), line);
        self.st.names.insert(candidate.clone(), place);
        if candidate != name {
            self.note(line, format!("the {what} {name} is named {candidate}"));
        }
        candidate
    }

    /// Whether the tool or another parameter has the option that `name` would
    /// have.
    fn option_taken(&self, name: &str) -> bool {
        let own = option_words(name);
        let mut params = self.st.file.params.iter();
        RESERVED.contains(&own.as_str()) || params.any(|p| option_words(&p.name) == own)
    }

    /// The name of the parameter for the variable `name`. An inventory gives
    /// its value under a key, which is the name then.
    pub(crate) fn param_name(&mut self, name: &str, line: usize) -> String {
        let key = self.project.key(name);
        // The name of a loop before it would hide the parameter.
        for name in [key.as_ref(), Some(&ident(name))].into_iter().flatten() {
            if self.st.loops.contains(name) {
                self.st.used.insert(name.clone());
            }
        }
        let free = |key: &String| !self.st.used.contains(key) && !self.option_taken(key);
        let Some(key) = key.filter(free) else {
            return self.fresh(name, line, "variable");
        };
        self.st.used.insert(key.clone());
        let place = (self.input.path.to_string(), line);
        self.st.names.insert(key.clone(), place);
        if key != name {
            self.note(line, format!("the variable {name} is named {key}"));
        }
        key
    }

    /// Whether the task that is converted has a loop.
    pub(crate) fn task_loops(&self) -> bool {
        self.st.item.is_some()
    }

    /// Bundle a private module beside this play or role. Repeated calls in
    /// the same file use one import, even inside a loop.
    pub(crate) fn generated(
        &mut self,
        file: &str,
        base: &str,
        bytes: &[u8],
    ) -> Result<String, Reason> {
        let path = format!("./generated/{file}");
        if let Some((_, name)) = self.st.file.imports.iter().find(|(file, _)| file == &path) {
            return Ok(name.clone());
        }
        let out = Path::new("generated").join(file);
        if !self.project.claim(&self.out.join(&out), bytes, None) {
            return Err(format!("another task already uses generated/{file}"));
        }
        let mut name = self.free_ident(base);
        while self.st.loops.contains(&name) {
            name = self.free_ident(base);
        }
        self.st.embedded.push((out, bytes.to_owned()));
        self.st.file.imports.push((path, name.clone()));
        Ok(name)
    }

    /// A new identifier of the file, without a note about its name.
    pub(crate) fn free_ident(&mut self, base: &str) -> String {
        let mut candidate = base.to_owned();
        let mut n = 1;
        while RESERVED.contains(&candidate.as_str())
            || self.st.used.contains(&candidate)
            || self
                .st
                .item
                .as_ref()
                .is_some_and(|(_, item)| item.ident == candidate)
            || self
                .st
                .render
                .as_ref()
                .is_some_and(|render| render.has_name(&candidate))
            || self.project.is_key(&candidate)
        {
            n += 1;
            candidate = format!("{base}_{n}");
        }
        self.st.used.insert(candidate.clone());
        candidate
    }

    pub(crate) fn bind(&mut self, name: &str, mut binding: Binding) {
        binding.on_request = binding.fact && self.st.on_request;
        let scope = self.st.scopes.last_mut().expect("a scope");
        scope.insert(name.to_owned(), binding);
        self.st.hidden.remove(name);
    }

    /// Binds the name of a loop of a template.
    pub(crate) fn push_local(&mut self, name: &str, ident: &str, ty: Ty, given: Given) {
        let binding = Binding {
            given,
            ..Binding::new(ident.to_owned(), ty)
        };
        self.push_binding(name, binding);
    }

    /// The same for a name that stands for an expression.
    pub(crate) fn push_binding(&mut self, name: &str, binding: Binding) {
        let binding = Binding {
            fact: true,
            ..binding
        };
        self.st
            .scopes
            .push(HashMap::from([(name.to_owned(), binding)]));
        self.st.local_depth += 1;
    }

    /// Whether a loop of a template around this place has the variable `name`.
    pub(crate) fn has_local(&self, name: &str) -> bool {
        let mut locals = self.st.scopes.iter().rev().take(self.st.local_depth);
        locals.any(|scope| scope.contains_key(name))
    }

    /// Ends the scope of the last loop of a template.
    pub(crate) fn pop_local(&mut self) {
        self.st.scopes.pop();
        self.st.local_depth -= 1;
    }

    /// The expression that reads a name of the scenario.
    pub(crate) fn bound(&self, b: &Binding) -> Typed {
        let absent = match &b.absent {
            Absent::Undefined(_) if self.st.known.contains(&b.ident) => Absent::Never,
            Absent::Undefined(name) => self
                .stand_in(name, &b.ty)
                .unwrap_or_else(|| b.absent.clone()),
            absent => absent.clone(),
        };
        Typed {
            absent,
            known: b.known.clone(),
            given: b.given.clone(),
            secret: b.secret,
            ..Typed::new(b.ident.clone(), b.ty.clone(), level::ATOM)
        }
    }

    /// Declares a parameter for a variable that nothing in the input defines.
    /// A nullable one has no value where the caller does not give it.
    pub(crate) fn parameter(
        &mut self,
        name: &str,
        ty: Ty,
        default: Option<String>,
        nullable: bool,
        line: usize,
    ) -> Result<Binding, Reason> {
        // The parameter would also go to a role that was called before.
        let other = |left: &Ty| *left != ty && !crate::roles::fits(left, &ty);
        if self.mixed.contains(name) || self.left.get(name).is_some_and(other) {
            return Err(format!(
                "{name} has another type in a role before this place, which has its own default: give {name} a value in the vars of the play"
            ));
        }
        // The caller has a value, or the inventory shows one.
        let known = self.hint(name).is_some() || self.project.in_inventory(name);
        let b = self.declare(name, ty, default, nullable, line)?;
        let mut text = format!("the variable {name} became the parameter {}", b.ident);
        if let Some(files) = self.project.sealed().filter(|_| !known) {
            text.push_str(&format!(
                ", and can be a value of {files}, which is under a vault: declare it as a secret then"
            ));
        }
        self.note(line, text);
        Ok(b)
    }

    /// Declares a parameter, without a note.
    fn declare(
        &mut self,
        name: &str,
        ty: Ty,
        default: Option<String>,
        nullable: bool,
        line: usize,
    ) -> Result<Binding, Reason> {
        let text = self.type_text(&ty, name)?;
        let ident = self.param_name(name, line);
        self.st.file.params.push(Param {
            doc: Vec::new(),
            name: ident.clone(),
            ty: if nullable { format!("{text}?") } else { text },
            default: default.clone().or(nullable.then(|| "null".into())),
            secret: false,
        });
        self.st.takes.push(Take {
            name: name.to_owned(),
            ident: ident.clone(),
            ty: ty.clone(),
            default_yaml_type: None,
            checked_type: None,
            default,
            nullable,
            constant: false,
            computed: false,
            assumed: false,
            inherited: false,
            origin: None,
            private: false,
            give: Give::Value,
            given: Given::default(),
            doc: Vec::new(),
        });
        let binding = Binding {
            absent: if nullable {
                Absent::Undefined(name.to_owned())
            } else {
                Absent::Never
            },
            ..Binding::new(ident.clone(), ty)
        };
        self.st.scopes[0].insert(name.to_owned(), binding.clone());
        Ok(binding)
    }

    /// Remembers the texts that the input has for the last parameter, which
    /// is the one of `name`. A run can give another one.
    pub(crate) fn gives(&mut self, name: &str, given: Given) {
        let given = given.open();
        if let Some(b) = self.st.scopes[0].get_mut(name) {
            b.given = given.clone();
        }
        if let Some(t) = self.st.takes.last_mut().filter(|t| t.name == name) {
            t.given = given;
        }
    }

    /// Evaluate task and play variables in their own scope. A template
    /// loop shadows names in its body, but not inside a referenced variable.
    /// The task item remains visible and the value can contain its own loop.
    pub(crate) fn variable_value(
        &mut self,
        name: &str,
        value: &Arg,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        let depth = std::mem::take(&mut self.st.local_depth);
        let locals = self.st.scopes.split_off(self.st.scopes.len() - depth);
        let result = self.variable_arg(name, value, want, line);
        self.st.scopes.extend(locals);
        self.st.local_depth = depth;
        result
    }

    /// Template locals and the task loop variable can shadow a role name.
    pub(crate) fn local_binding(&self, name: &str) -> Option<&Binding> {
        self.st
            .scopes
            .iter()
            .rev()
            .take(self.st.local_depth)
            .find_map(|s| s.get(name))
            .or_else(|| {
                let (item, binding) = self.st.item.as_ref()?;
                (item == name).then_some(binding)
            })
    }

    /// What `name` means here, in the order of precedence of Ansible: the
    /// locals, what `register` and `set_fact` gave, the `vars` of the task
    /// and its blocks, and the variables of the play.
    pub(crate) fn lookup(&self, name: &str) -> Option<Found> {
        if let Some(b) = self.local_binding(name) {
            return Some(Found::Bound(b.clone()));
        }
        if let Some(reason) = self.st.hidden.get(name) {
            return Some(Found::Hidden(reason.clone()));
        }
        let bound = self.st.scopes.iter().rev().find_map(|s| s.get(name));
        if let Some(b) = bound.filter(|b| b.fact) {
            // Ansible evaluates a value of include_vars where it is used.
            if self.st.included.contains(&b.ident) && self.moved(&b.ident) {
                return Some(Found::Hidden(format!(
                    "the value of {name} from include_vars reads a variable that a task sets again: give that one another name"
                )));
            }
            return Some(Found::Bound(b.clone()));
        }
        if let Some((_, v)) = self.st.vars.iter().rev().find(|(k, _)| k == name) {
            return Some(Found::Value(v.clone()));
        }
        if let Some(reason) = self.over.get(name) {
            return Some(Found::Hidden(reason.clone()));
        }
        let b = bound?;
        if let Some(value) = self.st.deferred.get(&b.ident) {
            return Some(Found::Value(value.clone()));
        }
        Some(match self.st.lazy.get(&b.ident) {
            Some(lazy) if self.moved(&b.ident) && lazy.default => Found::Hidden(format!(
                "the default of {name} reads a variable that a task sets again: give the variable of the task another name"
            )),
            Some(lazy) if self.moved(&b.ident) => Found::Value(lazy.value.clone()),
            _ => Found::Bound(b.clone()),
        })
    }

    /// Whether a value of the play reads, directly or through other values, a
    /// variable that means something else here than where the value was
    /// converted.
    fn moved(&self, ident: &str) -> bool {
        let mut seen = HashSet::new();
        let mut todo = vec![ident];
        while let Some(ident) = todo.pop() {
            let Some(lazy) = self.st.lazy.get(ident).filter(|_| seen.insert(ident)) else {
                continue;
            };
            for (name, was) in &lazy.reads {
                let now = self.st.scopes.iter().rev().find_map(|s| s.get(name));
                if self.st.hidden.contains_key(name)
                    || self.over.contains_key(name)
                    || self.st.vars.iter().any(|(k, _)| k == name)
                    || self.st.item.as_ref().is_some_and(|(n, _)| n == name)
                    || now.is_some_and(|b| was.as_ref().is_none_or(|id| b.fact && b.ident != *id))
                {
                    return true;
                }
                if let Some(id) = was {
                    todo.push(id);
                }
            }
        }
        false
    }

    /// `names` and every name that their values read, directly or through
    /// other values.
    pub(crate) fn reached(&self, names: Vec<String>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut todo = names;
        while let Some(name) = todo.pop() {
            if out.contains(&name) {
                continue;
            }
            match self.lookup(&name) {
                Some(Found::Value(v)) => todo.extend(names_read(&v)),
                Some(Found::Bound(b)) => {
                    if let Some(lazy) = self.st.lazy.get(&b.ident) {
                        todo.extend(lazy.reads.iter().map(|(n, _)| n.clone()));
                    }
                }
                Some(Found::Hidden(_)) | None => {}
            }
            out.push(name);
        }
        out
    }

    /// What `name` means here, or `None` if nothing defines it. The caller
    /// puts the value of a variable in.
    pub(crate) fn var(&mut self, name: &str) -> Result<Option<Found>, Reason> {
        if self.st.quiet {
            self.protects.insert(name.to_owned());
        }
        self.not_repeated(name)?;
        self.read_early(name);
        let found = self.lookup(name);
        if let Some(inputs) = self.project.sops.borrow().as_ref() {
            if inputs.group(name) {
                return Err(format!(
                    "the encrypted dictionary {name} needs a copy loop over its public keys"
                ));
            }
            if inputs.sources.contains_key(name)
                && !matches!(
                    &found,
                    None | Some(Found::Bound(Binding {
                        secret: true,
                        fact: false,
                        ..
                    }))
                )
            {
                return Err(format!("the protected input {name} has another definition"));
            }
        }
        let own = match &found {
            Some(Found::Bound(b)) => b.fact,
            found => found.is_some(),
        };
        if let Some(reason) = self.clash.get(name).filter(|_| !own) {
            return Err(reason.clone());
        }
        match &found {
            Some(Found::Bound(b)) if let Some(reason) = self.unsure.get(&b.ident) => {
                return Err(reason.clone());
            }
            Some(Found::Bound(b)) if let Err(reason) = self.same_here(name, b) => {
                return Err(reason);
            }
            Some(Found::Value(_)) => {
                self.st.expansions += 1;
                if self.st.expansions > 1000 {
                    return Err(CYCLE.into());
                }
            }
            Some(Found::Bound(b)) if b.on_request && !self.st.on_request => {
                return Err(format!(
                    "{name} is set by a task with the tag never, which a run without --tags leaves out"
                ));
            }
            // Also where an earlier value has the name: the new one wins.
            None | Some(Found::Bound(_)) if self.st.pending.contains(name) => {
                return Err(WAIT.into());
            }
            // A caller can supply a host field to the role. Without a local
            // value or a caller, the inventory and the field are ambiguous.
            None if crate::expr::host_variable(name)
                && self.project.in_inventory(name)
                && !self.has_outside(name) =>
            {
                return Err(format!(
                    "the inventory also defines {name}. Give that variable another name"
                ));
            }
            None if let Some(reason) = self.foreign(name) => {
                self.project.wants(&reason);
                return Err(reason);
            }
            Some(Found::Hidden(reason)) => self.project.wants(reason),
            _ => {}
        }
        Ok(found)
    }

    /// The value of a variable of the play or of `set_fact`. `name` names the
    /// type of the records in it.
    pub(crate) fn value(
        &mut self,
        name: &str,
        a: &Arg,
        line: usize,
    ) -> Result<(Value, Typed), Reason> {
        let t = self.plain_value(name, a, line)?;
        if t.ty == Ty::Empty {
            // Nothing says what the elements are.
            return Err("an empty list is not converted: its elements have no type".into());
        }
        let t = self.closed(t, name)?;
        Ok((t.to_value(), t))
    }

    fn is_combined(&self, name: &str) -> bool {
        self.uses.get(name).is_some_and(|u| u.combined)
    }

    /// Some configuration keys cannot name record fields. Keep their
    /// exact order separately from the map used for lookups. A caller
    /// can replace a role default, so its original keys are not fixed.
    fn variable_arg(
        &mut self,
        name: &str,
        value: &Arg,
        want: Option<&Ty>,
        line: usize,
    ) -> Result<Typed, Reason> {
        let used = self.uses.get(name).and_then(|u| u.ty.as_ref());
        if !self.defaults
            && !self.is_combined(name)
            && matches!(want.or(used), Some(Ty::Map(_)))
            && let Arg::Map(entries) = value
            && entries.iter().any(|(key, _)| !value::is_name(&key.text))
        {
            if entries.iter().any(|(key, _)| !key.string) {
                return Err("a configuration mapping needs fixed string keys".into());
            }
            let mut record = self.arg(value, None, line)?;
            if let Ty::Record(fields) = &record.ty
                && let [first, rest @ ..] = fields.as_slice()
                && first.ty.is_scalar()
                && rest.iter().all(|field| field.ty == first.ty)
            {
                record.ty = Ty::Map(Box::new(first.ty.clone()));
                return self.closed(record, name);
            }
            // A loop may need only the keys, or it may take a field
            // from each entry. Keep the record until that use decides
            // which values need a common type.
            return Ok(record);
        }
        self.arg(value, want, line)
    }

    /// The value of a variable that is data and always there. An empty list
    /// has no type yet.
    pub(crate) fn plain_value(
        &mut self,
        name: &str,
        a: &Arg,
        line: usize,
    ) -> Result<Typed, Reason> {
        let t = match a {
            Arg::List(items) => {
                let mut values = Vec::new();
                for item in items {
                    values.push(self.arg(item, None, line)?);
                }
                self.list_of(values, name)?
            }
            // A loop over its entries makes it a map.
            _ if self.defaults || self.is_combined(name) => {
                let used = self.uses.get(name).and_then(|u| u.ty.clone());
                let map = used.filter(|t| matches!(t, Ty::Map(_)));
                let combined = self.is_combined(name);
                let texts = std::mem::replace(&mut self.texts, combined);
                let t = self.arg(a, map.as_ref(), line);
                self.texts = texts;
                let t = t?;
                // Even if all inputs of combine are maps, a field read of
                // the result needs a record with that field.
                if matches!(t.ty, Ty::Map(_))
                    && map.is_none()
                    && uses::record(name, &self.uses).is_some()
                {
                    return Err(crate::expr::COMBINED_MAP.into());
                }
                t
            }
            _ => self.variable_arg(name, a, None, line)?,
        };
        match t.ty {
            Ty::Distribution | Ty::Family => {
                Err(format!("{} is converted only in a comparison", t.code))
            }
            Ty::ServiceManager => Err(crate::typed::SERVICE_MANAGER.into()),
            Ty::Result(_) | Ty::Decision | Ty::FileMatch | Ty::Stat | Ty::Mode | Ty::Encoded => {
                Err("a copy of a whole result is not converted".into())
            }
            Ty::Major => Typed { ty: Ty::Int, ..t }.present(),
            _ => t.present(),
        }
    }

    /// The text of the input from `node` to the next node at its level, as
    /// comment lines.
    fn quote(&self, node: &Node, end: usize) -> Vec<String> {
        let start = node.line.saturating_sub(1);
        let end = end
            .saturating_sub(1)
            .clamp(start + 1, self.input.lines.len().max(start + 1));
        let mut lines: Vec<&str> = self
            .input
            .lines
            .get(start..end.min(self.input.lines.len()))
            .unwrap_or_default()
            .iter()
            .map(String::as_str)
            .collect();
        if crate::tls::omit_source(&lines) {
            return Vec::new();
        }
        let margin = node.column.saturating_sub(1);
        // A comment at the level of the task belongs to the next one.
        let next = |l: &str| {
            let text = l.trim_start();
            text.is_empty() || (text.starts_with('#') && l.len() - text.len() < margin.max(1))
        };
        while lines.len() > 1 && lines.last().is_some_and(|l| next(l)) {
            lines.pop();
        }
        let mut out = Vec::new();
        for (i, l) in lines.iter().enumerate() {
            // The first line starts with "- " before the node, or with the
            // key of a list such as `roles: [web]`.
            let item = l.get(..margin).is_some_and(|before| before.ends_with("- "));
            let cut = if i == 0 && item {
                margin.saturating_sub(2)
            } else {
                l.len() - l.trim_start().len()
            }
            .min(margin.saturating_sub(2))
            .min(l.len());
            out.push(l.get(cut..).unwrap_or(l).to_owned());
        }
        out
    }

    /// A step `fail` for a task that is not converted, with the task as
    /// comments above it.
    pub(crate) fn not_converted(&mut self, node: &Node, end: usize, reason: Reason) -> Item {
        self.wants_all(node, &reason);
        let reason = self.discreet(reason);
        self.report(node.line, reason.clone());
        self.st.gaps += 1;
        let mut step = Step::new(
            "fail",
            Some(source::string(&format!(
                "{GAP}{reason} ({}:{})",
                self.input.path, node.line
            ))),
        );
        step.comments = self.quote(node, end);
        Item::Step(step)
    }

    /// The `fail` step of a task that is not converted, under the guard of
    /// the task: its tags, its `when` and those of the blocks around it.
    pub(crate) fn guarded(&mut self, mut item: Item, node: &Node, inh: &Inherit) -> Item {
        let Item::Step(step) = &mut item else {
            return item;
        };
        if inh.hook && inh.on_request() {
            step.props.push(Prop::expr("when", "false"));
            return item;
        }
        if !inh.hook {
            step.tags = inh.own_tags();
        }
        let mut when = inh.when.clone();
        self.st.known.clone_from(&inh.known);
        if let Some(w) = node.get("when") {
            let before = self.st.clone();
            self.st.vars.clone_from(&inh.vars);
            if let Some(v) = node.get("vars").and_then(|v| vars_of(v).ok()) {
                self.st.vars.extend(v);
            }
            match self.cond(&Arg::of(w), node.line) {
                Ok(c) => when.push(c),
                // The condition itself is what was not converted.
                Err(_) => self.st = before,
            }
        }
        let when = joined_and(&when);
        if when.constant() != Some(true) {
            step.props.push(Prop::expr("when", when.code));
        }
        item
    }

    /// Binds what a task that is not converted registers to the result of its
    /// `fail` step. The run goes on after this step only if it was skipped, and
    /// a step by hand in its place keeps the result.
    fn result_of_gap(&mut self, mut item: Item, node: &Node, inh: &Inherit) -> Item {
        if let Item::Step(step) = &mut item
            && let Some(name) = node.get("register").and_then(Node::text)
            && not_read("register sets", name, &inh.reads).is_ok()
        {
            let alias = self.fresh(name, node.line, "result");
            self.st.registered.insert(alias.clone(), Registered::gap());
            let binding = Binding {
                absent: Absent::Skipped("-1"),
                fact: true,
                ..Binding::new(alias.clone(), Ty::Result(typed::Kind::Other))
            };
            self.bind(name, binding);
            step.alias = Some(alias);
        }
        item
    }

    /// Converts a list of tasks.
    pub(crate) fn tasks(&mut self, list: Option<&Node>, end: usize, inh: &Inherit) -> Vec<Item> {
        self.tasks_after(Vec::new(), None, list, end, inh)
    }

    /// Converts a list of tasks that follow the steps `out` of roles.
    /// `segment` has those of the steps whose handlers wait.
    pub(crate) fn tasks_after(
        &mut self,
        mut out: Vec<Item>,
        mut segment: Option<Segment>,
        list: Option<&Node>,
        end: usize,
        inh: &Inherit,
    ) -> Vec<Item> {
        self.segment.clone_from(&segment);
        let Some(list) = list else {
            return out;
        };
        let Some(items) = list.items() else {
            if !list.is_null() {
                let reason = "the tasks are not a list".into();
                out.push(self.not_converted(list, list.line + 1, reason));
            }
            return out;
        };
        let outside = segment.as_ref().map(|s| s.notified);
        let outside = self.st.notified[..outside.unwrap_or(self.st.notified.len())].to_vec();
        for (i, node) in items.iter().enumerate() {
            if let Some(before) = i.checked_sub(1) {
                self.come_from(&mut out, items[before].line);
            }
            // Several tasks can stand for one of the source.
            let mut after = items[i + 1..].iter().map(|n| n.line);
            let next = after.find(|l| *l > node.line).unwrap_or(end);
            let mut inh = inh.clone();
            inh.last &= i + 1 == items.len();
            self.tags(node, &mut inh);
            if include_of(node) == Some("import_tasks")
                && self.flush_import(node, &inh, &mut out, &mut segment)
            {
                continue;
            }
            let before = self.st.clone();
            if let Some(action) = meta_of(node) {
                if let Err(reason) = self.meta(node, action, &inh, &outside, &mut segment, &mut out)
                {
                    self.st = before;
                    let item = self.not_converted(node, next, reason);
                    out.push(self.guarded(item, node, &inh));
                }
                continue;
            }
            let outer = self.st.on_request;
            self.st.on_request = inh.on_request();
            let hushed = self.hush(node, &inh);
            let (start, result) =
                self.step_after(&mut segment, &mut out, |p| p.task_or_fail(node, next, &inh));
            match result {
                Ok(items) => out.extend(items),
                Err(reason) => {
                    self.st = before;
                    let item = self.not_converted(node, next, reason);
                    let item = self.guarded(item, node, &inh);
                    out.push(self.result_of_gap(item, node, &inh));
                    // Its handlers stand where the step by hand needs them.
                    let handlers = self.notified_by(node).into_iter();
                    self.st.notified.extend(handlers.map(Waiting::Own));
                }
            }
            self.hushed = hushed;
            self.st.on_request = outer;
            if self.st.notified.len() > start.notified {
                segment.get_or_insert(start);
            }
        }
        if let Some(last) = items.last() {
            self.come_from(&mut out, last.line);
        }
        self.segment = segment;
        out
    }

    /// The segment that starts after the steps `out`.
    pub(crate) fn segment_at(&self, out: &[Item]) -> Segment {
        Segment {
            at: out.len(),
            notified: self.st.notified.len(),
            scope: self.st.scopes.last().cloned().unwrap_or_default(),
        }
    }

    /// Notes the line of this file for the steps that have no place yet.
    pub(crate) fn come_from(&self, items: &mut [Item], line: usize) {
        for item in items {
            item.come_from(&self.input.path, line);
        }
    }

    /// Adds the tags of a task, a block or a play to those around it, and
    /// reports the ones that are not converted at the line of the key.
    pub(crate) fn tags(&mut self, node: &Node, inh: &mut Inherit) {
        if inh.handler {
            return;
        }
        let Some((key, value)) = node
            .entries()
            .and_then(|e| e.iter().find(|(k, _)| k.text() == Some("tags")))
        else {
            return;
        };
        let line = key.line;
        let mut own: Vec<String> = Vec::new();
        for tag in tags_of(value) {
            let text = match tag {
                Ok(text) => text,
                Err(reason) => {
                    self.report(line, reason);
                    continue;
                }
            };
            if matches!(text.as_str(), "all" | "tagged" | "untagged") {
                self.report(
                    line,
                    format!("the tag {text} is not converted: it is a word of --tags in Ansible and reserved in Runcil"),
                );
                continue;
            }
            let symbol = symbol(&text);
            // The tags of a program are one set, also over its modules.
            let known = self.project.tag(&symbol, &text);
            match self.st.tags.get(&symbol) {
                _ if known != text => {
                    self.report(
                        line,
                        format!("the tags {known} and {text} both get the name {symbol}: rename one of them"),
                    );
                }
                Some(_) => {}
                None => {
                    if symbol != text {
                        self.note(line, format!("the tag {text} is named {symbol}"));
                    }
                    self.st.tags.insert(symbol.clone(), text);
                }
            }
            if !own.contains(&symbol) {
                own.push(symbol);
            }
        }
        if inh.hook {
            // guarded reports a task with never, which must not run.
            if own.iter().any(|t| t == "never") {
                inh.tags = own;
            } else if !own.is_empty() {
                self.report(
                    line,
                    "a tag inside rescue or always of a block is not converted: these steps run with their block"
                        .into(),
                );
            }
            return;
        }
        for tag in &own {
            self.st
                .step_tags
                .entry(tag.clone())
                .or_insert_with(|| (self.input.path.clone(), line));
        }
        if matches!(include_of(node), Some("include_tasks" | "include_role"))
            && !own.is_empty()
            && !applies_tags(node)
        {
            self.report(
                line,
                "Ansible gives these tags to the include and not to its tasks, and @tags passes down: write the same tags under apply"
                    .into(),
            );
        }
        let around = std::mem::take(&mut inh.tags);
        own.extend(
            around
                .into_iter()
                .filter(|t| !own.contains(t))
                .collect::<Vec<_>>(),
        );
        if own.iter().any(|t| t == "always") && own.iter().any(|t| t == "never") {
            self.report(
                line,
                "always and never together are not converted: always wins in Ansible, and never in Runcil, so the step gets no never"
                    .into(),
            );
            own.retain(|t| t != "never");
        }
        inh.tags = own;
    }

    /// Whether the condition of a task or a block is false on every system
    /// where Runcil runs, because it names another one.
    fn for_others(&mut self, node: &Node, inh: &Inherit) -> bool {
        let Some(when) = node.get("when") else {
            return false;
        };
        let before = self.st.clone();
        self.st.vars.clone_from(&inh.vars);
        self.st.known.clone_from(&inh.known);
        self.st.foreign = false;
        let test = self.cond(&Arg::of(when), node.line);
        let never = self.st.foreign && test.is_ok_and(|t| t.constant() == Some(false));
        self.st = before;
        never
    }

    /// Binds what the tasks of `node`, which are left out, register: in Ansible
    /// each of them has the result of a skipped task.
    fn skipped_results(&mut self, node: &Node) {
        if let Some(name) = node.get("register").and_then(Node::text) {
            let alias = self.free_ident(&ident(name));
            self.st
                .registered
                .insert(alias.clone(), Registered::left_out());
            let binding = Binding {
                absent: Absent::Skipped("-1"),
                fact: true,
                ..Binding::new(alias, Ty::Result(typed::Kind::Other))
            };
            self.bind(name, binding);
        }
        for key in ["block", "rescue", "always"] {
            for task in node.get(key).and_then(Node::items).unwrap_or_default() {
                self.skipped_results(task);
            }
        }
    }

    /// One local host is a property of the calling play. A local
    /// connection on its own can still select several inventory hosts.
    pub(crate) fn per_host(&mut self, value: &Node) -> Result<(), Reason> {
        match Arg::of(value).scalar() {
            Some(Scalar::Bool(false)) => Ok(()),
            Some(Scalar::Bool(true)) => {
                // Both success and refusal depend on this caller. A role
                // used by a later play has to make its own decision.
                self.scoped_source = true;
                if self.outer.sources.one_host_batch {
                    self.note(value.line, "run_once runs once per one-host batch".into());
                    return Ok(());
                }
                if !self.outer.sources.one_local_host {
                    return Err(keyword_reason("run_once"));
                }
                self.note(
                    value.line,
                    "run_once on a single local host: run the exported play once, without an inventory".into(),
                );
                Ok(())
            }
            _ => Err("run_once needs a literal Boolean".into()),
        }
    }

    pub(crate) fn plain_task(
        &mut self,
        node: &Node,
        end: usize,
        inh: &Inherit,
    ) -> Result<Vec<Item>, Reason> {
        self.st.expansions = 0;
        self.st.open.clear();
        self.st.sensitive = false;
        self.st.fed = false;
        if inh.hook && inh.on_request() {
            return Err(
                "a task with the tag never inside rescue or always of a block is not converted: Ansible runs it only when a run selects one of its tags"
                    .into(),
            );
        }
        let Some(entries) = node.entries() else {
            return Err("the task is not a mapping".into());
        };
        if self.for_others(node, inh) {
            self.note(
                node.line,
                "the task is left out: Runcil does not run on the systems that its condition names"
                    .into(),
            );
            self.skipped_results(node);
            return Ok(Vec::new());
        }
        self.note_changes(node);
        if !inh.handler && node.get("block").is_none() {
            let (set, included) = self.names_below(node);
            let setters = crate::plays::Setters::default();
            self.not_awaited(set.iter().chain(&included), &setters)?;
        }
        if let Some(value) = node.get("run_once") {
            self.per_host(value)?;
        }
        if node.get("block").is_some() {
            return self.block(node, end, inh);
        }
        let mut module = None;
        for (k, _) in entries {
            let key = k.text().unwrap_or_default();
            if key == "run_once" || TASK_KEYS.contains(&key) {
                continue;
            }
            if key == "with_first_found" && self.chooses_vars(node) {
                continue;
            }
            if OTHER_KEYS.contains(&key)
                || key.starts_with("with_")
                || matches!(key, "rescue" | "always")
            {
                return Err(keyword_reason(key));
            }
            if let Some(m) = module {
                return Err(format!("the task has two modules, {m} and {key}"));
            }
            module = Some(key);
        }
        let Some(module) = module else {
            return Err("the task has no module".into());
        };
        let mut loops = LOOPS.iter().filter_map(|&k| node.get(k).map(|l| (k, l)));
        let binding = loops.next();
        if let (Some((first, _)), Some((second, _))) = (binding, loops.next()) {
            return Err(format!("the task has two loops, {first} and {second}"));
        }
        self.not_hidden(module)?;
        let short = modules::short_name(module).ok_or_else(|| modules::unknown(module))?;
        let outer = inh;
        let mut inh = inh.clone();
        if let Some(v) = node.get("vars") {
            let vars = own_vars(v, &inh.reads, self.project.is_here())?;
            inh.vars.extend(self.winning(node, vars));
        }
        if let Some(r) = node.get("register").and_then(Node::text) {
            not_read("register sets", r, &inh.reads)?;
        }
        self.st.vars = inh.vars.clone();
        self.st.repeated = None;
        self.st.ahead.clear();
        self.st.awaited = node
            .get("register")
            .and_then(Node::text)
            .filter(|name| self.reads_results(name))
            .map(str::to_owned);
        self.st.known.clone_from(&inh.known);
        self.st.tests.clear();
        if let Some(when) = node.get("when") {
            condition_texts(&Arg::of(when), &mut self.st.tests);
        }
        self.st.conditional = !(self.st.tests.is_empty() && inh.when.is_empty()) || inh.conditional;
        self.keywords(node, &mut inh)?;
        self.st.quiet = inh.hidden;
        if inh.hidden && short == "set_fact" {
            let mut names = Vec::new();
            names_set(node, &mut names);
            self.protects.extend(names);
        }
        let check_lines = self.check_mode(node, short)?;
        if matches!(short, "template" | "copy")
            && let Some(mut tasks) =
                self.by_source(node, module, short, inh.ignore_errors.is_some())?
        {
            let looped = |t: &Node| LOOPS.iter().any(|k| t.get(k).is_some());
            if (inh.ignore_errors.is_some() || inh.rescued)
                && node.get("notify").is_some()
                && looped(node)
                && !tasks.iter().any(looped)
                && tasks.len() > 1
            {
                return Err("a file loop that notifies and whose failure does not end the play is not converted: Ansible notifies nothing if an item fails, and each file has its own step here".into());
            }
            // The item can stand in the name of each of these tasks, also
            // through a variable, and a title is public.
            let named = node.get("name").and_then(Node::text);
            if inh.hidden && looped(node) && named.is_some_and(|name| name.contains("{{")) {
                for task in &mut tasks {
                    if let crate::yaml::Kind::Map(entries) = &mut task.kind {
                        entries.retain(|(key, _)| key.text() != Some("name"));
                    }
                }
            }
            let register = node.get("register").and_then(Node::text).filter(|_| {
                binding.is_some()
                    && tasks
                        .iter()
                        .all(|t| !LOOPS.iter().any(|k| t.get(k).is_some()))
            });
            return self.source_steps(&tasks, register, end, outer);
        }
        let delegate = inh.local;
        let mut args = Args::of(
            short,
            node.get(module).unwrap_or(node),
            modules::form(short),
        )?;
        if let Some(extra) = node.get("args") {
            args.extend(extra)?;
        }

        if short == "set_fact" && (node.get("when").is_some() || !inh.when.is_empty()) {
            self.types_of(node.get(module).unwrap_or(node), node.line);
        }

        let permission = match short {
            "file" | "copy" | "template" => [module, "args"]
                .into_iter()
                .find_map(|k| node.get(k)?.get("mode"))
                .map(|mode| {
                    let directory = short == "file"
                        && args.get(&["state"]).as_ref().and_then(Arg::literal_text)
                            == Some("directory");
                    (mode, if directory { "directory" } else { short })
                }),
            _ => None,
        };
        // The loop binds item while the arguments are converted.
        let each = match binding {
            Some((keyword, l)) => {
                let name = loop_name(node.get("loop_control"))?;
                not_read("the loop sets", &name, &inh.reads)?;
                if let Some((mode, target)) = permission
                    && let Some(modes) = item_modes(l, &name, mode)
                {
                    args.mode_table = Some(crate::options::mode_table(target, modes)?);
                }
                Some(self.each(l, keyword, &name, node.get("when"), &inh.when)?)
            }
            None => None,
        };
        if each.is_some() {
            let register = node.get("register").and_then(Node::text);
            self.st.repeated = register.map(str::to_owned);
        }
        // The condition tells what has a value in the rest of the task.
        let mut when = inh.when.clone();
        if let Some(w) = node.get("when") {
            let listed = self.st.known.split_off(inh.known.len());
            self.st.known.extend_from_slice(&listed);
            let mut own = self.cond(&Arg::of(w), node.line)?;
            // The loop runs no step for a list without a value, so the test
            // for it is left out, unless the condition reads the list too.
            if listed.iter().any(|name| reads_ident(&own.code, name)) {
                self.st.known.clone_from(&inh.known);
                own = self.cond(&Arg::of(w), node.line)?;
                self.st.known.extend_from_slice(&listed);
            }
            self.st.known.extend_from_slice(&own.yes);
            when.push(own);
        }
        let when = joined_and(&when);
        let mut title = node.get("name").map(|n| self.title(n)).transpose()?;
        // A title is public, and no_log protects the item of the loop.
        if inh.hidden
            && let Some(text) = &title
            && let Some((_, item)) = &self.st.item
        {
            let position = item.position.as_ref().map(|p| p.value.as_str());
            let mut words = Vec::new();
            names_in(text, &mut words);
            if words
                .iter()
                .any(|w| *w == item.ident || Some(w.as_str()) == position)
            {
                title = None;
            }
        }
        if modules::is_include(short) {
            let items = self.include(
                node,
                short,
                &mut args,
                &inh,
                title,
                &when,
                each.map(|e| e.clause),
            );
            self.st.item = None;
            self.st.quiet = false;
            return items;
        }
        if short == "find"
            && (inh.ignore_errors.is_some()
                || ["failed_when", "changed_when", "until", "retries"]
                    .iter()
                    .any(|k| node.get(k).is_some()))
        {
            return Err("a search with a task policy is not converted".into());
        }
        if short == "getent" {
            let selected = self.settable(node, &inh, each.is_some(), short)?;
            if selected
                || inh.hook
                || inh.handler
                || inh.ignore_errors.is_some()
                || inh.hidden
                || delegate
                || inh.conditional
                || !inh.when.is_empty()
                || node.get("when").is_some()
            {
                return Err("getent needs an unconditional query on the target".into());
            }
        }
        if short == "assert" {
            not_asserted(node, &inh)?;
        }
        let mode_check = match permission {
            Some((mode, target)) if args.mode_table.is_none() => {
                self.record_mode(mode, target, &mut args)?
            }
            _ => None,
        };
        let out = if check_lines {
            if inh.ignore_errors.is_some()
                || ["failed_when", "changed_when", "until", "retries"]
                    .iter()
                    .any(|k| node.get(k).is_some())
            {
                return Err("a line check with a task policy is not converted".into());
            }
            modules::Out::Ops(modules::check_lines(
                self, &mut args, node.line, inh.hidden,
            )?)
        } else {
            modules::call(self, short, &mut args, node.line)?
        };
        args.finish()?;
        let ops = match out {
            modules::Out::Values(entries) => {
                return self.set_fact(node, entries, &inh, &when, each.is_some());
            }
            modules::Out::File(file) => {
                return self.include_vars(node, &file, &inh, &when, each.is_some());
            }
            modules::Out::Ops(mut ops) => {
                if let Some(check) = mode_check {
                    ops.insert(0, check);
                }
                ops
            }
        };
        let always = node.get("when").is_none() && inh.when.is_empty() && each.is_none();
        if always && matches!(short, "apt" | "package") {
            self.st.stale_index = false;
        }
        // item stays bound for when and environment.
        let ahead = std::mem::take(&mut self.st.ahead);
        let mut items = self.finish_steps(node, short, ops, &inh, title, &when, each, delegate);
        if let Ok(items) = &mut items
            && !ahead.is_empty()
        {
            items.insert(0, Item::Values(Vec::new(), ahead));
        }
        self.st.item = None;
        self.st.quiet = false;
        self.st.repeated = None;
        items
    }

    /// A fixed record can supply permissions without changing the text read by
    /// other options. A role parameter can also be supplied by another caller,
    /// so the role checks its input before the operation.
    fn record_mode(
        &mut self,
        mode: &Node,
        target: &str,
        args: &mut Args,
    ) -> Result<Option<Op>, Reason> {
        let Some(expr) = loop_input(mode)? else {
            return Ok(None);
        };
        let Expr::Attr(base, field) = &expr else {
            return Ok(None);
        };
        let Expr::Name(name) = base.as_ref() else {
            return Ok(None);
        };
        if self.st.item.as_ref().is_some_and(|(item, _)| item == name) {
            return Ok(None);
        }
        let value = self.expr(&expr, Some(&Ty::Int), mode.line)?;
        if value.ty != Ty::Str || value.secret || value.absent != Absent::Never {
            return Ok(None);
        }
        let Some(Found::Bound(b)) = self.lookup(name) else {
            return Ok(None);
        };
        if !matches!(b.ty, Ty::Record(_)) {
            return Ok(None);
        }
        let parameter = !value.given.only_literals();
        let given = if parameter {
            // A hint proves what a particular caller supplied, never what
            // an arbitrary parameter, a shadowing name or a default holds.
            let hint = self.hint_given(name);
            let field = hint.field(field);
            if !field.only_literals()
                || b.given != hint.open()
                || !self.st.takes.iter().any(|take| {
                    take.name == *name
                        && take.ident == b.ident
                        && take.default.is_none()
                        && !take.nullable
                })
            {
                return Ok(None);
            }
            self.caller_modes.insert(name.clone());
            field
        } else {
            value.given
        };
        let [text] = given.texts.as_slice() else {
            return Ok(None);
        };
        let bits = crate::options::field_mode(target, text, "record")?;
        let Some((_, arg)) = args.entries.iter_mut().find(|(k, _)| k == "mode") else {
            return Ok(None);
        };
        // Keep the original value everywhere else. A canonical octal
        // spelling also gives a recursive change the exact same bits.
        *arg = Arg::string(&format!("0{bits:o}"));
        if !parameter {
            return Ok(None);
        }
        let expected = source::string(text);
        let message = source::string(&format!("No converted mode for {name}.{field}"));
        let mut op = Op::plain(Step::new("fail", Some(message)));
        op.when = Some(Typed::test(
            format!("{} != {expected}", value.code),
            level::TEST,
            format!("{} == {expected}", value.code),
            level::TEST,
        ));
        op.required = true;
        op.looks = true;
        Ok(Some(op))
    }

    /// A true return value selects the read-only line check.
    fn check_mode(&mut self, node: &Node, module: &str) -> Result<bool, Reason> {
        let Some(c) = node.get("check_mode") else {
            return Ok(false);
        };
        if modules::is_include(module) {
            return Err(keyword_reason("check_mode"));
        }
        match self.boolean(&Arg::of(c), c.line)?.as_str() {
            "false" => Ok(false),
            "true" if module == "lineinfile" => Ok(true),
            _ => Err(format!(
                "check_mode is converted only with false for {module} outside a check for absent lines"
            )),
        }
    }

    /// Reads the keywords that a task or a block passes on.
    pub(crate) fn keywords(&mut self, node: &Node, inh: &mut Inherit) -> Result<(), Reason> {
        if let Some(m) = node.get("become_method").map(Arg::of)
            && m.literal_text() != Some("sudo")
        {
            return Err("become_method other than sudo is not converted".into());
        }
        if let Some(b) = node.get("become").map(Arg::of) {
            let text = self.boolean(&b, node.line)?;
            match text.as_str() {
                "true" => inh.elevation.on = Some(true),
                "false" => inh.elevation.on = Some(false),
                _ => return Err("a become that a variable decides is not converted".into()),
            }
        }
        if let Some(u) = node.get("become_user") {
            inh.elevation.user = Some(Arg::of(u));
        }
        if let Some(host) = node.get("delegate_to").map(Arg::of) {
            match host.literal_text() {
                Some("localhost" | "127.0.0.1") => inh.local = true,
                _ => return Err(keyword_reason("delegate_to")),
            }
        }
        if let Some(i) = node.get("ignore_errors").map(Arg::of) {
            // A literal false also overrides an enclosing condition.
            let dynamic = matches!(i.scalar(), Some(Scalar::Template(_)));
            inh.ignore_errors = (dynamic || self.boolean(&i, node.line)? != "false").then_some(i);
        }
        if let Some(n) = node.get("no_log").map(Arg::of) {
            // Only what the run shows depends on it, so a variable is no
            // reason to show a value that it can hide.
            inh.hidden = match n.scalar() {
                Some(Scalar::Template(_)) => {
                    let text = n.raw().unwrap_or_default();
                    let text = format!(
                        "no_log is decided by {text}: here nothing shows the arguments and the result, whatever its value"
                    );
                    self.note(node.line, text);
                    true
                }
                _ => self.boolean(&n, node.line)? == "true",
            };
        }
        if let Some(e) = node.get("environment") {
            match Arg::of(e) {
                Arg::Map(entries) => {
                    inh.env
                        .extend(entries.into_iter().map(|(k, v)| (k.text, v)));
                    inh.block_env = true;
                }
                _ => return Err("an environment that is not a mapping is not converted".into()),
            }
        }
        Ok(())
    }

    /// The title of a task or a block. A name with an expression that is not
    /// converted, or that would only need a new parameter, stays as it is.
    fn title(&mut self, name: &Node) -> Result<String, Reason> {
        let raw = name.text().ok_or("the name is not a text")?;
        if matches!(value::text(raw), Scalar::Template(_)) {
            let before = self.st.clone();
            match self.template(raw, Some(&Ty::Str), name.line) {
                Ok(t)
                    if t.ty == Ty::Str
                        && t.absent == Absent::Never
                        && !t.secret
                        && self.st.lines.len() == before.lines.len()
                        && self.st.facts == before.facts
                        && self.st.kernel_release == before.kernel_release
                        && self.st.system_names == before.system_names
                        && self.st.system_ids == before.system_ids
                        && self.st.manager == before.manager =>
                {
                    return Ok(t.code);
                }
                _ => self.st = before,
            }
        }
        Ok(source::string(raw))
    }

    /// Match both the list and the visible position binding. An inner
    /// template loop can hide the task's position.
    pub(crate) fn position_binding(&self, base: &Expr, at: &Expr) -> Option<Box<Position>> {
        let (Expr::Name(list), Expr::Name(pos)) = (base, at) else {
            return None;
        };
        let Found::Bound(binding) = self.lookup(pos)? else {
            return None;
        };
        binding.position.filter(|index| *list == index.list)
    }

    /// A computed index is safe when each supplied this exact position
    /// and element. Require both the source name and the original binding.
    pub(crate) fn at_position(
        &mut self,
        base: &Expr,
        at: &Expr,
        line: usize,
    ) -> Result<Option<Typed>, Reason> {
        // A template can only read the selected element as a parameter.
        if self.st.render.is_some() {
            return Ok(None);
        }
        let Some(index) = self.position_binding(base, at) else {
            return Ok(None);
        };
        let source = self.expr(base, None, line)?.present()?;
        let Ty::List(element) = source.ty else {
            return Err("the indexed name no longer gives a list".into());
        };
        if source.code != index.code {
            return Err("the indexed list changed inside the task".into());
        }
        Ok(Some(Typed {
            secret: source.secret,
            given: source.given.element(),
            ..Typed::new(index.value, *element, level::ATOM)
        }))
    }

    /// The property `each` of a loop, with the variable `name` bound. `when`
    /// has the conditions of the blocks around the task.
    fn each(
        &mut self,
        l: &Node,
        keyword: &str,
        name: &str,
        condition: Option<&Node>,
        when: &[Typed],
    ) -> Result<Repetition, Reason> {
        let flatten = keyword == "with_items";
        let sequence = matches!(keyword, "loop" | "with_items" | "with_list");
        let input = match keyword {
            "with_dict" => Some(dict_items(l)?),
            _ if sequence || condition.is_some() => loop_input(l).ok().flatten(),
            _ => None,
        };
        self.st.source = None;
        if sequence
            && let Some(e) = &input
            && let Some(repetition) = self.each_result(e, name, l.line)?
        {
            return Ok(repetition);
        }
        let tested = |e: &Expr| condition.is_some_and(|w| uses::tests(w, e));
        let positions = input
            .as_ref()
            .and_then(positions)
            .filter(|_| keyword == "loop");
        let mut pair = false;
        let mut size = None;
        let list = match (input.as_ref(), &Arg::of(l)) {
            (_, arg) if keyword == "with_subelements" => {
                pair = true;
                self.lookup_pairs(arg, l.line)?
            }
            (Some(Expr::Filter(e, filter, args)), _)
                if keyword == "loop" && filter == "subelements" =>
            {
                pair = true;
                self.filter_pairs(e, args, l.line)?
            }
            _ if let Some(source) = positions => {
                if self.lookup("range").is_some()
                    || self.project.in_inventory("range")
                    || source == name
                {
                    return Err("a variable hides range or the list it numbers".into());
                }
                let base = Expr::Name(source.into());
                self.expr(&base, None, l.line)?.present()?
            }
            (Some(e), _) if let Some(paths) = self.found_paths(e) => Typed {
                ty: Ty::List(Box::new(Ty::FileMatch)),
                ..paths?
            },
            (Some(Expr::Filter(e, filter, args)), _) if filter == "dict2items" && tested(e) => {
                self.items_of(e, args, l.line, true)?
            }
            (Some(e), _) if keyword == "with_dict" => self.expr(e, None, l.line)?.present()?,
            (_, Arg::List(items)) => {
                let mut values = Vec::new();
                for item in items {
                    match item {
                        Arg::List(inner) if flatten => {
                            for item in inner {
                                values.push(self.arg(item, None, l.line)?);
                            }
                        }
                        item => values.push(self.arg(item, None, l.line)?),
                    }
                }
                // with_items flattens a list that an element names.
                if flatten && values.iter().any(|v| matches!(v.ty, Ty::List(_))) {
                    self.flattened(values)?
                } else {
                    size = Some(values.len());
                    self.list_of(values, "item")?
                }
            }
            (expr, arg) => match self.arg(arg, Some(&Ty::strings()), l.line)? {
                // Ansible asks the condition of the task first, and then says
                // that the list of the loop is undefined.
                t if expr.is_some_and(tested) && matches!(t.absent, Absent::Undefined(_)) => {
                    self.st.known.push(t.code.clone());
                    Typed {
                        code: format!("{} ?? []", t.at(level::OR)),
                        level: level::ELSE,
                        absent: Absent::Never,
                        ..t
                    }
                }
                t => t.present()?,
            },
        };
        // A step reads its list before its condition.
        let guarded = |list: &Typed| {
            let mut tests: Vec<String> = Vec::new();
            for known in when.iter().flat_map(|w| &w.yes) {
                let test = format!("{known} has value");
                if reads_ident(&list.code, known) && !tests.contains(&test) {
                    tests.push(test);
                }
            }
            (!tests.is_empty())
                .then(|| format!("{} if {} else []", list.at(level::OR), tests.join(" and ")))
        };
        let list = match self.st.awaited.take() {
            Some(result) if !list.secret && !value::is_name(&list.code) => {
                let list = match guarded(&list) {
                    Some(code) => Typed {
                        code,
                        level: level::IF,
                        parts: None,
                        ..list
                    },
                    None => list,
                };
                self.named_list(&result, list, l.line)?
            }
            _ => list,
        };
        let ty = match list.ty {
            Ty::List(t) if flatten && matches!(*t, Ty::List(_)) => {
                return Err("with_items over a list of lists is not converted: use flatten".into());
            }
            Ty::List(ref t) => t.as_ref().clone(),
            Ty::Empty => return Err("the loop is over an empty list".into()),
            _ => return Err("the loop is not over a list".into()),
        };
        let ident = self.fresh(name, l.line, "loop variable");
        self.st.loops.insert(ident.clone());
        let code = guarded(&list).unwrap_or_else(|| list.code.clone());
        let (names, binding) = if let Some(source) = positions {
            let item = self.free_ident("element");
            self.st.loops.insert(item.clone());
            let position = Position {
                list: source.to_owned(),
                code: list.code,
                value: item.clone(),
            };
            (
                format!("{ident}, {item}"),
                Binding {
                    secret: list.secret,
                    position: Some(Box::new(position)),
                    ..Binding::new(ident, Ty::Int)
                },
            )
        } else {
            (
                ident.clone(),
                Binding {
                    secret: list.secret,
                    given: list.given.element(),
                    pair,
                    ..Binding::new(ident, ty)
                },
            )
        };
        self.st.used.remove(&binding.ident);
        if binding.position.is_none() && !binding.pair {
            self.st.source = Some(crate::repeated::Source {
                code: code.clone(),
                name: name.to_owned(),
                element: binding.clone(),
            });
        }
        self.st.item = Some((name.to_owned(), binding));
        // The limit is public, so it cannot be the size of a protected list.
        let mut words = Vec::new();
        names_in(&code, &mut words);
        let hidden = |w: &String| self.st.protected.contains(w) || self.st.private.contains(w);
        let limit = match size {
            Some(n) => (n + 1).to_string(),
            None if list.secret || words.iter().any(hidden) => NO_LIMIT.to_owned(),
            None => format!("len({code}) + 1"),
        };
        Ok(Repetition {
            clause: format!("{names} in {code}"),
            limit,
        })
    }

    /// The lists and the single values of `with_items` as one list.
    fn flattened(&mut self, values: Vec<Typed>) -> Result<Typed, Reason> {
        let mut lists: Vec<Typed> = Vec::new();
        let mut single: Vec<Typed> = Vec::new();
        for v in values {
            if matches!(v.ty, Ty::List(_)) {
                if !single.is_empty() {
                    lists.push(self.list_of(std::mem::take(&mut single), "item")?);
                }
                lists.push(v.present()?);
            } else {
                single.push(v);
            }
        }
        if !single.is_empty() {
            lists.push(self.list_of(single, "item")?);
        }
        if lists.len() == 1 {
            return Ok(lists.remove(0));
        }
        let mut ty = lists[0].ty.clone();
        for l in &lists[1..] {
            ty = ty
                .same(&l.ty)
                .ok_or("the elements of the loop have different types")?;
        }
        let codes: Vec<&str> = lists.iter().map(|l| l.code.as_str()).collect();
        let code = format!("concat({})", codes.join(", "));
        let secret = lists.iter().any(|l| l.secret);
        let given = lists.into_iter().map(|l| l.given).reduce(Given::or);
        Ok(Typed {
            secret,
            given: given.unwrap_or_default(),
            ..Typed::new(code, ty, level::ATOM)
        })
    }

    /// Puts the keywords of a task on its steps.
    #[allow(clippy::too_many_arguments, reason = "the parts of one task")]
    fn finish_steps(
        &mut self,
        node: &Node,
        module: &str,
        ops: Vec<Op>,
        inh: &Inherit,
        title: Option<String>,
        when: &Typed,
        each: Option<Repetition>,
        delegate: bool,
    ) -> Result<Vec<Item>, Reason> {
        let line = node.line;
        // A step that looks for something belongs to one item, so a group
        // goes over the list. It keeps the names of its steps.
        let grouped = each.is_some() && (ops.iter().any(|op| op.looks) || ops.len() > 1);
        if grouped && node.get("register").is_some() && ops.iter().any(|op| op.process) {
            return Err(
                "register of a loop with a command and additional steps is not converted".into(),
            );
        }
        let mut notify = match node.get("notify") {
            Some(n) => self.notify(n)?,
            None => Vec::new(),
        };
        if inh.handler {
            notify.retain(|name| !self.closing.contains(name));
        }
        let session = if !ops.iter().any(|op| op.host) {
            None
        } else if delegate {
            Some(self.local_session(inh, line)?)
        } else {
            self.session(inh, line)?
        };
        let mut policy = Vec::new();
        // failedWhen judges only what the operation did, and Ansible goes on
        // after every failure then, such as a program that is not installed.
        let never_fails = never_fails(node);
        let condition = inh
            .ignore_errors
            .as_ref()
            .map(|arg| self.boolean(arg, line))
            .transpose()?;
        let allow = never_fails
            .then_some("true")
            .or(condition.as_deref().filter(|v| *v != "false"));
        // maxFailures controls scheduling. A limit above the item count
        // lets every item run. The original policy decides whether the first
        // failure reaches rescue after the last item.
        let aggregate = each.is_some() && !notify.is_empty();
        if aggregate
            && (node.get("register").is_some() || never_fails || ops.iter().any(|op| !op.host))
        {
            return Err(
                "a loop that notifies needs host operations without register or failed_when: false"
                    .into(),
            );
        }
        let finish_loop = each.is_some()
            && (grouped || matches!(&ops[..], [op] if op.host && !op.required))
            && (allow != Some("true") || aggregate);
        let mut call = Step::default();
        if aggregate {
            call.session.clone_from(&session);
            if inh.hidden {
                call.prop("sensitive", "true");
            }
            if !inh.hook {
                call.tags = inh.own_tags();
            }
        }
        if each.is_some()
            && let Some(test) = allow
            && test != "true"
            && (!finish_loop
                || self.st.item.as_ref().is_some_and(|(_, item)| {
                    reads_ident(test, &item.ident)
                        || item
                            .position
                            .as_ref()
                            .is_some_and(|p| reads_ident(test, &p.value))
                }))
        {
            return Err(
                "a loop with a conditional ignore_errors needs host operations and a condition independent of the item".into(),
            );
        }
        let tolerated = allow.is_some();
        if module == "apt_repository"
            && ops.iter().any(|op| op.required)
            && node.get("changed_when").is_some()
        {
            return Err("changed_when on a source-list edit is not converted".into());
        }
        if ops.iter().any(|op| op.required)
            && (tolerated
                || node.get("failed_when").is_some()
                || node.get("until").is_some()
                || node.get("retries").is_some()
                || node.get("check_mode").is_some())
        {
            return Err(
                "a task with required steps cannot override failures, retries or check mode".into(),
            );
        }
        if let Some(condition) = allow {
            if aggregate {
                call.prop("policy.allowFail", condition);
            } else if !grouped {
                policy.push(Prop::expr("allowFail", condition));
            }
        }
        let until = node.get("until").map(Arg::of);
        let retries = node.get("retries").map(Arg::of);
        let again = until.is_some() || retries.is_some();
        if (again || node.get("failed_when").is_some() && !never_fails)
            && ops.iter().any(|op| !op.policy.is_empty())
        {
            return Err(
                "until, retries and failed_when of a module that waits itself are not converted"
                    .into(),
            );
        }
        if again {
            let tries = match &retries {
                Some(r) => match r.scalar() {
                    Some(Scalar::Int(n)) if *n >= 0 => n
                        .checked_add(1)
                        .ok_or("retries is too large to be converted")?,
                    _ => return Err("retries that is not a literal number is not converted".into()),
                },
                None => 4,
            };
            policy.push(Prop::expr("attempts", tries.to_string()));
            let delay = match node.get("delay").map(Arg::of) {
                Some(d) => match d.scalar() {
                    Some(Scalar::Int(n)) if *n >= 0 => *n,
                    _ => return Err("delay that is not a literal number is not converted".into()),
                },
                None => 5,
            };
            policy.push(Prop::expr("delay", format!("{delay}s")));
        } else if node.get("delay").is_some() {
            // Ansible waits only between the tries of retries.
        }
        let register = node
            .get("register")
            .map(|r| r.text().unwrap_or_default().to_owned());
        // A task can need a check before the operation or a follow-up
        // after it. Only the operation supplies the task's result.
        let result = ops
            .iter()
            .rposition(|op| !op.looks)
            .map_or(ops.len(), |i| i + 1);
        let last = ops[..result].last();
        let kind = if module == "find" {
            typed::Kind::Find
        } else {
            last.map_or(typed::Kind::Other, |op| kind_of(&op.step.head))
        };
        // A command always changes something in Ansible, and changed_when is
        // evaluated before the other conditions.
        // A command that the converter writes for a module can say it itself.
        let usual = last.and_then(|op| op.changed.as_deref()) != Some("false");
        self.st.result_changed = (kind == typed::Kind::Process).then(|| Typed::bool(usual));
        let changed_when = match node.get("changed_when") {
            Some(c) => Some(self.result_cond(&Arg::of(c), register.as_deref(), kind, line)?),
            None => None,
        };
        if changed_when.is_some() {
            self.st.result_changed.clone_from(&changed_when);
        }
        // Behind a step that looks, the only step of such a task runs where it
        // has something to do. Ansible judges the task in any case.
        let looked = match &ops[..] {
            [first, _] if first.looks => first.step.alias.clone(),
            [first, .., last] if first.required && last.when.is_some() => first.step.alias.clone(),
            _ => None,
        };
        let judged = |c: &Typed| c.constant() != Some(false);
        // Ansible judges the result of all the steps together.
        let several = ops.len() > 1 && ops.iter().any(|op| op.looks);
        if several && looked.is_none() && node.get("failed_when").is_some() && !never_fails {
            return Err("failed_when of a task that becomes several steps is not converted".into());
        }
        if looked.is_some()
            && (changed_when.as_ref().is_some_and(judged)
                || node.get("failed_when").is_some() && !never_fails)
        {
            return Err("changed_when and failed_when of a task that leaves an existing file as it is are not converted".into());
        }
        if let Some(u) = &until {
            if node.get("failed_when").is_some() {
                return Err("until together with failed_when is not converted".into());
            }
            let c = self.result_cond(u, register.as_deref(), kind, line)?;
            // The status that the request expects is its own judgment.
            let status = last.and_then(|op| op.step.get("expect"));
            let expected = status.map(|status| format!("result.statusCode == {status}"));
            let judged = register
                .as_deref()
                .is_some_and(|r| implies_success(u, r, status));
            if expected.as_deref() != Some(c.code.as_str()) {
                let failed = until_failed(&c, kind, judged);
                let runs = matches!(kind, typed::Kind::Process | typed::Kind::Http);
                let holds = c.constant() == Some(true);
                if runs && !judged && failed.as_deref().map_or(holds, |f| f != "true") {
                    self.note(line, modules::TRIES_AGAIN.to_owned());
                }
                policy.extend(failed.map(|failed| Prop::expr("failedWhen", failed)));
            }
        }
        if let Some(f) = node.get("failed_when").filter(|_| !never_fails) {
            let f = Arg::of(f);
            let c = self.result_cond(&f, register.as_deref(), kind, line)?;
            policy.push(Prop::expr("failedWhen", c.code));
            let exec = last.is_some_and(|op| op.step.head == "exec");
            if exec && !fails_without_program(&f, register.as_deref().unwrap_or_default()) {
                let text = if tolerated {
                    FAILED_WITHOUT_PROGRAM
                } else {
                    NOT_INSTALLED
                };
                self.note(line, text.to_owned());
            }
        }
        self.st.result_changed = None;
        let exec = last.is_some_and(|op| op.step.head == "exec");
        if exec
            && tolerated
            && (register.is_some() || !notify.is_empty())
            && changed_when
                .as_ref()
                .is_some_and(|c| c.constant() != Some(false))
        {
            self.note(line, CHANGED_WITHOUT_PROGRAM.to_owned());
        }
        let changed_when = changed_when.map(|c| c.code);
        if each.is_some()
            && !finish_loop
            && !tolerated
            && ops.iter().any(|op| op.host || op.process)
        {
            self.note(line, crate::modules::ENDS_EARLY.to_owned());
        }
        let mut others = Vec::new();
        let last_alias = register
            .as_ref()
            .map(|name| self.fresh(name, line, "result"));
        let mut items = Vec::new();
        for (i, op) in ops.into_iter().enumerate() {
            let Op {
                mut step,
                host,
                process,
                env,
                when: own,
                changed: own_changed,
                counts,
                looks,
                required: _,
                policy: own_policy,
                unplanned,
            } = op;
            let when = match own {
                // The task has the same condition.
                Some(own) if when.holds(&own.code) => when.clone(),
                Some(own) => both(when.clone(), own),
                None => when.clone(),
            };
            // An ordinary command cannot predict the output of a dry run.
            // Ansible skips it, yet gives a registered name empty streams
            // and status zero. A false task guard leaves those fields absent.
            if unplanned && changed_when.as_ref().is_some_and(|c| c != "false") {
                return Err("changed_when of a metadata refresh is not converted: a preview leaves the step out, and in Ansible the task counts as changed there".into());
            }
            let silent = (register.is_some() || finish_loop)
                && matches!(module, "command" | "shell")
                && node.get("check_mode").is_none()
                && step.get("creates").is_none()
                && step.get("removes").is_none();
            let preview = (silent || unplanned)
                && when.constant() != Some(false)
                && !when.holds("not run.dryRun");
            let original = preview.then(|| when.at(level::NOT));
            let when = if preview {
                both(
                    when,
                    Typed::test(
                        "not run.dryRun".into(),
                        level::NOT,
                        "run.dryRun".into(),
                        level::ATOM,
                    ),
                )
            } else {
                when
            };
            if host && !aggregate {
                step.session.clone_from(&session);
            }
            let mut props = Vec::new();
            if let Some(t) = title.as_ref().filter(|_| !grouped) {
                props.push(Prop::expr("title", t.clone()));
            }
            if when.constant() != Some(true) {
                props.push(Prop::expr("when", when.code.clone()));
            }
            if let Some(e) = each.as_ref().filter(|_| !grouped) {
                props.push(Prop::expr("each", e.clause.clone()));
                if finish_loop {
                    props.push(Prop::expr("maxFailures", e.limit.clone()));
                }
            }
            props.append(&mut step.props);
            if env {
                let entries = self.env(&inh.env, node)?;
                if !entries.is_empty() {
                    props.push(Prop {
                        key: "env".into(),
                        value: Value::Block(entries),
                    });
                }
            } else if node.get("environment").is_some() || (host && inh.block_env) {
                return Err(format!(
                    "{} takes no environment: configure it on the machine, or run the program with exec and env",
                    step.head
                ));
            }
            if inh.hidden {
                props.push(Prop::expr("sensitive", "true"));
            }
            let mut policy = policy.clone();
            policy.extend(own_policy);
            let head = step.head.as_str();
            // The output of a program that failed can be read then.
            if never_fails && matches!(kind_of(head), typed::Kind::Process | typed::Kind::Http) {
                policy.push(Prop::expr("failedWhen", "false"));
            }
            // command and shell always change something in Ansible.
            let changes = process
                && changed_when.is_none()
                && own_changed.is_none()
                && (!notify.is_empty()
                    || register.as_ref().is_some_and(|name| {
                        self.reads_changed() || self.project.publishes_any(name)
                    }));
            let changed = changed_when
                .clone()
                .or(own_changed)
                .or_else(|| changes.then(|| "true".to_owned()));
            if (host || process) && node.get("check_mode").is_some() {
                // A step with readOnly has never changed something, whatever
                // changedWhen says.
                if matches!(head, "exec" | "sh") && changed.as_ref().is_none_or(|c| c == "false") {
                    props.push(Prop::expr("readOnly", "true"));
                } else if !matches!(
                    head,
                    "exec.read" | "fs.stat" | "fs.read" | "http.get" | "http.head"
                ) {
                    let text = format!(
                        "a dry run leaves {head} out, and Ansible performs it in check mode too, because of check_mode: false"
                    );
                    self.note(line, text);
                }
            }
            let read_only = props.iter().any(|p| p.key == "readOnly");
            if host || process {
                // A step that only reads has changed nothing.
                if let Some(c) = changed.filter(|_| !read_only && !looks) {
                    policy.push(Prop::expr("changedWhen", c));
                }
            } else if looks {
                // They belong to the step behind it, and a pause does not fail.
                policy.clear();
            } else if changed_when.as_ref().is_some_and(|c| c != "false") || !policy.is_empty() {
                // Such a step never changes something, in Ansible too.
                return Err(format!("the policies of {} are not converted", step.head));
            }
            if !policy.is_empty() {
                props.push(Prop {
                    key: "policy".into(),
                    value: Value::Block(policy),
                });
            }
            if !notify.is_empty() && !looks && (!aggregate || i + 1 == result) {
                let own = notify.iter().cloned().map(Waiting::Own);
                self.st.notified.extend(own);
                self.order_note(line);
                if !host {
                    return Err(format!("{} cannot notify a handler", step.head));
                }
                let list = if notify.len() == 1 {
                    notify[0].clone()
                } else {
                    format!("[{}]", notify.join(", "))
                };
                if aggregate {
                    call.prop("notify", list);
                } else {
                    props.push(Prop::expr("notify", list));
                }
            }
            step.props = props;
            if !inh.hook && !grouped && !aggregate {
                step.tags = inh.own_tags();
            }
            if !grouped
                && i + 1 < result
                && counts
                && let Some(name) = &register
            {
                let alias = self.free_ident(&ident(name));
                others.push(alias.clone());
                step.alias = Some(alias);
            }
            if !grouped
                && i + 1 == result
                && let Some(name) = &register
                && let Some(alias) = last_alias.clone()
            {
                let skips = |key: &str| step.props.iter().any(|p| p.key == key);
                let absent = if skips("creates") || skips("removes") {
                    // Ansible gives such a command the code 0.
                    Absent::Skipped("0")
                } else if tolerated && step.head == "exec" {
                    // A program that is not installed.
                    Absent::Skipped("2")
                } else if when.constant() != Some(true) || tolerated {
                    Absent::Skipped("-1")
                } else {
                    Absent::Never
                };
                let mut task = Registered::of(node, kind, each.is_some(), tolerated);
                if !usual {
                    task.never_changes(node);
                }
                task.others = std::mem::take(&mut others);
                task.looked.clone_from(&looked);
                task.command_preview = original;
                task.unplanned = unplanned;
                self.st.registered.insert(alias.clone(), task);
                self.st.sources.remove(&alias);
                if each.is_some()
                    && let Some(source) = self.st.source.take()
                {
                    self.st.sources.insert(alias.clone(), source);
                }
                let kind = if each.is_some() {
                    typed::Kind::Loop
                } else if module == "lineinfile" {
                    // The internal read never supplies slurp's content field.
                    typed::Kind::Other
                } else {
                    kind
                };
                let binding = Binding {
                    absent,
                    fact: true,
                    ..Binding::new(alias.clone(), Ty::Result(kind))
                };
                self.bind(name, binding);
                if self.st.fed {
                    self.st.protected.insert(alias.clone());
                }
                if inh.hidden {
                    self.st.private.insert(alias.clone());
                }
                step.alias = Some(alias);
            }
            if step.head == "fs.stat"
                && each.is_none()
                && let Some(name) = &register
                && i + 1 == result
            {
                let extra = self.linux_stat(&step, name, line)?;
                items.push(Item::Step(step));
                items.extend(extra);
            } else {
                items.push(Item::Step(step));
            }
        }
        if let Some(each) = each.filter(|_| grouped) {
            let place = format!("Loop at {}:{line}", self.input.path);
            let mut props = vec![Prop::expr("each", each.clause)];
            if finish_loop {
                props.push(Prop::expr("maxFailures", each.limit));
            }
            if !aggregate && let Some(condition) = allow {
                props.push(Prop::expr("policy.allowFail", condition));
            }
            if let (Some(name), Some(alias)) = (&register, &last_alias) {
                // A skipped task skips the whole group. Otherwise a run of
                // skipped children alone would count as an executed item.
                if when.constant() != Some(true) {
                    props.push(Prop::expr("when", when.code.clone()));
                }
                let task = Registered::of(node, typed::Kind::Other, true, tolerated);
                self.st.registered.insert(alias.clone(), task);
                let mut binding = Binding::new(alias.clone(), Ty::Result(typed::Kind::Loop));
                binding.fact = true;
                // A skipped group has not succeeded, and a tolerated failure
                // of an item does not make it fail.
                if when.constant() != Some(true) || tolerated {
                    binding.absent = Absent::Skipped("-1");
                }
                self.bind(name, binding);
                if self.st.fed {
                    self.st.protected.insert(alias.clone());
                }
                if inh.hidden {
                    self.st.private.insert(alias.clone());
                }
            }
            items = vec![Item::Group(Group {
                title: title.unwrap_or_else(|| source::string(&place)),
                alias: last_alias,
                props,
                tags: if inh.hook || aggregate {
                    Vec::new()
                } else {
                    inh.own_tags()
                },
                steps: items,
                ..Group::default()
            })];
        }
        if aggregate {
            return self.loop_call(items, call, line);
        }
        Ok(items)
    }

    /// A condition after a try: the register name of the task is `result`.
    fn result_cond(
        &mut self,
        a: &Arg,
        register: Option<&str>,
        kind: typed::Kind,
        line: usize,
    ) -> Result<Typed, Reason> {
        self.st.scopes.push(HashMap::new());
        // Here the name means the result of the item itself.
        let repeated = self.st.repeated.take();
        if let Some(name) = register {
            let binding = Binding {
                fact: true,
                ..Binding::new("result".into(), Ty::Result(kind))
            };
            self.bind(name, binding);
        }
        let out = self.cond(a, line);
        self.st.scopes.pop();
        self.st.repeated = repeated;
        out
    }

    fn env(&mut self, entries: &[(String, Arg)], node: &Node) -> Result<Vec<Prop>, Reason> {
        // A later entry takes the place of an earlier one with its name, and
        // the process gets only that one.
        let mut out: Vec<(Prop, bool)> = Vec::new();
        for (k, v) in entries {
            let value = self.text_of(v, node.line)?;
            let key = source::string(k);
            out.retain(|(p, _)| p.key != key);
            out.push((Prop::expr(&key, value.code), value.secret));
        }
        self.st.fed |= out.iter().any(|(_, secret)| *secret);
        Ok(out.into_iter().map(|(p, _)| p).collect())
    }

    /// The handlers that `notify` names. It is an error if Ansible runs one
    /// more that this file does not have.
    fn notify(&mut self, n: &Node) -> Result<Vec<String>, Reason> {
        for name in notified_names(n)? {
            let copied = drained(&self.outer.listeners, &self.outer.previous, &name);
            let reason = if copied.is_some() {
                None
            } else {
                lost(&self.outer.listeners, self.role.as_deref(), &name)
            };
            let call = Call {
                role: self.role.clone(),
                copied,
                name,
                reported: reason.clone(),
            };
            if !self.calls.contains(&call) {
                self.calls.push(call);
            }
            if let Some(reason) = reason {
                return Err(reason);
            }
        }
        self.handlers_for(n)
    }

    /// The handlers of this file that `notify` names.
    pub(crate) fn handlers_for(&self, n: &Node) -> Result<Vec<String>, Reason> {
        let mut out = Vec::new();
        for name in notified_names(n)? {
            let named = |h: &&Known| h.name == name && !h.replaced;
            let found = self.handlers.iter();
            let found = found.filter(|h| named(h) || h.listen.contains(&name));
            let found: Vec<String> = found.map(|h| h.ident.clone()).collect();
            if found.is_empty() {
                return Err(format!("no handler of the play has the name {name:?}"));
            }
            for f in found {
                if !out.contains(&f) {
                    out.push(f);
                }
            }
        }
        // They run in this order.
        out.sort_by_key(|ident| self.handler_place(ident));
        Ok(out)
    }

    /// Whether a task that sets variables has a tag that a run can leave out,
    /// or why a `values` block cannot stand in its place.
    pub(crate) fn settable(
        &self,
        node: &Node,
        inh: &Inherit,
        looped: bool,
        module: &str,
    ) -> Result<bool, Reason> {
        if looped {
            return Err(format!(
                "{module} with a loop is not converted: write the value as an expression"
            ));
        }
        if inh.on_request() {
            return Err(format!(
                "{module} with the tag never is not converted: values has no tags"
            ));
        }
        for key in [
            "register",
            "notify",
            "failed_when",
            "changed_when",
            "until",
            "retries",
        ] {
            if node.get(key).is_some() {
                return Err(format!("{module} with {key} is not converted"));
            }
        }
        Ok(!inh.hook && inh.tags.iter().any(|t| t != "always"))
    }

    /// Notes that a run that does not select a task has its variables too.
    /// `selected` says that the task has a tag.
    pub(crate) fn untagged(
        &mut self,
        line: usize,
        values: &[(String, Value)],
        selected: bool,
        inh: &Inherit,
    ) {
        if !selected {
            if !inh.hook && inh.tags.is_empty() {
                self.note_if_tagged(line, "values has no tags: a run with --tags has these values too, and Ansible leaves each set_fact and include_vars without a tag out there".into());
            }
            return;
        }
        let names: Vec<&str> = values.iter().map(|(n, _)| n.as_str()).collect();
        self.note(
            line,
            format!(
                "values has no tags: every run has {}, also one that leaves its tags out",
                names.join(", ")
            ),
        );
    }

    fn set_fact(
        &mut self,
        node: &Node,
        entries: Vec<(String, Arg)>,
        inh: &Inherit,
        when: &Typed,
        looped: bool,
    ) -> Result<Vec<Item>, Reason> {
        if inh.ignore_errors.is_some() {
            return Err("set_fact with ignore_errors is not converted: a values block has no failure policy".into());
        }
        let selected = self.settable(node, inh, looped, "set_fact")?;
        if when.constant() == Some(false) {
            for (k, _) in &entries {
                self.leaves(k, node.line);
            }
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut converted = Vec::new();
        // Every run of the task gives these variables the same value.
        let literals: HashSet<String> = entries
            .iter()
            .filter(|(_, v)| !has_template(v))
            .map(|(k, _)| k.clone())
            .collect();
        for (k, v) in &entries {
            if !value::is_name(k) {
                return Err(format!("{k:?} is not a name of a variable"));
            }
            if let Some(lost) = connection(k, v, self.project.is_here()) {
                lost?;
                continue;
            }
            not_read("set_fact sets", k, &inh.reads)?;
            // values has no tags. A run of other tags would read this value
            // in the place of an earlier one.
            if selected && self.lookup(k).is_some() {
                return Err(format!(
                    "set_fact with a tag sets {k} again, and values has no tags: give it another name"
                ));
            }
            let (value, t) = if when.constant() == Some(true) {
                self.value(k, v, node.line)?
            } else {
                self.value_where(k, v, when, inh, node.line)?
            };
            converted.push((k.clone(), value, t));
        }
        // Connection settings can account for the entire task.
        if converted.is_empty() {
            return Ok(Vec::new());
        }
        for (k, value, t) in converted {
            // A value that is computed from a protected one stays inside too.
            let mut words = Vec::new();
            names_in(&t.code, &mut words);
            let unshown = inh.hidden || words.iter().any(|w| self.st.unshown.contains(w));
            let set = matches!(self.lookup(&k), Some(Found::Bound(b)) if b.fact && !b.partly && !self.st.included.contains(&b.ident));
            let ident = self.fresh(&k, node.line, "variable");
            let absent = t.absent.clone();
            let binding = Binding {
                absent,
                partly: when.constant() != Some(true) && !set,
                ..Binding::fact(ident.clone(), t)
            };
            self.bind(&k, binding);
            if unshown {
                self.st.unshown.insert(ident.clone());
            }
            if when.constant() == Some(true) && literals.contains(&k) {
                self.st.fixed_facts.insert(ident.clone());
            }
            out.push((ident, value));
        }
        self.untagged(node.line, &out, selected, inh);
        let comments = node
            .get("name")
            .and_then(Node::text)
            .map(|n| vec![n.to_owned()])
            .unwrap_or_default();
        Ok(vec![Item::Values(comments, out)])
    }

    /// Remembers that the task at `line` keeps a value that `name` has.
    fn leaves(&mut self, name: &str, line: usize) {
        let file = self.input.path.to_string();
        self.st.left.insert((name.to_owned(), file, line));
    }

    /// Remembers the types of the values in `facts`. A condition that tests
    /// whether such a variable is defined declares a parameter for it.
    pub(crate) fn types_of(&mut self, facts: &Node, line: usize) {
        for (k, v) in facts.entries().unwrap_or_default() {
            let name = k.text().unwrap_or_default();
            if self.lookup(name).is_some() {
                continue;
            }
            let before = self.st.clone();
            let early = self.early.clone();
            let value = self.plain_value(name, &Arg::of(v), line);
            self.st = before;
            self.early = early;
            if let Ok(t) = value
                && !matches!(t.ty, Ty::Empty | Ty::Any)
            {
                self.uses.entry(name.to_owned()).or_default().ty = Some(t.ty);
            }
        }
    }

    /// The value of a variable that a task sets only where `when` is true:
    /// elsewhere it is the one from before, or none.
    fn value_where(
        &mut self,
        name: &str,
        arg: &Arg,
        when: &Typed,
        inh: &Inherit,
        line: usize,
    ) -> Result<(Value, Typed), Reason> {
        let then = self.plain_value(name, arg, line)?;
        let then = self.closed(then, name)?;
        let elsewhere = self.lookup(name).is_some()
            || self.hint(name).is_some()
            || self.project.in_inventory(name);
        let out = if elsewhere {
            let inside = std::mem::replace(&mut self.st.known, inh.known.clone());
            self.st.known.extend_from_slice(&when.no);
            let old = self.expr(&Expr::Name(name.to_owned()), Some(&then.ty), line);
            self.st.known = inside;
            crate::expr::replaced(when, then, old?)
        } else {
            crate::expr::replaced(when, then, Typed::nothing(name))
        };
        let out = out.ok_or_else(|| {
            format!("{name} has a value of another type where the condition is false")
        })?;
        if let Some(Found::Bound(b)) = self.lookup(name)
            && when.no == [b.ident]
        {
            self.leaves(name, line);
        }
        if out.ty == Ty::Empty {
            return Err("an empty list is not converted: its elements have no type".into());
        }
        Ok((out.to_value(), out))
    }

    fn block(&mut self, node: &Node, end: usize, inh: &Inherit) -> Result<Vec<Item>, Reason> {
        const BLOCK_KEYS: [&str; 16] = [
            "run_once",
            "block",
            "rescue",
            "always",
            "name",
            "when",
            "become",
            "become_user",
            "become_method",
            "delegate_to",
            "ignore_errors",
            "tags",
            "vars",
            "environment",
            "no_log",
            "notify",
        ];
        for (k, _) in node.entries().unwrap_or_default() {
            let key = k.text().unwrap_or_default();
            if !BLOCK_KEYS.contains(&key) || key == "notify" {
                return Err(keyword_reason(key));
            }
        }
        let mut inner = inh.clone();
        if let Some(v) = node.get("vars") {
            let here = self.project.is_here();
            let vars = own_vars(v, &inner.reads, here)?;
            inner.vars.extend(self.winning(node, vars));
        }
        self.st.vars = inner.vars.clone();
        self.st.known.clone_from(&inner.known);
        self.keywords(node, &mut inner)?;
        if let Some(w) = node.get("when") {
            let c = self.cond(&Arg::of(w), node.line)?;
            inner.known.extend_from_slice(&c.yes);
            inner.when.push(c);
            inner.conditional = true;
            let mut words = Vec::new();
            condition_words(&Arg::of(w), &mut words);
            inner.reads.extend(self.reached(words));
        }
        let name = match node.get("name") {
            Some(n) => Some((n.text().unwrap_or_default().to_owned(), self.title(n)?)),
            None => None,
        };
        let rescue = node.get("rescue");
        let always = node.get("always");
        let block_end = list_end(node, "block", end);
        let hooks = rescue.is_some() || always.is_some();
        if hooks && node.get("block").is_some_and(has_tags) {
            self.note(node.line, modules::WITH_THEIR_BLOCK.to_owned());
        }
        // A group keeps the names of its steps, so a block whose names are
        // read after it stays a list of steps.
        if !hooks && (name.is_none() || !self.private(node)) {
            let mut out = Vec::new();
            if let Some((n, _)) = name {
                out.push(Item::Comment(vec![n]));
            }
            out.extend(self.tasks(node.get("block"), block_end, &inner));
            return Ok(out);
        }
        let mut group = Group {
            title: match name {
                Some((_, title)) => title,
                None => source::string(&format!("Block at {}:{}", self.input.path, node.line)),
            },
            ..Group::default()
        };
        let when = joined_and(&inner.when);
        if when.constant() != Some(true) {
            group.props.push(Prop::expr("when", when.code));
        }
        if rescue.is_some() {
            group.props.push(Prop {
                key: "policy".into(),
                value: Value::Block(vec![Prop::expr("allowFail", "true")]),
            });
        }
        inner.when.clear();
        if !inner.hook && (!inner.on_request() || inner.passed.iter().any(|t| t == "never")) {
            group.tags = inner.own_tags();
            inner.passed.clone_from(&inner.tags);
        }
        // The steps, on failure and always are sequences of their own: a name
        // that one of them sets is hidden from the others and after the group.
        let rescue_end = list_end(node, "rescue", end);
        for (part, list, part_end) in [
            (0, node.get("block"), block_end),
            (1, rescue, rescue_end),
            (2, always, list_end(node, "always", end)),
        ] {
            self.st.scopes.push(HashMap::new());
            let mut inner = inner.clone();
            // A hook runs before the handlers of the file, and only then.
            inner.last &= !hooks;
            if part > 0 {
                inner.hook = true;
                inner.tags.clear();
            }
            let gaps = self.st.gaps;
            inner.rescued |= part == 0 && rescue.is_some();
            let loses = std::mem::take(&mut self.st.loses);
            let items = self.tasks(list, part_end, &inner);
            if part == 0 && rescue.is_some() && (self.st.loses || items.iter().any(loses_handlers))
            {
                self.note(node.line, "if a task fails in a role of the block, or before a flush_handlers of the block, the handlers that were notified there before do not run, and Ansible runs them at the end of the play: the end of the run lists them as pending".into());
            }
            self.st.loses |= loses;
            match part {
                0 => {
                    group.steps = items;
                    if rescue.is_some() && self.st.gaps > gaps {
                        group.on_failure.push(self.no_rescue(node.line));
                    }
                }
                1 => group.on_failure.extend(items),
                _ => group.always = items,
            }
            let scope = self.st.scopes.pop().unwrap_or_default();
            for name in scope.into_keys() {
                let reason = kept(&name, node.line);
                self.st.hidden.insert(name, reason);
            }
        }
        if group.steps.is_empty() {
            return Err("the block has no tasks".into());
        }
        Ok(vec![Item::Group(group)])
    }

    /// The first step of a rescue that a task without a form in the language
    /// could reach: it ends the run with the reason, as the task would without
    /// the block.
    fn no_rescue(&self, line: usize) -> Item {
        let message = "result.error.message";
        let mut step = Step::new("fail", Some(message.to_owned()));
        let gap = source::string(GAP);
        step.prop(
            "when",
            format!("result.error != null and startsWith({message}, {gap})"),
        );
        let mut item = Item::Step(step);
        item.come_from(&self.input.path, line);
        item
    }

    /// Whether nothing outside of the block reads a name that a task in it
    /// sets.
    pub(crate) fn private(&self, block: &Node) -> bool {
        let (mut names, included) = self.names_below(block);
        names.extend(included);
        let inside = self.counted(block);
        let path = &*self.input.path;
        let count = |n: &String| self.counts.get(path)?.get(n).copied();
        names.iter().all(|n| {
            count(n).unwrap_or(0) <= inside.get(n).copied().unwrap_or(0)
                && !self
                    .words
                    .iter()
                    .any(|(file, words)| file != path && words.contains(n))
        })
    }

    /// Whether an expression of the play or of the role reads `changed` of a
    /// result.
    fn reads_changed(&self) -> bool {
        let read = |w: &HashSet<String>| w.contains("changed") || w.contains("change");
        self.words.values().any(read)
    }

    /// How often each word stands below `node` and in the templates that it
    /// names.
    pub(crate) fn counted(&self, node: &Node) -> HashMap<String, usize> {
        let mut out = HashMap::new();
        count_words(node, &mut out);
        for word in self.template_words(node) {
            *out.entry(word).or_default() += 1;
        }
        for (_, vars) in self.included_vars(node) {
            count_words(&vars, &mut out);
        }
        out
    }

    /// A role reads the observation made by its caller, even through
    /// another role or an included file.
    pub(crate) fn observed_parameter(
        &mut self,
        field: &str,
        name: &str,
        description: &str,
        give: Give,
    ) {
        let doc = vec![description.to_owned()];
        self.st.file.params.push(Param {
            doc: doc.clone(),
            name: name.into(),
            ty: "string".into(),
            default: None,
            secret: false,
        });
        self.st.takes.push(Take {
            name: format!("ansible_facts.{field}"),
            ident: name.into(),
            ty: Ty::Str,
            default_yaml_type: None,
            checked_type: None,
            default: None,
            nullable: false,
            constant: false,
            computed: false,
            assumed: false,
            inherited: false,
            origin: None,
            private: false,
            given: Given::word(),
            give,
            doc,
        });
    }

    /// Converts the play `node` into a file.
    pub fn play(&mut self, node: &Node, end: usize) -> Option<File> {
        let entries = node.entries()?;
        const PLAY_KEYS: [&str; 17] = [
            "name",
            "hosts",
            "become",
            "become_user",
            "become_method",
            "vars",
            "tasks",
            "pre_tasks",
            "roles",
            "post_tasks",
            "handlers",
            "tags",
            "environment",
            "gather_facts",
            "ignore_errors",
            "no_log",
            "connection",
        ];
        const CONNECTION_KEYS: [&str; 6] = [
            "remote_user",
            "port",
            "gather_subset",
            "gather_timeout",
            "fact_path",
            "debugger",
        ];
        self.outer.run = Elevation::outside();
        let mut first = Vec::new();
        if let Some(flag) = node.get("gather_facts") {
            match gather_facts(node, flag) {
                Some(true) => {}
                Some(false) => self.st.gathering = FactSource::Unavailable,
                None => {
                    self.st.gathering = FactSource::Unavailable;
                    let mut stop = self.not_converted(
                        flag,
                        flag.line + 1,
                        "gather_facts needs a Boolean literal or the name of a Boolean in the play variables"
                            .into(),
                    );
                    if let Item::Step(step) = &mut stop {
                        step.tags.push("always".into());
                    }
                    first.push(stop);
                }
            }
        }
        self.st.gather_subset = node.get("gather_subset").is_some();
        self.read_play(node);
        self.outer.listeners = self.listeners_of_play(node);
        let mut file = File::default();
        let name = node.get("name").and_then(Node::text);
        file.doc
            .push(name.map_or_else(|| format!("A play of {}", self.input.path), str::to_owned));
        file.doc.push(String::new());
        let mut about = format!("Converted from {}:{}.", self.input.path, node.line);
        if let Some(hosts) = node.get("hosts") {
            self.targets = Some(crate::roles::Targets::of(&Arg::of(hosts)));
            let hosts = match Arg::of(hosts) {
                Arg::List(items) => items
                    .iter()
                    .filter_map(|i| i.literal_text().map(str::to_owned))
                    .collect::<Vec<_>>()
                    .join(", "),
                a => a.literal_text().unwrap_or_default().to_owned(),
            };
            about.push_str(&format!(" Ansible ran the play on the hosts {hosts}."));
        }
        file.doc.push(about);
        for (k, v) in entries {
            let key = k.text().unwrap_or_default();
            if PLAY_KEYS.contains(&key) {
                continue;
            }
            if key == "serial" && self.outer.sources.one_host_batch {
                continue;
            }
            if CONNECTION_KEYS.contains(&key) {
                self.report(
                    k.line,
                    format!("{key} is not converted: the inventory and the sessions say how to reach a host"),
                );
                continue;
            }
            let reason = if key == "serial" && v.text() == Some("1") {
                "serial is not converted: give one remote play with the default schedule and its \
                 static Ansible inventory. Select one flat group with a known order and an explicit \
                 SSH login for each host. In YAML, quote non-text names and expand merge keys".into()
            } else {
                keyword_reason(key)
            };
            let mut stop = self.not_converted(k, (v.line + 1).max(k.line + 1), reason);
            // A task selected by tag still needs the play's scheduling rules.
            if matches!(
                key,
                "serial" | "strategy" | "order" | "max_fail_percentage" | "any_errors_fatal"
            ) && let Item::Step(step) = &mut stop
            {
                step.tags.push("always".into());
            }
            first.push(stop);
        }
        if let Some(c) = node.get("connection").map(Arg::of) {
            match c.literal_text() {
                // A run of the playbook itself does that.
                Some("local") if self.project.is_traced() => {}
                Some("local") => self.note(
                    node.line,
                    "connection local: run the scenario with runcil run on the machine itself"
                        .into(),
                ),
                Some("ssh" | "smart" | "paramiko") => {}
                _ => self.report(
                    node.line,
                    "the connection of the play is not converted".into(),
                ),
            }
        }
        let mut inh = Inherit::default();
        let mut values = Vec::new();
        let before = self.st.clone();
        if let Err(reason) = self.keywords(node, &mut inh) {
            self.st = before;
            first.push(self.not_converted(node, node.line + 1, reason));
            inh = Inherit::default();
        }
        inh.block_env = false;
        self.tags(node, &mut inh);
        if inh.on_request()
            && let Some((k, _)) = entries.iter().find(|(k, _)| k.text() == Some("tags"))
            && ["pre_tasks", "roles", "tasks", "post_tasks"]
                .iter()
                .any(|k| node.get(k).is_some_and(tagged))
        {
            self.report(
                k.line,
                "a tag of a task below does not open the play, as it does in Ansible: only the tags in the list with never do. Write never on the tasks"
                    .into(),
            );
        }
        file.tags = inh.own_tags();
        inh.passed.clone_from(&inh.tags);
        let own = node.get("vars").and_then(Node::entries).unwrap_or_default();
        let own: Vec<String> = own
            .iter()
            .filter_map(|(k, _)| k.text().map(str::to_owned))
            .collect();
        let shared = self.share(crate::roles::roles_of_play(node), &own);
        self.note_exposed(node);
        // Another name has a value before the task too, and the value of the
        // play reads that one until then.
        let project = self.project;
        (self.st.task_names, self.st.result_names) = project.aside(|| self.set_by_tasks(node));
        self.st
            .task_names
            .retain(|name| !own.contains(name) && !self.project.in_inventory(name));
        if self.project.is_run() && self.project.is_here() {
            values = self.local_vars(node, &own);
        }
        if let Some(vars) = node.get("vars") {
            values.extend(self.play_vars(vars));
        }
        self.st.hidden.extend(shared);
        let inner = self.share_inner(node);
        self.over.extend(inner);
        if node.get("environment").is_some() {
            self.note(
                node.line,
                "the environment of the play is given to exec and sh only".into(),
            );
        }
        let handler_nodes: Vec<Node> = node
            .get("handlers")
            .and_then(Node::items)
            .map(<[Node]>::to_vec)
            .unwrap_or_default();
        // The handlers end where the next key of the play starts.
        let handlers_end = list_end(node, "handlers", end);
        self.name_handlers(&handler_nodes, handlers_end);
        self.handler_inherit = inh.clone();
        let mut steps = first;
        let start = steps.len();
        if !values.is_empty() {
            steps.push(Item::Values(Vec::new(), values));
        }
        let sections = ["pre_tasks", "roles", "tasks", "post_tasks"];
        // The roles are one section with the tasks.
        let mut roles = Vec::new();
        let mut waiting = None;
        for (i, key) in sections.iter().enumerate() {
            // The last task ends where the next key of the play stands.
            let next = list_end(node, key, end);
            if *key == "roles" {
                if let Some(list) = node.get("roles") {
                    roles = self.role_list(list, next, &inh, false);
                    waiting = self.segment.take();
                }
                continue;
            }
            // Ansible runs the notified handlers at the end of each section,
            // the scenario once at its end.
            let later = sections[i + 1..].iter().any(|k| {
                node.get(k)
                    .and_then(Node::items)
                    .is_some_and(|l| !l.is_empty())
            });
            let inh = Inherit {
                last: !later,
                ..inh.clone()
            };
            let before = match *key {
                "tasks" => std::mem::take(&mut roles),
                _ => Vec::new(),
            };
            let count = before.len();
            let first = waiting.take_if(|_| *key == "tasks");
            let mut list = self.tasks_after(before, first, node.get(key), next, &inh);
            if later && let Some(segment) = self.segment.take() {
                let key = match (segment.at < count, list.len() > count) {
                    (true, true) => "roles and tasks",
                    (true, false) => "roles",
                    (false, _) => key,
                };
                let title = format!("Run the handlers of {key}");
                let place = format!("the end of {key}");
                self.run_handlers(&title, Vec::new(), &place, segment, &mut list);
            }
            steps.extend(list);
        }
        self.report_skipped(node);
        let handlers = self.file_handlers();
        if let Some(inputs) = self.project.sops.borrow().as_ref() {
            if self
                .st
                .takes
                .iter()
                .any(|t| inputs.sources.contains_key(&t.name))
            {
                self.note(inputs.line, "supply the SOPS fields as secret inputs at run time. Runcil does not decrypt the file".into());
            } else {
                let reason =
                    "the play loads encrypted variables but uses no protected input".to_owned();
                steps.insert(start, self.not_converted(node, node.line + 1, reason));
            }
        }
        // Even when no value is read later, gathering facts is the
        // play's first remote use. An unreachable machine must stop
        // the play before a task delegated to the controller can run.
        let gather = !self.project.is_here()
            && self.st.gathering == FactSource::Observe
            && steps[start..]
                .iter()
                .any(|s| matches!(s, Item::Step(_) | Item::Group(_)));
        self.finish(&mut file, steps, start, handlers, gather);
        Some(file)
    }

    /// What a converted play needs, and what it reads.
    pub(crate) fn done(&mut self, node: &Node) -> crate::plays::Done {
        for key in ["pre_tasks", "roles", "tasks", "post_tasks", "handlers"] {
            if let Some(list) = node.get(key) {
                self.sets(list, &mut Vec::new());
            }
        }
        crate::plays::Done {
            asks: std::mem::take(&mut self.asks),
            takes: self.st.takes.drain(..).map(|take| (take, None)).collect(),
            early: std::mem::take(&mut self.early),
            steps: false,
        }
    }

    /// Names the handlers. It stands before the tasks, which notify them.
    pub(crate) fn name_handlers(&mut self, nodes: &[Node], end: usize) {
        for (i, h) in nodes.iter().enumerate() {
            let name = h.get("name").and_then(Node::text).map(str::to_owned);
            let listen = topics(h);
            let label = name
                .clone()
                .or_else(|| listen.first().cloned())
                .unwrap_or_else(|| "handler".into());
            let ident = self.handler_ident(&label);
            let name = name.unwrap_or_default();
            // Of several handlers with one name, the last one counts.
            for other in self.handlers.iter_mut().filter(|h| h.name == name) {
                other.replaced = true;
            }
            self.known_handlers
                .push((name.clone(), crate::roles::shape(h)));
            self.handlers.push(Known {
                name,
                listen,
                ident,
                input: self.input.clone(),
                node: h.clone(),
                end: nodes.get(i + 1).map_or(end, |n| n.line),
                replaced: false,
                closing: Vec::new(),
            });
        }
        self.order_handlers();
    }

    /// Converts a handler.
    pub(crate) fn handler_body(&mut self, handler: &Known, inh: &Inherit) -> Handler {
        let h = &handler.node;
        let before = self.st.clone();
        // listen names the handler; it is no keyword of the task.
        let mut task = h.clone();
        if let crate::yaml::Kind::Map(list) = &mut task.kind {
            list.retain(|(k, _)| !matches!(k.text(), Some("listen" | "tags")));
        }
        // A handler has no tags, in Ansible and in Runcil.
        let inh = Inherit {
            hook: true,
            handler: true,
            last: false,
            tags: Vec::new(),
            ..inh.clone()
        };
        self.st.scopes.push(HashMap::new());
        let hushed = self.hush(h, &inh);
        let inside = std::mem::replace(&mut self.in_handler, true);
        let closing = std::mem::replace(&mut self.closing, handler.closing.clone());
        let steps = match self.task_or_fail(&task, handler.end, &inh) {
            Ok(items) => {
                let scope = self.st.scopes.pop().unwrap_or_default();
                for name in scope.into_keys() {
                    let reason = kept(&name, h.line);
                    self.st.hidden.insert(name, reason);
                }
                if items.is_empty() {
                    // A task for a system on which Runcil does not run.
                    let text = format!("The handler {} has nothing to do", handler.name);
                    let step = Step::new("message", Some(source::string(&text)));
                    vec![Item::Step(step)]
                } else {
                    items
                }
            }
            Err(reason) => {
                self.st = before;
                let item = self.not_converted(h, handler.end, reason);
                vec![self.guarded(item, &task, &inh)]
            }
        };
        self.hushed = hushed;
        self.closing = closing;
        self.in_handler = inside;
        let mut steps = steps;
        self.come_from(&mut steps, h.line);
        Handler {
            comments: vec![source::mark(&self.input.path, h.line)],
            name: handler.ident.clone(),
            steps,
        }
    }

    /// Puts the declarations and the steps into the file. The step `facts`,
    /// when the play gathers them or an expression reads one, stands
    /// before the step `start`. Only a read needs a name for the result.
    pub(crate) fn finish(
        &mut self,
        file: &mut File,
        mut steps: Vec<Item>,
        start: usize,
        mut handlers: Vec<Handler>,
        gather: bool,
    ) {
        let waiting = std::mem::take(&mut self.st.notified);
        self.place_handlers(&waiting, &mut steps, &mut handlers);
        self.st.notified = waiting;
        let notes = std::mem::take(&mut self.st.if_tagged);
        if !self.st.step_tags.is_empty() || !self.st.tags.is_empty() {
            for note in notes {
                // One note is enough for a file.
                let mut lines = self.st.lines.iter();
                if !lines.any(|l| l.file == note.file && l.text == note.text) {
                    self.st.lines.push(note);
                }
            }
        }
        if let Some(names) = self.system_spellings() {
            steps.insert(start, names);
        }
        // Inserting each read at the same position puts the facts first.
        let systemd = self.st.systemd.as_ref().map(|name| {
            let path = source::string("/run/systemd/system");
            (Step::new("fs.stat", Some(path)), name.clone())
        });
        let facts = self
            .st
            .facts
            .as_ref()
            .map(|name| (Step::new("facts", None), name.clone()));
        let reads = [systemd, self.manager_probe(), facts];
        for (mut step, ident) in reads.into_iter().flatten() {
            step.alias = Some(ident);
            // A step that reads a result still needs its provider.
            if (!self.st.step_tags.is_empty() || !self.st.tags.is_empty())
                && !file.tags.iter().any(|t| t == "always")
            {
                step.tags = vec!["always".to_owned()];
            }
            steps.insert(start, Item::Step(step));
        }
        if gather && self.st.facts.is_none() {
            // Ansible gives the implicit read the tags of the play.
            // With none it gets always, even in an otherwise untagged play.
            let mut step = Step::new("facts", None);
            if file.tags.is_empty() {
                step.tags.push("always".to_owned());
            }
            steps.insert(start, Item::Step(step));
        }
        let names: HashSet<String> = handlers.iter().map(|h| h.name.clone()).collect();
        distinct(&mut steps, &names);
        pass_on(&mut steps);
        self.flushing_notes();
        // Such as the step that reads the facts.
        self.come_from(&mut steps, 1);
        let own = std::mem::take(&mut self.st.file);
        *file = File {
            doc: std::mem::take(&mut file.doc),
            tags: std::mem::take(&mut file.tags),
            handlers,
            steps,
            names: std::mem::take(&mut self.st.names),
            from: self.input.path.to_string(),
            ..own
        };
    }

    fn handler_ident(&mut self, label: &str) -> String {
        let base = ident(&label.to_lowercase());
        let mut candidate = base.clone();
        let mut n = 1;
        while RESERVED.contains(&candidate.as_str())
            || self.handlers.iter().any(|h| h.ident == candidate)
        {
            n += 1;
            candidate = format!("{base}_{n}");
        }
        candidate
    }

    /// Declares a secret for a value under `!vault`, and reports it.
    pub(crate) fn vault(&mut self, name: &str, line: usize) -> Binding {
        let b = self.secret(name, line);
        if self.project.is_traced() {
            // The caller gives it, and the check finds a missing one.
            let text = format!(
                "the value of {name} is under !vault, and nothing decrypts it here: give it as the secret {}",
                b.ident
            );
            self.note(line, text);
            return b;
        }
        self.report(
            line,
            format!(
                "the value of {name} is under !vault and is not converted: give it as the secret {}",
                b.ident
            ),
        );
        b
    }

    pub(crate) fn play_vars(&mut self, vars: &Node) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        if vars.is_null() {
            return out;
        }
        let Some(entries) = vars.entries() else {
            self.report(vars.line, "the variables are not a mapping".into());
            return out;
        };
        let vars = entries.iter().map(|(k, v)| {
            let name = k.text().unwrap_or_default().to_owned();
            (self.input.clone(), k.line, name, Arg::of(v))
        });
        let vars = vars.collect();
        out.extend(self.convert_vars(vars));
        out
    }

    /// Converts variables with their files and lines. The result has those
    /// that are values, and no parameters.
    pub(crate) fn convert_vars(&mut self, vars: Vec<crate::local::Var>) -> Vec<(String, Value)> {
        // Ansible reads the variables in a value where a task uses it.
        let early = self.early.clone();
        let out = self.converted_vars(vars);
        self.early = early;
        out
    }

    /// A declaration that reads a task output is an expression to evaluate at
    /// its uses. Speculating about its value here would require the caller to
    /// supply the result of a command that the role has yet to run.
    fn defer_results(&mut self, waiting: &mut Vec<crate::local::Var>) {
        if self.defaults {
            return;
        }
        let mut readers: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, (_, _, _, arg)) in waiting.iter().enumerate() {
            for name in template_names(arg, uses::inputs) {
                readers.entry(name).or_default().push(i);
            }
        }
        // Follow references through other declarations in either order.
        let mut deferred = HashSet::new();
        let mut next: Vec<_> = self.st.task_names.iter().collect();
        for (_, _, name, value) in waiting.iter() {
            if crate::passwd::deferred(value) {
                deferred.insert(name.clone());
                next.push(name);
            }
        }
        while let Some(input) = next.pop() {
            for i in readers.remove(input).unwrap_or_default() {
                let name = &waiting[i].2;
                if deferred.insert(name.clone()) {
                    next.push(name);
                }
            }
        }
        waiting.retain(|(_, _, name, arg)| {
            if !deferred.contains(name) {
                return true;
            }
            let ident = self.free_ident(name);
            self.st.deferred.insert(ident.clone(), arg.clone());
            self.bind(name, Binding::new(ident, shown_type(arg)));
            false
        });
    }

    fn converted_vars(&mut self, vars: Vec<crate::local::Var>) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        let mut waiting = Vec::new();
        for (input, line, name, arg) in vars {
            if !value::is_name(&name) {
                let text = format!("{name:?} is not a name of a variable");
                self.reading(&input, |p| p.report(line, text));
                continue;
            }
            if let Some(lost) = connection(&name, &arg, self.project.is_here()) {
                if let Err(text) = lost {
                    self.reading(&input, |p| p.report(line, text));
                }
                continue;
            }
            if arg.scalar() == Some(&Scalar::Vault) {
                let b = self.reading(&input, |p| p.vault(&name, line));
                self.bind(&name, b);
                continue;
            }
            waiting.push((input, line, name, arg));
        }
        self.defer_results(&mut waiting);
        // A value can read a variable that the play declares later: it waits
        // until that one is converted. What still waits at the end reads in a
        // cycle and is converted as it is.
        self.st.pending = waiting.iter().map(|(_, _, n, _)| n.clone()).collect();
        loop {
            let mut progress = false;
            let mut rest = Vec::new();
            for (input, line, name, arg) in waiting {
                if self.reading(&input, |p| p.play_var(line, &name, &arg, &mut out, false)) {
                    progress = true;
                } else {
                    rest.push((input, line, name, arg));
                }
            }
            waiting = rest;
            if !progress || waiting.is_empty() {
                break;
            }
        }
        self.st.pending.clear();
        for (input, line, name, arg) in waiting {
            self.reading(&input, |p| p.play_var(line, &name, &arg, &mut out, true));
        }
        out
    }

    /// Converts one variable of the play. Unless `last`, a value that reads a
    /// variable that waits is left for later, and the result is `false`.
    fn play_var(
        &mut self,
        line: usize,
        name: &str,
        arg: &Arg,
        out: &mut Vec<(String, Value)>,
        last: bool,
    ) -> bool {
        let used = self.uses.get(name).and_then(|u| u.ty.as_ref());
        let empty = match arg {
            Arg::List(items) => items.is_empty(),
            Arg::Map(entries) => entries.is_empty() && matches!(used, Some(Ty::Map(_))),
            Arg::Scalar { .. } => false,
        };
        if empty {
            self.st.pending.remove(name);
            let map = matches!(arg, Arg::Map(_));
            match self.empty(line, name, map) {
                Ok(_) => self.remember_yaml_type(name, arg),
                Err(reason) => self.report(
                    line,
                    format!("the value of {name} is not converted: {reason}"),
                ),
            }
            return true;
        }
        // A list or a mapping without a value counts as an empty one.
        let other = match used {
            Some(Ty::List(_)) => Some("[]"),
            Some(Ty::Map(_)) => Some("{}"),
            _ => None,
        };
        if self.defaults
            && arg.scalar() == Some(&Scalar::Null)
            && let (Some(other), Some(ty)) = (other, used.cloned())
        {
            self.st.pending.remove(name);
            match self.declare(name, ty, None, true, line) {
                Ok(b) => {
                    self.document(&b.ident, line);
                    let absent = Absent::Null(other);
                    self.st.scopes[0].insert(name.to_owned(), Binding { absent, ..b });
                }
                Err(reason) => self.unread_value(line, name, shown_type(arg), &reason),
            }
            return true;
        }
        let before = self.st.clone();
        let value = self.value(name, arg, line).or_else(|reason| {
            // Carry absence through earlier values of this play. The task
            // at the end of the chain may supply a default or a guard.
            let Some(input) = crate::undefined::missing_name(&reason) else {
                return Err(reason);
            };
            let derived = matches!(self.lookup(input), Some(Found::Bound(b))
                if matches!(b.absent, Absent::Undefined(_))
                    && out.iter().any(|(id, _)| id == &b.ident));
            if self.defaults || !(crate::inventory::is_login(input) || derived) {
                return Err(reason);
            }
            self.st = before.clone();
            let t = self.plain_or_null(name, arg, line)?;
            let t = self.closed(t, name)?;
            Ok((t.to_value(), t))
        });
        match value {
            Ok((value, t)) if self.defaults => {
                self.st.pending.remove(name);
                let read = |ident: &Option<String>| {
                    ident.as_deref().is_some_and(|i| reads_ident(&t.code, i))
                };
                let computed = names_read(arg).iter().any(|n| {
                    matches!(self.lookup(n), Some(Found::Bound(b)) if self.st.computed.contains(&b.ident))
                });
                if t.secret {
                    self.secret_default(line, name, arg, (value, t), out);
                } else if computed
                    || [
                        &self.st.facts,
                        &self.st.systemd,
                        &self.st.kernel_release,
                        &self.st.manager,
                        &self.st.host,
                    ]
                    .into_iter()
                    .any(read)
                {
                    if let Err(reason) = self.computed_default(line, name, arg, t, out) {
                        self.unread_value(line, name, shown_type(arg), &reason);
                    }
                } else if let Err(reason) = self.default_of(line, name, arg, t) {
                    self.unread_value(line, name, shown_type(arg), &reason);
                }
                true
            }
            Ok((value, t)) => {
                self.st.pending.remove(name);
                self.play_value(line, name, arg, (value, t), out);
                true
            }
            Err(reason) if reason == WAIT && !last => {
                self.st = before;
                false
            }
            Err(reason) => {
                self.st = before;
                self.st.pending.remove(name);
                self.unread_value(line, name, shown_type(arg), &reason);
                true
            }
        }
    }

    /// Adds a variable to the values `out`.
    fn play_value(
        &mut self,
        line: usize,
        name: &str,
        arg: &Arg,
        (value, t): (Value, Typed),
        out: &mut Vec<(String, Value)>,
    ) {
        let ident = self.param_name(name, line);
        if let Some(parts) = t.parts
            && parts.len() > 1
        {
            self.st.parts.insert(ident.clone(), parts);
        }
        self.remember(&ident, arg, false);
        let binding = Binding {
            yaml_type: arg.yaml_type(),
            absent: t.absent,
            known: t.known,
            given: t.given,
            secret: t.secret,
            ..Binding::new(ident.clone(), t.ty)
        };
        self.bind(name, binding);
        out.push((ident, value));
    }

    /// Writes a default of a role that reads a secret. The default of a
    /// parameter cannot read one, so it is a value, unless something outside
    /// of the role gives the variable.
    fn secret_default(
        &mut self,
        line: usize,
        name: &str,
        arg: &Arg,
        value: (Value, Typed),
        out: &mut Vec<(String, Value)>,
    ) {
        if self.project.in_inventory(name) {
            let reason = "it reads a secret, which the default of a parameter cannot, and the inventory sets the variable too";
            self.unread_value(line, name, shown_type(arg), reason);
            return;
        }
        match self.given_outside(name, line) {
            Some(Ok(b)) => self.bind(name, b),
            Some(Err(reason)) => self.unread_value(line, name, shown_type(arg), &reason),
            None => {
                self.note(
                    line,
                    format!(
                        "the default {name} reads a secret: it is a value here and no parameter"
                    ),
                );
                self.st.fixed.push(name.to_owned());
                self.play_value(line, name, arg, value, out);
            }
        }
    }

    /// Declares a parameter for a variable whose value is not converted. Its
    /// type is a text or a Boolean.
    pub(crate) fn unread_value(&mut self, line: usize, name: &str, ty: Ty, reason: &str) {
        let ident = self.param_name(name, line);
        self.report(
            line,
            format!(
                "the value of {name} is not converted ({reason}): give it as the parameter {ident}"
            ),
        );
        self.st.file.params.push(Param {
            doc: Vec::new(),
            name: ident.clone(),
            ty: if ty == Ty::Bool { "bool" } else { "string" }.into(),
            default: None,
            secret: false,
        });
        self.st.takes.push(Take {
            name: name.to_owned(),
            ident: ident.clone(),
            ty: ty.clone(),
            default_yaml_type: None,
            checked_type: None,
            default: None,
            nullable: false,
            constant: false,
            computed: false,
            assumed: false,
            inherited: false,
            origin: None,
            private: false,
            give: Give::Value,
            given: Given::default(),
            doc: Vec::new(),
        });
        self.bind(name, Binding::new(ident, ty));
    }

    /// The type of a parameter with a default of the type `ty`: also with what
    /// the caller has and with the optional fields that the role reads.
    fn default_type(&self, name: &str, ty: &Ty) -> Ty {
        let hint = self.hint(name).and_then(|hint| ty.common(&hint));
        let ty = hint.unwrap_or_else(|| ty.clone());
        match self.uses.get(name).and_then(|u| u.ty.as_ref()) {
            Some(used) => uses::with_optional(&ty, used),
            None => ty,
        }
    }

    /// Declares a parameter for a default of a role.
    fn default_of(&mut self, line: usize, name: &str, arg: &Arg, t: Typed) -> Result<(), Reason> {
        let ty = self.default_type(name, &t.ty);
        let constant = names_read(arg).is_empty()
            && match &t.ty {
                Ty::List(item) => item.is_scalar(),
                ty => ty.is_scalar(),
            };
        let b = self.declare(name, ty, Some(t.code), false, line)?;
        self.remember_yaml_type(name, arg);
        self.gives(name, t.given.or(self.hint_given(name)));
        self.constant(constant);
        self.document(&b.ident, line);
        self.remember(&b.ident, arg, true);
        Ok(())
    }

    /// Writes a default of a role that reads a fact. The default of a
    /// parameter reads only other parameters, so the parameter can be null and
    /// a value has the default behind it.
    fn computed_default(
        &mut self,
        line: usize,
        name: &str,
        arg: &Arg,
        t: Typed,
        out: &mut Vec<(String, Value)>,
    ) -> Result<(), Reason> {
        let t = t.present()?;
        let ty = self.default_type(name, &t.ty);
        let param = self.declare(name, ty.clone(), None, true, line)?;
        self.document(&param.ident, line);
        let ident = self.fresh(name, line, "variable");
        self.remember(&ident, arg, true);
        let code = format!("{} ?? {}", param.ident, t.beside().at(level::ELSE));
        let binding = Binding {
            given: t.given.open(),
            ..Binding::new(ident.clone(), ty)
        };
        self.st.scopes[0].insert(name.to_owned(), binding);
        self.st.computed.push(ident.clone());
        if let Some(take) = self.st.takes.iter_mut().find(|t| t.ident == param.ident) {
            take.computed = true;
        }
        out.push((ident, Value::Expr(code)));
        Ok(())
    }

    /// Only a default from the input gives a parameter its original type.
    fn remember_yaml_type(&mut self, name: &str, arg: &Arg) {
        if let Some(binding) = self.st.scopes[0].get_mut(name) {
            binding.yaml_type = arg.yaml_type();
            if let Some(take) = self.st.takes.iter_mut().find(|t| t.ident == binding.ident) {
                take.default_yaml_type = binding.yaml_type;
            }
        }
    }

    /// Says whether the default of the last parameter stands for itself.
    fn constant(&mut self, constant: bool) {
        if let Some(take) = self.st.takes.last_mut() {
            take.constant = constant;
        }
    }

    /// Gives a parameter the comment above the line of its default.
    fn document(&mut self, ident: &str, line: usize) {
        let doc = self.comment_above(line);
        if let Some(t) = self.st.takes.iter_mut().find(|t| t.ident == ident) {
            t.doc.clone_from(&doc);
        }
        if let Some(p) = self.st.file.params.iter_mut().find(|p| p.name == ident) {
            p.doc = doc;
        }
    }

    /// What a value reads, and what those names stand for.
    pub(crate) fn reads_of(&self, ident: &str) -> Reads {
        let lazy = self.st.lazy.get(ident);
        lazy.map(|l| l.reads.clone()).unwrap_or_default()
    }

    /// Remembers what a value of `include_vars` reads.
    pub(crate) fn reads_later(&mut self, ident: &str, reads: Reads) {
        if !reads.is_empty() {
            let lazy = Lazy {
                value: Arg::string(""),
                default: false,
                reads,
            };
            self.st.lazy.insert(ident.to_owned(), lazy);
        }
    }

    fn remember(&mut self, ident: &str, arg: &Arg, default: bool) {
        if let (Arg::List(items), false) = (arg, default) {
            self.st.sizes.insert(ident.to_owned(), items.len());
        }
        let reads: Reads = names_read(arg)
            .into_iter()
            .filter_map(|n| match self.lookup(&n) {
                Some(Found::Bound(b)) => Some((n, Some(b.ident))),
                None if self.observed.contains(&n) => Some((n, None)),
                _ => None,
            })
            .collect();
        if !reads.is_empty() {
            let lazy = Lazy {
                value: arg.clone(),
                default,
                reads,
            };
            self.st.lazy.insert(ident.to_owned(), lazy);
        }
    }

    /// Declares a parameter for an empty list or mapping of the play: it does
    /// not say what its elements are, but a use can.
    fn empty(&mut self, line: usize, name: &str, map: bool) -> Result<Binding, Reason> {
        let used = self.uses.get(name).and_then(|u| u.ty.clone());
        let ty = match (self.hint(name), used) {
            (Some(Ty::Map(a)), Some(Ty::Map(b))) => Ty::Map(Box::new(crate::uses::joined(&a, &b))),
            (Some(ty @ Ty::Map(_)), _) | (_, Some(ty @ Ty::Map(_))) if map => ty,
            (Some(a @ Ty::List(_)), Some(b @ Ty::List(_))) => crate::uses::joined(&a, &b),
            (Some(ty @ Ty::List(_)), _) | (_, Some(ty @ Ty::List(_))) => ty,
            _ => Ty::strings(),
        };
        let default = Some(if map { "{}" } else { "[]" }.into());
        if !self.defaults {
            return self.parameter(name, ty, default, false, line);
        }
        let b = self.declare(name, ty, default, false, line)?;
        self.constant(true);
        self.document(&b.ident, line);
        Ok(b)
    }

    /// Declares the import of a standard package and gives its alias, which
    /// no other name of the file has.
    pub fn import(&mut self, package: &str) -> String {
        if let Some((_, alias)) = self.st.file.imports.iter().find(|(p, _)| p == package) {
            return alias.clone();
        }
        let base = package.trim_start_matches("std/");
        let mut alias = base.to_owned();
        let mut n = 1;
        while self.st.used.contains(&alias)
            || self.st.loops.contains(&alias)
            || RESERVED.contains(&alias.as_str())
            || self.project.is_key(&alias)
        {
            n += 1;
            alias = format!("{base}_{n}");
        }
        self.st.used.insert(alias.clone());
        self.st
            .file
            .imports
            .push((package.to_owned(), alias.clone()));
        alias
    }

    /// Embed the original bytes at their portable source name.
    pub(crate) fn embedded_file(
        &mut self,
        source: crate::sources::FileSource,
    ) -> Result<String, Reason> {
        self.add_file(Path::new(&source.name), source.bytes, &source.path)
    }

    /// `@embed` for a template without marks of Jinja2.
    pub(crate) fn plain_text(
        &mut self,
        src: &str,
        text: &str,
        from: &Path,
    ) -> Result<String, Reason> {
        self.add_file(Path::new(src), text.as_bytes().to_vec(), from)
    }

    fn add_file(&mut self, rel: &Path, bytes: Vec<u8>, from: &Path) -> Result<String, Reason> {
        let out = PathBuf::from("files").join(&self.embedded_dir).join(rel);
        if !self.project.claim(&self.out.join(&out), &bytes, None) {
            return Err(format!(
                "two different files have the name {}",
                out.display()
            ));
        }
        self.project.origin(self.out.join(&out), from, &[1]);
        let path = format!("./{}", out.to_string_lossy().replace('\\', "/"));
        let name = match std::str::from_utf8(&bytes) {
            Ok(_) => "@embed",
            Err(_) => "@embed.bytes",
        };
        if !self.st.embedded.iter().any(|(p, _)| *p == out) {
            self.st.embedded.push((out, bytes));
        }
        Ok(format!("{name}({})", source::string(&path)))
    }
}

/// Where the list under `key` of a play or a block ends: at the next key, or
/// at `end`.
fn list_end(node: &Node, key: &str, end: usize) -> usize {
    let entries = node.entries().unwrap_or_default();
    let Some(at) = entries
        .iter()
        .find(|(k, _)| k.text() == Some(key))
        .map(|(k, _)| k.line)
    else {
        return end;
    };
    entries
        .iter()
        .map(|(k, _)| k.line)
        .filter(|l| *l > at)
        .min()
        .unwrap_or(end)
}

/// The names in the value of `notify`.
pub(crate) fn notified_names(n: &Node) -> Result<Vec<String>, Reason> {
    let text = |a: &Arg| {
        let text = a.literal_text().map(str::to_owned);
        text.ok_or_else(|| "a notify is not literal".to_owned())
    };
    match Arg::of(n) {
        Arg::List(items) => items.iter().map(text).collect(),
        a => Ok(vec![text(&a)?]),
    }
}

/// The operations by the fields of their results.
fn kind_of(head: &str) -> typed::Kind {
    match head {
        "exec" | "sh" => typed::Kind::Process,
        "fs.stat" => typed::Kind::Stat,
        "fs.read" => typed::Kind::Read,
        h if h.starts_with("http.") => typed::Kind::Http,
        _ => typed::Kind::Other,
    }
}

/// The start of the text of a step `fail` for a task that is not converted.
const GAP: &str = "Not converted: ";

/// The words of a text: its longest runs of letters, digits and `_`.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
}

/// The texts in quotes in an expression of Jinja2, with an unfinished one.
fn quoted(code: &str) -> Vec<String> {
    let mut texts = Vec::new();
    let mut open: Option<(char, String)> = None;
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        match &mut open {
            None if matches!(c, '\'' | '"') => open = Some((c, String::new())),
            None => {}
            Some((_, text)) if c == '\\' => {
                text.push(c);
                text.extend(chars.next());
            }
            Some((quote, _)) if c == *quote => texts.extend(open.take().map(|(_, text)| text)),
            Some((_, text)) => text.push(c),
        }
    }
    texts.extend(open.map(|(_, text)| text));
    texts
}

/// Adds the words of every value in `node`, at any depth. A switch such as
/// `force: no` is no secret, and its word stands in many texts. Neither is the
/// name of a variable: of an expression only the texts in quotes count.
fn words_of(node: &Node, out: &mut HashSet<String>) {
    const SWITCHES: [&str; 6] = ["yes", "no", "true", "false", "on", "off"];
    let text = node.text().unwrap_or_default();
    if !SWITCHES.contains(&text.to_ascii_lowercase().as_str()) {
        for (i, part) in text.split("{{").enumerate() {
            let (code, plain) = match part.split_once("}}") {
                Some((code, plain)) if i > 0 => (code, plain),
                _ => ("", part),
            };
            out.extend(words(plain).map(str::to_owned));
            for text in quoted(code) {
                out.extend(words(&text).map(str::to_owned));
                // The same with the character of an escape such as \n left out.
                let parts = text.split('\\').enumerate();
                let rest = parts.map(|(i, part)| match part.chars().next() {
                    Some(c) if i > 0 => &part[c.len_utf8()..],
                    _ => part,
                });
                out.extend(rest.flat_map(words).map(str::to_owned));
            }
        }
    }
    for item in node.items().unwrap_or_default() {
        words_of(item, out);
    }
    for (_, value) in node.entries().unwrap_or_default() {
        words_of(value, out);
    }
}

/// The note about `failed_when` and a program that is not installed.
const NOT_INSTALLED: &str = "if the program is not installed, the run ends here, and Ansible evaluates failed_when with the status 2 and no output";

/// The same where the scenario goes on after a failure.
const FAILED_WITHOUT_PROGRAM: &str = "if the program is not installed, the result counts as failed here, and Ansible evaluates failed_when with the status 2 and no output";

/// The note about `changed_when` and a program that is not installed.
const CHANGED_WITHOUT_PROGRAM: &str = "if the program is not installed, the task has changed nothing here and notifies nothing, and Ansible evaluates changed_when with the status 2 and no output";

/// The condition `failedWhen` for the condition of `until`, or `None` where
/// it is the judgment of the operation itself. Ansible tries again until the
/// condition is true, and then the task still fails if the module failed.
/// `judged` says that the condition is false for a module that failed.
fn until_failed(c: &Typed, kind: typed::Kind, judged: bool) -> Option<String> {
    if matches!(
        c.code.as_str(),
        "true" | "result.exitCode == 0" | "result.succeeded" | "not result.failed"
    ) {
        return None;
    }
    if c.constant() == Some(false) {
        return Some("true".to_owned());
    }
    let failed = c.negated();
    Some(match kind {
        typed::Kind::Process | typed::Kind::Http if !judged => {
            format!("result.failed or {}", failed.at(level::AND))
        }
        _ => failed.code,
    })
}

/// The file `src` of a template in one of the directories `dirs`.
pub(crate) fn template_file(dirs: &[PathBuf], src: &str) -> Option<PathBuf> {
    crate::sources::included_source(dirs, src).ok().flatten()
}

/// The file `src` below the directory `kind` of one of `dirs`, or right in it.
pub(crate) fn source_file(dirs: &[PathBuf], kind: &str, src: &str) -> Option<PathBuf> {
    let rel = Path::new(src);
    let plain = rel
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)));
    if !plain {
        return None;
    }
    // Ansible does not put the directory in front of a name that has it.
    let below = |dir: &PathBuf| (!rel.starts_with(kind)).then(|| dir.join(kind).join(rel));
    dirs.iter()
        .flat_map(|dir| below(dir).into_iter().chain([dir.join(rel)]))
        .find(|p| disk::is_file(p))
}

/// An error for a keyword that reads the result of `assert` or changes what a
/// false condition does. The steps of an assertion have no such result.
fn not_asserted(node: &Node, inh: &Inherit) -> Result<(), Reason> {
    let keys = ["register", "notify", "until", "retries", "failed_when"];
    if let Some(key) = keys.iter().find(|k| node.get(k).is_some()) {
        return Err(format!("{key} of an assertion is not converted"));
    }
    if let Some(c) = node.get("changed_when")
        && Arg::of(c).scalar() != Some(&Scalar::Bool(false))
    {
        return Err("changed_when of an assertion is not converted".into());
    }
    if inh.ignore_errors.is_some() {
        return Err(
            "an assertion with ignore_errors is not converted: write its text with message and the opposite condition"
                .into(),
        );
    }
    Ok(())
}

/// Whether the expression `code` can read a field of `ident`.
fn reads_ident(code: &str, ident: &str) -> bool {
    code.match_indices(ident).any(|(at, _)| {
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        !code[..at].ends_with(word) && !code[at + ident.len()..].starts_with(word)
    })
}

/// Whether a task of the list `node` has a tag of its own, also one in a
/// block.
fn has_tags(node: &Node) -> bool {
    let mut tasks = node.items().unwrap_or_default().iter();
    tasks.any(|task| task.get("tags").is_some() || task.get("block").is_some_and(has_tags))
}

/// The name of the loop variable by the keyword `loop_control`.
fn loop_name(control: Option<&Node>) -> Result<String, Reason> {
    let mut out = "item".to_owned();
    for (k, v) in control.and_then(Node::entries).unwrap_or_default() {
        match (k.text().unwrap_or_default(), Arg::of(v).literal_text()) {
            // Only what Ansible prints for an element.
            ("label", _) => {}
            ("loop_var", Some(name)) => out = name.to_owned(),
            (key, _) => return Err(format!("{key} of loop_control is not converted")),
        }
    }
    Ok(out)
}

/// The reason of a name that the group of a block keeps.
pub(crate) fn kept(name: &str, line: usize) -> Reason {
    format!("{name} is set inside the block at line {line}, and a group keeps its names")
}

/// An error if a task sets a variable that the condition of an enclosing
/// block reads. Ansible evaluates that condition again for every task, and
/// the scenario evaluates it once, for the block.
pub(crate) fn not_read(what: &str, name: &str, reads: &[String]) -> Result<(), Reason> {
    if !reads.iter().any(|r| r == name) {
        return Ok(());
    }
    Err(format!(
        "{what} {name}, which the condition of an enclosing block reads: write the condition on the tasks"
    ))
}

/// The vars of a task or a block, none of which the condition of an enclosing
/// block reads.
pub(crate) fn own_vars(
    node: &Node,
    reads: &[String],
    here: bool,
) -> Result<Vec<(String, Arg)>, Reason> {
    let mut out = Vec::new();
    for (name, value) in vars_of(node)? {
        not_read("the vars set", &name, reads)?;
        match connection(&name, &value, here) {
            None => out.push((name, value)),
            Some(lost) => lost?,
        }
    }
    Ok(out)
}

/// The words of the conditions in `a` that can be names of variables.
pub(crate) fn condition_words(a: &Arg, out: &mut Vec<String>) {
    match a {
        Arg::Scalar { raw, .. } => names_in(raw, out),
        Arg::List(items) => items.iter().for_each(|i| condition_words(i, out)),
        Arg::Map(_) => {}
    }
}

/// The conditions of a list, or the only one.
pub(crate) fn condition_texts(a: &Arg, out: &mut Vec<String>) {
    match a {
        Arg::Scalar { raw, .. } => out.push(raw.clone()),
        Arg::List(items) => items.iter().for_each(|i| condition_texts(i, out)),
        Arg::Map(_) => {}
    }
}

/// Whether a text in `a` is an expression.
fn has_template(a: &Arg) -> bool {
    match a {
        Arg::Scalar { value, .. } => matches!(value, Scalar::Template(_)),
        Arg::List(items) => items.iter().any(has_template),
        Arg::Map(entries) => entries.iter().any(|(_, v)| has_template(v)),
    }
}

/// The names that the templates in `a` read, and other words in them.
pub(crate) fn names_read(a: &Arg) -> Vec<String> {
    template_names(a, names_in)
}

fn template_names(a: &Arg, collect: fn(&str, &mut Vec<String>)) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![a];
    while let Some(a) = todo.pop() {
        match a {
            Arg::Scalar {
                value: Scalar::Template(t),
                ..
            } => collect(t, &mut out),
            Arg::Scalar { .. } => {}
            Arg::List(items) => todo.extend(items),
            Arg::Map(entries) => todo.extend(entries.iter().map(|(_, v)| v)),
        }
    }
    out
}

/// The type of a value that is not converted: a comparison is a Boolean, and
/// every other one is a text.
fn shown_type(a: &Arg) -> Ty {
    let Some(Scalar::Template(text)) = a.scalar() else {
        return Ty::Str;
    };
    match jinja::pieces(text).as_deref() {
        Ok([Piece::Insert(e)]) => uses::operand_type(e)
            .filter(|t| *t == Ty::Bool)
            .unwrap_or(Ty::Str),
        _ => Ty::Str,
    }
}

/// The words of `text` that can be names.
pub(crate) fn names_in(text: &str, out: &mut Vec<String>) {
    let words = text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    out.extend(words.filter(|w| value::is_name(w)).map(str::to_owned));
}

/// A play can bind the flag to a Boolean available before any task. An
/// unbound expression can fail even on localhost, before the first task.
fn gather_facts(play: &Node, flag: &Node) -> Option<bool> {
    let arg = Arg::of(flag);
    if let Some(text) = arg.literal_text() {
        return match text.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "y" | "1" => Some(true),
            "false" | "no" | "off" | "n" | "0" => Some(false),
            _ => None,
        };
    }
    let Scalar::Template(text) = arg.scalar()? else {
        return None;
    };
    match jinja::pieces(text).ok()?.as_slice() {
        [Piece::Insert(Expr::Bool(value))] => Some(*value),
        [Piece::Insert(Expr::Name(name))] => match value::scalar(play.get("vars")?.get(name)?)? {
            Scalar::Bool(value) => Some(value),
            _ => None,
        },
        _ => None,
    }
}

fn vars_of(node: &Node) -> Result<Vec<(String, Arg)>, Reason> {
    if node.is_null() {
        return Ok(Vec::new());
    }
    match Arg::of(node) {
        Arg::Map(entries) => Ok(entries.into_iter().map(|(k, v)| (k.text, v)).collect()),
        _ => Err("vars is not a mapping".into()),
    }
}

/// The tags of a task, a block or a play, or why one is not converted.
pub(crate) fn tags_of(node: &Node) -> Vec<Result<String, Reason>> {
    let literal = |a: &Arg| {
        a.literal_text().map(str::to_owned).ok_or_else(|| {
            "a tag that an expression gives is not converted: write the tag itself".to_owned()
        })
    };
    match Arg::of(node) {
        Arg::List(items) => items.iter().map(literal).collect(),
        a => match literal(&a) {
            Ok(text) => text
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(|t| Ok(t.to_owned()))
                .collect(),
            Err(reason) => vec![Err(reason)],
        },
    }
}

/// The symbol for a tag: `_` stands in the place of each character that a
/// symbol does not have, and before a digit at the start. A hyphen stays
/// between two names.
fn symbol(tag: &str) -> String {
    let chars: Vec<char> = tag.chars().collect();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let joins = c == '-'
            && i > 0
            && word(chars[i - 1])
            && chars
                .get(i + 1)
                .is_some_and(|n| word(*n) && !n.is_ascii_digit());
        if out.is_empty() && c.is_ascii_digit() {
            out.push('_');
        }
        out.push(if word(c) || joins { c } else { '_' });
    }
    out
}

/// The short name of the include or the import that a task is.
pub(crate) fn include_of(node: &Node) -> Option<&str> {
    node.entries()?.iter().find_map(|(k, _)| {
        let short = modules::builtin_name(k.text()?);
        modules::is_include(short).then_some(short)
    })
}

/// Whether Ansible evaluates the condition of the task once, for the include
/// itself. The condition of an import, as that of a block, stands on every
/// task inside.
pub(crate) fn evaluated_once(node: &Node) -> bool {
    matches!(include_of(node), Some("include_tasks" | "include_role"))
}

/// Whether the `apply` of a dynamic include gives the tasks the tags of the
/// include itself, and nothing else.
pub(crate) fn applies_tags(node: &Node) -> bool {
    let sorted = |list: &Node| {
        let mut out: Vec<String> = tags_of(list).into_iter().filter_map(Result::ok).collect();
        out.sort();
        out.dedup();
        out
    };
    let args = include_of(node).and_then(|module| {
        node.entries()?
            .iter()
            .find_map(|(k, args)| (modules::builtin_name(k.text()?) == module).then_some(args))
    });
    let Some([(key, applied)]) = args.and_then(|a| a.get("apply")?.entries()) else {
        return false;
    };
    key.text() == Some("tags")
        && node
            .get("tags")
            .is_some_and(|own| sorted(own) == sorted(applied))
}

/// Whether a task of the list, or one in a block of it, has tags.
pub(crate) fn tagged(list: &Node) -> bool {
    list.items().unwrap_or_default().iter().any(|task| {
        task.get("tags").is_some()
            || ["block", "rescue", "always"]
                .iter()
                .any(|k| task.get(k).is_some_and(tagged))
    })
}

/// The names in `register` of the tasks below `node`.
pub(crate) fn names_registered(node: &Node, out: &mut HashSet<String>) {
    for item in node.items().unwrap_or_default() {
        names_registered(item, out);
    }
    for (k, v) in node.entries().unwrap_or_default() {
        match k.text().unwrap_or_default() {
            "register" => out.extend(v.text().map(str::to_owned)),
            "block" | "rescue" | "always" => names_registered(v, out),
            _ => {}
        }
    }
}

/// The names that a task, or the tasks of a list, set with `register` and
/// `set_fact`.
pub(crate) fn names_set(node: &Node, out: &mut Vec<String>) {
    for item in node.items().unwrap_or_default() {
        names_set(item, out);
    }
    for (k, v) in node.entries().unwrap_or_default() {
        match modules::builtin_name(k.text().unwrap_or_default()) {
            "register" => out.extend(v.text().map(str::to_owned)),
            "set_fact" => match v.entries() {
                Some(list) => {
                    out.extend(list.iter().filter_map(|(k, _)| k.text().map(str::to_owned)))
                }
                None => names_in(v.text().unwrap_or_default(), out),
            },
            "block" | "rescue" | "always" => names_set(v, out),
            _ => {}
        }
    }
}

/// Counts the words in the texts below `node`.
fn count_words(node: &Node, out: &mut HashMap<String, usize>) {
    if let Some(text) = node.text() {
        let mut words = Vec::new();
        names_in(text, &mut words);
        for word in words {
            *out.entry(word).or_default() += 1;
        }
    }
    node.items()
        .unwrap_or_default()
        .iter()
        .for_each(|n| count_words(n, out));
    for (k, v) in node.entries().unwrap_or_default() {
        count_words(k, out);
        count_words(v, out);
    }
}

#[cfg(test)]
mod tests {
    use super::symbol;

    #[test]
    fn tags_become_symbols() {
        let rows = [
            ("patch", "patch"),
            ("db-migrate", "db-migrate"),
            ("stage:prod", "stage_prod"),
            ("2fa", "_2fa"),
            ("phase-2", "phase_2"),
            ("a--b", "a__b"),
            ("-x-", "_x_"),
            ("café bar", "caf__bar"),
        ];
        for (tag, want) in rows {
            assert_eq!(symbol(tag), want, "{tag}");
        }
    }
}
