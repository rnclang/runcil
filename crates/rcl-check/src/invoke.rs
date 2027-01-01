//! Invocations: the operation of the head, the binding of the arguments
//! against its contract (language.md, section 12.9), the structural
//! properties, and the result.

use std::collections::{BTreeMap, BTreeSet};

use rcl_contract::{Argument, Contract, Limit, Literal, Operation as Contracted, Sink};
use rcl_diag::{Code, Span};
use rcl_plan::{
    Arg, BinaryOp, Constant, Each, Expr, ExprKind, Field, Form, Level, MapEntry, Operation, Pos,
    Presence, RecordType, Type, VarId, VarKind,
};
use rcl_syntax::ast::{self, ArgValue, Key, Property};

use crate::expr::Peers;
use crate::profile::{Machine, Need};
use crate::script::is_script;
use crate::secret::{Shape, Written, unwrapped};
use crate::session::HOST;
use crate::step::CheckedPolicy;
use crate::stream::Streams;
use crate::{Checker, Place, module, step};
use rcl_fold::{self as consts, Value};

/// The defaults of a scope, checked where they stand and copied after an
/// invocation's own arguments and policies (language.md, section 39.5).
#[derive(Debug, Clone, Default)]
pub(crate) struct Defaults {
    /// The entries of `defaults for`, by the name of the operation.
    named: BTreeMap<String, Entries>,
    /// The policies of `defaults` without `for`, for every operation.
    policies: Vec<CheckedPolicy>,
}

/// What `defaults for` gives one operation.
#[derive(Debug, Clone, Default)]
struct Entries {
    args: Vec<Arg>,
    policies: Vec<CheckedPolicy>,
}

impl Defaults {
    /// These defaults with those of the scope around them. An inner entry
    /// wins, also one without `for` over an outer one with it.
    pub(crate) fn within(mut self, outer: &Defaults) -> Defaults {
        let has = |policies: &[CheckedPolicy], name: &str| {
            policies.iter().any(|own| own.policy.name == name)
        };
        for (operation, entries) in &outer.named {
            let own = self.named.entry(operation.clone()).or_default();
            for entry in &entries.args {
                if !own.args.iter().any(|arg| arg.name == entry.name) {
                    own.args.push(entry.clone());
                }
            }
            for entry in &entries.policies {
                let name = &entry.policy.name;
                if !has(&own.policies, name) && !has(&self.policies, name) {
                    own.policies.push(entry.clone());
                }
            }
        }
        for entry in &outer.policies {
            if !has(&self.policies, &entry.policy.name) {
                self.policies.push(entry.clone());
            }
        }
        self
    }

    /// The arguments for an invocation of `operation`.
    fn args(&self, operation: &str) -> &[Arg] {
        self.named.get(operation).map_or(&[], |own| &own.args)
    }

    /// The policies for an invocation of `operation`. In one scope those of
    /// `defaults for` come first, and the first one of a name wins.
    fn policies(&self, operation: &str) -> impl Iterator<Item = &CheckedPolicy> {
        let named = self.named.get(operation).map(|own| &own.policies);
        named.into_iter().flatten().chain(&self.policies)
    }
}

const EXEC_READ: &str = "exec.read";

/// The message of `RCL2208` for a script (language.md, section 12.11).
const COMPUTED_SCRIPT: &str = "a script is a string literal or a constant expression. Use exec with a list to run a computed script";

/// The message of `RCL2208` for the code of `fail` (operations.md, section 5).
const COMPUTED_CODE: &str = "the code of fail is a constant";

/// The value of a default in a contract.
fn constant(value: &rcl_contract::Value) -> Constant {
    use rcl_contract::Value;
    match value {
        Value::Bool(value) => Constant::Bool(*value),
        Value::Int(n) => Constant::Int(*n),
        Value::Duration(text) => {
            Constant::Duration(consts::parse_duration(text).expect("a duration of a contract"))
        }
        Value::String(text) => Constant::String(text.clone()),
        Value::List(items) => Constant::List(items.iter().map(constant).collect()),
        Value::EmptyMap => Constant::Map(BTreeMap::new()),
    }
}

/// A limit of a field in the form of the plan.
fn limit(limit: &Limit) -> i64 {
    match limit {
        Limit::Int(n) => *n,
        Limit::Duration(text) => consts::parse_duration(text).expect("a duration of a contract"),
    }
}

/// Section 3.6 of operations.md. An unrelated operation can use these
/// names for arguments with different meanings.
fn path_condition(op: &Contracted, name: &str) -> bool {
    op.contract == "core"
        && matches!(op.name.as_str(), "exec" | "probe")
        && matches!(name, "creates" | "removes")
}

/// A path, which is never empty (operations.md, section 2). An operation of
/// another contract can use these names for arguments with other meanings.
fn is_path(op: &Contracted, name: &str) -> bool {
    op.contract == "core"
        && matches!(
            name,
            "path" | "backup" | "to" | "workdir" | "creates" | "removes"
        )
}

/// The argument `code` of `fail`, which a module of `std/` has (operations.md,
/// section 5).
fn fail_code(op: &Contracted, arg: &Argument) -> bool {
    arg.std && op.name == "fail" && arg.name == "code"
}

/// S12 needs the built-in contract. An exact operation name takes precedence.
fn read_only_exec(contracts: &[Contract]) -> Option<&Contracted> {
    let exec = contracts.iter().find_map(|c| c.operation("exec"))?;
    (exec.contract == "core" && exec.arg("readOnly")?.ty == "bool").then_some(exec)
}

/// Complete an invocation head from the supplied contracts and the short
/// forms they support. The caller handles any explicit target prefix.
pub fn complete_operation<'a>(contracts: &'a [Contract], prefix: &str) -> Vec<&'a str> {
    let mut names: Vec<_> = contracts
        .iter()
        .flat_map(|c| &c.operations)
        .map(|op| op.name.as_str())
        .filter(|name| name.starts_with(prefix))
        .collect();
    if EXEC_READ.starts_with(prefix) && read_only_exec(contracts).is_some() {
        names.push(EXEC_READ);
    }
    names.sort_unstable();
    names.dedup();
    names
}

