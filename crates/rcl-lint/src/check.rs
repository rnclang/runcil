//! The rules that need the check (language.md, section 40.7). They run only
//! after the check has accepted the file, so every head names an operation
//! or a module, and every name is declared. They read the tree with the
//! contracts that name the operations.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::LazyLock;

use rcl_contract::{Argument, Change, Contract, Literal, Operation, Sink, manifest};
use rcl_diag::{Code, Span};
use rcl_syntax::ast::{
    ArgValue, BinOp, Call, Decl, Defaults, Expr, Fields, GroupPart, Hook, Ident, Invoke, Item, Key,
    Property,
};

use crate::tree::{Node, Tree, properties, value};
use crate::visit::{Part, Place, each, roots, uses};
use crate::{Finding, Unit};

/// The fields that every result has (operations.md, section 1.1).
const COMMON_FIELDS: &[&str] = &[
    "status",
    "outcome",
    "succeeded",
    "failed",
    "skipped",
    "changed",
    "attempts",
    "duration",
    "error",
];

/// Whether an operation runs a process: `exec` and its forms `sh` and
/// `probe`.
fn process(op: &Operation) -> bool {
    op.contract == "core" && (op.name == "exec" || op.form_of.as_deref() == Some("exec"))
}

/// Whether an invocation of a process is declared read-only: through
/// `exec.read`, or with `readOnly: true` of its own or from `defaults`. An
/// argument of its own replaces a default, also `false`.
fn read_only(tree: &Tree<'_>, invoke: &Invoke, scope: &[&Defaults]) -> bool {
    if tree.operation(invoke) == "exec.read" {
        return true;
    }
    let given =
        value(properties(invoke), "readOnly").or_else(|| tree.defaulted(invoke, scope, "readOnly"));
    matches!(given, Some(Expr::Bool(true, _)))
}

/// The operation of an invocation if it can change a machine: its contract
/// gives `changed` other than `false`, and it is no read-only process.
fn changing<'a>(tree: &Tree<'a>, invoke: &Invoke, scope: &[&Defaults]) -> Option<&'a Operation> {
    let op = tree.contracted(invoke)?;
    let read_only = process(op) && read_only(tree, invoke, scope);
    (op.changed != Change::Never && !read_only).then_some(op)
}

/// The modules of `std/` with a step that can change a machine, at any
/// depth, by their paths below `std/`.
static CHANGING: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    let contracts = rcl_contract::spec();
    let mut changing = HashSet::new();
    // A module can invoke another one, so the set grows until a pass finds
    // nothing new.
    loop {
        let found: Vec<&str> = manifest::std_modules()
            .filter(|(file, text)| {
                !changing.contains(file) && module_changes(file, text, &contracts, &changing)
            })
            .map(|(file, _)| file)
            .collect();
        if found.is_empty() {
            return changing;
        }
        changing.extend(found);
    }
});

/// Whether a step of the module `text` of `std/` can change a machine.
/// `changing` holds the other modules that are known to.
fn module_changes(
    file: &str,
    text: &str,
    contracts: &[Contract],
    changing: &HashSet<&'static str>,
) -> bool {
    let parsed = rcl_syntax::parse(file, text.as_bytes());
    let tree = Tree::new(&Unit::new(&parsed, contracts));
    let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
    let mut found = false;
    // The steps of the operations that the module declares count for it.
    for tree in tree.all() {
        tree.walk(&mut |node, scope| {
            let Node::Invoke(invoke) = node else { return };
            found |= self::changing(tree, invoke, scope).is_some()
                || tree
                    .standard(invoke)
                    .is_some_and(|op| changing.contains(op.file.as_str()))
                || tree.imported(invoke).is_some_and(|path| {
                    let path = path.trim_start_matches("./");
                    changing.contains(format!("{folder}/{path}").as_str())
                });
        });
    }
    found
}

/// The name of the operation of an invocation if it can change a machine,
/// also of one that is a module (language.md, section 13.16).
fn changing_name(tree: &Tree<'_>, invoke: &Invoke, scope: &[&Defaults]) -> Option<String> {
    if let Some(op) = changing(tree, invoke, scope) {
        return Some(op.name.clone());
    }
    let op = tree.standard(invoke)?;
    CHANGING
        .contains(op.file.as_str())
        .then(|| tree.operation(invoke))
}

