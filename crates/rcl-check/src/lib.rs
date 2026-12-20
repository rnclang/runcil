//! Checks a scenario against contracts and a profile, and produces the plan.
//!
//! This part checks declared names, scalar and collection parameters,
//! the options of the entry scenario, operators,
//! insertions, the binding of an invocation against the contract of its
//! operation, command lines, results with `as`, and `output`. A caption
//! becomes the description of its invocation.
//!
//! Contracts and the profile of the target are inputs. The checker knows no
//! operation and no target by its name (constraint B8 of
//! `design/backends.md` in rnclang/rnclang). It knows the parts of the
//! language: the common fields of a result (`operations.md`, section 1.1)
//! and the predeclared names `args`, `params` and `result`.
//!
//! Diagnostics are ordered by position and then by code. An expression with
//! an error has no type and causes no second diagnostic.

mod command;
mod consts;
mod expr;
mod invoke;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use rcl_contract::{Contract, Profile};
use rcl_diag::{Code, Diagnostic, Source, Span};
use rcl_plan::{
    CliOption, Entry, Level, Param, Plan, Pos, Presence, RecordType, Scenario, Step, Type, Values,
    VarId, VarKind, Variable,
};
use rcl_syntax::Parsed;
use rcl_syntax::ast::{self, Item};

/// Checks a parsed file against `contracts` and `profile`.
///
/// # Errors
///
/// The diagnostics of the parser if it reported any; otherwise every
/// diagnostic of the check, in the order of their positions and codes.
pub fn check(
    parsed: &Parsed,
    contracts: &[Contract],
    profile: &Profile,
) -> Result<Plan, Vec<Diagnostic>> {
    if !parsed.diagnostics.is_empty() {
        return Err(parsed.diagnostics.clone());
    }
    let mut checker = Checker::new(parsed, contracts, profile);
    for decl in &parsed.file.declarations {
        if let Some(header) = decl.header() {
            checker.error(
                Code::NotSupported,
                header,
                "checking this declaration needs the project loader",
            );
        }
    }
    let scenario = checker.scenario(&parsed.file);
    let mut diags = std::mem::take(&mut checker.diags);
    if !diags.is_empty() {
        rcl_diag::sort(&mut diags);
        return Err(diags);
    }
    Ok(checker.plan(scenario, parsed))
}

/// A name that the scenario declares.
#[derive(Debug, Clone, Copy)]
struct Decl {
    var: VarId,
    kind: VarKind,
    /// The index of the item that declares it; 0 for a parameter.
    item: usize,
    /// Whether the operation that publishes a result has a guard.
    guarded: bool,
}

/// Where an expression stands. Visibility and presence depend on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The default of a parameter.
    Default,
    /// An item of the sequence, by its index: a `values` block, or the
    /// guard, the description and the arguments of an invocation.
    Item(usize),
    /// The output of the invocation at an index.
    Output(usize),
    /// The output of the scenario, after every item.
    End,
}

/// The binding `result` while the output of an invocation is checked.
#[derive(Debug, Clone)]
struct Binding {
    ty: Type,
    at: Pos,
    var: Option<VarId>,
}

struct Checker<'a> {
    source: &'a Source,
    file: Arc<str>,
    contracts: &'a [Contract],
    profile: &'a Profile,
    diags: Vec<Diagnostic>,
    vars: Vec<Variable>,
    /// The type of each variable, or `None` while it is unknown or after an
    /// error in its declaration.
    var_types: Vec<Option<Type>>,
    records: BTreeMap<String, RecordType>,
    names: HashMap<String, Decl>,
    /// The parameters in the order of their declarations.
    params: Vec<VarId>,
    /// Which parameters have a default.
    defaults: Vec<bool>,
    /// The predeclared records, once an expression reads them as a whole.
    args_var: Option<VarId>,
    params_var: Option<VarId>,
    binding: Option<Binding>,
}

/// The names that every scenario predeclares (language.md, section 28.8).
const PREDECLARED: [&str; 3] = ["args", "params", "result"];

