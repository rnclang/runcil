//! The generator: a plan and a pack give the text of a module.

mod resource;
mod suite;
mod template;

pub use suite::{TestFile, generate_tests};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use rcl_plan::{
    BinaryOp, Expr, ExprKind, MapEntry, MatchArm, MatchPattern, Plan, Pos, PresenceTest, Step,
    Template, TemplateId, Type, VarId, VarKind,
};

use rcl_plan::{RecordType, ResourceStore};

use crate::ir::{Arg, Body, POSITION, Strings, Word};
use crate::pack::{self, Pack};
use crate::{Error, SPEC_COMMIT};

/// The number of the interface that this generator writes.
const INTERFACE: u32 = 1;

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
    let mut g = generator(plan, pack, store)?;
    g.slots_and_results()?;
    g.parameter_types()?;

    let mut steps = Vec::new();
    for step in &plan.scenario.steps {
        g.step(step, &mut steps)?;
    }
    let steps = g.array("steps", "rcl_step", &steps)?;
    let mut params = Vec::new();
    for param in &plan.scenario.params {
        params.push(g.param(param)?);
    }
    let params = g.array("params", "rcl_param", &params)?;
    let output = match &plan.scenario.output {
        Some(e) => Word::Ptr(g.thunk(e)?),
        None => Word::Null,
    };

    g.template_tables(0)?;
    let positions = positions(&mut g)?;
    let program = g.row(
        "rcl_program",
        &[
            ("positions", positions.0),
            ("position_count", Word::Int(positions.1)),
            ("params", params.0),
            ("param_count", Word::Int(params.1)),
            ("slots", Word::Int(g.slot_count)),
            ("steps", steps.0),
            ("step_count", Word::Int(steps.1)),
            ("output", output),
        ],
    )?;
    let _ = writeln!(
        g.tables,
        "@program = private unnamed_addr constant {} {}",
        program.0, program.1
    );
    let main = g.main()?;

    Ok(finish(g, &main))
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
        slots: Vec::new(),
        local_scopes: Vec::new(),
        slot_count: 0,
        results: BTreeMap::new(),
        parameter_slots: BTreeMap::new(),
        types: BTreeMap::new(),
        key_arrays: 0,
        block_arrays: 0,
        templates: plan.templates.iter().map(|t| (&t.id, t)).collect(),
        template_ids: BTreeMap::new(),
        pending: Vec::new(),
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
    /// The slot of each variable in the frame of the scenario.
    slots: Vec<Option<u64>>,
    /// Collect locals in nested child frames, from outermost to innermost.
    local_scopes: Vec<BTreeMap<VarId, u64>>,
    slot_count: u64,
    /// The operation of each record type of a result, by the name of the
    /// type.
    results: BTreeMap<&'a str, &'a pack::Operation>,
    /// Slots in field order for each of the predeclared records.
    parameter_slots: BTreeMap<VarId, Vec<u64>>,
    /// The global that describes each parameter type for binding.
    types: BTreeMap<Type, String>,
    /// The number of arrays of positions of keys of maps.
    key_arrays: usize,
    /// Number of emitted arrays of block fragment rows.
    block_arrays: usize,
    templates: BTreeMap<&'a TemplateId, &'a Template>,
    template_ids: BTreeMap<TemplateId, usize>,
    pending: Vec<&'a Template>,
}

