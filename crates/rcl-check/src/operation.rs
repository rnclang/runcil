//! The operations that a file declares (language.md, section 13.17). Each
//! one is a module of the plan whose file is its block. It shares the types,
//! the templates, the resources and the imports of its file and sees none of
//! the other names.
//!
//! An operation is checked after the types and the templates of its file and
//! before the scenario. One operation can invoke another one and name its
//! types, so the check of an operation asks for the operations that it needs.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use rcl_diag::{Code, Diagnostic};
use rcl_plan::{ModuleId, RecordType};
use rcl_syntax::ast::{self, Decl, ParamEntry};

use crate::module::{Interface, Origin};
use crate::profile::Uses;
use crate::{Checker, Notes, PREDECLARED, order::order, session};

/// The operations of a file, shared by the checks of its parts.
#[derive(Clone, Default)]
pub(crate) struct Operations<'a>(Rc<RefCell<Table<'a>>>);

#[derive(Default)]
struct Table<'a> {
    /// The operations in the order of the source, without those whose names
    /// are taken.
    rows: Vec<Row<'a>>,
    /// The indexes of the rows by their names.
    names: HashMap<String, usize>,
    /// Whether the types and the templates of the file are checked, so that
    /// an operation can be checked.
    ready: bool,
    /// The operations whose checks are not finished, the innermost last.
    open: Vec<usize>,
    /// The identifier in the plan of the next module.
    next: ModuleId,
    /// The checked modules in the order of their identifiers.
    modules: Vec<Checked<'a>>,
    diags: Vec<Diagnostic>,
    template_refs: HashMap<String, HashSet<String>>,
    handler_docs: HashMap<rcl_plan::Pos, String>,
    notes: Notes,
}

struct Row<'a> {
    source: &'a ast::Operation,
    state: State<'a>,
    /// The layouts of the records of the operation, which its types name.
    records: BTreeMap<String, RecordType>,
    origins: HashMap<String, Vec<Origin<'a>>>,
}

#[derive(Clone)]
enum State<'a> {
    /// The check did not reach the operation yet.
    Later,
    /// The operation has an error, so a use of it gives no second one.
    Failed,
    Checked(Rc<Interface<'a>>),
}

/// An operation as a module of the plan.
pub(crate) struct Checked<'a> {
    pub module: rcl_plan::Module,
    /// What it needs of the profiles of its invocations.
    pub uses: Uses<'a>,
    /// Its place among the operations of its file.
    pub declared: usize,
    /// What `doc` shows of its parameters.
    pub options: Vec<rcl_plan::CliOption>,
    pub literal_defaults: HashSet<rcl_plan::VarId>,
}

/// What a name of an operation gives a file that uses it.
pub(crate) enum Found<'a> {
    /// The operation is checked.
    Checked(Rc<Interface<'a>>),
    /// It has an error of its own, which needs no second diagnostic.
    Failed,
    /// A place that is checked before every operation names it: a record
    /// type or a template.
    Early,
}

impl<'a> Operations<'a> {
    /// Whether the file declares an operation `name`.
    pub(crate) fn contains(&self, name: &str) -> bool {
        self.0.borrow().names.contains_key(name)
    }

    /// Whether the file declares no operation.
    fn is_empty(&self) -> bool {
        self.0.borrow().rows.is_empty()
    }

    /// The operations without an error, for the files that import this one.
    pub(crate) fn exports(&self) -> HashMap<String, Option<Rc<Interface<'a>>>> {
        let table = self.0.borrow();
        table
            .names
            .iter()
            .map(|(name, &index)| {
                let interface = match &table.rows[index].state {
                    State::Checked(interface) => Some(Rc::clone(interface)),
                    State::Later | State::Failed => None,
                };
                (name.clone(), interface)
            })
            .collect()
    }
}

impl<'a> Checker<'a> {
    /// Declares the operations of `file`. A name that the file gives before
    /// is `RCL2006`; a parameter or a value that comes later finds the name
    /// taken (language.md, section 28.8).
    pub(crate) fn declare_operations(&mut self, file: &'a ast::File) {
        let mut taken: HashSet<&str> = session::RESERVED.into_iter().chain(PREDECLARED).collect();
        let mut table = Table {
            next: self.next_module,
            ..Table::default()
        };
        for decl in &file.declarations {
            match decl {
                Decl::Import(import) => {
                    taken.insert(&import.alias.name);
                }
                Decl::Params(params) => {
                    taken.extend(params.entries.iter().filter_map(|entry| match entry {
                        ParamEntry::Named(param) => Some(param.name.name.as_str()),
                        ParamEntry::Embed(..) => None,
                    }));
                }
                Decl::Secret(secret) => {
                    taken.insert(&secret.name.name);
                }
                Decl::Session(session) => {
                    taken.insert(&session.name.name);
                }
                Decl::Sessions(_, sessions) => {
                    taken.extend(sessions.iter().map(|s| s.name.name.as_str()));
                }
                Decl::Operation(operation) => {
                    let name = &operation.name;
                    let mut state = State::Later;
                    if !taken.insert(&name.name) {
                        self.error(
                            Code::DuplicateDeclaration,
                            name.span,
                            format!("the name {} is already declared", name.name),
                        );
                        // Another declaration has the name, or the name is
                        // one of the language: then a use of the operation
                        // needs no second error.
                        if !PREDECLARED.contains(&name.name.as_str())
                            || table.names.contains_key(&name.name)
                        {
                            continue;
                        }
                        state = State::Failed;
                    }
                    table.names.insert(name.name.clone(), table.rows.len());
                    table.rows.push(Row {
                        source: operation,
                        state,
                        records: BTreeMap::new(),
                        origins: HashMap::new(),
                    });
                }
                _ => {}
            }
        }
        self.operations = Operations(Rc::new(RefCell::new(table)));
    }