/// `RCL7001`: an invocation that can change a machine has no title.
pub(crate) fn missing_title(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    tree.walk(&mut |node, scope| {
        let Node::Invoke(invoke) = node else { return };
        let Some(name) = changing_name(tree, invoke, scope) else {
            return;
        };
        if properties(invoke).any(|p| matches!(p, Property::Title { .. })) {
            return;
        }
        let start = invoke.head[0].span.start;
        out.push(tree.finding(
            Code::MissingTitle,
            start,
            format!("{name} can change a machine, and the step has no title"),
            Some(start),
            None,
        ));
    });
}

/// `RCL7015`: a process that can change a machine says nothing about a
/// second run.
pub(crate) fn unconditional_process(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    tree.walk(&mut |node, scope| {
        let Node::Invoke(invoke) = node else { return };
        let Some(op) = changing(tree, invoke, scope).filter(|op| process(op)) else {
            return;
        };
        let guarded = properties(invoke).any(|p| matches!(p, Property::When { .. }));
        let given = |path: &str| {
            value(properties(invoke), path).is_some()
                || tree.defaulted(invoke, scope, path).is_some()
        };
        if guarded || given("creates") || given("removes") || given("policy.changedWhen") {
            return;
        }
        let start = invoke.head[0].span.start;
        out.push(tree.finding(
            Code::UnconditionalProcess,
            start,
            format!(
                "{} runs and reports a change on every run: the step has no creates, removes, \
                 when or changedWhen",
                op.name
            ),
            Some(start),
            None,
        ));
    });
}

/// `RCL7021`: a prompt without a default needs a person at a terminal.
pub(crate) fn prompt_without_default(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    tree.walk(&mut |node, scope| {
        let Node::Invoke(invoke) = node else { return };
        let prompt = tree
            .contracted(invoke)
            .filter(|op| ["prompt", "prompt.secret"].contains(&op.name.as_str()));
        let Some(op) = prompt else { return };
        // The source of a `forward` can have the field.
        let forwards = properties(invoke).any(|p| matches!(p, Property::Forward(_)));
        if forwards
            || value(properties(invoke), "default").is_some()
            || tree.defaulted(invoke, scope, "default").is_some()
        {
            return;
        }
        let start = invoke.head[0].span.start;
        out.push(tree.finding(
            Code::PromptWithoutDefault,
            start,
            format!(
                "{} has no default, so the step fails without a person at a terminal",
                op.name
            ),
            Some(start),
            None,
        ));
    });
}

/// `RCL7022`: a reboot that every run reaches.
pub(crate) fn unguarded_reboot(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    // What a run can leave out. The walk visits it before the steps in it.
    let mut left_out: Vec<Span> = Vec::new();
    tree.walk(&mut |node, _| {
        let mut conditions = |property: &Property, whole: Span| match property {
            // A step that is skipped runs no hook either.
            Property::When { .. } => left_out.push(whole),
            Property::Hook {
                kind: Hook::OnFailure,
                body,
            } => left_out.push(body.span),
            _ => {}
        };
        match node {
            Node::Group(group) => {
                let parts = group.parts.iter().filter_map(|part| match part {
                    GroupPart::Property(property) => Some(property.as_ref()),
                    _ => None,
                });
                for property in group.prefixes.iter().map(|p| &p.property).chain(parts) {
                    conditions(property, group.span);
                }
            }
            Node::Match(step) => left_out.push(step.span),
            Node::Handler(handler) => left_out.push(handler.body.span),
            Node::Invoke(invoke) => {
                for property in properties(invoke) {
                    conditions(property, invoke.span);
                }
                let at = invoke.head[0].span.start;
                let reboots = tree
                    .contracted(invoke)
                    .is_some_and(|op| op.name == "reboot");
                if reboots && !left_out.iter().any(|s| (s.start..s.end).contains(&at)) {
                    out.push(
                        tree.finding(
                            Code::UnguardedReboot,
                            at,
                            "every run comes to this reboot: the step has no guard, and nothing \
                         around it can leave it out"
                                .into(),
                            Some(at),
                            None,
                        ),
                    );
                }
            }
            Node::Binding(_) => {}
        }
    });
}

