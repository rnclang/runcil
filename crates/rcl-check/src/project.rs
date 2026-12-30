//! Checking a graph of parsed files. The loader owns file identity and
//! reading. Here each edge is the index of the file that an import names.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use rcl_contract::manifest::Operation;
use rcl_contract::{Contract, Profile, Profiles};
use rcl_diag::{Code, Diagnostic, Span};
use rcl_syntax::{
    Parsed,
    ast::{Decl, Import},
};

use crate::{
    Checked, Checker, Embeds,
    module::{Interface, PackageExports, Packages, has_scenario},
    order::order,
    profile::{self, Uses},
    template::Exports,
};
use rcl_plan::ModuleId;

/// A module with its local imports resolved by the project loader.
pub struct Module {
    /// The module's syntax tree, with a project-relative source name.
    pub parsed: Parsed,
    /// The index of the target of each import in source order.
    pub imports: Vec<usize>,
    /// The files that its value annotations name.
    pub embeds: Embeds,
    /// The same files, for the plan.
    pub resources: Vec<rcl_plan::Resource>,
    /// External template bodies, keyed by their declaration names.
    pub external: HashMap<String, rcl_syntax::TemplateFile>,
    /// The packages that the module imports, in source order.
    pub packages: Vec<Package>,
    /// Whether the module is a file of `std/` that is compiled into the tool.
    /// Its name does not tell: a project can have a directory `std` too.
    pub standard: bool,
}

/// A package that a module imports, such as `import "std/apt"`
/// (std.md). Its operations stand behind the alias of the import.
pub struct Package {
    /// Position of the package path in the importing module.
    pub at: Span,
    /// Optional module exporting record types and templates.
    pub types: Option<usize>,
    /// The alias of the import.
    pub alias: String,
    /// The public strings defined in the package manifest.
    pub constants: BTreeMap<String, String>,
    /// The operations of the manifest, each with the index of its module
    /// when the importing module can invoke it. The loader loads only those.
    pub operations: Vec<(Operation, Option<usize>)>,
}

/// The keys `manages` of the packages of a file that name no parameter of
/// their module: the path of the import, and what is wrong.
fn unknown_keys(parsed: &Parsed, packages: &Packages<'_>) -> Vec<(Span, String)> {
    let mut problems = Vec::new();
    for decl in &parsed.file.declarations {
        let Decl::Import(import) = decl else { continue };
        for (name, operation) in packages
            .get(&import.alias.name)
            .into_iter()
            .flat_map(|p| &p.operations)
        {
            let Some(operation) = operation else { continue };
            let Some((contract, _)) = &operation.interface.scenario else {
                continue;
            };
            let keys = operation.manages.iter().flat_map(|m| &m.key);
            for key in keys.filter(|key| contract.arg(key).is_none()) {
                problems.push((
                    import.path.span,
                    format!("the manifest of the package is not valid: {name}: manages names {key:?}, which is no parameter"),
                ));
            }
        }
    }
    problems.sort_by(|a, b| a.1.cmp(&b.1));
    problems
}

/// The path of the prelude. An import of it gives the names of the prelude
/// an alias (language.md, section 28.8).
const PRELUDE: &str = "std/prelude";

/// Whether an import names the prelude, which is no package.
pub(crate) fn is_prelude(import: &Import) -> bool {
    import.path.literal().is_some_and(|path| path == PRELUDE)
}

/// Whether an import names a package or the prelude, rather than a relative module.
pub fn is_package(import: &Import) -> bool {
    import
        .path
        .literal()
        .is_some_and(|path| !path.starts_with("./") && !path.starts_with("../"))
}

impl Package {
    fn dependencies(&self) -> impl Iterator<Item = usize> + '_ {
        self.types
            .into_iter()
            .chain(self.operations.iter().filter_map(|(_, index)| *index))
    }
}

impl Module {
    fn declarations(&self) -> impl Iterator<Item = &Import> {
        self.parsed
            .file
            .declarations
            .iter()
            .filter_map(|decl| match decl {
                Decl::Import(import) if !is_package(import) => Some(import),
                _ => None,
            })
    }