impl<'a> Checker<'a> {
    fn new(parsed: &'a Parsed, contracts: &'a [Contract], profile: &'a Profile) -> Checker<'a> {
        Checker {
            source: &parsed.source,
            file: parsed.source.name().into(),
            contracts,
            profile,
            diags: Vec::new(),
            vars: Vec::new(),
            var_types: Vec::new(),
            records: BTreeMap::new(),
            names: HashMap::new(),
            params: Vec::new(),
            defaults: Vec::new(),
            args_var: None,
            params_var: None,
            binding: None,
        }
    }

    fn pos(&self, span: Span) -> Pos {
        Pos::from(&self.source.position(span.start))
    }

    fn error(&mut self, code: Code, span: Span, message: impl Into<String>) {
        let position = self.source.position(span.start);
        self.diags.push(Diagnostic::new(code, position, message));
    }

    fn new_var(&mut self, name: &str, kind: VarKind, ty: Option<Type>, at: Pos) -> VarId {
        let id = VarId::try_from(self.vars.len()).expect("fewer than 2^32 variables");
        self.vars.push(Variable {
            id,
            name: name.to_owned(),
            kind,
            ty: ty.clone().unwrap_or(Type::String),
            presence: Presence::Present,
            level: Level::Public,
            at,
        });
        self.var_types.push(ty);
        id
    }

    fn set_type(&mut self, var: VarId, ty: Type) {
        self.vars[var as usize].ty = ty.clone();
        self.var_types[var as usize] = Some(ty);
    }

    /// Declares a name of the scenario, or reports `RCL2006`.
    fn declare(
        &mut self,
        id: &ast::Ident,
        kind: VarKind,
        item: usize,
        guarded: bool,
    ) -> Option<VarId> {
        if PREDECLARED.contains(&id.name.as_str()) || self.names.contains_key(&id.name) {
            self.error(
                Code::DuplicateDeclaration,
                id.span,
                format!("the name {} is already declared", id.name),
            );
            return None;
        }
        let var = self.new_var(&id.name, kind, None, self.pos(id.span));
        self.names.insert(
            id.name.clone(),
            Decl {
                var,
                kind,
                item,
                guarded,
            },
        );
        Some(var)
    }

    fn scenario(&mut self, file: &ast::File) -> Scenario {
        // Every name is declared first, so that a use before the
        // declaration is RCL2009 and not RCL2001.
        let mut param_vars = Vec::new();
        let mut options = HashSet::new();
        for param in file.params() {
            let var = self.declare(&param.name, VarKind::Param, 0, false);
            if let Some(var) = var {
                let name = &param.name.name;
                let option = option_name(name);
                if name.starts_with('_') || name.ends_with('_') || name.contains("__") {
                    self.error(
                        Code::OptionCollision,
                        param.name.span,
                        format!("{name} needs a single underscore between words to form an option"),
                    );
                } else if PROGRAM_OPTIONS.contains(&option.as_str())
                    || !options.insert(option.clone())
                {
                    self.error(
                        Code::OptionCollision,
                        param.name.span,
                        format!("the option --{option} is already in use"),
                    );
                }
                self.params.push(var);
                self.defaults.push(param.default.is_some());
            }
            param_vars.push(var);
        }
        let mut item_vars: Vec<Vec<Option<VarId>>> = Vec::new();
        for (i, item) in file.items.iter().enumerate() {
            let vars = match item {
                Item::Values(values) => values
                    .bindings
                    .iter()
                    .map(|b| self.declare(&b.name, VarKind::Value, i, false))
                    .collect(),
                Item::Invoke(inv) => {
                    let guarded = inv
                        .props
                        .iter()
                        .any(|p| matches!(p, ast::Property::When { .. }));
                    let alias = inv.alias.as_ref();
                    vec![alias.and_then(|a| self.declare(a, VarKind::Result, i, guarded))]
                }
            };
            item_vars.push(vars);
        }

        let mut params = Vec::new();
        for (param, var) in file.params().zip(param_vars) {
            let ty = self.type_name(&param.ty);
            if let (Some(var), Some(ty)) = (var, &ty) {
                self.set_type(var, ty.clone());
            }
            let default = param
                .default
                .as_ref()
                .and_then(|d| self.value(d, Place::Default, ty.as_ref()));
            if let Some(default) = &default {
                self.constant(default);
            }
            if let Some(var) = var {
                params.push(Param { var, default });
            }
        }

        let mut steps = Vec::new();
        for (i, (item, vars)) in file.items.iter().zip(item_vars).enumerate() {
            match item {
                Item::Values(values) => {
                    if let Some(step) = self.values(values, i, &vars) {
                        steps.push(Step::Values(step));
                    }
                }
                Item::Invoke(inv) => {
                    if let Some(op) = self.invoke(inv, i, vars[0]) {
                        steps.push(Step::Operation(Box::new(op)));
                    }
                }
            }
        }

        let output = file.output.as_ref().and_then(|out| {
            let ty = match &out.ty {
                Some(name) => Some(self.type_name(name)?),
                None => None,
            };
            let value = self.value(&out.value, Place::End, ty.as_ref())?;
            self.constant(&value);
            Some(value)
        });
        Scenario {
            file: self.file.clone(),
            params,
            steps,
            output,
        }
    }

    /// Resolve a source type and report the first excess type argument at its source.
    fn type_name(&mut self, id: &ast::TypeRef) -> Option<Type> {
        let expected = usize::from(matches!(id.name.as_str(), "list" | "map"));
        if let Some(arg) = id.args.get(expected) {
            self.error(
                Code::InvalidTypeArguments,
                arg.span,
                format!("too many type arguments for {}", id.name),
            );
            return None;
        }
        let ty = match id.name.as_str() {
            "string" => Type::String,
            "int" => Type::Int,
            "bool" => Type::Bool,
            "duration" => Type::Duration,
            "list" | "map" => {
                let Some(arg) = id.args.first() else {
                    self.error(
                        Code::InvalidTypeArguments,
                        id.name_span,
                        format!("the type {} needs a type argument", id.name),
                    );
                    return None;
                };
                let element = self.type_name(arg)?;
                if id.name == "list" {
                    Type::list(element)
                } else {
                    Type::map(element)
                }
            }
            name => {
                self.error(
                    Code::UnknownType,
                    id.name_span,
                    format!("no type has the name {name}"),
                );
                return None;
            }
        };
        Some(if id.nullable { Type::nullable(ty) } else { ty })
    }

    /// A `values` block: its entries in the order of their dependencies.
    fn values(
        &mut self,
        block: &ast::Values,
        item: usize,
        vars: &[Option<VarId>],
    ) -> Option<Values> {
        let n = block.bindings.len();
        // The entries of the block that each entry reads.
        let mut reads: Vec<Vec<usize>> = Vec::with_capacity(n);
        for binding in &block.bindings {
            let mut names = Vec::new();
            expr::names(&binding.value, &mut names);
            let mut deps: Vec<usize> = names
                .iter()
                .filter_map(|name| {
                    block
                        .bindings
                        .iter()
                        .position(|b| b.name.name == *name)
                        .filter(|&j| vars[j].is_some())
                })
                .collect();
            deps.sort_unstable();
            deps.dedup();
            reads.push(deps);
        }

        // An entry that reaches itself is part of a cycle. The first entry
        // of each cycle in the source is reported.
        let reaches = |from: usize, to: usize| {
            let mut seen = vec![false; n];
            let mut todo = reads[from].clone();
            while let Some(j) = todo.pop() {
                if j == to {
                    return true;
                }
                if !std::mem::replace(&mut seen[j], true) {
                    todo.extend(&reads[j]);
                }
            }
            false
        };
        let cyclic: Vec<bool> = (0..n).map(|i| reaches(i, i)).collect();
        let mut reported = vec![false; n];
        for i in 0..n {
            if cyclic[i] && !reported[i] {
                let binding = &block.bindings[i];
                self.error(
                    Code::DependencyCycle,
                    binding.name.span,
                    format!("the value {} depends on itself", binding.name.name),
                );
                for j in i..n {
                    if cyclic[j] && reaches(i, j) && reaches(j, i) {
                        reported[j] = true;
                    }
                }
            }
        }

        // The order of evaluation: the first entry in the source whose
        // entries are all done comes next.
        let mut done = vec![false; n];
        let mut entries = Vec::new();
        let mut failed = false;
        while let Some(i) = (0..n)
            .find(|&i| !done[i] && !cyclic[i] && reads[i].iter().all(|&j| done[j] || cyclic[j]))
        {
            done[i] = true;
            let binding = &block.bindings[i];
            match (vars[i], self.value(&binding.value, Place::Item(item), None)) {
                (Some(var), Some(value)) => {
                    self.constant(&value);
                    self.set_type(var, value.ty.clone());
                    entries.push(Entry { var, value });
                }
                _ => failed = true,
            }
        }
        if failed || done.iter().any(|d| !d) {
            return None;
        }
        Some(Values {
            at: self.pos(block.span),
            entries,
        })
    }

    /// The plan, after a check without a diagnostic.
    fn plan(self, scenario: Scenario, parsed: &Parsed) -> Plan {
        let command_line = self
            .params
            .iter()
            .zip(parsed.file.params())
            .map(|(&param, source)| {
                let var = &self.vars[param as usize];
                CliOption {
                    param,
                    option: option_name(&var.name),
                    primary: source.primary.is_some(),
                    doc: doc_comment(parsed, &var.at),
                    default_text: source.default.as_ref().map(|expr| {
                        let span = expr.span();
                        self.source.text()[span.start as usize..span.end as usize].to_owned()
                    }),
                }
            })
            .collect();
        Plan {
            version: rcl_plan::VERSION,
            files: vec![self.file.clone()],
            resources: Vec::new(),
            types: self.records.into_values().collect(),
            variables: self.vars,
            scenario,
            command_line,
        }
    }
}

/// All options of a built program, including the ones reserved for later
/// parts of the language (tool.md, "Options of a program").
const PROGRAM_OPTIONS: &[&str] = &[
    "help",
    "version",
    "args-file",
    "events",
    "verbose",
    "secret-env",
    "secret-file",
    "secret-fd",
    "dry-run",
    "exit-code",
    "inventory",
    "limit",
    "forks",
    "max-failures",
    "run-handlers",
    "history",
    "no-history",
];

/// The option of a parameter: its name in lower case with hyphens. A
/// hyphen goes before every upper-case letter that follows a lower-case
/// letter or a digit, and an underscore becomes a hyphen
/// (design/spec-review.md of rnclang/rnclang, the command line of a
/// scenario).
fn option_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut prev: Option<char> = None;
    for c in name.chars() {
        if c.is_ascii_uppercase()
            && prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
        {
            out.push('-');
        }
        out.push(if c == '_' {
            '-'
        } else {
            c.to_ascii_lowercase()
        });
        prev = Some(c);
    }
    out
}

/// The documentation comment of the declaration that starts at `at`: the
/// `##` lines directly before it (language.md, section 3.4).
fn doc_comment(parsed: &Parsed, at: &Pos) -> Option<String> {
    let source = &parsed.source;
    let mut lines = Vec::new();
    let mut line = at.line;
    for comment in parsed.comments.iter().rev() {
        let start = source.position(comment.span.start);
        if start.line >= at.line {
            continue;
        }
        if !comment.doc || !comment.own_line || start.line + 1 != line {
            break;
        }
        let text = &source.text()[comment.span.start as usize..comment.span.end as usize];
        let text = text.trim_start_matches('#');
        lines.push(text.strip_prefix(' ').unwrap_or(text).trim_end().to_owned());
        line = start.line;
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    Some(lines.join("\n"))
}