/// `RCL7023`: a list after `notify` in another order than that of the run
/// (language.md, section 27.2). The handlers of an inner scope run before
/// those around it, and in one scope the declarations decide.
pub(crate) fn notify_order(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    // The handlers with the start of their scope, and where they are visible.
    let mut handlers: Vec<(&str, Span, u32)> = Vec::new();
    tree.walk(&mut |node, _| match node {
        Node::Group(group) => {
            let own = group.parts.iter().filter_map(|part| match part {
                GroupPart::Handler(handler) => Some(&handler.name),
                _ => None,
            });
            let own = own.map(|name| (name.name.as_str(), group.span, name.span.start));
            handlers.extend(own);
        }
        Node::Handler(handler) => {
            let name = &handler.name;
            // The walk visits a group before the handlers in it.
            if !handlers.iter().any(|h| h.2 == name.span.start) {
                let all = Span::new(0, u32::MAX);
                handlers.push((&name.name, all, name.span.start));
            }
        }
        _ => {}
    });
    // No handler hides another one, so the innermost scope with the name has
    // it: a group beside this one can have the same name.
    let place = |name: &Ident| {
        let at = name.span.start;
        let around = |h: &&(&str, Span, u32)| h.0 == name.name && h.1.start <= at && at < h.1.end;
        let found = handlers.iter().filter(around).max_by_key(|h| h.1.start)?;
        Some((Reverse(found.1.start), found.2))
    };
    tree.walk(&mut |node, _| {
        let Node::Invoke(invoke) = node else { return };
        for property in properties(invoke) {
            let Property::Notify { names, .. } = property else {
                continue;
            };
            let mut last: Option<(_, &Ident)> = None;
            for name in names {
                let Some(at) = place(name) else { return };
                match last {
                    Some((before, other)) if at < before => {
                        out.push(tree.finding(
                            Code::NotifyOrder,
                            name.span.start,
                            format!(
                                "{} runs before {}, whatever the list says: the order of the text decides, and an inner scope comes first",
                                name.name, other.name
                            ),
                            Some(invoke.head[0].span.start),
                            Some("notify"),
                        ));
                        break;
                    }
                    _ => last = Some((at, name)),
                }
            }
        }
    });
}

/// `RCL7005`: nothing in the file uses a binding, a result or an import.
pub(crate) fn unused(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    let own = uses(tree);
    // The operations of the file use its imports as well.
    let all: HashSet<&str> = tree.all().flat_map(uses).collect();
    let mut report = |name: &str, what: &str, at: u32, owner: u32| {
        let used = if what == "import" { &all } else { &own };
        if !used.contains(name) {
            out.push(tree.finding(
                Code::UnusedName,
                at,
                format!("nothing in the file uses the {what} {name}"),
                Some(owner),
                None,
            ));
        }
    };
    for decl in &tree.file.declarations {
        if let Decl::Import(import) = decl {
            report(
                &import.alias.name,
                "import",
                import.alias.span.start,
                import.span.start,
            );
        }
    }
    tree.walk(&mut |node, _| match node {
        Node::Binding(binding) => report(
            &binding.name.name,
            "value",
            binding.name.span.start,
            binding.name.span.start,
        ),
        Node::Invoke(invoke) => {
            if let Some(alias) = &invoke.alias {
                report(
                    &alias.name,
                    "result",
                    alias.span.start,
                    invoke.head[0].span.start,
                );
            }
        }
        Node::Group(group) => {
            if let Some(alias) = &group.alias {
                report(&alias.name, "result", alias.span.start, group.header.start);
            }
        }
        Node::Match(_) | Node::Handler(_) => {}
    });
}

/// The value of a Boolean expression of literals, `not`, `and`, `or` and
/// parentheses.
fn boolean(expr: &Expr) -> Option<bool> {
    match expr {
        Expr::Bool(value, _) => Some(*value),
        Expr::Paren { inner, .. } => boolean(inner),
        Expr::Not { operand, .. } => boolean(operand).map(|b| !b),
        Expr::Binary {
            op: BinOp::And,
            left,
            right,
            ..
        } => Some(boolean(left)? && boolean(right)?),
        Expr::Binary {
            op: BinOp::Or,
            left,
            right,
            ..
        } => Some(boolean(left)? || boolean(right)?),
        _ => None,
    }
}

