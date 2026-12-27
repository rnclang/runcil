//! The generator: a plan and a pack give the text of a module.

mod cases;
mod library;
mod resource;
mod selection;
mod steps;
mod suite;
mod template;

pub use cases::{Case, generate_cases};
pub use library::generate_library;
pub use suite::{TestFile, generate_tests};

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use rcl_plan::{
    BinaryOp, Expr, ExprKind, HandlerId, MapEntry, MatchArm, MatchPattern, ModuleId, Plan, Pos,
    PresenceTest, SessionId, Template, TemplateId, Type, VarId, VarKind, Variable,
};

use rcl_plan::{RecordType, ResourceStore};

use crate::ir::{Arg, Body, POSITION, Strings, Word};
use crate::pack::{self, Pack};
use crate::{Error, SPEC_COMMIT};

/// The number of the interface that this generator writes.
const INTERFACE: u32 = 1;

/// The type of a parameter that `--inventory` and `--limit` bind.
const INVENTORY: &str = "core/Inventory";

/// Writes the module of `plan` for `pack`. The same plan and the same pack
/// give the same bytes.
pub fn generate(plan: &Plan, pack: &Pack) -> Result<String, Error> {
    generate_with_resources(plan, pack, &ResourceStore::default())
}

/// Write a module with resources from the loader. No path is read here.
///
/// # Errors
///
/// Report invalid plans, unavailable resources or an incompatible pack.
pub fn generate_with_resources(
    plan: &Plan,
    pack: &Pack,
    store: &ResourceStore,
) -> Result<String, Error> {
    let g = scenario(plan, pack, store)?;
    let run = match takes_inventory(plan) {
        true => "rcl_run_inventory",
        false => "rcl_run",
    };
    let main = g.main(run, &["%argc", "%argv", "@program"])?;

    Ok(finish(g, &main))
}

/// The generator with the table `@program` of the scenario of `plan`.
fn scenario<'a>(
    plan: &'a Plan,
    pack: &'a Pack,
    store: &'a ResourceStore,
) -> Result<Gen<'a>, Error> {
    let mut g = generator(plan, pack, store)?;
    let entry = g.entry("")?;
    let positions = positions(&mut g)?;
    let files = g.source_files()?;
    g.program("program", entry, &positions, files)?;
    Ok(g)
}

/// Whether the scenario runs over the hosts of an inventory. Only then its
/// program or library holds the code that reads one.
fn takes_inventory(plan: &Plan) -> bool {
    plan.scenario.params.iter().any(
        |p| matches!(&plan.variables[p.var as usize].ty, Type::Record(name) if name == INVENTORY),
    )
}

fn generator<'a>(
    plan: &'a Plan,
    pack: &'a Pack,
    store: &'a ResourceStore,
) -> Result<Gen<'a>, Error> {
    plan.validate()
        .map_err(|e| Error(format!("the plan is not valid: {e}")))?;
    if pack.abi.abi != INTERFACE {
        return Err(Error(format!(
            "the pack {} has the interface {}; this runcil writes the interface {INTERFACE}",
            pack.name, pack.abi.abi
        )));
    }
    Ok(Gen {
        prefix: "",
        store,
        embedded: BTreeSet::new(),
        record_count: 0,
        plan,
        pack,
        strings: Strings::default(),
        positions: Vec::new(),
        position_index: BTreeMap::new(),
        functions: Vec::new(),
        tables: String::new(),
        vars: &plan.variables,
        frames: Vec::new(),
        case: String::new(),
        scope: String::new(),
        results: BTreeMap::new(),
        parameter_slots: BTreeMap::new(),
        types: BTreeMap::new(),
        type_count: 0,
        limits: BTreeSet::new(),
        key_arrays: 0,
        block_arrays: 0,
        templates: plan.templates.iter().map(|t| (&t.id, t)).collect(),
        template_ids: BTreeMap::new(),
        pending: Vec::new(),
        names: 0,
        handlers: BTreeMap::new(),
        sessions: BTreeMap::new(),
        rows: BTreeMap::new(),
        modules: BTreeMap::new(),
        module_seqs: BTreeMap::new(),
        module_queue: Vec::new(),
    })
}

fn positions(g: &mut Gen<'_>) -> Result<(Word, u64), Error> {
    let positions = std::mem::take(&mut g.positions);
    let mut rows = Vec::new();
    for pos in &positions {
        let file = g.strings.get(&pos.file);
        rows.push(vec![
            ("file", Word::Ptr(file)),
            ("file_len", Word::Int(len(&pos.file))),
            ("line", Word::Int(pos.line.into())),
            ("column", Word::Int(pos.column.into())),
        ]);
    }
    g.array("positions", "rcl_position", &rows)
}

fn finish(g: Gen<'_>, main: &str) -> String {
    let pack = g.pack;
    let mut out = String::new();
    let _ = writeln!(out, "target datalayout = \"{}\"", pack.datalayout);
    let _ = writeln!(out, "target triple = \"{}\"\n", pack.triple);
    out.push_str(&pack.abi_ll);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push('\n');
    g.strings.write(&mut out);
    out.push('\n');
    out.push_str(&g.tables);
    for function in &g.functions {
        out.push('\n');
        out.push_str(function);
    }
    out.push('\n');
    out.push_str(main);
    out
}

/// The length of a text as a word.
fn len(text: &str) -> u64 {
    u64::try_from(text.len()).expect("a text is shorter than 2^64 bytes")
}

struct Gen<'a> {
    plan: &'a Plan,
    pack: &'a Pack,
    /// Relative directory of the current file's project in a test run.
    prefix: &'a str,
    store: &'a ResourceStore,
    embedded: BTreeSet<&'a str>,
    record_count: usize,
    strings: Strings,
    positions: Vec<Pos>,
    position_index: BTreeMap<Pos, u64>,
    functions: Vec<String>,
    tables: String,
    /// The variables of the scenario, the module or the template whose
    /// functions are written.
    vars: &'a [Variable],
    /// The frames that a function being written receives and reads, from
    /// the outermost to the innermost: the frame of a scenario or a module,
    /// then frames of sequences and of steps in turn, and the child frames
    /// of `collect` (design/runtime.md, section 13.3). Each gives the slots
    /// of the variables that it holds.
    frames: Vec<BTreeMap<VarId, u64>>,
    /// Tells the globals of one case of a program of cases from those of
    /// another: empty for every other program.
    case: String,
    /// Tells the globals of the predeclared records of one scenario from
    /// those of another: `case` for the entry scenario.
    scope: String,
    /// The fields of every record type of a result in the order of the
    /// pack, by the name of the type: those of an operation, `sequence` or
    /// `repeated` (design/runtime.md, section 13.2).
    results: BTreeMap<&'a str, &'a [String]>,
    /// Slots in field order for each of the predeclared records of the
    /// scenario or the module being written.
    parameter_slots: BTreeMap<VarId, Vec<u64>>,
    /// The global that describes each type of the plan. Two plans can give
    /// one name to different records.
    types: BTreeMap<Type, String>,
    /// The number of these globals in the module.
    type_count: usize,
    /// The limits of fields that have a constant already.
    limits: BTreeSet<i64>,
    /// The number of arrays of positions of keys of maps.
    key_arrays: usize,
    /// Number of emitted arrays of block fragment rows.
    block_arrays: usize,
    templates: BTreeMap<&'a TemplateId, &'a Template>,
    template_ids: BTreeMap<TemplateId, usize>,
    pending: Vec<&'a Template>,
    /// The number of tables of steps, sequences and their parts so far,
    /// which names the next one.
    names: usize,
    /// The sequence of each handler of the scenario or the module being
    /// written, which a `notify` names.
    handlers: BTreeMap<HandlerId, String>,
    /// The rows of the sessions of the sequences of the scenario or the
    /// module being written.
    sessions: BTreeMap<SessionId, steps::SessionRow>,
    /// For a program with a tag, the row of the step or of the value that
    /// binds each name of the scenario or the module being written.
    rows: BTreeMap<VarId, Word>,
    /// The `rcl_module` table of each pair of a module and a name.
    modules: BTreeMap<steps::ModuleKey, String>,
    /// The `rcl_seq` table of each module that a step invokes.
    module_seqs: BTreeMap<ModuleId, String>,
    /// The modules whose tables are named and not written yet.
    module_queue: Vec<ModuleId>,
}