impl<'a> Checker<'a> {
    /// Check every named contract, even if this file has no invocations.
    pub(super) fn argument_defaults<'b>(
        &mut self,
        blocks: impl Iterator<Item = &'b ast::Defaults>,
    ) -> Defaults {
        self.scope_defaults(blocks, Place::ArgumentDefault)
    }

    /// The defaults of the blocks of one scope, checked in `place`.
    pub(super) fn scope_defaults<'b>(
        &mut self,
        blocks: impl Iterator<Item = &'b ast::Defaults>,
        place: Place,
    ) -> Defaults {
        let mut defaults = Defaults::default();
        let mut seen = BTreeSet::new();
        for block in blocks {
            let operations: Vec<Contracted> = block
                .operations
                .iter()
                .filter_map(|head| self.default_target(head))
                .collect();
            for entry in &block.entries {
                let Property::Arg { name, value } = entry else {
                    continue;
                };
                if name.name == "policy" {
                    // Another value than fields is a syntax error.
                    if let Some(fields) = value.fields() {
                        let all = block.operations.is_empty();
                        let operations = (!all).then_some(operations.as_slice());
                        self.default_policies(operations, fields, place, &mut seen, &mut defaults);
                    }
                    continue;
                }
                if block.operations.is_empty() {
                    self.error(
                        Code::UnknownArgument,
                        name.span,
                        "an argument default needs an operation after for",
                    );
                    continue;
                }
                if name.name != "args" {
                    self.default_argument(
                        &operations,
                        name,
                        value,
                        place,
                        &mut seen,
                        &mut defaults,
                    );
                    continue;
                }
                // Each argument in `args` is an entry of its own (language.md,
                // section 39.5). Another value than a block of fields or
                // braces without a type is a syntax error.
                let Some(fields) = value.fields() else {
                    continue;
                };
                for field in &fields.fields {
                    if let Some((name, value)) = self.arg_field(field) {
                        self.default_argument(
                            &operations,
                            &name,
                            &value,
                            place,
                            &mut seen,
                            &mut defaults,
                        );
                    }
                }
            }
        }
        defaults
    }

    /// The operation that `defaults for` names: one of a contract, or one
    /// that is a module, of the prelude or of a standard package, which
    /// `defaults` names like an operation (language.md, section 13.16).
    fn default_target(&mut self, head: &[ast::Ident]) -> Option<Contracted> {
        // No session stands after `for`, so only an alias comes before an
        // operation of the prelude. A module exports no operation, and the
        // alias of the prelude alone names none.
        if self.imports.contains_key(&head[0].name)
            || self.operations.contains(&head[0].name)
            || (head.len() == 1 && self.prelude_aliases.contains(&head[0].name))
        {
            let mut message = format!(
                "{} is no operation of the prelude or of a package",
                head[0].name
            );
            if let Some(note) = self.hides(&head[0].name, head) {
                message.push_str(&note);
            }
            self.error(Code::UnknownCommand, head[0].span, message);
            return None;
        }
        match self.module_head(head)? {
            module::Head::Prelude(_, op) => op.interface.scenario.as_ref().map(|(c, _)| c.clone()),
            module::Head::Operation(head) => {
                self.resolve(head, false, None).map(|(op, _)| op.clone())
            }
            module::Head::Module(_) => None,
        }
    }

    /// One argument default for each operation of the list. An argument
    /// that one scope gives twice, by its name or through `args`, is
    /// `RCL2204` at the second.
    fn default_argument(
        &mut self,
        operations: &[Contracted],
        name: &ast::Ident,
        value: &ArgValue,
        place: Place,
        seen: &mut BTreeSet<(String, String)>,
        defaults: &mut Defaults,
    ) {
        for op in operations {
            let Some(arg) = self.known_argument(op, name) else {
                continue;
            };
            if !seen.insert((op.name.clone(), arg.name.clone())) {
                self.error(
                    Code::DuplicateBinding,
                    name.span,
                    format!("{} has two defaults for {}", op.name, name.name),
                );
                continue;
            }
            if let Some(checked) = self.argument(op, arg, value, place) {
                let own = defaults.named.entry(op.name.clone()).or_default();
                own.args.push(checked);
            }
        }
    }

    /// The policies of a block of `defaults`, each an entry of its own: for
    /// each operation of the list, or for every operation without one. A
    /// policy that blocks of the same kind give twice is `RCL2204` at the
    /// second. No policy can read `result`, which is no name of the scope.
    fn default_policies(
        &mut self,
        operations: Option<&[Contracted]>,
        fields: &ast::Fields,
        place: Place,
        seen: &mut BTreeSet<(String, String)>,
        defaults: &mut Defaults,
    ) {
        for field in &fields.fields {
            let Some(checked) = self.policy(field, false, place, None) else {
                continue;
            };
            let name = &checked.policy.name;
            let mut targets = match operations {
                Some(operations) => operations.iter().map(|op| op.name.as_str()).collect(),
                None => vec![""],
            };
            targets.retain(|target| {
                let new = seen.insert(((*target).to_owned(), format!("policy.{name}")));
                if !new {
                    let of = if target.is_empty() {
                        "the scope"
                    } else {
                        target
                    };
                    self.error(
                        Code::DuplicateBinding,
                        field.key.span(),
                        format!("{of} has two defaults for the policy {name}"),
                    );
                }
                new
            });
            for target in targets {
                let policies = if operations.is_some() {
                    let own = defaults.named.entry(target.to_owned()).or_default();
                    &mut own.policies
                } else {
                    &mut defaults.policies
                };
                policies.push(checked.clone());
            }
        }
    }

    /// A field of `args`: the name of an argument, also of a structural
    /// property, and its value (language.md, section 12.9). `None` after
    /// the error of a key that is no name.
    fn arg_field(&mut self, field: &ast::Field) -> Option<(ast::Ident, ArgValue)> {
        let name = ast::Ident {
            name: self.name_key(&field.key)?,
            span: field.key.span(),
        };
        let value = match &field.value {
            ast::Expr::Fields(block) => ArgValue::Fields(block.as_ref().clone()),
            expr => ArgValue::Expr(expr.clone()),
        };
        Some((name, value))
    }

    /// The operation that the head of an invocation names, or `RCL2004`,
    /// whose message ends with `note`.
    fn resolve(
        &mut self,
        head: &[ast::Ident],
        invocation: bool,
        note: Option<String>,
    ) -> Option<(&'a Contracted, Option<Span>)> {
        let contracts: &'a [Contract] = self.contracts;
        let name = module::joined(head);
        if let Some(op) = contracts.iter().find_map(|c| c.operation(&name)) {
            return Some((op, None));
        }
        if invocation
            && name == EXEC_READ
            && let [_, suffix] = head
            && let Some(exec) = read_only_exec(contracts)
        {
            return Some((exec, Some(suffix.span)));
        }
        // The first part with which the head is no longer the beginning of
        // the name of an operation.
        let names = if invocation {
            complete_operation(contracts, "")
        } else {
            contracts
                .iter()
                .flat_map(|c| c.operations.iter().map(|o| o.name.as_str()))
                .collect()
        };
        let mut at = head[0].span;
        let mut prefix = String::new();
        for part in head {
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(&part.name);
            let begins = names
                .iter()
                .any(|n| *n == prefix || n.starts_with(&format!("{prefix}.")));
            if !begins {
                at = part.span;
                break;
            }
        }
        if invocation && at == head[0].span && head.len() > 1 && self.outer.contains(&head[0].name)
        {
            self.error(
                Code::NotVisible,
                at,
                format!(
                    "{} belongs to the scenario of the file: an operation requires its own \
                     sessions",
                    head[0].name
                ),
            );
            return None;
        }
        if invocation
            && at == head[0].span
            && head.len() > 1
            && self.hidden_sessions.contains(&head[0].name)
        {
            self.error(
                Code::NotVisible,
                at,
                format!(
                    "the session {} is not visible outside its group",
                    head[0].name
                ),
            );
            return None;
        }
        let mut message = format!("no operation has the name {name}");
        if let Some(note) = note {
            message.push_str(&note);
        } else if invocation
            && head.len() > 1
            && self.names.contains_key(&head[0].name)
            && self.session_type(&head[0].name).is_some()
        {
            message.push_str(&format!(
                ": {} is a name of this file and no session here",
                head[0].name
            ));
        }
        self.error(Code::UnknownCommand, at, message);
        None
    }

    /// An invocation at the index `item` of the sequence.
    pub(crate) fn invoke(
        &mut self,
        inv: &ast::Invoke,
        item: usize,
        alias: Option<VarId>,
        defaults: &Defaults,
    ) -> Option<Operation> {
        // The prefix properties are the first properties of the
        // invocation (language.md, section 39.12).
        let props = inv.properties();
        // The limits are evaluated in the scope around the step, after the
        // collection (execution.md, section 5.1). The names of `each` are
        // not visible in them.
        let limits = self.step_limits(&props, Place::Item(item));
        if let Some(Property::Each(each)) = props.iter().find(|p| matches!(p, Property::Each(_))) {
            return self.with_each(each, Place::Item(item), VarKind::Each, |checker, each| {
                checker.check_invoke(inv, item, alias, defaults, Some(each), limits)
            });
        }
        let mark = self.facts.len();
        let operation = self.check_invoke(inv, item, alias, defaults, None, limits);
        self.facts.truncate(mark);
        operation
    }

    fn check_invoke(
        &mut self,
        inv: &ast::Invoke,
        item: usize,
        alias: Option<VarId>,
        defaults: &Defaults,
        mut each: Option<Each>,
        limits: Option<step::Limits>,
    ) -> Option<Operation> {
        let mut operation = inv.operation_head();
        // A session before the head names the target of the step.
        let mut session = None;
        if self.names_session(operation) {
            session = Some(self.named_session(&operation[0], Code::UnknownName)?);
            operation = &operation[1..];
        }
        // The first word of the head, and that of the operation in it.
        let head = inv.head[0].span;
        let around = self.target();
        let target = session.as_ref().map_or(around, |s| s.machine);
        let mut failed = limits.is_none();
        // The head names an imported module or an operation (language.md,
        // section 13.10).
        // An operation of a manifest that is a module: its name and the
        // keys of its entry.
        let mut prelude = None;
        let mut prelude_name = None;
        let module = match self.module_head(operation)? {
            module::Head::Module(module) => Some(module),
            module::Head::Prelude(name, op) => {
                prelude_name = Some(name.clone());
                prelude = Some((name, op.timeout, op.once, op.manages, op.prelude));
                Some(op.interface)
            }
            module::Head::Operation(_) => None,
        };
        // The name of the operation stands after the session and after the
        // alias of the prelude (language.md, section 12.9).
        if operation.len() > 1 && self.prelude_aliases.contains(&operation[0].name) {
            operation = &operation[1..];
        }
        let name = operation[0].span;
        let (op, read, invoked) = match &module {
            Some(_) if session.as_ref().is_some_and(|s| !s.fits(HOST)) => {
                self.error(
                    Code::UnknownCommand,
                    name,
                    "the session is no machine, so no module runs on it",
                );
                return None;
            }
            Some(module) => {
                let (contract, id) = module.scenario.as_ref()?;
                let invoked = match prelude {
                    Some((name, timeout, once, manages, listed)) => {
                        // Such an operation needs a session, so it has the
                        // profile of its target.
                        if listed {
                            let need = Need::Prelude(name.clone());
                            failed |= !self.need(target, operation[0].span, need);
                        }
                        // The manifest gives a valid duration: the tests of
                        // rcl-contract read it.
                        let at = self.pos(head);
                        let timeout =
                            timeout
                                .and_then(|t| rcl_fold::parse_duration(&t))
                                .map(|nanos| rcl_plan::Expr {
                                    ty: Type::Duration,
                                    at,
                                    kind: ExprKind::Duration { nanos },
                                    level: rcl_plan::Level::Public,
                                });
                        rcl_plan::Invoked {
                            module: *id,
                            name,
                            operation: true,
                            timeout,
                            once,
                            manages: manages.map(|m| rcl_plan::Manages {
                                kind: m.kind,
                                key: m.key,
                                part: m.part,
                            }),
                        }
                    }
                    None => rcl_plan::Invoked {
                        module: *id,
                        name: module::joined(operation),
                        operation: false,
                        timeout: None,
                        once: false,
                        manages: None,
                    },
                };
                (contract, None, Some(invoked))
            }
            None => {
                // A session with the first name of an operation hides it.
                let note = session
                    .as_ref()
                    .and_then(|_| self.hides(&inv.head[0].name, inv.operation_head()));
                let (op, read) = self.resolve(operation, true, note)?;
                if let Some(session) = &session {
                    let interface = op.interface.as_ref().or(op.receiver.as_ref());
                    if !interface.is_some_and(|i| session.implements.contains(i)) {
                        self.error(
                            Code::UnknownCommand,
                            name,
                            format!("the session has no operation {}", op.name),
                        );
                        return None;
                    }
                }
                failed |= !self.provided(op, target, name);
                (op, read, None)
            }
        };

        let place = Place::Item(item);
        if let Some(each) = &mut each {
            self.constant(&mut each.source);
        }
        // A trailing when also protects the primary argument and the title.
        let props = inv.properties();
        let guard = if let Some(Property::When { value, .. }) =
            props.iter().find(|p| matches!(p, Property::When { .. }))
        {
            let mut test = self.value(value, place, Some(&Type::Bool))?;
            self.assume(&test, true);
            self.constant(&mut test);
            Some(test)
        } else {
            None
        };
        let mut title = None;
        let mut output_prop = None;
        let mut outputs_prop = None;
        let mut args = Vec::new();
        let mut bound: Vec<&str> = Vec::new();
        let mut policy_fields = Vec::new();
        let mut notify = Vec::new();
        let mut hooks = Vec::new();
        let mut forward = None;
        // `result` of a try: in `changedWhen`, `failedWhen` and the output.
        // The result of a module invocation holds the output of the module
        // (language.md, section 13.14).
        let module_output = module.as_ref().and_then(|m| m.output.clone());
        let plain = match &module {
            Some(_) => self.sequence_type(module_output.as_ref()),
            None => self.result_type(op, None),
        };
        let output_key = props.iter().find_map(|p| match p {
            Property::Output(out) => Some(out.key),
            Property::Fields { name, .. } if name.name == "outputs" => Some(name.span),
            _ => None,
        });
        let mut using_prop = None;
        let mut sensitive_prop = None;
        let mut defer_handlers = false;

        if let Some(primary) = &inv.primary {
            match &op.primary {
                None => {
                    self.error(
                        Code::TooManyArguments,
                        primary.span(),
                        format!("{} has no primary argument", op.name),
                    );
                    failed = true;
                }
                Some(name) => {
                    let arg = op
                        .arg(name)
                        .expect("the contract declares its primary argument");
                    bound.push(&arg.name);
                    match self.argument(op, arg, &ArgValue::Expr(primary.clone()), place) {
                        Some(a) => args.push(a),
                        None => failed = true,
                    }
                }
            }
        }
        if let Some(span) = read {
            let argument = op.arg("readOnly")?;
            bound.push(&argument.name);
            let value = ArgValue::Expr(ast::Expr::Bool(true, span));
            args.push(self.argument(op, argument, &value, place)?);
        }
        for prop in &props {
            match prop {
                Property::When { .. } | Property::Each(_) | Property::Limit { .. } => {}
                Property::Title { value, .. } => {
                    title = self.value(value, place, Some(&Type::String));
                    failed |= title.is_none();
                    if let Some(text) = &mut title {
                        failed |= !self.sink(Sink::Reject, Written::Expr(value), text);
                    }
                }
                // The keys of `args` are names of arguments, also the names
                // of structural properties (language.md, section 12.9).
                Property::Fields { name, fields, .. } if name.name == "args" => {
                    for field in &fields.fields {
                        let Some((name, value)) = self.arg_field(field) else {
                            failed = true;
                            continue;
                        };
                        failed |=
                            !self.bind_argument(op, &name, &value, place, &mut bound, &mut args);
                    }
                }
                Property::Fields { name, fields, .. } if name.name == "policy" => {
                    policy_fields.push(fields);
                }
                Property::Fields { name, fields, .. } if name.name == "outputs" => {
                    outputs_prop = Some(fields);
                }
                Property::Notify { names, .. } => match self.notify(names) {
                    Some(checked) => notify = checked,
                    None => failed = true,
                },
                Property::DeferHandlers { key, value, .. } => {
                    defer_handlers = *value;
                    // An operation of the library that is a module has no
                    // handlers for its caller either (language.md, section
                    // 27.8).
                    if module.is_none() || prelude_name.is_some() {
                        self.error(
                            Code::UnknownArgument,
                            *key,
                            format!("{} has no argument deferHandlers", op.name),
                        );
                        failed = true;
                    }
                }
                Property::Hook { kind, body } => hooks.push((*kind, body)),
                Property::Fields { name, fields, .. } if name.name == "using" => {
                    using_prop = Some(fields);
                }
                Property::Sensitive { value, .. } => sensitive_prop = Some(value),
                Property::Fields { .. } => {
                    self.error(
                        Code::NotSupported,
                        prop.span(),
                        "this property is not supported yet",
                    );
                    failed = true;
                }
                Property::Output(out) => output_prop = Some(out),
                Property::Forward(fwd) => forward = Some(fwd),
                Property::Arg { name, value } => {
                    failed |= !self.bind_argument(op, name, value, place, &mut bound, &mut args);
                }
            }
        }
        // An explicit binding wins over `forward`, wherever it stands
        // (language.md, section 18.7).
        if let Some(fwd) = forward {
            failed |= !self.forward_arguments(op, fwd, place, &mut bound, &mut args);
        }
        // Each default is one entry, even an entire environment map.
        // Clone the expression so the program evaluates it for every use.
        for entry in defaults.args(&op.name) {
            if !bound.contains(&entry.name.as_str()) {
                bound.push(&entry.name);
                args.push(entry.clone());
            }
        }
        // `defaults` does not apply to the invocation of an imported module.
        for arg in &op.args {
            if arg.required && !bound.contains(&arg.name.as_str()) {
                self.error(
                    Code::MissingArgument,
                    head,
                    format!("the argument {} of {} is not bound", arg.name, op.name),
                );
                failed = true;
            }
        }

        if let Some(text) = &mut title {
            self.constant(text);
        }
        // The secrets and the sessions of a module (secrets.md, section 6,
        // and sessions.md, section 3).
        let mut using = Vec::new();
        let mut sessions = Vec::new();
        let mut named = Vec::new();
        if let Some(fields) = using_prop {
            failed |= !self.using(
                module.as_deref(),
                fields,
                place,
                &mut using,
                &mut sessions,
                &mut named,
            );
        }
        if let Some(module) = &module {
            let secrets = module.secrets.iter().map(|(name, _)| ("secret", name));
            let required = module.sessions.iter().map(|(name, _)| ("session", name));
            for (kind, name) in secrets.chain(required) {
                if !named.contains(name) {
                    self.error(
                        Code::MissingResource,
                        head,
                        format!("the {kind} {name} of the module is not bound with using"),
                    );
                    failed = true;
                }
            }
            // The plan has them in the order of the module.
            sessions.sort_by_key(|(bound, _): &(rcl_plan::Bound, Machine<'a>)| {
                module
                    .sessions
                    .iter()
                    .position(|(name, _)| *name == bound.name)
            });
            if let Some((_, id)) = &module.scenario
                && sessions.len() == module.sessions.len()
            {
                let bound = sessions.iter().map(|(_, machine)| *machine);
                self.give(*id, std::iter::once(target).chain(bound).collect());
            }
        }
        let sessions = sessions.into_iter().map(|(bound, _)| bound).collect();
        // The levels of the fields of the result (secrets.md, section 3).
        // A module invocation has the output of the module.
        let has_output = output_prop.is_some() || outputs_prop.is_some() || module_output.is_some();
        let covered = match sensitive_prop {
            Some(value) => match self.sensitive(value, plain.as_ref(), has_output, place) {
                Some(covered) => Some(covered),
                None => {
                    failed = true;
                    None
                }
            },
            None => None,
        };
        let mut shape = self.result_levels(op, &mut args, covered.as_ref(), has_output);
        if module.as_ref().is_some_and(|m| m.sensitive_output) {
            shape.sensitive.insert("output".to_owned());
        }
        // A policy can bind names over fields of result. Determine the
        // levels of those fields from all arguments and the sensitive
        // property before checking the source of a comprehension.
        let mut tried = step::TryBinding {
            ty: plain.clone(),
            at: self.pos(output_key.unwrap_or(head)),
            var: None,
            shape: shape.clone(),
        };
        let mut policies = Vec::new();
        for fields in policy_fields {
            // A module invocation has neither `changedWhen` nor `failedWhen`
            // (language.md, section 13.12).
            // An operation of the prelude takes the policies of an
            // operation (language.md, section 13.16).
            let restricted = module.is_some() && prelude_name.is_none();
            match self.policies(fields, restricted, place, alias, &mut tried) {
                Some(checked) => policies.extend(checked),
                None => failed = true,
            }
        }
        if module.is_none() || prelude_name.is_some() {
            for entry in defaults.policies(&op.name) {
                if !policies
                    .iter()
                    .any(|own: &rcl_plan::Policy| own.name == entry.policy.name)
                {
                    policies.push(self.apply(entry.clone(), alias));
                }
            }
        }
        let mut output = None;
        let mut output_type: Option<Type> = None;
        if let Some(out) = output_prop {
            let declared = match &out.ty {
                Some(name) => match self.type_name(name) {
                    Some(ty) => Some(ty),
                    None => {
                        failed = true;
                        None
                    }
                },
                None => None,
            };
            // Without a type the output has that of its value, also a
            // nullable one, as the output of a scenario.
            let place = Place::Output(item);
            output = self.with_try(&mut tried, |checker| match &declared {
                Some(ty) => checker.value(&out.value, place, Some(ty)),
                None => checker.inferred_output(&out.value, place),
            });
            if let Some(value) = &mut output {
                self.constant(value);
                output_type = Some(value.ty.clone());
            } else {
                failed = true;
            }
        } else if let Some(fields) = outputs_prop {
            // An entry can be possibly missing; its field is then optional
            // (language.md, section 16.6).
            output = self.with_try(&mut tried, |checker| {
                checker.output_fields(fields, Place::Output(item))
            });
            if let Some(value) = &mut output {
                self.constant(value);
                output_type = Some(value.ty.clone());
            } else {
                failed = true;
            }
        } else if each.is_some()
            && alias.is_some()
            && module.is_none()
            && op.result.iter().any(|f| f.name == "output")
        {
            // A repeated contract output also contributes to items. The
            // engine collects the invocation's output expression, so lower
            // the implicit case to the same read as "output: result.output".
            let field = ast::Expr::Field {
                base: Box::new(ast::Expr::Name(ast::Ident {
                    name: "result".into(),
                    span: head,
                })),
                dot: head,
                name: ast::Ident {
                    name: "output".into(),
                    span: head,
                },
            };
            let value = self.with_try(&mut tried, |checker| {
                checker.inferred_output(&field, Place::Output(item))
            })?;
            output_type = Some(value.ty.clone());
            output = Some(value);
        }
        let result_type = match &module {
            _ if output_prop.is_none() && outputs_prop.is_none() => plain,
            Some(_) => self.sequence_type(output_type.as_ref()),
            None => self.result_type(op, output_type.as_ref()),
        };
        // An output that reads a value that is not public is sensitive: a
        // field of a result is never marked.
        if let Some(value) = &mut output
            && self.mark(value) != Level::Public
        {
            shape.sensitive.insert("output".to_owned());
        }
        // A repeated operation would publish a list of streams
        // (network.md, section 10.3).
        if each.is_some()
            && alias.is_some()
            && result_type.as_ref().is_some_and(|ty| self.holds_stream(ty))
        {
            self.error(
                Code::ResourceEscape,
                head,
                format!("{} with each cannot publish a stream", op.name),
            );
            return None;
        }
        // The items of a repeated module invocation are the outputs of the
        // module, unless the invocation has its own.
        if output_type.is_none() {
            output_type = module_output;
        }
        if let (Some(alias), Some(ty)) = (alias, &result_type) {
            let published = if each.is_some() {
                self.aggregate_type(ty, output_type.as_ref())?
            } else {
                ty.clone()
            };
            self.set_type(alias, published);
            self.set_shape(
                alias,
                Shape {
                    sensitive: shape.sensitive.clone(),
                    repeated: each.is_some(),
                },
            );
            // Only later reads can see a skipped process. Its own output
            // reads the successful result above, before publication.
            if each.is_none() && args.iter().any(|a| path_condition(op, &a.name)) {
                self.guard_result(alias);
            }
        }
        let hooks = match &result_type {
            // They work on the target of the scope around the step.
            Some(ty) => self.hooks(&hooks, item, around, ty, &shape, head, defaults),
            None => None,
        };
        let hooks = hooks?;
        if failed {
            return None;
        }
        let limits = limits?;
        let result_type = result_type?;
        let mut sensitive = match &result_type {
            Type::Record(name) => self.records.get(name).map_or_else(Vec::new, |record| {
                record
                    .fields
                    .iter()
                    .filter(|f| shape.sensitive.contains(&f.name))
                    .map(|f| f.name.clone())
                    .collect()
            }),
            _ => Vec::new(),
        };
        self.contract_defaults(op, head, &mut args);
        // `sh` is the `exec` of its arguments, and `probe` a form of `exec`
        // (operations.md, sections 3.7 and 3.8).
        if is_script(op) {
            args = self.script_exec(args);
        }
        // `sensitive: true` hides the diff of an operation without an output
        // too (operations.md, section 4.5).
        let private = matches!(covered, Some(crate::secret::Covered::All));
        if private && !sensitive.iter().any(|name| name == "output") {
            sensitive.push("output".to_owned());
        }
        Some(Operation {
            contract: match invoked {
                Some(_) => String::new(),
                None => format!(
                    "{}/{}",
                    op.contract,
                    op.form_of.as_ref().unwrap_or(&op.name)
                ),
            },
            form: (op.contract == "core" && op.name == "probe").then_some(Form::Probe),
            module: invoked,
            at: self.pos(head),
            tags: self.plan_tags(&inv.annotations),
            target: session.and_then(|s| s.id),
            result_type,
            name: alias,
            result: tried.var,
            each,
            concurrency: limits.concurrency,
            max_failures: limits.max_failures,
            shared_limit: limits.shared,
            guard,
            title,
            policies,
            args,
            using,
            sessions,
            sensitive,
            private,
            output,
            notify,
            defer_handlers,
            hooks,
        })
    }

    /// Whether the profile of an invocation of `op` at `name` provides it:
    /// that of its target if the operation needs a session, and that of the
    /// program otherwise (language.md, section 12.12). Reports it if not.
    fn provided(&mut self, op: &Contracted, target: Machine<'a>, name: Span) -> bool {
        let need = Need::Operation(op.contract.clone(), op.name.clone());
        let Some(interface) = op.interface.as_ref().or(op.receiver.as_ref()) else {
            let profiles: &'a rcl_contract::Profiles = self.profiles;
            return self.need(Machine::session(&profiles.program), name, need);
        };
        // The target of an entry file is the session `local` unless a tool
        // binds one (`--os`).
        let contracts: &'a [Contract] = self.contracts;
        let local = contracts
            .iter()
            .find_map(|c| c.interface(interface))
            .and_then(|i| i.default.as_deref())
            .unwrap_or(interface);
        let contract = contracts
            .iter()
            .find(|c| c.sessions.iter().any(|s| s.name == local))
            .map_or("", |c| c.name.as_str());
        let session = Need::Unnamed(contract.to_owned(), local.to_owned());
        self.need(target, name, need) && self.need(target, name, session)
    }

    /// The arguments that `forward` gives: each argument that the
    /// invocation does not bind gets the field of the source with its
    /// name, by the type of the argument (language.md, sections 6.7 and
    /// 18.7). A field that can be missing leaves an argument that is not
    /// required unbound. False after an error.
    fn forward_arguments<'b>(
        &mut self,
        op: &'b Contracted,
        fwd: &ast::Forward,
        place: Place,
        bound: &mut Vec<&'b str>,
        args: &mut Vec<Arg>,
    ) -> bool {
        let indices = op
            .args
            .iter()
            .enumerate()
            .filter(|(_, arg)| !arg.std || self.std)
            .map(|(i, arg)| (arg.name.as_str(), i))
            .collect();
        let Some(selected) = self.select_fields(fwd, &indices, place) else {
            // A source with an error binds nothing that could be missing.
            bound.extend(op.args.iter().map(|arg| arg.name.as_str()));
            return false;
        };
        let span = fwd.source.span();
        let mut ok = true;
        for (i, value) in selected {
            let arg = &op.args[i];
            if bound.contains(&arg.name.as_str()) {
                continue;
            }
            bound.push(&arg.name);
            // The value of these two is a constant, and a source is none.
            let constant = if arg.literal == Some(Literal::Script) {
                Some(COMPUTED_SCRIPT)
            } else {
                fail_code(op, arg).then_some(COMPUTED_CODE)
            };
            if let Some(message) = constant {
                self.error(Code::NotConstant, span, message);
                ok = false;
                continue;
            }
            let Some(ty) = self.contract_type(&arg.ty) else {
                ok = false;
                continue;
            };
            // Report the wrong type before a missing or null value.
            let value = if value.ty != Type::Null
                && !self.assignable(crate::expr::required(&value.ty), &ty)
            {
                self.fits(span, value, Some(&ty))
            } else if arg.required {
                self.require_present(value, span)
                    .and_then(|value| self.fits(span, value, Some(&ty)))
            } else {
                self.fits(span, value, Some(&ty))
            };
            let Some(mut value) = value else {
                ok = false;
                continue;
            };
            if !self.sink(arg.sensitive, Written::At(span), &mut value) {
                ok = false;
                continue;
            }
            args.push(Arg {
                name: arg.name.clone(),
                at: self.pos(span),
                value,
            });
        }
        ok
    }

    /// The argument `name` of `op`, or the error `RCL2202` at the name. Only a
    /// module of `std/` has an argument that the contract marks with `std`
    /// (operations.md, section 5).
    fn known_argument<'b>(
        &mut self,
        op: &'b Contracted,
        name: &ast::Ident,
    ) -> Option<&'b Argument> {
        let arg = op.arg(&name.name);
        let message = match arg {
            Some(arg) if !arg.std || self.std => return Some(arg),
            Some(_) => format!(
                "only a module of std/ binds the argument {} of {}",
                name.name, op.name
            ),
            None => format!("{} has no argument {}", op.name, name.name),
        };
        self.error(Code::UnknownArgument, name.span, message);
        None
    }

    /// Binds the argument `name` of `op` to `value`: in the block, on the
    /// line, before the invocation or in `args`. An argument that is bound
    /// already is `RCL2204` at the second binding (language.md, section
    /// 12.9). False after an error.
    fn bind_argument<'b>(
        &mut self,
        op: &'b Contracted,
        name: &ast::Ident,
        value: &ArgValue,
        place: Place,
        bound: &mut Vec<&'b str>,
        args: &mut Vec<Arg>,
    ) -> bool {
        let Some(arg) = self.known_argument(op, name) else {
            return false;
        };
        if bound.contains(&arg.name.as_str()) {
            self.error(
                Code::DuplicateBinding,
                name.span,
                format!("the argument {} is bound twice", name.name),
            );
            return false;
        }
        bound.push(&arg.name);
        match self.argument(op, arg, value, place) {
            Some(a) => {
                args.push(a);
                true
            }
            None => false,
        }
    }

    /// One argument: its value against the type of the contract, and a
    /// constant value against the limits of the contract.
    fn argument(
        &mut self,
        op: &Contracted,
        arg: &Argument,
        value: &ArgValue,
        place: Place,
    ) -> Option<Arg> {
        let ty = self.contract_type(&arg.ty)?;
        let start = value.span();
        if matches!(arg.literal, Some(Literal::Command | Literal::Script))
            && let ArgValue::Expr(ast::Expr::Str(s)) = value
            && let Some(ast::Piece::Fragments { span, .. }) = s
                .pieces
                .iter()
                .find(|piece| matches!(piece, ast::Piece::Fragments { .. }))
        {
            self.error(
                Code::MisplacedInsertion,
                *span,
                "a command line or script cannot insert fragments",
            );
            return None;
        }
        let source = value;
        // A marker of a parameter accepts its form also for the nullable
        // form of its type, and null as it is (language.md, section 6.7).
        let nullable = matches!(ty, Type::Nullable(_));
        let base = crate::expr::required(&ty).clone();
        // Each insertion of a command line and of a script is a sink of its
        // own (secrets.md, sections 4 and 5).
        let literal = match value {
            ArgValue::Expr(ast::Expr::Str(_)) => arg.literal,
            _ => None,
        };
        let checked = match (value, &base) {
            (ArgValue::Expr(expr @ ast::Expr::Null(_)), _) if nullable => {
                self.value(expr, place, Some(&ty))
            }
            (ArgValue::Expr(ast::Expr::Str(s)), _) if literal == Some(Literal::Command) => {
                self.command(s, place, arg.sensitive)
            }
            (ArgValue::Expr(ast::Expr::Str(s)), _) if literal == Some(Literal::Script) => {
                self.script(s, place)
            }
            (ArgValue::Expr(expr), Type::Bytes) if arg.utf8 => {
                self.utf8_input(expr, place, &ty, arg.required)
            }
            (ArgValue::Expr(expr), Type::Stream) => self.stream_input(expr, place, arg.required),
            (_, Type::List(item)) if arg.single => {
                self.list_or_item(value, place, &ty, item, arg.required)
            }
            // The expected type decides whether it is a record or a map
            // (language.md, section 11.2).
            (ArgValue::Fields(fields), _) => self
                .fields(fields, place, Some(&base))
                .and_then(|value| self.fits(fields.span, value, Some(&ty))),
            // A value that can be missing leaves an argument that is not
            // required unbound (language.md, section 5.7).
            (ArgValue::Expr(expr), _) if !arg.required => self
                .optional(expr, place, Some(&ty))
                .and_then(|value| self.fits(expr.span(), value, Some(&ty))),
            (ArgValue::Expr(expr), _) => self.value(expr, place, Some(&ty)),
        };
        let mut value = checked?;
        if arg.single
            && let ArgValue::Expr(ast::Expr::List { span, .. }) = source
            && let ExprKind::List { items } = &unwrapped(&value).kind
            && let [item] = items.as_slice()
            && !self.assignable(&unwrapped(item).ty, &ty)
        {
            self.notes.single.insert(span.start);
        }
        if nullable {
            value = self.fits(start, value, Some(&ty))?;
        }
        // Another script is the text of a constant expression; a script
        // computed from values cannot be protected (language.md, 12.11).
        // Constant folding does not cover every constant expression, such
        // as a field of a record literal, so a name or a call of render in
        // the source decides (section 8.10).
        if arg.literal == Some(Literal::Script)
            && literal.is_none()
            && let ArgValue::Expr(expr) = source
            && !rcl_fold::is_constant(&value)
            && let Some(at) = crate::expr::first_variable(expr)
        {
            self.error(Code::NotConstant, at, COMPUTED_SCRIPT);
            return None;
        }
        if literal.is_none() && !self.sink(arg.sensitive, Written::from(source), &mut value) {
            return None;
        }
        // The code of fail in a module of std/: a constant code of
        // diagnostics.yaml in the range RCL4xxx or RCL5xxx (operations.md,
        // section 5).
        if fail_code(op, arg) {
            let mut failed = false;
            if let ArgValue::Expr(expr) = source
                && !rcl_fold::is_constant(&value)
                && let Some(at) = crate::expr::first_variable(expr)
            {
                self.error(Code::NotConstant, at, COMPUTED_CODE);
                failed = true;
            }
            let mut folded = value.clone();
            let code = self.constant(&mut folded);
            let known = code.as_ref().and_then(|c| c.as_str()).and_then(|text| {
                text.parse::<Code>()
                    .ok()
                    .filter(|_| text.starts_with("RCL4") || text.starts_with("RCL5"))
            });
            if !failed && known.is_none() {
                self.error(
                    Code::InvalidArgument,
                    source.span(),
                    "the code of fail is a code of diagnostics.yaml in the range RCL4xxx or RCL5xxx",
                );
                failed = true;
            }
            if failed {
                return None;
            }
        }
        if let Some(constant) = self.constant(&mut value) {
            if is_path(op, &arg.name)
                && constant
                    .as_str()
                    .is_some_and(|s| s.is_empty() || s.contains('\0'))
            {
                self.error(
                    Code::InvalidArgument,
                    start,
                    format!("{} needs a nonempty path without U+0000", arg.name),
                );
                return None;
            }
            // The shell of a script is a program (operations.md, section 3.7).
            if is_script(op) && arg.name == "shell" && constant.as_str() == Some("") {
                self.error(
                    Code::InvalidArgument,
                    start,
                    "the shell of a script cannot be empty",
                );
                return None;
            }
            self.limits(arg, &constant, start)?;
        }
        Some(Arg {
            name: arg.name.clone(),
            at: self.pos(start),
            value,
        })
    }

    /// The value of an argument with `single` (language.md, section 39.6). A
    /// list in brackets or in a block is the list. Another value is taken as
    /// it is if it is assignable to `ty`, the type of the argument, and is
    /// one item otherwise.
    fn list_or_item(
        &mut self,
        arg: &ArgValue,
        place: Place,
        ty: &Type,
        item: &Type,
        required: bool,
    ) -> Option<Expr> {
        let list = crate::expr::required(ty);
        let mut written = false;
        let mut value = match arg {
            ArgValue::Fields(fields) => {
                self.fields(fields, place, Some(crate::expr::required(item)))?
            }
            ArgValue::Expr(expr) => {
                let inner = crate::expr::ungroup(expr);
                written = inner.elements().is_some();
                let hint = match inner {
                    _ if written => Some(list),
                    ast::Expr::Collect(c) if c.key.is_some() => Some(item),
                    ast::Expr::Collect(_) if !matches!(item, Type::List(_)) => Some(list),
                    ast::Expr::Fields(_) | ast::Expr::Record(_) => Some(item),
                    // The type of the value decides. Its literals take the
                    // type that they are checked against.
                    _ => {
                        let found = self.probe(|checker| checker.first_look(expr, place, None));
                        match found.as_ref().map(|value| &value.ty) {
                            // A list whose elements do not say its type.
                            Some(found @ Type::List(_)) if self.unknown(found) => Some(list),
                            Some(found) if self.takes_list(found, ty) => None,
                            Some(Type::List(_)) if !matches!(item, Type::List(_) | Type::Any) => {
                                Some(list)
                            }
                            _ => Some(item),
                        }
                    }
                };
                self.optional(expr, place, hint)?
            }
        };
        let span = arg.span();
        if written || self.takes_list(&value.ty, ty) {
            if required {
                value = self.require_present(value, span)?;
            }
            return self.fits(span, value, Some(ty));
        }
        self.wrap_argument(value, span, required, |checker, value| {
            let value = checker.fits(span, value, Some(item))?;
            Some(Expr {
                ty: list.clone(),
                at: checker.pos(span),
                level: Level::Public,
                kind: ExprKind::List { items: vec![value] },
            })
        })
    }

    /// Whether an argument of the type `ty` with `single` takes a value of the
    /// type `found` as the list. A list that can be null does not become an
    /// item: it is the error of every argument.
    fn takes_list(&self, found: &Type, ty: &Type) -> bool {
        let list = crate::expr::required(found);
        self.assignable(found, ty) || (matches!(list, Type::List(_)) && self.assignable(list, ty))
    }

    /// A block of fields for an argument of the type `map[E]`
    /// (language.md, section 11.2). A bare key is a literal string;
    /// a quoted key may insert values. Each key is checked before its
    /// value. Statically equal keys are `RCL2204` at the second key.
    /// In a record, an interpolated key is `RCL1204`.
    pub(super) fn map(&mut self, fields: &ast::Fields, ty: &Type, place: Place) -> Option<Expr> {
        self.map_among(fields, ty, place, &Peers::default())
    }

    /// A block of fields or braces that are a map, next to the parts of
    /// `peers`. For the type `map[T]` of a function that does not know `T`
    /// yet, the values have a common type (language.md, section 8.6).
    pub(super) fn map_among(
        &mut self,
        fields: &ast::Fields,
        ty: &Type,
        place: Place,
        peers: &Peers,
    ) -> Option<Expr> {
        // The first key of a block, or the opening brace.
        let first = fields.span;
        let element = match ty {
            Type::Map(element) => element.as_ref(),
            Type::Any => &Type::Any,
            _ => {
                for field in &fields.fields {
                    self.name_key(&field.key);
                }
                self.error(
                    Code::TypeMismatch,
                    first,
                    format!("a value of the type {ty} is expected, not a block of fields"),
                );
                return None;
            }
        };
        let open = self.unknown(element);
        if open && fields.fields.is_empty() {
            return match self.type_of_empty(fields.span, "{}", peers)? {
                Some(ty) => self.map(fields, &ty, place),
                None => Some(self.half_known(fields.span, ty.clone())),
            };
        }
        let mut seen = BTreeSet::new();
        let mut keys = Vec::new();
        let mut entries = Vec::new();
        let mut failed = false;
        for field in &fields.fields {
            if matches!(ty, Type::Map(_)) && field.shorthand() {
                self.error(
                    Code::TypeMismatch,
                    field.key.span(),
                    "a map entry requires an explicit value",
                );
                failed = true;
                continue;
            }
            // A block for any starts as a record. Its names are static, but
            // the stored value is a map, including in nested blocks.
            let key = if *ty == Type::Any {
                self.name_key(&field.key).map(|value| Expr {
                    ty: Type::String,
                    at: self.pos(field.key.span()),
                    level: Level::Public,
                    kind: ExprKind::String { value },
                })
            } else {
                match &field.key {
                    Key::Name(id) => Some(Expr {
                        ty: Type::String,
                        at: self.pos(id.span),
                        level: Level::Public,
                        kind: ExprKind::String {
                            value: id.name.clone(),
                        },
                    }),
                    // A key is a public sink, and each insertion is judged
                    // on its own (secrets.md, sections 4 and 5).
                    Key::Str(s) => {
                        self.insertions = Some(Sink::Reject);
                        let key = self.value(
                            &ast::Expr::Str(Box::new(s.clone())),
                            place,
                            Some(&Type::String),
                        );
                        self.insertions = None;
                        key
                    }
                }
            };
            if let Some(key) = &key {
                // The error of a constant key is reported with the whole
                // argument, by `argument`.
                let same = if consts::is_constant(key) {
                    match consts::eval(key, &self.records, &self.budget) {
                        Ok(Some(value)) => value.as_str().map(str::to_owned),
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(same) = same.and_then(|key| seen.replace(key)) {
                    self.error(
                        Code::DuplicateBinding,
                        field.key.span(),
                        format!("the key {same:?} occurs twice"),
                    );
                    failed = true;
                    continue;
                }
            }
            if open {
                failed |= key.is_none();
                keys.extend(key);
                continue;
            }
            let value = self.value(&field.value, place, Some(element));
            match (key, value) {
                (Some(key), Some(value)) => entries.push(MapEntry { key, value }),
                _ => failed = true,
            }
        }
        let mut element = element.clone();
        if open {
            let values = self.common_values(
                fields.fields.iter().map(|field| &field.value),
                place,
                Some(&element),
                None,
                Streams::None,
                &peers.entry(),
            );
            if let Some(values) = values {
                element = values.first()?.ty.clone();
                entries = keys
                    .into_iter()
                    .zip(values)
                    .map(|(key, value)| MapEntry { key, value })
                    .collect();
            } else {
                failed = true;
            }
        }
        if failed {
            return None;
        }
        let map = Expr {
            ty: Type::map(element),
            at: self.pos(first),
            level: Level::Public,
            kind: ExprKind::Map { entries },
        };
        self.fits(first, map, Some(ty))
    }

    /// Read a static field name, reporting RCL1204 for a dynamic key.
    pub(super) fn name_key(&mut self, key: &Key) -> Option<String> {
        let message = match key {
            Key::Name(id) => return Some(id.name.clone()),
            Key::Str(s) => {
                if let Some(name) = s.literal() {
                    return Some(name);
                }
                "only a key of a map can insert a value: write $$ for a dollar sign"
            }
        };
        self.error(Code::NotStatic, key.span(), message);
        None
    }

    /// Gives every argument with a default in the contract its value: the
    /// default after the arguments that are bound, and as the fallback of a
    /// value that can be missing (language.md, section 5.7).
    fn contract_defaults(&self, op: &Contracted, head: Span, args: &mut Vec<Arg>) {
        for arg in &op.args {
            let (Some(default), Ok(ty)) = (&arg.default, arg.ty.parse::<Type>()) else {
                continue;
            };
            let default = constant(default);
            let default = |at: &Pos| crate::expr::default_expr(&default, &ty, at, &self.records);
            if let Some(bound) = args.iter_mut().find(|a| a.name == arg.name) {
                if self.presence(&bound.value) != Presence::Present {
                    let default = default(&bound.at);
                    bound.value = self.or_default(bound.value.clone(), default);
                }
                continue;
            }
            let at = self.pos(head);
            args.push(Arg {
                name: arg.name.clone(),
                value: default(&at),
                at,
            });
        }
    }

    /// `value`, or `default` where the value is missing.
    pub(crate) fn or_default(&self, value: Expr, default: Expr) -> Expr {
        if self.presence(&value) == Presence::Present {
            return value;
        }
        Expr {
            ty: default.ty.clone(),
            at: value.at.clone(),
            level: Level::Public,
            kind: ExprKind::Binary {
                op: BinaryOp::Default,
                left: Box::new(value),
                right: Box::new(default),
            },
        }
    }

    /// Tests a constant value against `enum`, `minimum`, `maximum` and
    /// `minItems` of its argument.
    pub(crate) fn limits(&mut self, arg: &Argument, value: &Value, at: Span) -> Option<()> {
        let outside = if let Some(s) = value.as_str() {
            !arg.one_of.is_empty() && !arg.one_of.iter().any(|allowed| allowed == s)
        } else if let Some(n) = value.as_int() {
            matches!(&arg.minimum, Some(Limit::Int(m)) if n < *m)
                || matches!(&arg.maximum, Some(Limit::Int(m)) if n > *m)
        } else if let Some(items) = value.as_list() {
            arg.min_items
                .is_some_and(|m| u64::try_from(items.len()).unwrap_or(u64::MAX) < m)
        } else {
            false
        };
        if outside {
            self.error(
                Code::InvalidArgument,
                at,
                format!(
                    "the value is outside the limits of the argument {}",
                    arg.name
                ),
            );
            return None;
        }
        Some(())
    }

    /// A type of a contract. A record type of the contract gets the name of
    /// the contract before its own, such as `core/Error`, and enters the
    /// plan.
    pub(crate) fn contract_type(&mut self, text: &str) -> Option<Type> {
        let ty: Type = text.parse().ok()?;
        Some(self.qualify(ty))
    }

    fn qualify(&mut self, ty: Type) -> Type {
        match ty {
            Type::List(t) => Type::list(self.qualify(*t)),
            Type::Map(t) => Type::map(self.qualify(*t)),
            Type::Nullable(t) => Type::nullable(self.qualify(*t)),
            Type::Record(name) => {
                let contracts: &'a [Contract] = self.contracts;
                let found = contracts
                    .iter()
                    .find_map(|c| c.types.iter().find(|t| t.name == name).map(|t| (c, t)));
                let Some((contract, record)) = found else {
                    return Type::Record(name);
                };
                let full = format!("{}/{}", contract.name, record.name);
                if !self.records.contains_key(&full) {
                    // Entered before its fields, so that a type that refers
                    // to itself ends.
                    self.records.insert(
                        full.clone(),
                        RecordType {
                            name: full.clone(),
                            fields: Vec::new(),
                        },
                    );
                    let fields = record
                        .fields
                        .iter()
                        .map(|f| Field {
                            name: f.name.clone(),
                            ty: self.contract_type(&f.ty).unwrap_or(Type::String),
                            optional: f.optional,
                            default: f.default.as_ref().map(constant),
                            minimum: f.minimum.as_ref().map(limit),
                            maximum: f.maximum.as_ref().map(limit),
                        })
                        .collect();
                    if let Some(entry) = self.records.get_mut(&full) {
                        entry.fields = fields;
                    }
                }
                Type::Record(full)
            }
            ty => ty,
        }
    }

    fn common_fields(&mut self) -> Option<Vec<Field>> {
        Some(vec![
            Field::new("status", Type::String),
            Field::new("outcome", Type::String),
            Field::new("succeeded", Type::Bool),
            Field::new("failed", Type::Bool),
            Field::new("skipped", Type::Bool),
            Field::new("changed", Type::nullable(Type::Bool)),
            Field::new("attempts", Type::Int),
            Field::new("duration", Type::Duration),
            Field::new("error", self.contract_type("Error?")?),
        ])
    }

    /// The outer result has no contract fields or single output. Every
    /// reached iteration contributes to iterations, only successes to items.
    pub(crate) fn aggregate_type(
        &mut self,
        iteration: &Type,
        output: Option<&Type>,
    ) -> Option<Type> {
        let name = match output {
            Some(output) => format!("result.each({iteration},{output})"),
            None => format!("result.each({iteration})"),
        };
        if !self.records.contains_key(&name) {
            let mut fields = self.common_fields()?;
            if let Some(ty) = output {
                fields.push(Field::new("items", Type::list(ty.clone())));
            }
            fields.push(Field::new("iterations", Type::list(iteration.clone())));
            self.records.insert(
                name.clone(),
                RecordType {
                    name: name.clone(),
                    fields,
                },
            );
        }
        Some(Type::Record(name))
    }

    /// The record type of the result of a group or of a `match` step: the
    /// common fields, and the field `output` of the type `output` if the
    /// step has an output (execution.md, sections 6 and 7).
    pub(crate) fn sequence_type(&mut self, output: Option<&Type>) -> Option<Type> {
        let name = match output {
            Some(ty) => format!("sequence.result({ty})"),
            None => "sequence.result".to_owned(),
        };
        if !self.records.contains_key(&name) {
            let mut fields = self.common_fields()?;
            if let Some(ty) = output {
                fields.push(Field {
                    optional: true,
                    ..Field::new("output", ty.clone())
                });
            }
            self.records.insert(
                name.clone(),
                RecordType {
                    name: name.clone(),
                    fields,
                },
            );
        }
        Some(Type::Record(name))
    }

    /// The record type of the result of `op`, with the field `output` of the
    /// type `output` if the invocation has an output. The common fields come
    /// from operations.md, section 1.1.
    fn result_type(&mut self, op: &Contracted, output: Option<&Type>) -> Option<Type> {
        // The result of `sh` is that of its `exec`.
        let named = if is_script(op) { "exec" } else { &op.name };
        let base = format!("{}/{named}.result", op.contract);
        let name = match output {
            Some(ty) => format!("{base}({ty})"),
            None => base,
        };
        if !self.records.contains_key(&name) {
            let mut fields = self.common_fields()?;
            if let Some(ty) = output {
                fields.push(Field {
                    optional: true,
                    ..Field::new("output", ty.clone())
                });
            }
            for f in &op.result {
                // The invocation publishes its own output in place of the
                // contract output. Its expression reads the plain result.
                if f.name == "output" && output.is_some() {
                    continue;
                }
                fields.push(Field {
                    optional: f.optional,
                    ..Field::new(f.name.clone(), self.contract_type(&f.ty)?)
                });
            }
            self.records.insert(
                name.clone(),
                RecordType {
                    name: name.clone(),
                    fields,
                },
            );
        }
        Some(Type::Record(name))
    }
}