/// `RCL7006`: a failure that may be tolerated, and nothing reads the
/// result that tells it.
pub(crate) fn ignored_failure(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    let used = uses(tree);
    let mut check = |allow: Option<&Expr>, alias: Option<&str>, owner: u32| {
        let Some(allow) = allow else { return };
        if boolean(allow) == Some(false) || alias.is_some_and(|name| used.contains(name)) {
            return;
        }
        out.push(tree.finding(
            Code::IgnoredFailure,
            allow.span().start,
            match alias {
                Some(name) => format!("the step may fail, and nothing reads its result {name}"),
                None => "the step may fail, and it has no name after as to read its result".into(),
            },
            Some(owner),
            Some("policy.allowFail"),
        ));
    };
    tree.walk(&mut |node, _| match node {
        Node::Invoke(invoke) => check(
            value(properties(invoke), "policy.allowFail"),
            invoke.alias.as_ref().map(|id| id.name.as_str()),
            invoke.head[0].span.start,
        ),
        Node::Group(group) => {
            let props =
                group
                    .prefixes
                    .iter()
                    .map(|p| &p.property)
                    .chain(group.parts.iter().filter_map(|part| match part {
                        GroupPart::Property(p) => Some(p.as_ref()),
                        _ => None,
                    }));
            check(
                value(props, "policy.allowFail"),
                group.alias.as_ref().map(|id| id.name.as_str()),
                group.header.start,
            );
        }
        Node::Binding(_) | Node::Match(_) | Node::Handler(_) => {}
    });
}

/// The results of invocations by their names, with their operations. A
/// repeated step is left out: its result holds the iterations.
fn results<'a>(tree: &Tree<'a>) -> Vec<(&'a str, &'a Invoke, &'a Operation)> {
    let mut results = Vec::new();
    tree.walk(&mut |node, _| {
        if let Node::Invoke(invoke) = node
            && let Some(alias) = &invoke.alias
            && let Some(op) = tree.contracted(invoke)
            && !properties(invoke).any(|p| matches!(p, Property::Each(_)))
        {
            results.push((alias.name.as_str(), invoke, op));
        }
    });
    results
}

/// `RCL7007`: a call of `expose` puts a value that is not public into an
/// exposing sink.
pub(crate) fn exposed_secret(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    let Some(notes) = tree.notes else { return };
    tree.walk(&mut |node, _| {
        let Node::Invoke(invoke) = node else { return };
        let Some(op) = tree.contracted(invoke) else {
            return;
        };
        for (path, expr) in arguments(invoke, op.primary.as_deref()) {
            // The insertions of a script are exposing sinks, and its text is
            // a public one.
            let exposing = |arg: &Argument| {
                arg.sensitive == Sink::Expose || arg.literal == Some(Literal::Script)
            };
            if !op.arg(bare(&path)).is_some_and(exposing) {
                continue;
            }
            each(expr, &mut |part| {
                let calls: Vec<&Call> = match part {
                    Part::Expr(Expr::Call(call)) => vec![call],
                    Part::Expr(Expr::Pipeline { stages, .. }) => {
                        stages.iter().map(|stage| &stage.call).collect()
                    }
                    _ => return,
                };
                for call in calls {
                    let at = call.path[0].span.start;
                    if notes.exposed.contains(&at) {
                        out.push(tree.finding(
                            Code::ExposedSecret,
                            at,
                            format!(
                                "expose puts a secret into {} of {}, where other users of the \
                                 machine can read it: stdin, env or a file keep it private",
                                bare(&path),
                                op.name
                            ),
                            Some(invoke.head[0].span.start),
                            Some(&path),
                        ));
                    }
                }
            });
        }
    });
}

/// `RCL7012`: a step of a group with `on`, at any depth, works on `local`.
pub(crate) fn local_in_group(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    // The walk visits a group before its steps.
    let mut steps: Vec<Span> = Vec::new();
    tree.walk(&mut |node, _| match node {
        Node::Group(group) if group.parts.iter().any(|p| matches!(p, GroupPart::On(_))) => {
            steps.extend(group.parts.iter().filter_map(|part| match part {
                GroupPart::Steps(suite) => Some(suite.span),
                _ => None,
            }));
        }
        Node::Invoke(invoke) => {
            let head = &invoke.head[0];
            let at = head.span.start;
            if head.name == "local" && steps.iter().any(|s| (s.start..s.end).contains(&at)) {
                out.push(tree.finding(
                    Code::LocalInTargetGroup,
                    at,
                    "the group works on the session that on names, and this step on the machine \
                     of the program"
                        .into(),
                    Some(at),
                    None,
                ));
            }
        }
        _ => {}
    });
}