/// A row of a table: the values of the fields that the generator knows.
type Row = Vec<(&'static str, Word)>;

impl<'a> Gen<'a> {
    /// Goes on with another plan of the same module. What names a part of a
    /// plan starts anew, and the numbers of the globals go on.
    fn next_plan(&mut self, plan: &'a Plan, store: &'a ResourceStore) -> Result<(), Error> {
        plan.validate()
            .map_err(|e| Error(format!("the plan is not valid: {e}")))?;
        self.plan = plan;
        self.store = store;
        self.vars = &plan.variables;
        self.templates = plan.templates.iter().map(|t| (&t.id, t)).collect();
        self.template_ids.clear();
        self.types.clear();
        self.results.clear();
        self.modules.clear();
        self.module_seqs.clear();
        self.module_queue.clear();
        Ok(())
    }

    /// Writes the tables of the entry scenario of the plan, with those of
    /// its modules and templates, and gives the fields of `rcl_program` with
    /// the tags of the plan. `case` starts the names of its globals.
    fn entry(&mut self, case: &str) -> Result<(steps::Tables, Row), Error> {
        let plan: &'a Plan = self.plan;
        case.clone_into(&mut self.case);
        let templates = self.pending.len();
        self.results()?;
        let entry = self.scenario(&plan.scenario, &plan.variables, None)?;
        self.module_tables()?;
        self.template_tables(templates)?;
        Ok((entry, self.program_tags()?))
    }

    /// The fields of `rcl_program` that say what the program was built from:
    /// the entry file, each file of the project with its digest, and the tool.
    /// Only the record of a run and the description read them.
    fn source_files(&mut self) -> Result<Row, Error> {
        let plan: &'a Plan = self.plan;
        let (Some(entry), false) = (plan.entry(), plan.sources.is_empty()) else {
            return Ok(Vec::new());
        };
        let mut rows = Vec::new();
        for (index, file) in plan.sources.iter().enumerate() {
            let digest = format!("digest.{index}");
            let _ = write!(
                self.tables,
                "@{digest} = private unnamed_addr constant [32 x i8] c\""
            );
            for byte in file.sha256.as_bytes().chunks(2) {
                let _ = write!(self.tables, "\\{}", String::from_utf8_lossy(byte));
            }
            self.tables.push_str("\"\n");
            rows.push(vec![
                ("file", Word::Ptr(self.strings.get(&file.path))),
                ("file_len", Word::Int(len(&file.path))),
                ("sha256", Word::Ptr(digest)),
            ]);
        }
        let (sources, count) = self.array("sources", "rcl_source", &rows)?;
        // The workspace has one version, so this is that of the tool.
        const TOOL: &str = concat!("runcil ", env!("CARGO_PKG_VERSION"));
        Ok(vec![
            ("tool", Word::Ptr(self.strings.get(TOOL))),
            ("tool_len", Word::Int(len(TOOL))),
            ("entry", Word::Ptr(self.strings.get(entry))),
            ("entry_len", Word::Int(len(entry))),
            ("sources", sources),
            ("source_count", Word::Int(count)),
        ])
    }

    /// The constant `rcl_program` of an entry scenario.
    fn program(
        &mut self,
        name: &str,
        (entry, tags): (steps::Tables, Row),
        positions: &(Word, u64),
        files: Row,
    ) -> Result<(), Error> {
        let mut row = vec![
            ("positions", positions.0.clone()),
            ("position_count", Word::Int(positions.1)),
            ("params", entry.params.0),
            ("param_count", Word::Int(entry.params.1)),
            ("slots", Word::Int(entry.slots)),
        ];
        row.extend(entry.parts.words());
        row.extend(files);
        row.extend(tags);
        let (ty, value) = self.row("rcl_program", &row)?;
        let _ = writeln!(
            self.tables,
            "@{name} = private unnamed_addr constant {ty} {value}"
        );
        Ok(())
    }

    /// The error for a name that the pack does not know.
    fn unknown(&self, what: &str) -> Error {
        Error(format!(
            "the pack {} does not know {what}; the pack pins the specification at {}, runcil at {SPEC_COMMIT}",
            self.pack.name, self.pack.spec_commit
        ))
    }

    /// The operation of the pack for its name in the plan, such as
    /// `core/exec`.
    fn operation(&self, contract: &str) -> Result<&'a pack::Operation, Error> {
        let pack: &'a Pack = self.pack;
        pack.operation(contract)
            .ok_or_else(|| self.unknown(&format!("the operation {contract}")))
    }

    fn record_layout(&mut self, ty: &RecordType, id: &str) -> Result<(), Error> {
        let mut rows = Vec::new();
        for field in &ty.fields {
            rows.push(vec![
                ("ptr", Word::Ptr(self.strings.get(&field.name))),
                ("len", Word::Int(len(&field.name))),
            ]);
        }
        let (fields, count) = self.array(&format!("fields.{id}"), "rcl_field", &rows)?;
        let label = Type::Record(ty.name.clone()).source_name();
        let name = self.strings.get(&label);
        let (layout, value) = self.row(
            "rcl_record",
            &[
                ("name", Word::Ptr(name)),
                ("name_len", Word::Int(len(&label))),
                ("fields", fields),
                ("count", Word::Int(count)),
            ],
        )?;
        let _ = writeln!(
            self.tables,
            "@record.{id} = private unnamed_addr constant {layout} {value}"
        );
        Ok(())
    }

    /// The index of a position in the table of positions.
    fn pos(&mut self, at: &Pos) -> u64 {
        let place = self.plan.place(at);
        let mut at = Cow::Borrowed(place.as_ref().unwrap_or(at));
        if !self.prefix.is_empty() {
            at.to_mut().file = format!("{}/{}", self.prefix, at.file).into();
        }
        if let Some(n) = self.position_index.get(&*at) {
            return *n;
        }
        let n = len_of(&self.positions);
        let at = at.into_owned();
        self.positions.push(at.clone());
        self.position_index.insert(at, n);
        n
    }

    /// A row of `table` as its LLVM type and its value.
    fn row(&self, table: &str, words: &[(&'static str, Word)]) -> Result<(String, String), Error> {
        let (ty, mut values) = self.rows(table, &[words.to_vec()])?;
        Ok((ty, values.remove(0)))
    }

    /// Rows of `table` as their one LLVM type and their values. A field
    /// that the table does not have is an error, and so is a required
    /// field that a row does not give. A field that no row gives is zero.
    fn rows(&self, table: &str, rows: &[Row]) -> Result<(String, Vec<String>), Error> {
        let t = self
            .pack
            .table(table)
            .ok_or_else(|| self.unknown(&format!("the table {table}")))?;
        for (name, _) in rows.iter().flatten() {
            if !t.fields.iter().any(|f| f.name == *name) {
                return Err(self.unknown(&format!("the field {name} of the table {table}")));
            }
        }
        // A field is a pointer in every row if it is one in any row.
        let types: Vec<&str> = t
            .fields
            .iter()
            .map(|f| {
                let pointer = rows.iter().flatten().any(|(n, w)| {
                    *n == f.name && matches!(w, Word::Ptr(_) | Word::Row(..) | Word::Null)
                });
                if pointer { "ptr" } else { "i64" }
            })
            .collect();
        let mut values = Vec::new();
        for row in rows {
            let mut words = Vec::new();
            for (field, ty) in t.fields.iter().zip(&types) {
                let value = match row.iter().find(|(n, _)| *n == field.name) {
                    Some((_, word)) => word.typed().1,
                    None if field.optional && *ty == "ptr" => "null".to_owned(),
                    None if field.optional => "0".to_owned(),
                    None => {
                        return Err(Error(format!(
                            "the pack {} requires the field {} of the table {table}, which this runcil does not know",
                            self.pack.name, field.name
                        )));
                    }
                };
                words.push(format!("{ty} {value}"));
            }
            values.push(format!("{{ {} }}", words.join(", ")));
        }
        Ok((format!("{{ {} }}", types.join(", ")), values))
    }

    /// A constant array of rows of `table` named `name`. It gives the
    /// address of the array, or null for no rows, and the number of rows.
    fn array(&mut self, name: &str, table: &str, rows: &[Row]) -> Result<(Word, u64), Error> {
        if rows.is_empty() {
            if self.pack.table(table).is_none() {
                return Err(self.unknown(&format!("the table {table}")));
            }
            return Ok((Word::Null, 0));
        }
        self.define(name, "unnamed_addr constant", table, rows)?;
        Ok((Word::Ptr(name.to_owned()), len_of(rows)))
    }

    /// Writes rows of `table` as the array `name`. Without `unnamed_addr`
    /// in `linkage`, its address differs from that of every other array.
    fn define(
        &mut self,
        name: &str,
        linkage: &str,
        table: &str,
        rows: &[Row],
    ) -> Result<(), Error> {
        let (ty, values) = self.rows(table, rows)?;
        let values: Vec<String> = values.iter().map(|v| format!("  {ty} {v}")).collect();
        let _ = writeln!(
            self.tables,
            "@{name} = private {linkage} [{} x {ty}] [\n{}\n]",
            rows.len(),
            values.join(",\n")
        );
        Ok(())
    }

    fn optional(&mut self, expr: Option<&Expr>) -> Result<Word, Error> {
        Ok(match expr {
            Some(e) => Word::Ptr(self.thunk(e)?),
            None => Word::Null,
        })
    }

    /// Emit children first so each distinct type gets a single address.
    /// The spelling shown in help does not participate in binding.
    fn type_ref(&mut self, ty: &Type) -> Result<Word, Error> {
        self.descriptor(ty, false)
    }

    /// The layout of a checked assignment can contain inferred null-only
    /// fields. A declared type for a binding or type test cannot.
    fn descriptor(&mut self, ty: &Type, inferred: bool) -> Result<Word, Error> {
        let plan = self.plan;
        let mut pending = vec![(ty, false)];
        let mut visiting = BTreeSet::new();
        while let Some((current, ready)) = pending.pop() {
            if *current == Type::Null && !inferred {
                return Err(Error("null cannot be a declared type".into()));
            }
            if self.types.contains_key(current) {
                continue;
            }
            if ready {
                visiting.remove(current);
                self.emit_type(current)?;
                continue;
            }
            if !visiting.insert(current) {
                return Err(Error(format!("cyclic parameter type {current}")));
            }
            pending.push((current, true));
            match current {
                Type::List(inner) | Type::Map(inner) | Type::Nullable(inner) => {
                    pending.push((inner, false));
                }
                Type::Record(name) => {
                    let record = plan
                        .record(name)
                        .ok_or_else(|| Error(format!("unknown record {name}")))?;
                    pending.extend(record.fields.iter().rev().map(|field| (&field.ty, false)));
                }
                _ => {}
            }
        }
        self.emitted_type(ty)
    }

    fn emitted_type(&self, ty: &Type) -> Result<Word, Error> {
        self.types
            .get(ty)
            .cloned()
            .map(Word::Ptr)
            .ok_or_else(|| Error(format!("no type descriptor for {ty}")))
    }

    fn emit_type(&mut self, ty: &Type) -> Result<(), Error> {
        let name = format!("type.{}", self.type_count);
        self.type_count += 1;
        let mut record = Word::Null;
        let mut members = Word::Null;
        let (kind, inner) = match ty {
            Type::Any => ("any", Word::Null),
            Type::String => ("string", Word::Null),
            Type::Bytes => ("bytes", Word::Null),
            Type::Int => ("int", Word::Null),
            Type::Bool => ("bool", Word::Null),
            Type::Duration => ("duration", Word::Null),
            Type::Datetime => ("datetime", Word::Null),
            Type::Float => ("float", Word::Null),
            Type::Stream => ("stream", Word::Null),
            // The assignment already established the only possible value.
            // The any descriptor preserves the null and has no children.
            Type::Null => ("any", Word::Null),
            Type::Unknown => return Err(Error("the plan has an unknown type".into())),
            Type::List(item) => ("list", self.emitted_type(item)?),
            Type::Map(value) => ("map", self.emitted_type(value)?),
            Type::Nullable(ty) => ("nullable", self.emitted_type(ty)?),
            Type::Record(id) => {
                let declared = self
                    .plan
                    .record(id)
                    .ok_or_else(|| Error(format!("unknown record {id}")))?;
                self.record_layout(declared, &name)?;
                record = Word::Ptr(format!("record.{name}"));
                let mut rows = Vec::with_capacity(declared.fields.len());
                for field in &declared.fields {
                    let mut row = vec![
                        ("ty", self.emitted_type(&field.ty)?),
                        ("optional", Word::Int(field.optional.into())),
                    ];
                    if let Some(value) = &field.default {
                        let text = value.notation();
                        row.push(("default_value", Word::Ptr(self.strings.get(&text))));
                        row.push(("default_len", Word::Int(len(&text))));
                    }
                    for (name, value) in [("minimum", field.minimum), ("maximum", field.maximum)] {
                        if let Some(value) = value {
                            row.push((name, self.limit(value)));
                        }
                    }
                    rows.push(row);
                }
                members = self
                    .array(&format!("members.{name}"), "rcl_member", &rows)?
                    .0;
                ("record", Word::Null)
            }
        };
        let code = self
            .pack
            .abi
            .type_kinds
            .get(kind)
            .ok_or_else(|| self.unknown(&format!("the type kind {kind}")))?;
        let (layout, value) = self.row(
            "rcl_type",
            &[
                ("kind", Word::Int(*code)),
                ("inner", inner),
                ("record", record),
                ("members", members),
            ],
        )?;
        let _ = writeln!(
            self.tables,
            "@{name} = private unnamed_addr constant {layout} {value}"
        );
        self.types.insert(ty.clone(), name);
        Ok(())
    }

    /// The address of a constant that holds a limit. Equal limits share it.
    fn limit(&mut self, value: i64) -> Word {
        let name = format!("limit.{value}");
        if self.limits.insert(value) {
            let _ = writeln!(
                self.tables,
                "@{name} = private unnamed_addr constant i64 {value}"
            );
        }
        Word::Ptr(name)
    }

    /// `main`, which calls `rcl_abi_1` and `run` with `args`.
    fn main(&self, run: &str, args: &[&str]) -> Result<String, Error> {
        let mut body = Body::new();
        self.call(&mut body, &format!("rcl_abi_{INTERFACE}"), &[])?;
        let status = self
            .call(&mut body, run, args)?
            .ok_or_else(|| self.unknown(&format!("{run} with a result")))?;
        Ok(body.finish_main(&status))
    }

    /// A call of a runtime function with the types of `abi.json`.
    fn call(&self, body: &mut Body, name: &str, values: &[&str]) -> Result<Option<String>, Error> {
        let f = self
            .pack
            .function(name)
            .ok_or_else(|| self.unknown(&format!("the function {name}")))?;
        if f.params.len() != values.len() {
            return Err(Error(format!(
                "the pack {} gives the function {name} {} parameters; this runcil passes {}",
                self.pack.name,
                f.params.len(),
                values.len()
            )));
        }
        let args: Vec<Arg> = f
            .params
            .iter()
            .zip(values)
            .map(|(ty, v)| Arg {
                ty: ty.clone(),
                value: (*v).to_owned(),
            })
            .collect();
        Ok(body.call(&f.result, name, &args))
    }

    /// A call of a function that can fail. The function stops on a status
    /// that is not 0.
    fn call_checked(&self, body: &mut Body, name: &str, values: &[&str]) -> Result<(), Error> {
        let status = self
            .call(body, name, values)?
            .ok_or_else(|| self.unknown(&format!("{name} with a status")))?;
        body.check(&status);
        Ok(())
    }

    /// The function of an expression. It gives its symbol.
    fn thunk(&mut self, expr: &Expr) -> Result<String, Error> {
        let name = format!("e.{}", self.functions.len());
        // Reserve the name, so that a nested expression gets another.
        self.functions.push(String::new());
        let index = self.functions.len() - 1;
        let mut body = Body::new();
        self.eval(&mut body, expr, "%out")?;
        if self.pack.function("rcl_v_drop").is_none() {
            return Err(self.unknown("the function rcl_v_drop"));
        }
        self.functions[index] = body.finish(&name, "rcl_v_drop");
        Ok(name)
    }

    /// A pointer to a variable in the current or an enclosing frame.
    fn variable(&self, body: &mut Body, depth: u64, slot: u64) -> Result<String, Error> {
        self.call(
            body,
            "rcl_frame_get",
            &["%frame", &depth.to_string(), &slot.to_string()],
        )?
        .ok_or_else(|| self.unknown("rcl_frame_get with a result"))
    }

    /// The depth and the slot of a variable, counted outward from the
    /// frame that the function receives.
    fn slot_of(&self, var: VarId) -> Option<(u64, u64)> {
        self.frames
            .iter()
            .rev()
            .enumerate()
            .find_map(|(depth, frame)| {
                frame
                    .get(&var)
                    .map(|&slot| (len_of(&self.frames[..depth]), slot))
            })
    }

    /// The depth of the frame of the scenario or the module, which holds
    /// the parameters.
    fn scenario_depth(&self) -> u64 {
        len_of(&self.frames).saturating_sub(1)
    }

    /// Read one slot before parameter defaults are applied.
    fn caller_arg(&self, body: &mut Body, slot: u64, dest: &str) -> Result<(), Error> {
        self.call(
            body,
            "rcl_frame_arg",
            &[
                "%frame",
                &self.scenario_depth().to_string(),
                &slot.to_string(),
                dest,
            ],
        )?;
        Ok(())
    }

    /// Read the supplied arguments or the bound parameters. Missing
    /// values keep their field indexes and disappear only at output.
    fn parameter_record(&self, body: &mut Body, var: VarId, dest: &str) -> Result<(), Error> {
        let slots = &self.parameter_slots[&var];
        let first = body.reserve(slots.len());
        let mut fields = "null".to_owned();
        for (index, &slot) in slots.iter().enumerate() {
            let field = body.slot(first + index);
            if index == 0 {
                fields.clone_from(&field);
            }
            if self.vars[var as usize].kind == VarKind::Args {
                self.caller_arg(body, slot, &field)?;
            } else {
                let p = self.variable(body, self.scenario_depth(), slot)?;
                self.call(body, "rcl_v_copy", &[&p, &field])?;
            }
        }
        self.call(
            body,
            "rcl_rec_new",
            &[&format!("@record.{}{var}", self.scope), &fields, dest],
        )?;
        Ok(())
    }

    /// Operation results use the layout of the pack. Other records use
    /// the field index that the checker verified against the plan.
    fn field_index(&self, base: &Expr, field: &str, index: u32) -> Result<u64, Error> {
        let Some((name, fields)) = base
            .ty
            .record()
            .and_then(|name| self.results.get(name).map(|f| (name, f)))
        else {
            return Ok(index.into());
        };
        fields
            .iter()
            .position(|f| f == field)
            .map(|i| u64::try_from(i).expect("a small index"))
            .ok_or_else(|| self.unknown(&format!("the result field {field} of {name}")))
    }

    /// Evaluate the subject once. Every alternative of one arm shares a
    /// callback that runs in the caller's frame, including inside collect.
    fn selection(
        &mut self,
        body: &mut Body,
        at: &Pos,
        subject: &Expr,
        label: &str,
        arms: &[MatchArm],
        dest: &str,
    ) -> Result<(), Error> {
        let input = self.temp(body);
        self.eval(body, subject, &input)?;
        let count = arms.iter().map(|a| a.patterns.len()).sum::<usize>();
        let first = body.reserve(count);
        // Use the index of the first arm's thunk. Reserve its name before
        // emitting the arm, which may itself end in another match.
        let table = format!("@match.{}", self.functions.len());
        let mut callbacks = Vec::with_capacity(count);
        let mut fallback = "null".to_owned();
        for arm in arms {
            let callback = format!("@{}", self.thunk(&arm.value)?);
            if arm.patterns.is_empty() {
                fallback = callback;
                continue;
            }
            for pattern in &arm.patterns {
                let slot = body.slot(first + callbacks.len());
                match pattern {
                    MatchPattern::String(value) => {
                        let s = format!("@{}", self.strings.get(value));
                        self.call(body, "rcl_v_str", &[&s, &len(value).to_string(), &slot])?;
                    }
                    MatchPattern::Int(value) => {
                        self.call(body, "rcl_v_int", &[&value.to_string(), &slot])?;
                    }
                    MatchPattern::Bool(value) => {
                        let b = if *value { "1" } else { "0" };
                        self.call(body, "rcl_v_bool", &[b, &slot])?;
                    }
                }
                callbacks.push(format!("ptr {callback}"));
            }
        }
        let _ = writeln!(
            self.tables,
            "{table} = private unnamed_addr constant [{count} x ptr] [{}]",
            callbacks.join(", ")
        );
        let pos = self.pos(at).to_string();
        let name = format!("@{}", self.strings.get(label));
        let patterns = body.slot(first);
        self.call_checked(
            body,
            "rcl_match",
            &[
                "%ctx",
                &pos,
                "%frame",
                &input,
                &name,
                &len(label).to_string(),
                &patterns,
                &table,
                &count.to_string(),
                &fallback,
                dest,
            ],
        )
    }

    /// Convert a checked boolean slot to an LLVM branch condition.
    fn truth(&mut self, body: &mut Body, value: &str) -> Result<String, Error> {
        let truth = self
            .call(body, "rcl_v_truth", &[value])?
            .ok_or_else(|| self.unknown("rcl_v_truth with a result"))?;
        let is_true = body.name("c");
        body.line(&format!("{is_true} = icmp ne i32 {truth}, 0"));
        Ok(is_true)
    }

    /// Return an LLVM flag for a missing or null value. Evaluate the
    /// source into a slot once, even when both tests are needed.
    fn absent(&mut self, body: &mut Body, value: &str) -> Result<String, Error> {
        let slot = self.temp(body);
        self.call(body, "rcl_is_missing", &[value, &slot])?;
        let missing = self.truth(body, &slot)?;
        self.call(body, "rcl_is_null", &[value, &slot])?;
        let null = self.truth(body, &slot)?;
        let empty = body.name("absent");
        body.line(&format!("{empty} = or i1 {missing}, {null}"));
        Ok(empty)
    }

    /// End the function with the status 2 if a dry run reads an unknown
    /// value here (dry-run.md, section 3.2). `whole` reads all of the
    /// value. Without it the read is the one before a selection.
    fn known(&self, body: &mut Body, value: &str, whole: bool) -> Result<(), Error> {
        let whole = if whole { "1" } else { "0" };
        self.call_checked(body, "rcl_v_known", &["%ctx", value, whole])
    }

    /// Writes the code that evaluates `expr` into the value at `dest`. Only
    /// a name and a selection can give an unknown value, and here the
    /// expression reads all of it.
    fn eval(&mut self, body: &mut Body, expr: &Expr, dest: &str) -> Result<(), Error> {
        self.partly(body, expr, dest)?;
        if is_place(expr) {
            self.known(body, dest, true)?;
        }
        Ok(())
    }

    /// A pointer to the value from which a selection takes one part. Other
    /// parts of it may be unknown.
    fn base(&mut self, body: &mut Body, expr: &Expr) -> Result<String, Error> {
        // Read a frame slot in place. Compute any other base in a temporary
        // slot, including a predeclared record.
        let value = if let ExprKind::Var { var } = &expr.kind
            && let Some((depth, slot)) = self.slot_of(*var)
        {
            self.variable(body, depth, slot)?
        } else if is_place(expr) {
            let slot = self.temp(body);
            self.partly(body, expr, &slot)?;
            slot
        } else {
            let slot = self.temp(body);
            self.eval(body, expr, &slot)?;
            return Ok(slot);
        };
        self.known(body, &value, false)?;
        Ok(value)
    }

    /// Writes the code that evaluates `expr` into the value at `dest`. The
    /// value of a name or of a selection can be unknown or have unknown
    /// parts.
    fn partly(&mut self, body: &mut Body, expr: &Expr, dest: &str) -> Result<(), Error> {
        match &expr.kind {
            ExprKind::String { value } => {
                let s = format!("@{}", self.strings.get(value));
                self.call(body, "rcl_v_str", &[&s, &len(value).to_string(), dest])?;
            }
            ExprKind::Missing => {
                self.call(body, "rcl_v_drop", &[dest])?;
            }
            ExprKind::Bytes { value } => {
                let bytes = format!("@{}", self.strings.bytes(value));
                self.call(
                    body,
                    "rcl_v_bytes",
                    &[&bytes, &value.len().to_string(), dest],
                )?;
            }
            ExprKind::Datetime { seconds, nanos } => {
                self.call(
                    body,
                    "rcl_v_datetime",
                    &[&seconds.to_string(), &nanos.to_string(), dest],
                )?;
            }
            ExprKind::Null => {
                self.call(body, "rcl_v_null", &[dest])?;
            }
            ExprKind::Narrow { value, .. } | ExprKind::Widen { value } => {
                if needs_view(expr, value) {
                    let input = self.temp(body);
                    self.eval(body, value, &input)?;
                    let target = self.descriptor(&expr.ty, true)?.typed().1;
                    self.call(body, "rcl_narrow", &[&input, &target, dest])?;
                } else {
                    self.partly(body, value, dest)?;
                }
            }
            ExprKind::Int { value } => {
                self.call(body, "rcl_v_int", &[&value.to_string(), dest])?;
            }
            ExprKind::Float { bits } => {
                self.call(
                    body,
                    "rcl_v_float",
                    &[&bits.cast_signed().to_string(), dest],
                )?;
            }
            ExprKind::Duration { nanos } => {
                self.call(body, "rcl_v_duration", &[&nanos.to_string(), dest])?;
            }
            ExprKind::Bool { value } => {
                let b = if *value { "1" } else { "0" };
                self.call(body, "rcl_v_bool", &[b, dest])?;
            }
            ExprKind::Var { var } => {
                if let Some((depth, slot)) = self.slot_of(*var) {
                    let p = self.variable(body, depth, slot)?;
                    self.call(body, "rcl_v_copy", &[&p, dest])?;
                } else if self.vars[*var as usize].kind == VarKind::Run {
                    self.call(body, "rcl_run_record", &["%ctx", dest])?;
                } else {
                    if !self.parameter_slots.contains_key(var) {
                        return Err(Error(format!("the variable {var} has no frame slot")));
                    }
                    self.parameter_record(body, *var, dest)?;
                }
            }
            ExprKind::Field { base, name, index } => {
                // A collect in an imported template can reuse an entry
                // variable ID. Resolve local slots before looking up args.
                if let ExprKind::Var { var } = &base.kind
                    && self.slot_of(*var).is_none()
                    && let Some(slots) = self.parameter_slots.get(var)
                    && self.vars[*var as usize].kind == VarKind::Args
                {
                    let slot = slots
                        .get(*index as usize)
                        .ok_or_else(|| Error(format!("no parameter slot for args.{name}")))?;
                    return self.caller_arg(body, *slot, dest);
                }
                let index = self.field_index(base, name, *index)?.to_string();
                let p = self.base(body, base)?;
                self.call(body, "rcl_rec_get", &[&p, &index, dest])?;
            }
            ExprKind::Line { text } => {
                let t = self.temp(body);
                self.eval(body, text, &t)?;
                let is_absent = self.absent(body, &t)?;
                let absent = body.name("absent");
                let check = body.name("line");
                let done = body.name("done");
                body.line(&format!("br i1 {is_absent}, label {absent}, label {check}"));
                // An absent value goes to the operator that waits for it.
                body.block(&absent);
                self.call(body, "rcl_v_copy", &[&t, dest])?;
                body.line(&format!("br label {done}"));
                body.block(&check);
                let pos = self.pos(&expr.at).to_string();
                self.call_checked(body, "rcl_one_line", &["%ctx", &pos, &t, dest])?;
                body.line(&format!("br label {done}"));
                body.block(&done);
            }
            ExprKind::Neg { operand } => {
                let t = self.temp(body);
                self.eval(body, operand, &t)?;
                if operand.ty == Type::Float {
                    self.call(body, "rcl_float_neg", &[&t, dest])?;
                } else {
                    let pos = self.pos(&expr.at).to_string();
                    let function = if operand.ty == Type::Duration {
                        "rcl_duration_neg"
                    } else {
                        "rcl_int_neg"
                    };
                    self.call_checked(body, function, &["%ctx", &pos, &t, dest])?;
                }
            }
            ExprKind::Test { operand, test } => {
                let input = self.temp(body);
                self.eval(body, operand, &input)?;
                match test {
                    PresenceTest::Is(ty) => {
                        let target = self.type_ref(ty)?.typed().1;
                        self.call(body, "rcl_is_type", &[&input, &target, dest])?;
                    }
                    PresenceTest::Missing => {
                        self.call(body, "rcl_is_missing", &[&input, dest])?;
                    }
                    PresenceTest::Null => {
                        self.call(body, "rcl_is_null", &[&input, dest])?;
                    }
                    PresenceTest::Present => {
                        let missing = self.temp(body);
                        self.call(body, "rcl_is_missing", &[&input, &missing])?;
                        self.call(body, "rcl_not", &[&missing, dest])?;
                    }
                    PresenceTest::HasValue => {
                        let empty = self.absent(body, &input)?;
                        let exists = body.name("exists");
                        let flag = body.name("flag");
                        body.line(&format!("{exists} = xor i1 {empty}, true"));
                        body.line(&format!("{flag} = zext i1 {exists} to i32"));
                        self.call(body, "rcl_v_bool", &[&flag, dest])?;
                    }
                }
            }
            ExprKind::Not { operand } => {
                let t = self.temp(body);
                self.eval(body, operand, &t)?;
                self.call(body, "rcl_not", &[&t, dest])?;
            }
            ExprKind::Render { target, args } => {
                let pos = self.pos(&expr.at).to_string();
                self.render(body, target, args, &pos, dest)?;
            }
            ExprKind::Resource { path } => self.resource(body, expr, path, dest)?,
            ExprKind::Record {
                fields,
                field_indices,
                apart,
            } => {
                let record = expr
                    .ty
                    .record()
                    .and_then(|name| self.plan.record(name))
                    .ok_or_else(|| Error(format!("missing record type {}", expr.ty)))?;
                let id = format!("value.{}", self.record_count);
                self.record_count += 1;
                self.record_layout(record, &id)?;
                let fields: Vec<_> = fields.iter().collect();
                let width = record.fields.len();
                let ptr = if *apart {
                    self.entries(body, &fields, field_indices, width)?
                } else {
                    self.values_in_order(body, &fields, field_indices, width)?.0
                };
                self.call(body, "rcl_rec_new", &[&format!("@record.{id}"), &ptr, dest])?;
            }
            // `expose` changes no value (language.md, section 24.4).
            ExprKind::Call { function, args, .. } if function == "expose" && args.len() == 1 => {
                self.eval(body, &args[0], dest)?;
            }
            ExprKind::Call {
                function,
                args,
                argument_indices,
            } => {
                let args: Vec<_> = args.iter().collect();
                let (args, count) =
                    self.values_in_order(body, &args, argument_indices, args.len())?;
                let ty = match rcl_plan::call_type(function, &expr.ty) {
                    Some(target) => self.descriptor(target, function == "sortBy")?.typed().1,
                    None => "null".to_owned(),
                };
                let symbol = function.replace('.', "_");
                let pos = self.pos(&expr.at).to_string();
                self.call_checked(
                    body,
                    &format!("rcl_fn_{symbol}"),
                    &["%ctx", &pos, &ty, &args, &count, dest],
                )?;
            }
            ExprKind::Parse { text } => {
                let (args, count) = self.values(body, &[text])?;
                let ty = self.type_ref(&expr.ty)?.typed().1;
                let pos = self.pos(&expr.at).to_string();
                self.call_checked(
                    body,
                    "rcl_fn_parse",
                    &["%ctx", &pos, &ty, &args, &count, dest],
                )?;
            }
            ExprKind::Conditional {
                condition,
                value,
                fallback,
            } => {
                let slot = self.temp(body);
                self.eval(body, condition, &slot)?;
                let is_true = self.truth(body, &slot)?;
                let yes = body.name("then");
                let no = body.name("else");
                let done = body.name("done");
                body.line(&format!("br i1 {is_true}, label {yes}, label {no}"));
                for (label, branch) in [(&yes, value), (&no, fallback)] {
                    body.block(label);
                    self.eval(body, branch, dest)?;
                    body.line(&format!("br label {done}"));
                }
                body.block(&done);
            }
            ExprKind::Binary { op, left, right } => match op {
                BinaryOp::And | BinaryOp::Or | BinaryOp::Default | BinaryOp::Coalesce => {
                    self.eval(body, left, dest)?;
                    let is_true = match op {
                        BinaryOp::Coalesce => self.absent(body, dest)?,
                        BinaryOp::Default => {
                            let missing = self.temp(body);
                            self.call(body, "rcl_is_missing", &[dest, &missing])?;
                            self.truth(body, &missing)?
                        }
                        _ => self.truth(body, dest)?,
                    };
                    let right_block = body.name("right");
                    let done = body.name("done");
                    let (then, other) = if *op != BinaryOp::Or {
                        (&right_block, &done)
                    } else {
                        (&done, &right_block)
                    };
                    body.line(&format!("br i1 {is_true}, label {then}, label {other}"));
                    body.block(&right_block);
                    self.eval(body, right, dest)?;
                    body.line(&format!("br label {done}"));
                    body.block(&done);
                }
                _ => {
                    let (a, b) = if is_place(expr) {
                        let a = self.base(body, left)?;
                        (a, self.temp(body))
                    } else {
                        let first = body.reserve(2);
                        let a = body.slot(first);
                        self.eval(body, left, &a)?;
                        (a, body.slot(first + 1))
                    };
                    self.eval(body, right, &b)?;
                    // The runtime accepts a duration before its scale and an instant
                    // before its shift. Swap the slots only after both expressions ran.
                    let (a, b) = if matches!(op, BinaryOp::ScaleDuration | BinaryOp::ShiftDatetime)
                    {
                        (b, a)
                    } else {
                        (a, b)
                    };
                    let (function, checked) = match op {
                        BinaryOp::FloatAdd => ("rcl_float_add", true),
                        BinaryOp::FloatSub => ("rcl_float_sub", true),
                        BinaryOp::FloatMul => ("rcl_float_mul", true),
                        BinaryOp::FloatDiv => ("rcl_float_div", true),
                        BinaryOp::DurationAdd => ("rcl_duration_add", true),
                        BinaryOp::DurationSub => ("rcl_duration_sub", true),
                        BinaryOp::DurationMul | BinaryOp::ScaleDuration => {
                            ("rcl_duration_mul", true)
                        }
                        BinaryOp::DurationDiv => ("rcl_duration_div", true),
                        BinaryOp::DurationRatio => ("rcl_duration_ratio", true),
                        BinaryOp::DatetimeAdd | BinaryOp::ShiftDatetime => {
                            ("rcl_datetime_add", true)
                        }
                        BinaryOp::DatetimeSub => ("rcl_datetime_sub", true),
                        BinaryOp::DatetimeDiff => ("rcl_datetime_diff", true),
                        BinaryOp::AnyField => ("rcl_any_field", true),
                        BinaryOp::AnyIndex => ("rcl_any_index", true),
                        BinaryOp::MapIndex => ("rcl_map_index", false),
                        BinaryOp::ListIndex => ("rcl_list_index", true),
                        BinaryOp::InList => ("rcl_in_list", false),
                        BinaryOp::InMap => ("rcl_in_map", false),
                        BinaryOp::Eq => ("rcl_eq", false),
                        BinaryOp::Ne => ("rcl_ne", false),
                        BinaryOp::Lt => ("rcl_lt", false),
                        BinaryOp::Le => ("rcl_le", false),
                        BinaryOp::Gt => ("rcl_gt", false),
                        BinaryOp::Ge => ("rcl_ge", false),
                        BinaryOp::Concat => ("rcl_str_concat", false),
                        BinaryOp::Add => ("rcl_int_add", true),
                        BinaryOp::Sub => ("rcl_int_sub", true),
                        BinaryOp::Mul => ("rcl_int_mul", true),
                        BinaryOp::Div => ("rcl_int_div", true),
                        BinaryOp::Rem => ("rcl_int_rem", true),
                        BinaryOp::And | BinaryOp::Or | BinaryOp::Coalesce | BinaryOp::Default => {
                            unreachable!("short-circuiting operators")
                        }
                    };
                    if checked {
                        let pos = self.pos(&expr.at).to_string();
                        self.call_checked(body, function, &["%ctx", &pos, &a, &b, dest])?;
                    } else {
                        self.call(body, function, &[&a, &b, dest])?;
                    }
                }
            },
            ExprKind::List { items } => {
                let items: Vec<&Expr> = items.iter().collect();
                let (first, count) = self.values(body, &items)?;
                self.call(body, "rcl_list_new", &[&first, &count, dest])?;
            }
            ExprKind::Match {
                subject,
                label,
                arms,
            } => {
                self.selection(body, &expr.at, subject, label, arms, dest)?;
            }
            ExprKind::Collect {
                source,
                first,
                element,
                when,
                key,
                item,
            } => {
                let input = self.temp(body);
                self.eval(body, source, &input)?;
                let mut scope = BTreeMap::new();
                if let Some(first) = first {
                    scope.insert(*first, 0);
                }
                scope.insert(*element, 1);
                self.frames.push(scope);
                let callbacks = (|| {
                    let when = when.as_ref().map(|e| self.thunk(e)).transpose()?;
                    let key = key.as_ref().map(|e| self.thunk(e)).transpose()?;
                    let item = self.thunk(item)?;
                    Ok::<_, Error>((when, key, item))
                })();
                self.frames.pop();
                let (when, key_cb, item_cb) = callbacks?;
                let when = when.map_or("null".to_owned(), |s| format!("@{s}"));
                let key_cb = key_cb.map_or("null".to_owned(), |s| format!("@{s}"));
                let item_cb = format!("@{item_cb}");
                let pos = self.pos(&expr.at).to_string();
                self.call_checked(
                    body,
                    "rcl_collect",
                    &[
                        "%ctx", &pos, "%frame", &input, &when, &key_cb, &item_cb, dest,
                    ],
                )?;
            }
            ExprKind::Block { parts, fragments } => {
                let name = format!("fragments.{}", self.block_arrays);
                self.block_arrays += 1;
                let rows: Vec<_> = fragments
                    .iter()
                    .map(|f| {
                        vec![
                            ("index", Word::Int(u64::from(f.index))),
                            ("indent", Word::Ptr(self.strings.get(&f.indent))),
                            ("indent_len", Word::Int(f.indent.len() as u64)),
                            ("line_feed", Word::Int(u64::from(f.line_feed))),
                            ("separator", Word::Int(u64::from(f.separator))),
                        ]
                    })
                    .collect();
                let (table, count) = self.array(&name, "rcl_fragment", &rows)?;
                let parts: Vec<_> = parts.iter().collect();
                let (first, len) = self.values(body, &parts)?;
                self.call(
                    body,
                    "rcl_block_build",
                    &[&first, &len, &table.typed().1, &count.to_string(), dest],
                )?;
            }
            ExprKind::Text { parts } => {
                let parts: Vec<&Expr> = parts.iter().collect();
                let (first, count) = self.values(body, &parts)?;
                let pos = self.pos(&expr.at).to_string();
                self.call_checked(body, "rcl_str_build", &["%ctx", &pos, &first, &count, dest])?;
            }
            ExprKind::Command { words } if words.iter().any(|w| w.spread) => {
                self.spread(body, words, dest)?;
            }
            ExprKind::Command { words } => {
                let words: Vec<&Expr> = words.iter().map(|w| &w.value).collect();
                let (first, count) = self.values(body, &words)?;
                self.call(body, "rcl_list_new", &[&first, &count, dest])?;
            }
            ExprKind::Map { entries } => {
                // Each key before its value: the pairs lie in adjacent slots.
                let pairs: Vec<&Expr> = entries.iter().flat_map(|e| [&e.key, &e.value]).collect();
                let (first, _) = self.values(body, &pairs)?;
                let positions = self.key_positions(entries);
                let count = entries.len().to_string();
                self.call_checked(
                    body,
                    "rcl_map_new",
                    &["%ctx", &positions, &first, &count, dest],
                )?;
            }
        }
        Ok(())
    }

    /// A command line in which a list spreads into words. Each run of plain
    /// words becomes a list, and `rcl_list_concat` joins these lists and the
    /// spread values in the order of the source.
    fn spread(
        &mut self,
        body: &mut Body,
        words: &[rcl_plan::Word],
        dest: &str,
    ) -> Result<(), Error> {
        let parts: Vec<&[rcl_plan::Word]> = words.chunk_by(|a, b| !a.spread && !b.spread).collect();
        let first = body.reserve(parts.len());
        let pointers: Vec<String> = (0..parts.len()).map(|i| body.slot(first + i)).collect();
        for (part, p) in parts.iter().zip(&pointers) {
            match part {
                [word] if word.spread => self.eval(body, &word.value, p)?,
                _ => {
                    let values: Vec<&Expr> = part.iter().map(|w| &w.value).collect();
                    let (items, count) = self.values(body, &values)?;
                    self.call(body, "rcl_list_new", &[&items, &count, p])?;
                }
            }
        }
        let count = parts.len().to_string();
        self.call(body, "rcl_list_concat", &[&pointers[0], &count, dest])?;
        Ok(())
    }

    /// A constant array with the position index of each key of a map. It
    /// gives its address, or null for no keys.
    fn key_positions(&mut self, entries: &[MapEntry]) -> String {
        if entries.is_empty() {
            return "null".to_owned();
        }
        let indexes: Vec<String> = entries
            .iter()
            .map(|e| format!("{POSITION} {}", self.pos(&e.key.at)))
            .collect();
        let name = format!("keys.{}", self.key_arrays);
        self.key_arrays += 1;
        let _ = writeln!(
            self.tables,
            "@{name} = private unnamed_addr constant [{} x {POSITION}] [{}]",
            entries.len(),
            indexes.join(", ")
        );
        format!("@{name}")
    }

    /// A slot for one temporary value.
    fn temp(&self, body: &mut Body) -> String {
        let n = body.reserve(1);
        body.slot(n)
    }

    /// Evaluates `exprs` into adjacent temporary slots. It gives the
    /// pointer to the first, or null for none, and the number.
    fn values(&mut self, body: &mut Body, exprs: &[&Expr]) -> Result<(String, String), Error> {
        self.values_in_order(body, exprs, &[], exprs.len())
    }

    /// The plan validates the field indices before code generation. Evaluate
    /// in source order, leaving omitted fields in their initial Missing state.
    fn values_in_order(
        &mut self,
        body: &mut Body,
        exprs: &[&Expr],
        indices: &[u32],
        width: usize,
    ) -> Result<(String, String), Error> {
        if width == 0 {
            return Ok(("null".to_owned(), "0".to_owned()));
        }
        let first = body.reserve(width);
        let pointers: Vec<String> = (0..width).map(|i| body.slot(first + i)).collect();
        for (i, e) in exprs.iter().enumerate() {
            let index = indices.get(i).map_or(i, |&n| n as usize);
            self.eval(body, e, &pointers[index])?;
        }
        Ok((pointers[0].clone(), width.to_string()))
    }

    /// As [`Self::values_in_order`] for the entries of `outputs`: an entry
    /// that reads an unknown value is unknown, and the next one is evaluated
    /// all the same. Each entry has a function, which gives 2 then.
    fn entries(
        &mut self,
        body: &mut Body,
        exprs: &[&Expr],
        indices: &[u32],
        width: usize,
    ) -> Result<String, Error> {
        if width == 0 {
            return Ok("null".to_owned());
        }
        let first = body.reserve(width);
        let pointers: Vec<String> = (0..width).map(|i| body.slot(first + i)).collect();
        for (i, e) in exprs.iter().enumerate() {
            let slot = &pointers[indices.get(i).map_or(i, |&n| n as usize)];
            if !reads(e) {
                self.eval(body, e, slot)?;
                continue;
            }
            let function = self.thunk(e)?;
            let status = body.name("v");
            body.line(&format!(
                "{status} = call i32 @{function}(ptr %ctx, ptr %frame, ptr {slot})"
            ));
            let (test, unknown) = (body.name("test"), body.name("unknown"));
            let (known, done) = (body.name("known"), body.name("done"));
            body.line(&format!("{test} = icmp eq i32 {status}, 2"));
            body.line(&format!("br i1 {test}, label {unknown}, label {known}"));
            body.block(&unknown);
            self.call(body, "rcl_v_unknown", &[slot])?;
            body.line(&format!("br label {done}"));
            body.block(&known);
            body.check(&status);
            body.line(&format!("br label {done}"));
            body.block(&done);
        }
        Ok(pointers[0].clone())
    }
}

/// Whether the expression reads a name, whose value can be unknown.
fn reads(expr: &Expr) -> bool {
    matches!(expr.kind, ExprKind::Var { .. }) || expr.children().into_iter().any(reads)
}

/// Whether the value of a changed static type needs another layout.
fn needs_view(expr: &Expr, value: &Expr) -> bool {
    match expr.kind {
        ExprKind::Widen { .. } => !value.ty.widens_to(&expr.ty),
        _ => value.ty != expr.ty && expr.ty.contains_record(),
    }
}

/// Whether the expression is a name or selects a part of a value. Every
/// other expression reads all of its operands and gives a known value.
fn is_place(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Var { .. } | ExprKind::Field { .. } => true,
        ExprKind::Binary { op, .. } => matches!(
            op,
            BinaryOp::AnyField | BinaryOp::AnyIndex | BinaryOp::MapIndex | BinaryOp::ListIndex
        ),
        ExprKind::Narrow { value, .. } | ExprKind::Widen { value } => {
            !needs_view(expr, value) && is_place(value)
        }
        _ => false,
    }
}

fn len_of<T>(items: &[T]) -> u64 {
    u64::try_from(items.len()).expect("fewer than 2^64 items")
}