    fn problem(&self, code: Code, offset: u32, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new(code, self.parsed.source.position(offset), message)
    }
}

/// Check the reachable modules of a project, starting with the entry at
/// index zero. Only its scenario and tests are selected. All files
/// contribute their templates, each under its own name.
///
/// # Errors
///
/// Return syntax errors first. Otherwise, report cycles at every member
/// import and errors of the check at the positions of their own files.
pub fn check_project(
    modules: &[Module],
    contracts: &[Contract],
    profile: &Profile,
) -> Result<Checked, Vec<Diagnostic>> {
    check_project_with(modules, contracts, &Profiles::single(profile.clone()))
}

/// [`check_project`] with the profile of the program and those of the
/// sessions (sessions.md, section 1.3).
///
/// # Errors
///
/// As for [`check_project`].
pub fn check_project_with(
    modules: &[Module],
    contracts: &[Contract],
    profiles: &Profiles,
) -> Result<Checked, Vec<Diagnostic>> {
    let Some(entry) = modules.first() else {
        return Err(vec![Diagnostic::new(
            Code::ModuleNotFound,
            rcl_diag::Source::new("main.rcl", "").position(0),
            "the project has no entry module",
        )]);
    };
    // The modules of the prelude that the project can invoke follow its
    // own modules.
    let prelude = crate::prelude::load(modules.iter(), modules.len(), contracts);
    let own = modules.len();
    let modules: Vec<&Module> = modules.iter().chain(&prelude.modules).collect();
    let mut diags: Vec<_> = modules
        .iter()
        .flat_map(|m| {
            m.parsed.diagnostics.iter().cloned().chain(
                m.external
                    .values()
                    .flat_map(|f| f.diagnostics.iter().cloned()),
            )
        })
        .collect();
    if !diags.is_empty() {
        rcl_diag::sort(&mut diags);
        return Err(diags);
    }
    for m in &modules {
        if m.imports.len() != m.declarations().count()
            || m.imports.iter().any(|&i| i >= modules.len())
            || m.packages
                .iter()
                .flat_map(Package::dependencies)
                .any(|i| i >= modules.len())
        {
            return Err(vec![m.problem(
                Code::ModuleNotFound,
                0,
                "an import has no resolved module",
            )]);
        }
    }

    // A module that invokes an operation of the prelude is checked after
    // the module of that operation.
    let reads: Vec<_> = modules
        .iter()
        .zip(&prelude.invoked)
        .map(|(m, invoked)| {
            let mut reads = m.imports.clone();
            reads.extend(invoked.iter().map(|name| prelude.index[name]));
            reads.extend(m.packages.iter().flat_map(Package::dependencies));
            reads
        })
        .collect();
    let schedule = order(&reads);
    let mut aliases = Vec::new();
    for (index, module) in modules.iter().enumerate() {
        let mut names = HashMap::new();
        for (import, &target) in module.declarations().zip(&module.imports) {
            if schedule.component[index] == schedule.component[target] {
                diags.push(module.problem(
                    Code::DependencyCycle,
                    import.path.span.start,
                    "the import is part of a cycle",
                ));
            }
            names.insert(import.alias.name.clone(), target);
        }
        for package in &module.packages {
            if package
                .dependencies()
                .any(|target| schedule.component[index] == schedule.component[target])
            {
                diags.push(module.problem(
                    Code::DependencyCycle,
                    package.at.start,
                    "the package import is part of a cycle",
                ));
            }
            if let Some(target) = package.types {
                names.insert(package.alias.clone(), target);
            }
        }
        // An alias belongs to the value name space. What a file declares
        // comes before the names of the prelude, so only the names of the
        // language are taken (language.md, sections 13.10 and 25.12).
        let mut seen: HashSet<&str> = crate::session::RESERVED
            .into_iter()
            .chain(crate::PREDECLARED)
            .collect();
        for decl in &module.parsed.file.declarations {
            if let Decl::Import(import) = decl
                && !seen.insert(import.alias.name.as_str())
            {
                diags.push(module.problem(
                    Code::DuplicateDeclaration,
                    import.alias.span.start,
                    format!("the alias {} is already declared", import.alias.name),
                ));
            }
        }
        aliases.push(names);
    }
    if !diags.is_empty() {
        rcl_diag::sort(&mut diags);
        return Err(diags);
    }

    // Dependencies precede their callers. Only local templates are
    // exported. Sharing a signature table keeps a diamond inexpensive.
    let mut exports: Vec<Exports> = vec![Rc::default(); modules.len()];
    let mut templates = Vec::new();
    // The layouts of the records of the modules checked so far. An
    // imported signature can name one, such as the inferred result of a
    // template of data. Imported templates can also build records, so
    // the plan gets them all.
    let mut layouts = BTreeMap::new();
    let mut selected = None;
    let folding = crate::Folding::from_env();
    let budget = Rc::new(rcl_fold::Budget::default());
    // What each module exports, and the declarations of every record type
    // so far, for the parameter blocks that embed one.
    let mut interfaces: Vec<Option<Rc<Interface>>> = vec![None; modules.len()];
    let mut origins = HashMap::new();
    let mut scenarios = Vec::new();
    let mut handler_docs = HashMap::new();
    // What each scenario needs of the profiles of its invocations.
    let mut uses = Vec::new();
    let mut entry_uses = Uses::default();
    for i in schedule.ready {
        let parsed = &modules[i].parsed;
        let mut checker = Checker::new(parsed, contracts, profiles, folding);
        checker.entry = i == 0;
        checker.budget = Rc::clone(&budget);
        checker.std = modules[i].standard;
        checker.prelude_body = i >= own;
        checker.prelude = prelude.invoked[i]
            .iter()
            .filter_map(|name| {
                let op = prelude.manifest.operation(name)?;
                let operation = crate::module::PreludeOperation {
                    interface: interfaces[prelude.index[name]].clone()?,
                    timeout: op.timeout.clone(),
                    once: op.once,
                    manages: op.manages.clone(),
                    prelude: true,
                };
                Some((name.clone(), operation))
            })
            .collect();
        checker.prelude_aliases = parsed
            .file
            .declarations
            .iter()
            .filter_map(|decl| match decl {
                Decl::Import(import) if is_prelude(import) => Some(import.alias.name.clone()),
                _ => None,
            })
            .collect();
        checker.packages = modules[i]
            .packages
            .iter()
            .map(|package| {
                let operations = package
                    .operations
                    .iter()
                    .map(|(op, index)| {
                        let operation =
                            index
                                .and_then(|at| interfaces[at].clone())
                                .map(|interface| crate::module::PreludeOperation {
                                    interface,
                                    timeout: op.timeout.clone(),
                                    once: op.once,
                                    manages: op.manages.clone(),
                                    prelude: false,
                                });
                        (op.name.clone(), operation)
                    })
                    .collect();
                let exports = PackageExports {
                    operations,
                    constants: package.constants.clone(),
                };
                (package.alias.clone(), exports)
            })
            .collect();
        for (at, message) in unknown_keys(parsed, &checker.packages) {
            checker.error(Code::PackageNotAvailable, at, message);
        }
        checker.next_module = ModuleId::try_from(scenarios.len()).expect("fewer than 2^32 modules");
        checker.records.clone_from(&layouts);
        checker.record_origins.clone_from(&origins);
        checker.imports = aliases[i]
            .iter()
            .filter_map(|(alias, &target)| Some((alias.clone(), interfaces[target].clone()?)))
            .collect();
        let imports = aliases[i]
            .iter()
            .map(|(alias, &target)| (alias.clone(), Rc::clone(&exports[target])))
            .collect();
        let (bindings, tests, parameters) =
            checker.declarations(parsed, imports, i, &modules[i].embeds, &modules[i].external);
        exports[i] = Rc::clone(&checker.catalog.local);
        templates.extend(bindings);
        let mut scenario = Some(checker.scenario(&parsed.file, &parameters));
        // The operations of a file come before its scenario, which can
        // invoke them.
        let operations = crate::operation::split(checker.take_operations());
        uses.extend(operations.uses);
        scenarios.extend(operations.modules);
        if i != 0
            && let Some(scenario) = scenario.take()
        {
            // A module that another one invokes is a scenario of the plan
            // (language.md, section 13.3).
            let id = has_scenario(&parsed.file)
                .then(|| ModuleId::try_from(scenarios.len()).expect("fewer than 2^32 modules"));
            let interface = checker.interface(&parsed.file, &parameters, &scenario, id);
            interfaces[i] = Some(Rc::new(interface));
            if let Some(id) = id {
                uses.push(std::mem::take(&mut checker.uses));
                scenarios.push(rcl_plan::Module {
                    id,
                    variables: std::mem::take(&mut checker.vars),
                    scenario,
                });
            }
        }
        layouts.extend(
            checker
                .records
                .iter()
                .map(|(name, record)| (name.clone(), record.clone())),
        );
        origins.extend(
            checker
                .record_origins
                .iter()
                .map(|(name, origin)| (name.clone(), origin.clone())),
        );
        diags.append(&mut checker.diags);
        if i == 0 {
            entry_uses = std::mem::take(&mut checker.uses);
        } else {
            handler_docs.extend(checker.handler_docs.drain());
        }
        if let Some(scenario) = scenario.filter(|_| diags.is_empty()) {
            let mut checked = checker.finish(scenario, tests, &parameters);
            checked.operations = operations.declared;
            selected = Some(checked);
        }
    }
    diags.extend(profile::check(&entry_uses, &uses));
    if !diags.is_empty() {
        crate::finish_diagnostics(&mut diags);
        return Err(diags);
    }
    let mut checked =
        selected.ok_or_else(|| vec![entry.problem(Code::ModuleNotFound, 0, "no entry module")])?;
    checked.plan.files = modules
        .iter()
        .flat_map(|m| {
            std::iter::once(m.parsed.source.name().into()).chain(
                m.parsed
                    .file
                    .declarations
                    .iter()
                    .filter_map(|decl| match decl {
                        Decl::Template(t) => {
                            m.external.get(&t.name.name).map(|f| f.source.name().into())
                        }
                        _ => None,
                    }),
            )
        })
        .collect();
    let mut seen = HashSet::new();
    checked.plan.files.retain(|name| seen.insert(name.clone()));
    checked.plan.templates = templates;
    checked.plan.modules = scenarios;
    checked.handler_docs.extend(handler_docs);
    checked.plan.resources = modules
        .iter()
        .flat_map(|m| m.resources.iter().cloned())
        .collect();
    checked.plan.resources.sort_by(|a, b| a.path.cmp(&b.path));
    checked.plan.resources.dedup_by(|a, b| a.path == b.path);
    checked.plan.types.extend(layouts.into_values());
    checked.plan.types.sort_by(|a, b| a.name.cmp(&b.name));
    // The entry module started with the layouts of the others.
    checked.plan.types.dedup_by(|a, b| a.name == b.name);
    let tags: BTreeSet<String> = modules
        .iter()
        .take(own)
        .flat_map(|m| crate::tags::tags_of(&m.parsed.file))
        .collect();
    checked.plan.tags = tags.into_iter().collect();
    // The steps of the wrapper of a run over an inventory are outside of the
    // selection, and its entry scenario passed the check before
    // (inventory.md, section 7.4).
    if entry.parsed.source.name() != crate::WRAPPER
        && let Some(error) = crate::tags::unselected_read(&checked.plan, |at| {
            let module = modules.iter().find(|m| m.parsed.source.holds(&at.file));
            crate::consts::position(&module.unwrap_or(&entry).parsed.source, at)
        })
    {
        return Err(vec![error]);
    }
    Ok(checked)
}