/// `RCL7008`: a comparison reads `stdout` of a process.
pub(crate) fn untrimmed_stdout(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    let processes: HashSet<&str> = results(tree)
        .into_iter()
        .filter(|(_, _, op)| process(op))
        .map(|(name, _, _)| name)
        .collect();
    // In the properties of a process, `result` is its result.
    let mut owners = HashSet::new();
    tree.walk(&mut |node, _| {
        if let Node::Invoke(invoke) = node
            && tree.contracted(invoke).is_some_and(process)
        {
            owners.insert(invoke.head[0].span.start);
        }
    });
    expressions(tree, &mut |expr, place| {
        let Expr::Binary {
            op: BinOp::Eq | BinOp::NotEq,
            left,
            right,
            ..
        } = expr
        else {
            return;
        };
        for operand in [left, right] {
            let mut read = operand.as_ref();
            while let Expr::Paren { inner, .. } = read {
                read = inner;
            }
            let Expr::Field { base, name, .. } = read else {
                continue;
            };
            let Expr::Name(result) = base.as_ref() else {
                continue;
            };
            let of_process = processes.contains(result.name.as_str())
                || (result.name == "result"
                    && place.owner.is_some_and(|owner| owners.contains(&owner)));
            if name.name == "stdout" && of_process {
                out.push(tree.finding(
                    Code::UntrimmedOutput,
                    operand.span().start,
                    format!(
                        "the comparison reads {}.stdout, which ends with a line break: \
                             {}.text has no white space at its end",
                        result.name, result.name
                    ),
                    place.owner,
                    place.property.as_deref(),
                ));
            }
        }
    });
}

/// Calls `f` with every expression of the file, at any depth, with the
/// place of the outermost one.
fn expressions<'a>(tree: &Tree<'a>, f: &mut dyn FnMut(&'a Expr, &Place)) {
    roots(tree, &mut |root, place| {
        if let Part::Expr(root) = root {
            each(root, &mut |part| {
                if let Part::Expr(expr) = part {
                    f(expr, place);
                }
            });
        }
    });
}

/// The source text of an expression.
fn text<'s>(tree: &Tree<'s>, expr: &Expr) -> &'s str {
    let span = expr.span();
    &tree.source.text()[span.start as usize..span.end as usize]
}

/// Whether an expression is constant (language.md, section 8.10): it reads
/// no name and calls no `render`.
pub(crate) fn constant(expr: &Expr) -> bool {
    let mut constant = true;
    each(expr, &mut |part| {
        let reads = match part {
            Part::Name(_) | Part::Expr(Expr::Name(_) | Expr::Collect(_)) => true,
            Part::Expr(Expr::Call(call)) => call.name() == "render",
            Part::Expr(Expr::Pipeline { stages, .. }) => {
                stages.iter().any(|stage| stage.call.name() == "render")
            }
            Part::Expr(_) | Part::Block(_) => false,
        };
        constant &= !reads;
    });
    constant
}

/// The arguments that an invocation binds, by their names: the primary
/// argument if `primary` gives its name, the properties that are arguments,
/// and the entries of `args`.
fn arguments<'a>(invoke: &'a Invoke, primary: Option<&str>) -> Vec<(String, &'a Expr)> {
    let mut args = Vec::new();
    if let (Some(value), Some(name)) = (&invoke.primary, primary) {
        args.push((name.to_owned(), value));
    }
    let block = |fields: &'a Fields, args: &mut Vec<(String, &'a Expr)>| {
        for field in &fields.fields {
            if let Key::Name(id) = &field.key {
                args.push((format!("args.{}", id.name), &field.value));
            }
        }
    };
    for property in properties(invoke) {
        match property {
            Property::Arg {
                name,
                value: ArgValue::Expr(expr),
            } => args.push((name.name.clone(), expr)),
            Property::Arg {
                name,
                value: ArgValue::Fields(fields),
            } if name.name == "args" => block(fields, &mut args),
            Property::Fields { name, fields, .. } if name.name == "args" => {
                block(fields, &mut args)
            }
            _ => {}
        }
    }
    args
}

/// The name of an argument in its contract, without `args.`.
fn bare(path: &str) -> &str {
    path.strip_prefix("args.").unwrap_or(path)
}

