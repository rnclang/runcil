//! The tables of the selection of a run by tags: for each sequence what its
//! steps are marked with and what they read (design/runtime.md, section
//! 13.25, of rnclang/rnclang). A program without a tag has none of them.

use std::fmt::Write as _;

use rcl_plan::{Expr, Operation, Read, Step, Tag, reads};

use super::{Error, Gen, Row, Word, len, len_of};

/// The symbol of the pack that links the pass before the run into a
/// program.
const SELECTION: &str = "rcl_selection";

/// Whether the argument `readOnly` of an invocation is the constant `true`.
/// Only an operation whose contract says that it depends on its arguments
/// has the argument.
fn read_only(op: &Operation) -> bool {
    op.args.iter().any(|arg| {
        arg.name == "readOnly" && arg.value.kind == rcl_plan::ExprKind::Bool { value: true }
    })
}

/// The number of rows of a step in the table of its sequence: one for each
/// value of a `values` block.
fn rows_of(step: &Step) -> u64 {
    match step {
        Step::Values(values) => len_of(&values.entries),
        _ => 1,
    }
}

impl<'a> Gen<'a> {
    /// Whether the program has a tag, so that it can select its steps.
    pub(super) fn tagged(&self) -> bool {
        !self.plan.tags.is_empty()
    }

    /// Gives every name that the steps of a sequence bind the address of its
    /// row in the table `table`.
    pub(super) fn name_rows(&mut self, table: &str, steps: &[Step]) -> Result<(), Error> {
        let words = self
            .pack
            .table("rcl_step")
            .ok_or_else(|| self.unknown("the table rcl_step"))?
            .fields
            .len();
        let mut index = 0;
        for step in steps {
            let row = |index| Word::Row(table.to_owned(), words, index);
            if let Step::Values(values) = step {
                for (at, entry) in (index..).zip(&values.entries) {
                    self.rows.insert(entry.var, row(at));
                }
            }
            if let Some(name) = step.name() {
                self.rows.insert(name, row(index));
            }
            index += rows_of(step);
        }
        Ok(())
    }

    /// An array of indexes into the tags of the program.
    fn tag_indexes(&mut self, tags: &[Tag]) -> (Word, u64) {
        if tags.is_empty() {
            return (Word::Null, 0);
        }
        let indexes: Vec<String> = tags
            .iter()
            .map(|tag| {
                let index = self.plan.tags.binary_search(&tag.name);
                format!("i64 {}", index.expect("the plan has every tag"))
            })
            .collect();
        let name = self.name("tags");
        let _ = writeln!(
            self.tables,
            "@{name} = private unnamed_addr constant [{} x i64] [{}]",
            indexes.len(),
            indexes.join(", ")
        );
        (Word::Ptr(name), len_of(&indexes))
    }

    /// The rows of what expressions read.
    fn read_rows<'e>(
        &mut self,
        exprs: impl IntoIterator<Item = &'e Expr>,
    ) -> Result<(Word, u64), Error> {
        let mut rows: Vec<Row> = Vec::new();
        for Read { var, at, output } in reads(self.vars, exprs) {
            let step = self
                .rows
                .get(&var)
                .cloned()
                .ok_or_else(|| Error(format!("{at}: no sequence around binds the name")))?;
            let mut row = vec![("step", step), ("pos", Word::Int(self.pos(at)))];
            if output {
                row.push(("output", Word::Int(1)));
            }
            rows.push(row);
        }
        let name = self.name("reads");
        self.array(&name, "rcl_read", &rows)
    }

    /// The `rcl_sel` of a sequence with the steps `steps` and the output
    /// `output`. `unit` has the tags of the file for the sequence of a
    /// scenario.
    pub(super) fn sel_table(
        &mut self,
        steps: &'a [Step],
        output: Option<&'a Expr>,
        unit: &[Tag],
    ) -> Result<Word, Error> {
        let mut rows = Vec::new();
        for step in steps {
            if let Step::Values(values) = step {
                for entry in &values.entries {
                    let (reads, count) = self.read_rows([&entry.value])?;
                    rows.push(vec![("reads", reads), ("read_count", Word::Int(count))]);
                }
                continue;
            }
            let (tags, tag_count) = self.tag_indexes(step.tags());
            let (reads, read_count) = self.read_rows(step.exprs())?;
            let mut row = vec![
                ("tags", tags),
                ("tag_count", Word::Int(tag_count)),
                ("reads", reads),
                ("read_count", Word::Int(read_count)),
            ];
            if matches!(step, Step::Operation(op) if read_only(op)) {
                row.push(("read_only", Word::Int(1)));
            }
            rows.push(row);
        }
        let table = self.name("sel.steps");
        let (steps, _) = self.array(&table, "rcl_sel_step", &rows)?;
        let (unit, unit_count) = self.tag_indexes(unit);
        let (output, output_count) = self.read_rows(output)?;
        let (ty, value) = self.row(
            "rcl_sel",
            &[
                ("steps", steps),
                ("unit_tags", unit),
                ("unit_tag_count", Word::Int(unit_count)),
                ("output_reads", output),
                ("output_read_count", Word::Int(output_count)),
            ],
        )?;
        let name = self.name("sel");
        let _ = writeln!(
            self.tables,
            "@{name} = private unnamed_addr constant {ty} {value}"
        );
        Ok(Word::Ptr(name))
    }

    /// The fields of `rcl_program` for a program with a tag. In the wrapper
    /// of a run over an inventory the selection starts at the module of the
    /// entry scenario (inventory.md, section 7.4).
    pub(super) fn program_tags(&mut self) -> Result<Row, Error> {
        let plan = self.plan;
        if plan.tags.is_empty() {
            return Ok(Row::new());
        }
        let rows: Vec<Row> = plan
            .tags
            .iter()
            .map(|tag| {
                vec![
                    ("name", Word::Ptr(self.strings.get(tag))),
                    ("name_len", Word::Int(len(tag))),
                ]
            })
            .collect();
        let name = format!("{}tags", self.case);
        let (tags, count) = self.array(&name, "rcl_tag", &rows)?;
        let mut row = vec![
            ("tags", tags),
            ("tag_count", Word::Int(count)),
            ("selection", Word::Ptr(SELECTION.to_owned())),
        ];
        if let Some(hosts) = &plan.hosts {
            let mut entries: Vec<String> = Vec::new();
            for id in &hosts.modules {
                let tables = self.modules.iter().filter(|((module, ..), _)| module == id);
                let before = entries.len();
                entries.extend(tables.map(|(_, table)| format!("ptr @{table}")));
                if entries.len() == before {
                    return Err(Error("the wrapper does not invoke its scenario".to_owned()));
                }
            }
            entries.sort();
            let name = format!("{}select", self.case);
            let count = entries.len();
            let _ = writeln!(
                self.tables,
                "@{name} = private unnamed_addr constant [{count} x ptr] [{}]",
                entries.join(", ")
            );
            row.push(("select", Word::Ptr(name)));
            row.push(("select_count", Word::Int(count as u64)));
        }
        Ok(row)
    }
}
