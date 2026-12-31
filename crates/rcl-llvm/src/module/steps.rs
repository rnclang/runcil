//! The tables of a scenario: its parameters, its steps with their
//! properties, its sequences and handlers, and the modules that it invokes
//! (design/runtime.md, sections 13.2 to 13.4, of rnclang/rnclang).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use rcl_plan::{
    Arg, CliOption, Each, Expr, ExprKind, Form, Group, Handler, Hooks, Invoked, Level, Limit,
    Manages, MatchStep, Module, ModuleId, Operation, Origin, Plan, Pos, Scenario, Sequence,
    Session, SessionKind, Settings, Step, Tag, Type, VarId, VarKind, Variable,
};

use super::{Error, Gen, Row, Word, len, len_of};

/// What tells two `rcl_module` tables apart: the module, the name of the
/// head, whether it is an operation, and its default deadline in
/// nanoseconds.
pub(super) type ModuleKey = (ModuleId, String, bool, Option<i64>);

/// The fields of the results of a step in the order of the pack, and what
/// names them in a message: the operation or the layout.
type Layout<'a> = (&'a [String], String);

/// The parts of a sequence that `rcl_seq` and `rcl_program` have.
pub(super) struct Parts {
    sessions: (Word, u64),
    steps: (Word, u64),
    handlers: (Word, u64),
    /// The function of the output.
    output: Word,
    /// The `rcl_sel` of the sequence in a program with a tag.
    selection: Option<Word>,
}

impl Parts {
    /// The words of the parts in a table. A table without sessions leaves
    /// their fields out.
    pub(super) fn words(self) -> Row {
        let mut row = vec![
            ("steps", self.steps.0),
            ("step_count", Word::Int(self.steps.1)),
            ("handlers", self.handlers.0),
            ("handler_count", Word::Int(self.handlers.1)),
            ("output", self.output),
        ];
        if self.sessions.1 > 0 {
            row.push(("sessions", self.sessions.0));
            row.push(("session_count", Word::Int(self.sessions.1)));
        }
        row.extend(self.selection.map(|selection| ("sel", selection)));
        row
    }
}

/// The row of a session in the table of its sequence.
pub(super) struct SessionRow {
    /// Its address, which names the session.
    address: Word,
    index: u64,
    /// The name of the session in the plan.
    at: Pos,
    /// The type of a managed session.
    ty: String,
}

/// The tables of the entry scenario or of a module.
pub(super) struct Tables {
    /// The parameters.
    pub params: (Word, u64),
    /// The number of slots of the frame.
    pub slots: u64,
    /// The sessions, the steps, the handlers and the output.
    pub parts: Parts,
}

/// A part of an argument that is not public.
enum Part {
    /// An element of a list, by its index.
    Index(u64),
    /// A value of a map or a block, by its key.
    Key(String),
}

/// The number of a level in the tables.
fn number(level: Level) -> u64 {
    match level {
        Level::Public => 0,
        Level::Marked => 1,
        Level::Sensitive => 2,
    }
}

/// The name of the operation in the pack. A probe is an operation of its
/// own there (design/runtime.md, section 3.3).
fn operation_name(op: &Operation) -> &str {
    match op.form {
        Some(Form::Probe) => "core/probe",
        None => &op.contract,
    }
}

/// The level of the output of a sequence.
fn output_level(output: Option<&Expr>) -> Level {
    output.map_or(Level::Public, |output| output.level)
}

/// The variables that a scenario gets from its caller, in the order of
/// their rows: the parameters, then the secrets.
fn inputs(scenario: &Scenario) -> impl Iterator<Item = VarId> {
    let params = scenario.params.iter().map(|param| param.var);
    params.chain(scenario.secrets.iter().map(|secret| secret.var))
}

/// Every step of `steps` and of the sequences and handlers inside them.
fn walk<'s>(steps: &'s [Step], handlers: &'s [Handler], out: &mut Vec<&'s Step>) {
    for handler in handlers {
        walk(&handler.steps.steps, &handler.steps.handlers, out);
    }
    for step in steps {
        out.push(step);
        for seq in step.sequences() {
            walk(&seq.steps, &seq.handlers, out);
        }
    }
}

/// The number of slots of a frame.
fn width(frame: &BTreeMap<VarId, u64>) -> u64 {
    u64::try_from(frame.len()).expect("fewer than 2^64 slots")
}

/// Gives every name that the steps of a sequence bind a slot of its frame:
/// the entries of `values` and the names after `as`.
fn bind(steps: &[Step], frame: &mut BTreeMap<VarId, u64>) {
    let mut add = |var: VarId| {
        let slot = width(frame);
        frame.entry(var).or_insert(slot);
    };
    for step in steps {
        match step {
            Step::Values(values) => values.entries.iter().for_each(|e| add(e.var)),
            Step::Session(_) => {}
            Step::Operation(op) => op.name.into_iter().for_each(&mut add),
            Step::Group(group) => group.name.into_iter().for_each(&mut add),
            Step::Match(step) => step.name.into_iter().for_each(&mut add),
        }
    }
}

impl<'a> Gen<'a> {
    /// A new name for a table, such as `seq.4`.
    pub(super) fn name(&mut self, kind: &str) -> String {
        self.names += 1;
        format!("{kind}.{}", self.names)
    }

    /// The number of a kind of a step.
    fn kind(&self, name: &str) -> Result<u64, Error> {
        self.pack
            .abi
            .kinds
            .get(name)
            .copied()
            .ok_or_else(|| self.unknown(&format!("the kind {name} of a step")))
    }