/// Calls `f` with every sequence of steps of the file, at any depth.
fn sequences<'a>(tree: &Tree<'a>, f: &mut dyn FnMut(&'a [Item])) {
    fn walk<'a>(items: &'a [Item], f: &mut dyn FnMut(&'a [Item])) {
        f(items);
        for item in items {
            match item {
                Item::Invoke(invoke) => {
                    for property in properties(invoke) {
                        if let Property::Hook { body, .. } = property {
                            walk(&body.items, f);
                        }
                    }
                }
                Item::Group(group) => {
                    for prefix in &group.prefixes {
                        if let Property::Hook { body, .. } = &prefix.property {
                            walk(&body.items, f);
                        }
                    }
                    for part in &group.parts {
                        match part {
                            GroupPart::Steps(steps) => walk(&steps.items, f),
                            GroupPart::Handler(handler) => walk(&handler.body.items, f),
                            GroupPart::Property(property) => {
                                if let Property::Hook { body, .. } = property.as_ref() {
                                    walk(&body.items, f);
                                }
                            }
                            GroupPart::Defaults(_)
                            | GroupPart::Values(_)
                            | GroupPart::Sessions(..)
                            | GroupPart::On(_) => {}
                        }
                    }
                }
                Item::Match(step) => {
                    for case in &step.cases {
                        walk(&case.items, f);
                    }
                }
                Item::Values(_) => {}
            }
        }
    }
    for decl in &tree.file.declarations {
        if let Decl::Handler(handler) = decl {
            walk(&handler.body.items, f);
        }
    }
    walk(&tree.file.items, f);
}

/// `RCL7009`: a short form fits that the formatter cannot choose.
pub(crate) fn short_form(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    // S6: three or more steps in a row give an argument one constant.
    // The entries of `defaults` take the form of properties, so the
    // primary argument is left out.
    sequences(tree, &mut |items| {
        let mut start = 0;
        while start < items.len() {
            let Item::Invoke(first) = &items[start] else {
                start += 1;
                continue;
            };
            let name = tree.operation(first);
            let end = start
                + items[start..]
                    .iter()
                    .take_while(|item| {
                        matches!(item, Item::Invoke(invoke)
                            if tree.operation(invoke) == name
                                && (tree.contracted(invoke).is_some()
                                    || tree.standard(invoke).is_some()))
                    })
                    .count();
            if end - start >= 3 {
                let run: Vec<Vec<(String, &Expr)>> = items[start..end]
                    .iter()
                    .filter_map(|item| match item {
                        Item::Invoke(invoke) => Some(arguments(invoke, None)),
                        _ => None,
                    })
                    .collect();
                for (path, expr) in &run[0] {
                    if path.starts_with("args.") || !constant(expr) {
                        continue;
                    }
                    let same = run[1..].iter().all(|args| {
                        args.iter().any(|(p, e)| {
                            p == path && constant(e) && text(tree, e) == text(tree, expr)
                        })
                    });
                    if same {
                        out.push(tree.finding(
                            Code::ShortFormAvailable,
                            expr.span().start,
                            format!(
                                "{} steps in a row give {path} the same value: defaults for {name} \
                                 can give it (S6)",
                                end - start
                            ),
                            Some(first.head[0].span.start),
                            Some(path),
                        ));
                    }
                }
            }
            start = end.max(start + 1);
        }
    });
    // S7: a list of one element where one item is enough.
    tree.walk(&mut |node, _| {
        let Node::Invoke(invoke) = node else { return };
        for (path, expr) in arguments(invoke, tree.primary(invoke)) {
            if let Expr::List { span, .. } = expr
                && tree.notes.is_some_and(|n| n.single.contains(&span.start))
            {
                out.push(tree.finding(
                    Code::ShortFormAvailable,
                    span.start,
                    format!("{path} takes one item without the brackets of a list (S7)"),
                    Some(invoke.head[0].span.start),
                    Some(&path),
                ));
            }
        }
    });
    // S9: a field of the output read through the result.
    let outputs: Vec<(&str, &Operation)> = results(tree)
        .into_iter()
        .filter(|(_, invoke, _)| properties(invoke).any(|p| matches!(p, Property::Output(_))))
        .map(|(name, _, op)| (name, op))
        .collect();
    expressions(tree, &mut |expr, place| {
        let Expr::Field { base, name, .. } = expr else {
            return;
        };
        let Expr::Field {
            base: result,
            name: output,
            ..
        } = base.as_ref()
        else {
            return;
        };
        let Expr::Name(result) = result.as_ref() else {
            return;
        };
        let Some((_, op)) = outputs.iter().find(|(n, _)| *n == result.name) else {
            return;
        };
        let field = name.name.as_str();
        let of_result = field == "output"
            || COMMON_FIELDS.contains(&field)
            || op.result.iter().any(|f| f.name == field);
        if output.name == "output" && !of_result {
            out.push(tree.finding(
                Code::ShortFormAvailable,
                output.span.start,
                format!(
                    "{}.{field} reads the field {field} of the output: the result has no \
                         field {field} (S9)",
                    result.name
                ),
                place.owner,
                place.property.as_deref(),
            ));
        }
    });
}