    /// Checks every operation of the file, those that another one invokes
    /// first. The types and the templates of the file are checked.
    pub(crate) fn check_operations(&mut self, file: &'a ast::File) {
        if self.operations.is_empty() {
            return;
        }
        self.outer = outer_names(file, &self.catalog.hidden);
        let schedule = {
            self.operations.0.borrow_mut().ready = true;
            let table = self.operations.0.borrow();
            let reads: Vec<Vec<usize>> = table
                .rows
                .iter()
                .map(|row| self.invoked_operations(&table.names, &row.source.body))
                .collect();
            order(&reads)
        };
        for &first in &schedule.cycles {
            self.cyclic_operation(first, |index| {
                schedule.component[index] == schedule.component[first]
            });
        }
        let count = schedule.component.len();
        let rest = (0..count).filter(|index| !schedule.ready.contains(index));
        let all: Vec<usize> = schedule.ready.iter().copied().chain(rest).collect();
        for index in all {
            self.operation_at(index);
        }
        let mut table = self.operations.0.borrow_mut();
        for row in &table.rows {
            self.records
                .extend(row.records.iter().map(|(n, r)| (n.clone(), r.clone())));
            self.record_origins
                .extend(row.origins.iter().map(|(n, o)| (n.clone(), o.clone())));
        }
        self.diags.append(&mut table.diags);
        for (alias, names) in table.template_refs.drain() {
            self.template_refs.entry(alias).or_default().extend(names);
        }
        self.notes.exposed.append(&mut table.notes.exposed);
        self.notes.single.append(&mut table.notes.single);
        self.handler_docs.extend(table.handler_docs.drain());
        self.next_module = table.next;
    }