    /// The fields of a layout of `results` of the pack, and what names it
    /// in a message.
    fn layout(&self, name: &str) -> Result<Layout<'a>, Error> {
        let pack: &'a crate::Pack = self.pack;
        let fields = pack
            .abi
            .results
            .get(name)
            .map(Vec::as_slice)
            .ok_or_else(|| self.unknown(&format!("the result layout {name}")))?;
        Ok((fields, format!("the result layout {name}")))
    }

    /// Finds the layout of every record type of a result, and checks that
    /// the pack knows every operation, argument and result field of the
    /// plan.
    pub(super) fn results(&mut self) -> Result<(), Error> {
        let plan: &'a Plan = self.plan;
        let scenarios = std::iter::once((&plan.scenario, plan.variables.as_slice())).chain(
            plan.modules
                .iter()
                .map(|m| (&m.scenario, m.variables.as_slice())),
        );
        for (scenario, vars) in scenarios {
            let mut steps = Vec::new();
            walk(&scenario.steps, &scenario.handlers, &mut steps);
            for step in steps {
                let (single, ty, name, each, bindings) = match step {
                    Step::Values(_) | Step::Session(_) => continue,
                    Step::Operation(op) => {
                        let single = if op.module.is_some() {
                            self.layout("sequence")?
                        } else {
                            let abi = self.operation(operation_name(op))?;
                            for arg in &op.args {
                                if !abi.args.contains(&arg.name) {
                                    return Err(self.unknown(&format!(
                                        "the argument {} of {}",
                                        arg.name, abi.name
                                    )));
                                }
                            }
                            (abi.result.as_slice(), abi.name.clone())
                        };
                        let hooks = op.hooks.as_ref().and_then(|h| h.result);
                        (
                            single,
                            &op.result_type,
                            op.name,
                            op.each.is_some(),
                            [op.result, hooks],
                        )
                    }
                    Step::Group(group) => (
                        self.layout("sequence")?,
                        &group.result_type,
                        group.name,
                        group.each.is_some(),
                        [None, group.hooks.as_ref().and_then(|h| h.result)],
                    ),
                    Step::Match(step) => (
                        self.layout("sequence")?,
                        &step.result_type,
                        step.name,
                        false,
                        [None, None],
                    ),
                };
                self.register(ty, &single)?;
                for var in bindings.into_iter().flatten() {
                    self.register(&vars[var as usize].ty, &single)?;
                }
                if let Some(name) = name {
                    let layout = if each {
                        self.layout("repeated")?
                    } else {
                        single
                    };
                    self.register(&vars[name as usize].ty, &layout)?;
                }
            }
        }
        Ok(())
    }

    /// Notes that values of the record type `ty` have the fields `fields`
    /// of the pack. The pack must know every field of the type.
    fn register(&mut self, ty: &'a Type, layout: &Layout<'a>) -> Result<(), Error> {
        let (fields, label) = layout;
        let fields: &'a [String] = fields;
        let Some(name) = ty.record() else {
            return Ok(());
        };
        if let Some(record) = self.plan.record(name) {
            for field in &record.fields {
                if !fields.contains(&field.name) {
                    return Err(
                        self.unknown(&format!("the result field {} of {label}", field.name))
                    );
                }
            }
        }
        if self
            .results
            .insert(name, fields)
            .is_some_and(|f| f != fields)
        {
            return Err(Error(format!(
                "the record type {name} is the result of two layouts of the pack"
            )));
        }
        Ok(())
    }

    /// Writes the tables of the scenario of a module, or of the entry
    /// scenario without one.
    pub(super) fn scenario(
        &mut self,
        scenario: &'a Scenario,
        vars: &'a [Variable],
        module: Option<ModuleId>,
    ) -> Result<Tables, Error> {
        self.vars = vars;
        self.scope = match module {
            Some(id) => format!("{}m{id}.", self.case),
            None => self.case.clone(),
        };
        self.handlers.clear();
        self.sessions.clear();
        self.rows.clear();
        self.parameter_slots.clear();
        let mut frame = BTreeMap::new();
        for var in inputs(scenario) {
            let slot = width(&frame);
            frame.insert(var, slot);
        }
        bind(&scenario.steps, &mut frame);
        let slots = width(&frame);
        self.frames = vec![frame];
        self.parameter_types(scenario)?;
        let mut rows = Vec::new();
        for param in &scenario.params {
            rows.push(self.param(param, module.is_none())?);
        }
        for secret in &scenario.secrets {
            rows.push(self.secret(secret, module.is_none())?);
        }
        let params = self.array(&self.params_name(module), "rcl_param", &rows)?;
        let parts = self.parts(
            &scenario.sessions,
            &scenario.steps,
            &scenario.handlers,
            scenario.output.as_ref(),
            &scenario.tags,
        )?;
        self.frames.clear();
        Ok(Tables {
            params,
            slots,
            parts,
        })
    }

    /// The name of the array of the parameters of a module, or of the
    /// entry scenario.
    fn params_name(&self, module: Option<ModuleId>) -> String {
        match module {
            Some(id) => format!("{}params.m{id}", self.case),
            None => format!("{}params", self.case),
        }
    }

    /// Writes the tables of every module that a step invokes, each once.
    pub(super) fn module_tables(&mut self) -> Result<(), Error> {
        let plan: &'a Plan = self.plan;
        let mut i = 0;
        while let Some(&id) = self.module_queue.get(i) {
            let module = &plan.modules[id as usize];
            let seq = self.module_seqs[&id].clone();
            let tables = self.scenario(&module.scenario, &module.variables, Some(id))?;
            self.seq_table(
                &seq,
                tables.slots,
                tables.parts,
                output_level(module.scenario.output.as_ref()),
            )?;
            i += 1;
        }
        Ok(())
    }

    /// Describes each predeclared record of the scenario once. Its fields
    /// are the parameters by name.
    fn parameter_types(&mut self, scenario: &Scenario) -> Result<(), Error> {
        let vars = self.vars;
        let records: Vec<&Variable> = vars
            .iter()
            .filter(|v| matches!(v.kind, VarKind::Args | VarKind::Params))
            .collect();
        if records.is_empty() {
            return Ok(());
        }
        let params: BTreeMap<_, _> = scenario
            .params
            .iter()
            .map(|p| (vars[p.var as usize].name.as_str(), self.frames[0][&p.var]))
            .collect();
        for var in records {
            let ty = var
                .ty
                .record()
                .and_then(|n| self.plan.record(n))
                .ok_or_else(|| Error(format!("{} has no record type", var.name)))?;
            let mut slots = Vec::new();
            for field in &ty.fields {
                let slot = params
                    .get(field.name.as_str())
                    .ok_or_else(|| Error(format!("{} has no parameter {}", ty.name, field.name)))?;
                slots.push(*slot);
            }
            self.record_layout(ty, &format!("{}{}", self.scope, var.id))?;
            self.parameter_slots.insert(var.id, slots);
        }
        Ok(())
    }

    /// The row of a parameter. Only the entry scenario has the parts of
    /// the command line.
    fn param(&mut self, param: &rcl_plan::Param, entry: bool) -> Result<Row, Error> {
        let plan = self.plan;
        let var = &self.vars[param.var as usize];
        let slot = self.frames[0][&param.var];
        let mut row;
        if entry {
            let option = plan
                .command_line
                .iter()
                .find(|o| o.param == param.var)
                .ok_or_else(|| Error(format!("the parameter {} has no option", var.name)))?;
            row = self.option(option, var, slot)?;
            row.extend(self.origin(param.var)?);
        } else {
            row = vec![
                ("name", Word::Ptr(self.strings.get(&var.name))),
                ("name_len", Word::Int(len(&var.name))),
                ("slot", Word::Int(slot)),
                ("primary", Word::Int(0)),
            ];
        }
        if let Some(default) = &param.default {
            row.push(("default", Word::Ptr(self.thunk(default)?)));
        }
        row.extend(self.reads(&param.reads));
        Ok(row)
    }

    /// The parts of the row of a parameter that the command line reads.
    fn option(&mut self, option: &CliOption, var: &Variable, slot: u64) -> Result<Row, Error> {
        let ty = self.plan.public_type(&var.ty);
        let ty = ty.map_err(|why| Error(why.into()))?;
        let mut row = vec![
            ("name", Word::Ptr(self.strings.get(&var.name))),
            ("name_len", Word::Int(len(&var.name))),
            ("slot", Word::Int(slot)),
            ("option", Word::Ptr(self.strings.get(&option.option))),
            ("option_len", Word::Int(len(&option.option))),
            ("type_ref", self.type_ref(&var.ty)?),
            ("ty", Word::Ptr(self.strings.get(&ty))),
            ("ty_len", Word::Int(len(&ty))),
            ("primary", Word::Int(option.primary.into())),
        ];
        row.extend(self.doc(option.doc.as_deref()));
        if let Some(text) = &option.default_text {
            row.push(("default_text", Word::Ptr(self.strings.get(text))));
            row.push(("default_len", Word::Int(len(text))));
        }
        Ok(row)
    }

    /// Where a parameter or a secret of the wrapper of a run over an
    /// inventory gets its value. Nothing for one of a scenario.
    fn origin(&mut self, var: VarId) -> Result<Row, Error> {
        let plan = self.plan;
        let Some(hosts) = &plan.hosts else {
            return Ok(Row::new());
        };
        let Some(origin) = hosts.origins.get(&var) else {
            return Ok(Row::new());
        };
        let name = match origin {
            Origin::Default => "default",
            Origin::Given => "given",
            Origin::Forks => "forks",
            Origin::MaxFailures => "maxFailures",
            Origin::User => "user",
            Origin::Plays => "plays",
            Origin::Prompt(_) => "prompt",
        };
        let code = self.pack.abi.param_origins.get(name).copied();
        let code = code.ok_or_else(|| self.unknown(&format!("the parameter origin {name}")))?;
        let mut row = vec![("origin", Word::Int(code))];
        match origin {
            Origin::Given => {
                let mut rows = Vec::new();
                for rcl_plan::HostsOption { module, option } in &hosts.command_line {
                    let variables = &plan.modules[*module as usize].variables;
                    rows.push(self.option(option, &variables[option.param as usize], 0)?);
                }
                let name = format!("{}params.given", self.case);
                let (given, count) = self.array(&name, "rcl_param", &rows)?;
                row.push(("given", given));
                row.push(("given_count", Word::Int(count)));
            }
            Origin::Prompt(question) => {
                row.extend(self.doc(Some(question)));
            }
            _ => {}
        }
        Ok(row)
    }

    /// The row of a secret, which has a value before the first step. Only
    /// the entry scenario has the type, which a source of a secret needs,
    /// and the text of the help.
    fn secret(&mut self, secret: &rcl_plan::Secret, entry: bool) -> Result<Row, Error> {
        let var = &self.vars[secret.var as usize];
        let mut row = vec![
            ("name", Word::Ptr(self.strings.get(&var.name))),
            ("name_len", Word::Int(len(&var.name))),
            ("slot", Word::Int(self.frames[0][&secret.var])),
            ("primary", Word::Int(0)),
            ("secret", Word::Int(1)),
        ];
        if entry {
            let ty = self
                .plan
                .public_type(&var.ty)
                .map_err(|why| Error(why.into()))?;
            row.extend([
                ("type_ref", self.type_ref(&var.ty)?),
                ("ty", Word::Ptr(self.strings.get(&ty))),
                ("ty_len", Word::Int(len(&ty))),
            ]);
            row.extend(self.doc(secret.doc.as_deref()));
            row.extend(self.origin(secret.var)?);
        }
        Ok(row)
    }

    /// The documentation comment of a parameter or a secret, if it has one.
    fn doc(&mut self, doc: Option<&str>) -> Row {
        doc.map_or_else(Vec::new, |doc| {
            vec![
                ("doc", Word::Ptr(self.strings.get(doc))),
                ("doc_len", Word::Int(len(doc))),
            ]
        })
    }

    /// The row of an argument. A value that is not public has a level, and
    /// the parts that are not public if the source writes it in place.
    fn arg(&mut self, arg: &Arg, level: Level) -> Result<Row, Error> {
        let mut row = vec![
            ("name", Word::Ptr(self.strings.get(&arg.name))),
            ("name_len", Word::Int(len(&arg.name))),
            ("pos", Word::Int(self.pos(&arg.at))),
            ("thunk", Word::Ptr(self.thunk(&arg.value)?)),
        ];
        if level.is_public() {
            return Ok(row);
        }
        row.push(("level", Word::Int(number(level))));
        let mut rows = Vec::new();
        for part in self.parts_not_public(&arg.value).unwrap_or_default() {
            rows.push(match part {
                Part::Index(index) => vec![("index", Word::Int(index))],
                Part::Key(key) => vec![
                    ("index", Word::Int(0)),
                    ("key", Word::Ptr(self.strings.get(&key))),
                    ("key_len", Word::Int(len(&key))),
                ],
            });
        }
        if !rows.is_empty() {
            let name = self.name("parts");
            let (parts, count) = self.array(&name, "rcl_part", &rows)?;
            row.push(("parts", parts));
            row.push(("part_count", Word::Int(count)));
        }
        Ok(row)
    }

    /// The parts of a list or a block written in place that are not public
    /// (secrets.md, section 7). `None` if the value has to be redacted as a
    /// whole: it is not written in place, or the place of a part is known
    /// only during the run.
    fn parts_not_public(&self, value: &Expr) -> Option<Vec<Part>> {
        let mut parts = Vec::new();
        match &value.kind {
            ExprKind::Widen { value } | ExprKind::Narrow { value, .. } => {
                return self.parts_not_public(value);
            }
            ExprKind::List { items } => {
                for (index, item) in (0..).zip(items) {
                    if !item.level.is_public() {
                        parts.push(Part::Index(index));
                    }
                }
            }
            ExprKind::Command { words } => {
                for (index, word) in (0..).zip(words) {
                    if word.spread {
                        return None;
                    }
                    if !word.value.level.is_public() {
                        parts.push(Part::Index(index));
                    }
                }
            }
            ExprKind::Map { entries } => {
                for entry in entries {
                    match &entry.key.kind {
                        ExprKind::String { value } if !entry.value.level.is_public() => {
                            parts.push(Part::Key(value.clone()));
                        }
                        ExprKind::String { .. } => {}
                        _ => return None,
                    }
                }
            }
            ExprKind::Record {
                fields,
                field_indices,
                ..
            } => {
                let ty = self.plan.record(value.ty.record()?)?;
                for (place, field) in fields.iter().enumerate() {
                    let index = field_indices.get(place).map_or(place, |i| *i as usize);
                    if !field.level.is_public() {
                        parts.push(Part::Key(ty.fields.get(index)?.name.clone()));
                    }
                }
            }
            _ => return None,
        }
        Some(parts)
    }

    /// The table of the sessions of a sequence. An address of a row names a
    /// session, so the table has no `unnamed_addr`.
    fn session_table(&mut self, sessions: &[Session]) -> Result<(Word, u64), Error> {
        if sessions.is_empty() {
            return Ok((Word::Null, 0));
        }
        let pack: &'a crate::Pack = self.pack;
        let words = pack
            .table("rcl_session")
            .ok_or_else(|| self.unknown("the table rcl_session"))?
            .fields
            .len();
        let table = self.name("ses");
        let mut rows = Vec::new();
        for (index, session) in (0..).zip(sessions) {
            let kind = match session.kind {
                SessionKind::Managed => "managed",
                SessionKind::Required => "required",
                SessionKind::Undeclared => "undeclared",
            };
            let number = pack
                .abi
                .session_kinds
                .get(kind)
                .copied()
                .ok_or_else(|| self.unknown(&format!("the kind {kind} of a session")))?;
            let mut row = vec![
                ("kind", Word::Int(number)),
                ("name", Word::Ptr(self.strings.get(&session.name))),
                ("name_len", Word::Int(len(&session.name))),
            ];
            // The caller of a module gives the type of a required session.
            if session.kind != SessionKind::Required {
                let ty = self.session_type(&session.ty)?;
                row.push(("type", Word::Ptr(ty.symbol.clone())));
                if session.via.is_some() && ty.via.is_none() {
                    return Err(self.unknown(&format!(
                        "a setting of the session type {} that holds a session",
                        session.ty
                    )));
                }
            }
            if session.via.is_some() {
                row.push(("via", self.session(session.via)?));
            }
            for (name, length, text) in [
                ("profile", "profile_len", &session.profile),
                ("kernel", "kernel_len", &session.kernel),
            ] {
                if let Some(text) = text {
                    row.push((name, Word::Ptr(self.strings.get(text))));
                    row.push((length, Word::Int(len(text))));
                }
            }
            rows.push(row);
            self.sessions.insert(
                session.id,
                SessionRow {
                    address: Word::Row(table.clone(), words, index),
                    index,
                    at: session.at.clone(),
                    ty: session.ty.clone(),
                },
            );
        }
        self.define(&table, "constant", "rcl_session", &rows)?;
        Ok((Word::Ptr(table), super::len_of(&rows)))
    }

    /// The session type of the pack for its name in the plan, such as
    /// `ssh/ssh`.
    fn session_type(&self, name: &str) -> Result<&'a crate::pack::SessionType, Error> {
        let pack: &'a crate::Pack = self.pack;
        pack.session(name)
            .ok_or_else(|| self.unknown(&format!("the session type {name}")))
    }

    /// The address of the row of a session, or null for the target.
    fn session(&self, session: Option<rcl_plan::SessionId>) -> Result<Word, Error> {
        let Some(id) = session else {
            return Ok(Word::Null);
        };
        self.sessions
            .get(&id)
            .map(|row| row.address.clone())
            .ok_or_else(|| Error(format!("no sequence around has the session {id}")))
    }

    /// The step that binds the settings of a managed session of the
    /// innermost sequence.
    fn settings(&mut self, settings: &Settings) -> Result<Row, Error> {
        let kind = self.kind("session")?;
        let row = self
            .sessions
            .get(&settings.session)
            .ok_or_else(|| Error(format!("no sequence has the session {}", settings.session)))?;
        let (index, at, name) = (row.index, row.at.clone(), row.ty.clone());
        let ty = self.session_type(&name)?;
        let mut args = Vec::new();
        for arg in &settings.args {
            if !ty.settings.contains(&arg.name) {
                return Err(self.unknown(&format!(
                    "the setting {} of the session type {name}",
                    arg.name
                )));
            }
            args.push(self.arg(arg, arg.value.level)?);
        }
        let table = self.name("args");
        let (args, count) = self.array(&table, "rcl_arg", &args)?;
        Ok(vec![
            ("kind", Word::Int(kind)),
            ("pos", Word::Int(self.pos(&at))),
            ("slot", Word::Int(index)),
            ("args", args),
            ("arg_count", Word::Int(count)),
        ])
    }

    /// A property that names a session.
    fn session_prop(
        &mut self,
        key: &str,
        at: &Pos,
        session: Option<rcl_plan::SessionId>,
    ) -> Result<Row, Error> {
        let address = self.session(session)?;
        let mut row = self.prop(key, at, Word::Null, Word::Null)?;
        row.push(("session", address));
        Ok(row)
    }

    /// The tables of the parts of a sequence whose frame is the innermost
    /// one.
    fn parts(
        &mut self,
        sessions: &[Session],
        steps: &'a [Step],
        handlers: &'a [Handler],
        output: Option<&'a Expr>,
        unit: &[Tag],
    ) -> Result<Parts, Error> {
        let sessions = self.session_table(sessions)?;
        // The rows of the selection name the rows of the steps by their
        // addresses, also those of the steps in a handler and in a step.
        let named = if self.tagged() {
            let table = self.name("steps");
            self.name_rows(&table, steps)?;
            Some(table)
        } else {
            None
        };
        // A step and a handler can notify every handler of the scope, also
        // one that is declared after them.
        let names: Vec<String> = handlers
            .iter()
            .map(|h| {
                let name = self.name("seq");
                self.handlers.insert(h.id, name.clone());
                name
            })
            .collect();
        let mut rows = Vec::new();
        for (handler, name) in handlers.iter().zip(names) {
            self.sequence_at(&handler.steps, &name)?;
            rows.push(vec![
                ("name", Word::Ptr(self.strings.get(&handler.name))),
                ("name_len", Word::Int(len(&handler.name))),
                ("pos", Word::Int(self.pos(&handler.at))),
                ("seq", Word::Ptr(name)),
            ]);
        }
        let table = self.name("handlers");
        let handlers = self.array(&table, "rcl_handler", &rows)?;
        let mut rows = Vec::new();
        for step in steps {
            self.step(step, &mut rows)?;
        }
        let (steps, selection) = match named {
            Some(table) if !rows.is_empty() => {
                self.define(&table, "constant", "rcl_step", &rows)?;
                let count = super::len_of(&rows);
                let selection = self.sel_table(steps, output, unit)?;
                ((Word::Ptr(table), count), Some(selection))
            }
            Some(_) => ((Word::Null, 0), Some(self.sel_table(steps, output, unit)?)),
            None => {
                let table = self.name("steps");
                (self.array(&table, "rcl_step", &rows)?, None)
            }
        };
        let output = self.optional(output)?;
        Ok(Parts {
            sessions,
            steps,
            handlers,
            output,
            selection,
        })
    }

    /// Writes the `rcl_seq` of a sequence and gives its name.
    fn sequence(&mut self, seq: &'a Sequence) -> Result<String, Error> {
        let name = self.name("seq");
        self.sequence_at(seq, &name)?;
        Ok(name)
    }

    /// Writes the `rcl_seq` of a sequence as `name`, in a frame inside the
    /// innermost one.
    fn sequence_at(&mut self, seq: &'a Sequence, name: &str) -> Result<(), Error> {
        let mut frame = BTreeMap::new();
        bind(&seq.steps, &mut frame);
        let slots = width(&frame);
        self.frames.push(frame);
        let parts = self.parts(
            &seq.sessions,
            &seq.steps,
            &seq.handlers,
            seq.output.as_ref(),
            &[],
        );
        self.frames.pop();
        let level = output_level(seq.output.as_ref());
        self.seq_table(name, slots, parts?, level)
    }

    /// The constant `rcl_seq`. Its address names the sequence, so it has
    /// no `unnamed_addr`, and no two sequences are merged.
    fn seq_table(
        &mut self,
        name: &str,
        slots: u64,
        parts: Parts,
        level: Level,
    ) -> Result<(), Error> {
        let mut row = parts.words();
        row.push(("slots", Word::Int(slots)));
        if !level.is_public() {
            row.push(("output_level", Word::Int(number(level))));
        }
        let (ty, value) = self.row("rcl_seq", &row)?;
        let _ = writeln!(self.tables, "@{name} = private constant {ty} {value}");
        Ok(())
    }

    /// The rows of a step of the innermost sequence.
    fn step(&mut self, step: &'a Step, rows: &mut Vec<Row>) -> Result<(), Error> {
        match step {
            Step::Values(values) => {
                let kind = self.kind("value")?;
                for entry in &values.entries {
                    let at = self.vars[entry.var as usize].at.clone();
                    let pos = self.pos(&at);
                    let expr = self.thunk(&entry.value)?;
                    let slot = self.frames.last().expect("a sequence has a frame")[&entry.var];
                    let mut row = vec![
                        ("kind", Word::Int(kind)),
                        ("pos", Word::Int(pos)),
                        ("slot", Word::Int(slot)),
                        ("expr", Word::Ptr(expr)),
                    ];
                    if !entry.value.level.is_public() {
                        row.push(("level", Word::Int(number(entry.value.level))));
                    }
                    rows.push(row);
                }
            }
            Step::Session(settings) => rows.push(self.settings(settings)?),
            Step::Operation(op) => rows.push(self.invocation(op)?),
            Step::Group(group) => rows.push(self.group(group)?),
            Step::Match(step) => rows.push(self.match_step(step)?),
        }
        Ok(())
    }

    /// `slot` of a step: the slot of the name after `as` plus 1, or 0.
    fn step_slot(&self, name: Option<VarId>) -> u64 {
        name.and_then(|v| self.frames.last().and_then(|f| f.get(&v)))
            .map_or(0, |slot| slot + 1)
    }

    /// Makes the frame of a step the innermost one: the names of `each`,
    /// and `result` for every variable of `results`.
    fn enter_step(&mut self, each: Option<&Each>, results: &[Option<VarId>]) -> Result<(), Error> {
        let slot = |name: &str| {
            self.pack
                .abi
                .step_frame
                .get(name)
                .copied()
                .ok_or_else(|| self.unknown(&format!("the slot {name} of the frame of a step")))
        };
        let mut frame = BTreeMap::new();
        if let Some(each) = each {
            if let Some(first) = each.first {
                frame.insert(first, slot("first")?);
            }
            frame.insert(each.element, slot("element")?);
        }
        for var in results.iter().flatten() {
            frame.insert(*var, slot("result")?);
        }
        self.frames.push(frame);
        Ok(())
    }

    /// A row of `rcl_prop`.
    fn prop(&mut self, key: &str, at: &Pos, thunk: Word, seq: Word) -> Result<Row, Error> {
        let number = self
            .pack
            .abi
            .properties
            .get(key)
            .copied()
            .ok_or_else(|| self.unknown(&format!("the property {key}")))?;
        let mut row = vec![("key", Word::Int(number)), ("pos", Word::Int(self.pos(at)))];
        if thunk != Word::Null {
            row.push(("thunk", thunk));
        }
        if seq != Word::Null {
            row.push(("seq", seq));
        }
        Ok(row)
    }

    /// A property with the function of `expr`.
    fn value_prop(&mut self, key: &str, expr: &Expr) -> Result<Row, Error> {
        self.value_prop_at(key, &expr.at, expr)
    }

    /// A property at `at` with the function of `expr`.
    fn value_prop_at(&mut self, key: &str, at: &Pos, expr: &Expr) -> Result<Row, Error> {
        let thunk = Word::Ptr(self.thunk(expr)?);
        let mut row = self.prop(key, at, thunk, Word::Null)?;
        if !expr.level.is_public() {
            row.push(("level", Word::Int(number(expr.level))));
        }
        Ok(row)
    }

    /// A property with a sequence.
    fn seq_prop(&mut self, key: &str, seq: &'a Sequence) -> Result<Row, Error> {
        let name = self.sequence(seq)?;
        self.prop(key, &seq.at, Word::Null, Word::Ptr(name))
    }

    /// `each`, `concurrency`, `maxFailures` and `sharedLimit`.
    fn repetition(
        &mut self,
        each: Option<&Each>,
        concurrency: Option<&Limit>,
        max_failures: Option<&Limit>,
        shared: Option<&Limit>,
        props: &mut Vec<Row>,
    ) -> Result<(), Error> {
        if let Some(each) = each {
            props.push(self.value_prop("each", &each.source)?);
        }
        for (key, limit) in [
            ("concurrency", concurrency),
            ("maxFailures", max_failures),
            ("sharedLimit", shared),
        ] {
            if let Some(limit) = limit {
                props.push(self.value_prop_at(key, &limit.at, &limit.value)?);
            }
        }
        Ok(())
    }

    /// The guard, the title and the policies, in the order in which the
    /// engine evaluates them.
    fn head(
        &mut self,
        guard: Option<&Expr>,
        title: Option<&Expr>,
        policies: &[rcl_plan::Policy],
        props: &mut Vec<Row>,
    ) -> Result<(), Error> {
        if let Some(guard) = guard {
            props.push(self.value_prop("when", guard)?);
        }
        if let Some(title) = title {
            props.push(self.value_prop("title", title)?);
        }
        for policy in policies {
            let key = format!("policy.{}", policy.name);
            props.push(self.value_prop_at(&key, &policy.at, &policy.value)?);
        }
        Ok(())
    }

    /// `on failure` and `always`.
    fn hooks(&mut self, hooks: Option<&'a Hooks>, props: &mut Vec<Row>) -> Result<(), Error> {
        let Some(hooks) = hooks else {
            return Ok(());
        };
        if let Some(seq) = &hooks.on_failure {
            props.push(self.seq_prop("on failure", seq)?);
        }
        if let Some(seq) = &hooks.always {
            props.push(self.seq_prop("always", seq)?);
        }
        Ok(())
    }

    /// The array of the properties of a step.
    fn props(&mut self, rows: &[Row]) -> Result<(Word, u64), Error> {
        let name = self.name("props");
        self.array(&name, "rcl_prop", rows)
    }

    /// The row of an invocation of an operation or a module.
    fn invocation(&mut self, op: &'a Operation) -> Result<Row, Error> {
        let kind = self.kind("invocation")?;
        let pos = self.pos(&op.at);
        let slot = self.step_slot(op.name);
        let body = match &op.module {
            Some(invoked) => ("module", Word::Ptr(self.module_table(invoked)?)),
            None => (
                "op",
                Word::Ptr(self.operation(operation_name(op))?.symbol.clone()),
            ),
        };
        let hooks = op.hooks.as_ref().and_then(|h| h.result);
        self.enter_step(op.each.as_ref(), &[op.result, hooks])?;
        let mut props = Vec::new();
        self.repetition(
            op.each.as_ref(),
            op.concurrency.as_ref(),
            op.max_failures.as_ref(),
            op.shared_limit.as_ref(),
            &mut props,
        )?;
        self.head(
            op.guard.as_ref(),
            op.title.as_ref(),
            &op.policies,
            &mut props,
        )?;
        let mut args = Vec::new();
        for arg in &op.args {
            args.push(self.arg(arg, arg.value.level)?);
        }
        // A secret of the module protects its value, whatever level the
        // caller gives it (secrets.md, section 6).
        for arg in &op.using {
            args.push(self.arg(arg, Level::Sensitive)?);
        }
        // The target is named by the first word of the head.
        if op.target.is_some() {
            props.push(self.session_prop("target", &op.at, op.target)?);
        }
        for bound in &op.sessions {
            props.push(self.session_prop("using", &bound.at, bound.session)?);
        }
        if let Some(output) = &op.output {
            props.push(self.value_prop("output", output)?);
        }
        self.hooks(op.hooks.as_ref(), &mut props)?;
        for notify in &op.notify {
            let seq = self.handlers.get(&notify.handler).cloned().ok_or_else(|| {
                Error(format!(
                    "{}: the handler is not in a scope of the step",
                    notify.at
                ))
            })?;
            props.push(self.prop("notify", &notify.at, Word::Null, Word::Ptr(seq))?);
        }
        if op.defer_handlers {
            props.push(self.prop("deferHandlers", &op.at, Word::Null, Word::Null)?);
        }
        self.frames.pop();
        let table = self.name("args");
        let (args, arg_count) = self.array(&table, "rcl_arg", &args)?;
        let (props, prop_count) = self.props(&props)?;
        let mut row = vec![
            ("kind", Word::Int(kind)),
            body,
            ("pos", Word::Int(pos)),
            ("slot", Word::Int(slot)),
            ("args", args),
            ("arg_count", Word::Int(arg_count)),
            ("props", props),
            ("prop_count", Word::Int(prop_count)),
        ];
        if !op.sensitive.is_empty() {
            let fields: Vec<Row> = op
                .sensitive
                .iter()
                .map(|name| {
                    vec![
                        ("ptr", Word::Ptr(self.strings.get(name))),
                        ("len", Word::Int(len(name))),
                    ]
                })
                .collect();
            let name = self.name("sensitive");
            let (fields, count) = self.array(&name, "rcl_field", &fields)?;
            row.push(("sensitive", fields));
            row.push(("sensitive_count", Word::Int(count)));
        }
        if op.private {
            row.push(("private", Word::Int(1)));
        }
        Ok(row)
    }

    /// The row of a group.
    fn group(&mut self, group: &'a Group) -> Result<Row, Error> {
        let kind = self.kind("group")?;
        let pos = self.pos(&group.at);
        let slot = self.step_slot(group.name);
        let hooks = group.hooks.as_ref().and_then(|h| h.result);
        self.enter_step(group.each.as_ref(), &[hooks])?;
        let mut props = Vec::new();
        self.repetition(
            group.each.as_ref(),
            group.concurrency.as_ref(),
            group.max_failures.as_ref(),
            group.shared_limit.as_ref(),
            &mut props,
        )?;
        self.head(
            group.guard.as_ref(),
            Some(&group.title),
            &group.policies,
            &mut props,
        )?;
        // `on` can name a session of the steps of the group.
        let steps = self.seq_prop("steps", &group.steps)?;
        if let Some(on) = &group.on {
            props.push(self.session_prop("on", &on.at, Some(on.session))?);
        }
        props.push(steps);
        if group.defer_handlers {
            props.push(self.prop("deferHandlers", &group.at, Word::Null, Word::Null)?);
        }
        self.hooks(group.hooks.as_ref(), &mut props)?;
        self.frames.pop();
        let (props, prop_count) = self.props(&props)?;
        Ok(vec![
            ("kind", Word::Int(kind)),
            ("pos", Word::Int(pos)),
            ("slot", Word::Int(slot)),
            ("props", props),
            ("prop_count", Word::Int(prop_count)),
        ])
    }

    /// The row of a `match` step: the subject, a row for each pattern, and
    /// `else`.
    fn match_step(&mut self, step: &'a MatchStep) -> Result<Row, Error> {
        let kind = self.kind("match")?;
        let pos = self.pos(&step.at);
        let slot = self.step_slot(step.name);
        self.enter_step(None, &[])?;
        let mut props = vec![self.value_prop("subject", &step.subject)?];
        for case in &step.cases {
            let seq = self.sequence(&case.steps)?;
            for pattern in &case.patterns {
                let kind = match pattern {
                    rcl_plan::MatchPattern::String(value) => ExprKind::String {
                        value: value.clone(),
                    },
                    rcl_plan::MatchPattern::Int(value) => ExprKind::Int { value: *value },
                    rcl_plan::MatchPattern::Bool(value) => ExprKind::Bool { value: *value },
                };
                // The plan keeps the position of the first pattern of a
                // case only.
                let constant = Expr {
                    ty: pattern.ty(),
                    at: case.steps.at.clone(),
                    level: rcl_plan::Level::Public,
                    kind,
                };
                let thunk = Word::Ptr(self.thunk(&constant)?);
                props.push(self.prop("case", &case.steps.at, thunk, Word::Ptr(seq.clone()))?);
            }
        }
        if let Some(fallback) = &step.fallback {
            props.push(self.seq_prop("else", fallback)?);
        }
        self.frames.pop();
        let (props, prop_count) = self.props(&props)?;
        Ok(vec![
            ("kind", Word::Int(kind)),
            ("pos", Word::Int(pos)),
            ("slot", Word::Int(slot)),
            ("props", props),
            ("prop_count", Word::Int(prop_count)),
        ])
    }

    /// The `rcl_manages` of an operation that is `module`.
    fn managed(&mut self, module: &Module, manages: &Manages) -> Result<Word, Error> {
        let mut indexes = Vec::new();
        for key in &manages.key {
            let index = module.param(key);
            let index =
                index.ok_or_else(|| Error(format!("no parameter {key} names {}", manages.kind)))?;
            indexes.push(format!("i64 {index}"));
        }
        let mut row = vec![
            ("kind", Word::Ptr(self.strings.get(&manages.kind))),
            ("kind_len", Word::Int(len(&manages.kind))),
        ];
        if !indexes.is_empty() {
            let name = self.name("key");
            let _ = writeln!(
                self.tables,
                "@{name} = private unnamed_addr constant [{} x i64] [{}]",
                indexes.len(),
                indexes.join(", ")
            );
            row.push(("key", Word::Ptr(name)));
            row.push(("key_count", Word::Int(len_of(&indexes))));
        }
        if manages.part {
            row.push(("part", Word::Int(1)));
        }
        let (ty, value) = self.row("rcl_manages", &row)?;
        let name = self.name("manages");
        let _ = writeln!(self.tables, "@{name} = private constant {ty} {value}");
        Ok(Word::Ptr(name))
    }

    /// The `rcl_module` of an invocation: one for each pair of a module
    /// and a name. The tables of the module itself are written once, by
    /// [`Gen::module_tables`].
    fn module_table(&mut self, invoked: &'a Invoked) -> Result<String, Error> {
        let plan: &'a Plan = self.plan;
        let timeout = match invoked.timeout.as_ref().map(|e| &e.kind) {
            None => None,
            Some(ExprKind::Duration { nanos }) => Some(*nanos),
            Some(_) => {
                return Err(Error(format!(
                    "the default deadline of {} is not a duration",
                    invoked.name
                )));
            }
        };
        let key = (
            invoked.module,
            invoked.name.clone(),
            invoked.operation,
            timeout,
        );
        if let Some(name) = self.modules.get(&key) {
            return Ok(name.clone());
        }
        let module = plan
            .modules
            .get(invoked.module as usize)
            .ok_or_else(|| Error(format!("the module {} is not in the plan", invoked.module)))?;
        let seq = match self.module_seqs.get(&invoked.module) {
            Some(seq) => seq.clone(),
            None => {
                let seq = self.name("seq");
                self.module_seqs.insert(invoked.module, seq.clone());
                self.module_queue.push(invoked.module);
                seq
            }
        };
        let param_count = inputs(&module.scenario).count();
        let params = if param_count == 0 {
            Word::Null
        } else {
            Word::Ptr(self.params_name(Some(invoked.module)))
        };
        let timeout = match &invoked.timeout {
            Some(expr) => Word::Ptr(self.thunk(expr)?),
            None => Word::Null,
        };
        let file = &module.scenario.file;
        let origins = self.plan.origins.get(&**file);
        let file = origins.and_then(|o| o.first()).map_or(file, |o| &o.file);
        let mut row = vec![
            ("name", Word::Ptr(self.strings.get(&invoked.name))),
            ("name_len", Word::Int(len(&invoked.name))),
            ("file", Word::Ptr(self.strings.get(file))),
            ("file_len", Word::Int(len(file))),
            ("params", params),
            ("param_count", Word::Int(param_count as u64)),
            ("seq", Word::Ptr(seq)),
        ];
        if invoked.operation {
            row.push(("operation", Word::Int(1)));
        }
        if invoked.once {
            row.push(("once", Word::Int(1)));
        }
        if let Some(manages) = &invoked.manages {
            row.push(("manages", self.managed(module, manages)?));
        }
        if timeout != Word::Null {
            row.push(("timeout", timeout));
        }
        let (ty, value) = self.row("rcl_module", &row)?;
        let name = self.name("module");
        let _ = writeln!(self.tables, "@{name} = private constant {ty} {value}");
        self.modules.insert(key, name.clone());
        Ok(name)
    }
}