/// `RCL7010`: the guard of a step is a constant.
pub(crate) fn constant_guard(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    let mut check = |props: &mut dyn Iterator<Item = &Property>, owner: u32| {
        for property in props {
            if let Property::When { value, .. } = property
                && constant(value)
            {
                out.push(tree.finding(
                    Code::ConstantGuard,
                    value.span().start,
                    "the guard is a constant: every run takes the same decision".into(),
                    Some(owner),
                    Some("when"),
                ));
            }
        }
    };
    tree.walk(&mut |node, _| match node {
        Node::Invoke(invoke) => check(&mut properties(invoke), invoke.head[0].span.start),
        Node::Group(group) => {
            check(
                &mut group.prefixes.iter().map(|p| &p.property).chain(
                    group.parts.iter().filter_map(|part| match part {
                        GroupPart::Property(p) => Some(p.as_ref()),
                        _ => None,
                    }),
                ),
                group.header.start,
            )
        }
        Node::Binding(_) | Node::Match(_) | Node::Handler(_) => {}
    });
}

/// `RCL7014`: an invocation names a deprecated operation, or binds a
/// deprecated argument.
pub(crate) fn deprecated(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    tree.walk(&mut |node, _| {
        let Node::Invoke(invoke) = node else { return };
        let Some(op) = tree.contracted(invoke) else {
            return;
        };
        let start = invoke.head[0].span.start;
        if op.deprecated {
            out.push(tree.finding(
                Code::Deprecated,
                start,
                format!("the operation {} is deprecated", op.name),
                Some(start),
                None,
            ));
        }
        for (path, expr) in arguments(invoke, op.primary.as_deref()) {
            if op.arg(bare(&path)).is_some_and(|arg| arg.deprecated) {
                out.push(tree.finding(
                    Code::Deprecated,
                    expr.span().start,
                    format!("the argument {} of {} is deprecated", bare(&path), op.name),
                    Some(start),
                    Some(&path),
                ));
            }
        }
    });
}

/// `RCL7020`: a template file of JSON or YAML inserts a string without `json`
/// or `yaml`.
pub(crate) fn unencoded_insertion(tree: &Tree<'_>, out: &mut Vec<Finding>) {
    let Some(notes) = tree.notes else { return };
    for decl in &tree.file.declarations {
        let Decl::Template(template) = decl else {
            continue;
        };
        let ArgValue::Expr(Expr::Str(path)) = &template.body.value else {
            continue;
        };
        let language = match path.literal() {
            _ if template.body.key.name != "source" => continue,
            Some(path) if path.ends_with(".json.rclt") => "JSON",
            Some(path) if path.ends_with(".yaml.rclt") || path.ends_with(".yml.rclt") => "YAML",
            _ => continue,
        };
        let at = template.body.value.span().start;
        let Some(plain) = notes.plain.get(&at) else {
            continue;
        };
        let (inserts, are, them) = match plain.count {
            1 => ("inserts a string".to_owned(), "it is", "it"),
            n => (format!("inserts {n} strings"), "they are", "them"),
        };
        out.push(tree.finding(
            Code::UnencodedInsertion,
            at,
            format!(
                "the template {} {inserts} into {language} as {are}, first at {}:{}: a quote, a \
                 colon or # in {them} changes the document. Write $(json(...)) without quotes \
                 around it, or build the data and write it with json or yaml",
                template.name.name, plain.first.file, plain.first.line
            ),
            Some(template.header.start),
            None,
        ));
    }
}