/// A row of a table: the values of the fields that the generator knows.
type Row = Vec<(&'static str, Word)>;

impl<'a> Gen<'a> {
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

    /// Gives every variable that the frame holds a slot, and finds the
    /// operation of every record type of a result.
    fn slots_and_results(&mut self) -> Result<(), Error> {
        let plan: &'a Plan = self.plan;
        let mut alias = BTreeMap::new();
        if let Some(handler) = plan.scenario.handlers.first() {
            return Err(Error(format!(
                "{}: native execution of handlers is not supported yet",
                handler.at
            )));
        }
        for step in &plan.scenario.steps {
            let op = match step {
                Step::Values(_) => continue,
                Step::Operation(op) => op,
                Step::Group(group) => {
                    return Err(Error(format!(
                        "{}: native execution of groups is not supported yet",
                        group.at
                    )));
                }
                Step::Match(step) => {
                    return Err(Error(format!(
                        "{}: native execution of match steps is not supported yet",
                        step.at
                    )));
                }
            };
            if op.module.is_some() {
                return Err(Error(format!(
                    "{}: native execution of module invocations is not supported yet",
                    op.at
                )));
            }
            if op.each.is_some() {
                return Err(Error(format!(
                    "{}: native execution of repeated operations is not supported yet",
                    op.at
                )));
            }
            if !op.policies.is_empty() || !op.notify.is_empty() || op.hooks.is_some() {
                return Err(Error(format!(
                    "{}: native execution of policies, notify and hooks is not supported yet",
                    op.at
                )));
            }
            if let Some(target) = op.target.as_ref().filter(|t| *t != "local") {
                // The runtime opens no session yet (rnclang/runtime#33). The
                // session local is the machine of the program.
                return Err(Error(format!(
                    "{}: the runtime cannot run a step on the session {target} yet",
                    op.at
                )));
            }
            let abi = self.operation(&op.contract)?;
            for arg in &op.args {
                if !abi.args.contains(&arg.name) {
                    return Err(self.unknown(&format!("the argument {} of {}", arg.name, abi.name)));
                }
            }
            self.result_type(&op.result_type, abi)?;
            if let Some(binding) = op.result {
                // `result` has the type of the result without `output`. The
                // engine keeps it in the slot of the step.
                self.result_type(&plan.var(binding).ty, abi)?;
                if let Some(name) = op.name {
                    alias.insert(binding, name);
                }
            }
        }
        self.slots = vec![None; self.plan.variables.len()];
        for var in &self.plan.variables {
            let id = var.id as usize;
            match var.kind {
                VarKind::Param | VarKind::Value | VarKind::Result => {}
                VarKind::ResultBinding => {
                    if let Some(name) = alias.get(&var.id) {
                        self.slots[id] = self.slots[*name as usize];
                        continue;
                    }
                }
                VarKind::Args | VarKind::Params | VarKind::Collect | VarKind::Each => continue,
            }
            self.slots[id] = Some(self.slot_count);
            self.slot_count += 1;
        }
        Ok(())
    }

    /// Describe each predeclared record once. The plan lists parameters
    /// in default evaluation order, while its record types name fields
    /// in declaration order.
    fn parameter_types(&mut self) -> Result<(), Error> {
        let plan = self.plan;
        let mut records = plan
            .variables
            .iter()
            .filter(|v| matches!(v.kind, VarKind::Args | VarKind::Params))
            .peekable();
        if records.peek().is_none() {
            return Ok(());
        }
        let params: BTreeMap<_, _> = plan
            .scenario
            .params
            .iter()
            .map(|p| {
                let slot = self.slots[p.var as usize].expect("a parameter has a slot");
                (plan.var(p.var).name.as_str(), slot)
            })
            .collect();
        for var in records {
            let ty = var
                .ty
                .record()
                .and_then(|n| plan.record(n))
                .ok_or_else(|| Error(format!("{} has no record type", var.name)))?;
            let mut slots = Vec::new();
            for field in &ty.fields {
                let slot = params
                    .get(field.name.as_str())
                    .ok_or_else(|| Error(format!("{} has no parameter {}", ty.name, field.name)))?;
                slots.push(*slot);
            }
            self.record_layout(ty, &var.id.to_string())?;
            self.parameter_slots.insert(var.id, slots);
        }
        Ok(())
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

    /// Notes that a value of the record type `ty` is a result of `abi`. The
    /// pack must know every field of the type.
    fn result_type(&mut self, ty: &'a Type, abi: &'a pack::Operation) -> Result<(), Error> {
        let Some(name) = ty.record() else {
            return Ok(());
        };
        if let Some(record) = self.plan.record(name) {
            for field in &record.fields {
                if !abi.result.contains(&field.name) {
                    return Err(
                        self.unknown(&format!("the result field {} of {}", field.name, abi.name))
                    );
                }
            }
        }
        self.results.insert(name, abi);
        Ok(())
    }

    /// The index of a position in the table of positions.
    fn pos(&mut self, at: &Pos) -> u64 {
        let mut qualified;
        let at = if self.prefix.is_empty() {
            at
        } else {
            qualified = at.clone();
            qualified.file = format!("{}/{}", self.prefix, at.file).into();
            &qualified
        };
        if let Some(n) = self.position_index.get(at) {
            return *n;
        }
        let n = len_of(&self.positions);
        self.positions.push(at.clone());
        self.position_index.insert(at.clone(), n);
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
                let pointer = rows
                    .iter()
                    .flatten()
                    .any(|(n, w)| *n == f.name && matches!(w, Word::Ptr(_) | Word::Null));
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
        let (ty, values) = self.rows(table, rows)?;
        let values: Vec<String> = values.iter().map(|v| format!("  {ty} {v}")).collect();
        let _ = writeln!(
            self.tables,
            "@{name} = private unnamed_addr constant [{} x {ty}] [\n{}\n]",
            rows.len(),
            values.join(",\n")
        );
        Ok((Word::Ptr(name.to_owned()), len_of(rows)))
    }

    /// The rows of a step.
    fn step(&mut self, step: &Step, rows: &mut Vec<Row>) -> Result<(), Error> {
        let kind = |name: &str| {
            self.pack
                .abi
                .kinds
                .get(name)
                .copied()
                .ok_or_else(|| self.unknown(&format!("the kind {name} of a step")))
        };
        match step {
            Step::Values(values) => {
                let value = kind("value")?;
                for entry in &values.entries {
                    let var = self.plan.var(entry.var);
                    let pos = self.pos(&var.at);
                    let expr = self.thunk(&entry.value)?;
                    let slot = self.slots[entry.var as usize].expect("a value has a slot");
                    rows.push(vec![
                        ("kind", Word::Int(value)),
                        ("pos", Word::Int(pos)),
                        ("slot", Word::Int(slot)),
                        ("expr", Word::Ptr(expr)),
                    ]);
                }
            }
            Step::Operation(op) => {
                let invocation = kind("invocation")?;
                let abi = self.operation(&op.contract)?;
                let pos = self.pos(&op.at);
                let slot = op
                    .name
                    .or(op.result)
                    .and_then(|v| self.slots[v as usize])
                    .map_or(0, |s| s + 1);
                let guard = self.optional(op.guard.as_ref())?;
                let title = self.optional(op.title.as_ref())?;
                let output = self.optional(op.output.as_ref())?;
                let mut args = Vec::new();
                for arg in &op.args {
                    let name = self.strings.get(&arg.name);
                    let pos = self.pos(&arg.at);
                    let thunk = self.thunk(&arg.value)?;
                    args.push(vec![
                        ("name", Word::Ptr(name)),
                        ("name_len", Word::Int(len(&arg.name))),
                        ("pos", Word::Int(pos)),
                        ("thunk", Word::Ptr(thunk)),
                    ]);
                }
                let table = format!("args.{}", rows.len());
                let (args, count) = self.array(&table, "rcl_arg", &args)?;
                rows.push(vec![
                    ("kind", Word::Int(invocation)),
                    ("op", Word::Ptr(abi.symbol.clone())),
                    ("pos", Word::Int(pos)),
                    ("slot", Word::Int(slot)),
                    ("guard", guard),
                    ("description", title),
                    ("args", args),
                    ("arg_count", Word::Int(count)),
                    ("expr", output),
                ]);
            }
            Step::Group(_) | Step::Match(_) => {
                return Err(Error("the generator has no rows for this step yet".into()));
            }
        }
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
        let name = format!("type.{}", self.types.len());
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
            // A pack that reads streams names the kind (rnclang/runtime#36). An
            // older pack reports that it does not know it.
            Type::Stream => ("stream", Word::Null),
            // The assignment already established the only possible value.
            // The any descriptor preserves the null and has no children.
            Type::Null => ("any", Word::Null),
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

    /// The row of a parameter.
    fn param(&mut self, param: &rcl_plan::Param) -> Result<Row, Error> {
        let plan = self.plan;
        let var = plan.var(param.var);
        let option = plan
            .command_line
            .iter()
            .find(|o| o.param == param.var)
            .ok_or_else(|| Error(format!("the parameter {} has no option", var.name)))?;
        let ty = plan.public_type(&var.ty).map_err(|why| Error(why.into()))?;
        let mut row = vec![
            ("name", Word::Ptr(self.strings.get(&var.name))),
            ("name_len", Word::Int(len(&var.name))),
            ("option", Word::Ptr(self.strings.get(&option.option))),
            ("option_len", Word::Int(len(&option.option))),
            ("type_ref", self.type_ref(&var.ty)?),
            ("ty", Word::Ptr(self.strings.get(&ty))),
            ("ty_len", Word::Int(len(&ty))),
            ("primary", Word::Int(option.primary.into())),
            (
                "slot",
                Word::Int(self.slots[param.var as usize].expect("a parameter has a slot")),
            ),
        ];
        if let Some(doc) = &option.doc {
            row.push(("doc", Word::Ptr(self.strings.get(doc))));
            row.push(("doc_len", Word::Int(len(doc))));
        }
        if let Some(default) = &param.default {
            if let Some(text) = &option.default_text {
                row.push(("default_text", Word::Ptr(self.strings.get(text))));
                row.push(("default_len", Word::Int(len(text))));
            }
            row.push(("default", Word::Ptr(self.thunk(default)?)));
        }
        Ok(row)
    }

    /// `main`, which calls `rcl_abi_1` and `rcl_run`.
    fn main(&self) -> Result<String, Error> {
        let mut body = Body::new();
        self.call(&mut body, &format!("rcl_abi_{INTERFACE}"), &[])?;
        let status = self
            .call(&mut body, "rcl_run", &["%argc", "%argv", "@program"])?
            .ok_or_else(|| self.unknown("rcl_run with a result"))?;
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

    fn slot_of(&self, var: VarId) -> Option<(u64, u64)> {
        for (index, scope) in self.local_scopes.iter().enumerate().rev() {
            if let Some(&slot) = scope.get(&var) {
                return Some(((self.local_scopes.len() - index - 1) as u64, slot));
            }
        }
        self.slots
            .get(var as usize)
            .and_then(|slot| *slot)
            .map(|slot| (self.local_scopes.len() as u64, slot))
    }

    /// Read one slot before parameter defaults are applied.
    fn caller_arg(&self, body: &mut Body, slot: u64, dest: &str) -> Result<(), Error> {
        self.call(
            body,
            "rcl_frame_arg",
            &[
                "%frame",
                &self.local_scopes.len().to_string(),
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
            if self.plan.var(var).kind == VarKind::Args {
                self.caller_arg(body, slot, &field)?;
            } else {
                let p = self.variable(body, self.local_scopes.len() as u64, slot)?;
                self.call(body, "rcl_v_copy", &[&p, &field])?;
            }
        }
        self.call(
            body,
            "rcl_rec_new",
            &[&format!("@record.{var}"), &fields, dest],
        )?;
        Ok(())
    }

    /// Operation results use the layout of the pack. Other records use
    /// the field index that the checker verified against the plan.
    fn field_index(&self, base: &Expr, field: &str, index: u32) -> Result<u64, Error> {
        let Some(op) = base.ty.record().and_then(|name| self.results.get(name)) else {
            return Ok(index.into());
        };
        op.result
            .iter()
            .position(|f| f == field)
            .map(|i| u64::try_from(i).expect("a small index"))
            .ok_or_else(|| self.unknown(&format!("the result field {field} of {}", op.name)))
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

    /// Writes the code that evaluates `expr` into the value at `dest`.
    fn eval(&mut self, body: &mut Body, expr: &Expr, dest: &str) -> Result<(), Error> {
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
                let needs_view = match expr.kind {
                    ExprKind::Widen { .. } => !value.ty.widens_to(&expr.ty),
                    _ => value.ty != expr.ty && expr.ty.contains_record(),
                };
                if needs_view {
                    let input = self.temp(body);
                    self.eval(body, value, &input)?;
                    let target = self.descriptor(&expr.ty, true)?.typed().1;
                    self.call(body, "rcl_narrow", &[&input, &target, dest])?;
                } else {
                    self.eval(body, value, dest)?;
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
                    && self.plan.var(*var).kind == VarKind::Args
                {
                    let slot = slots
                        .get(*index as usize)
                        .ok_or_else(|| Error(format!("no parameter slot for args.{name}")))?;
                    return self.caller_arg(body, *slot, dest);
                }
                let index = self.field_index(base, name, *index)?.to_string();
                // Read a frame slot in place. Compute any other base in
                // a temporary slot, including a predeclared record.
                let p = if let ExprKind::Var { var } = &base.kind
                    && let Some((depth, slot)) = self.slot_of(*var)
                {
                    self.variable(body, depth, slot)?
                } else {
                    let t = self.temp(body);
                    self.eval(body, base, &t)?;
                    t
                };
                self.call(body, "rcl_rec_get", &[&p, &index, dest])?;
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
                let (ptr, _) =
                    self.values_in_order(body, &fields, field_indices, record.fields.len())?;
                self.call(body, "rcl_rec_new", &[&format!("@record.{id}"), &ptr, dest])?;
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
                    let first = body.reserve(2);
                    let a = body.slot(first);
                    let b = body.slot(first + 1);
                    self.eval(body, left, &a)?;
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
                self.local_scopes.push(scope);
                let callbacks = (|| {
                    let when = when.as_ref().map(|e| self.thunk(e)).transpose()?;
                    let key = key.as_ref().map(|e| self.thunk(e)).transpose()?;
                    let item = self.thunk(item)?;
                    Ok::<_, Error>((when, key, item))
                })();
                self.local_scopes.pop();
                let (when, key_cb, item_cb) = callbacks?;
                let when = when.map_or("null".to_owned(), |s| format!("@{s}"));
                let key_cb = key_cb.map_or("null".to_owned(), |s| format!("@{s}"));
                let item_cb = format!("@{item_cb}");
                let pos = self
                    .pos(key.as_ref().map_or(&expr.at, |e| &e.at))
                    .to_string();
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
}

fn len_of<T>(items: &[T]) -> u64 {
    u64::try_from(items.len()).expect("fewer than 2^64 items")
}