    /// The modules of the operations of the file, in the order of their
    /// identifiers.
    pub(crate) fn take_operations(&mut self) -> Vec<Checked<'a>> {
        std::mem::take(&mut self.operations.0.borrow_mut().modules)
    }

    /// What the name of an operation of this file gives. Its layouts come
    /// with it, because its types can name them.
    pub(crate) fn declared_operation(&mut self, name: &str) -> Option<Found<'a>> {
        let (index, ready) = {
            let table = self.operations.0.borrow();
            (*table.names.get(name)?, table.ready)
        };
        if self.isolated || !ready {
            return Some(Found::Early);
        }
        self.operation_at(index);
        let operations = self.operations.clone();
        let table = operations.0.borrow();
        let row = &table.rows[index];
        let State::Checked(interface) = &row.state else {
            self.silenced = true;
            return Some(Found::Failed);
        };
        for (name, record) in &row.records {
            if !self.records.contains_key(name) {
                self.records.insert(name.clone(), record.clone());
            }
        }
        for (name, origins) in &row.origins {
            if !self.record_origins.contains_key(name) {
                self.record_origins.insert(name.clone(), origins.clone());
            }
        }
        Some(Found::Checked(Rc::clone(interface)))
    }

    /// The operations that the steps of `body` invoke, also through a
    /// session.
    fn invoked_operations(&self, names: &HashMap<String, usize>, body: &ast::File) -> Vec<usize> {
        crate::prelude::invocation_heads(body)
            .into_iter()
            .filter_map(|head| match head {
                [first, ..] if names.contains_key(&first.name) => names.get(&first.name),
                [first, second, ..] if !self.alias(&first.name) => names.get(&second.name),
                _ => None,
            })
            .copied()
            .collect()
    }

    /// Reports the cycle that `first` starts, and gives its members up.
    fn cyclic_operation(&self, first: usize, member: impl Fn(usize) -> bool) {
        let mut table = self.operations.0.borrow_mut();
        let name = &table.rows[first].source.name;
        let position = self.parsed.source.position(name.span.start);
        let message = format!("the operation {} depends on itself", name.name);
        table
            .diags
            .push(Diagnostic::new(Code::DependencyCycle, position, message));
        for (index, row) in table.rows.iter_mut().enumerate() {
            if member(index) {
                row.state = State::Failed;
            }
        }
    }

    /// Checks the operation at `index`, unless that happened before.
    fn operation_at(&self, index: usize) {
        let source = {
            let table = self.operations.0.borrow();
            let row = &table.rows[index];
            if !matches!(row.state, State::Later) {
                return;
            }
            if let Some(start) = table.open.iter().position(|&open| open == index) {
                // Only a name of a type comes here: the invocations are in
                // order.
                let cycle = table.open[start..].to_vec();
                drop(table);
                let first = cycle.iter().copied().min().unwrap_or(index);
                self.cyclic_operation(first, |index| cycle.contains(&index));
                return;
            }
            row.source
        };
        self.operations.0.borrow_mut().open.push(index);
        let mut checker = self.for_operation(&source.name.name);
        let silenced = checker.silenced;
        let sources = checker.parameter_sources(&source.body);
        let mut scenario = checker.scenario(&source.body, &sources);
        // The tags of the file hold for its operations too (language.md,
        // section 40.8).
        scenario.tags = checker.plan_tags(&self.parsed.file.annotations);

        let id = self.operations.0.borrow().next;
        let mut interface = checker.interface(&source.body, &sources, &scenario, Some(id));
        if let Some((contract, _)) = &mut interface.scenario {
            contract.name = format!("operation {}", source.name.name);
        }
        let mut table = self.operations.0.borrow_mut();
        table.open.pop();
        let failed = !checker.diags.is_empty() || (checker.silenced && !silenced);
        table.diags.append(&mut checker.diags);
        for (alias, names) in checker.template_refs.drain() {
            table.template_refs.entry(alias).or_default().extend(names);
        }
        table.notes.exposed.append(&mut checker.notes.exposed);
        table.notes.single.append(&mut checker.notes.single);
        table.handler_docs.extend(checker.handler_docs.drain());
        let (options, literal_defaults) = checker.options(&sources);
        let row = &mut table.rows[index];
        row.records = std::mem::take(&mut checker.records);
        row.origins = std::mem::take(&mut checker.record_origins);
        if failed || !matches!(row.state, State::Later) {
            row.state = State::Failed;
            return;
        }
        row.state = State::Checked(Rc::new(interface));
        table.next += 1;
        table.modules.push(Checked {
            module: rcl_plan::Module {
                id,
                variables: std::mem::take(&mut checker.vars),
                scenario,
            },
            uses: std::mem::take(&mut checker.uses),
            declared: index,
            options,
            literal_defaults,
        });
    }

    /// A checker for the block of the operation `name`. It has what a file
    /// shares with its operations, and no name of the scenario.
    fn for_operation(&self, name: &'a str) -> Checker<'a> {
        let mut checker = Self::new(self.parsed, self.contracts, self.profiles, self.folding);
        checker.operation = Some(name);
        checker.entry = false;
        checker.module = self.module;
        checker.budget = Rc::clone(&self.budget);
        checker.std = self.std;
        checker.prelude_body = self.prelude_body;
        checker.prelude.clone_from(&self.prelude);
        checker.prelude_aliases.clone_from(&self.prelude_aliases);
        checker.packages.clone_from(&self.packages);
        checker.imports.clone_from(&self.imports);
        checker.operations = self.operations.clone();
        checker.catalog = Rc::clone(&self.catalog);
        checker.record_names.clone_from(&self.record_names);
        checker.record_origins.clone_from(&self.record_origins);
        checker.records.clone_from(&self.records);
        checker.generics.clone_from(&self.generics);
        checker.failed_instances.clone_from(&self.failed_instances);
        checker.failed_records.clone_from(&self.failed_records);
        checker.outer.clone_from(&self.outer);
        // An error in a declaration of the file explains a name without a
        // type.
        checker.silenced = self.silenced || !self.diags.is_empty();
        checker
    }
}

/// The names of the scenario of a file, which its operations do not see.
/// `hidden` has the parameters, the values and the results.
fn outer_names(file: &ast::File, hidden: &HashSet<String>) -> HashSet<String> {
    let mut names = hidden.clone();
    for decl in &file.declarations {
        match decl {
            Decl::Secret(secret) => {
                names.insert(secret.name.name.clone());
            }
            Decl::Session(session) => {
                names.insert(session.name.name.clone());
            }
            Decl::Sessions(_, sessions) => {
                names.extend(sessions.iter().map(|s| s.name.name.clone()));
            }
            _ => {}
        }
    }
    names
}

/// The operations of a file in the forms that a plan and `doc` take.
pub(crate) struct Split<'a> {
    pub modules: Vec<rcl_plan::Module>,
    /// At the identifiers of the modules, after the first of them.
    pub uses: Vec<Uses<'a>>,
    /// In the order of the source.
    pub declared: Vec<crate::DeclaredOperation>,
}

pub(crate) fn split(operations: Vec<Checked<'_>>) -> Split<'_> {
    let mut split = Split {
        modules: Vec::new(),
        uses: Vec::new(),
        declared: Vec::new(),
    };
    for operation in operations {
        split.declared.push(crate::DeclaredOperation {
            module: operation.module.id,
            index: operation.declared,
            parameters: operation.options,
            literal_defaults: operation.literal_defaults,
        });
        split.modules.push(operation.module);
        split.uses.push(operation.uses);
    }
    split.declared.sort_by_key(|operation| operation.index);
    split
}
