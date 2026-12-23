//! Write only the templates reached by the program being built.
//! The queue keeps generation iterative even for a long chain of calls.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use rcl_plan::{TemplateArg, TemplateId};

use super::{Body, Error, Gen, Row, Word, len_of};

impl Gen<'_> {
    /// Evaluate into the caller's temporaries in source order. The
    /// temporary array itself is in the declaration order of the callee.
    /// Slots the caller leaves zeroed hold the missing value.
    pub(super) fn render(
        &mut self,
        body: &mut Body,
        target: &TemplateId,
        args: &[TemplateArg],
        pos: &str,
        dest: &str,
    ) -> Result<(), Error> {
        let template = self.templates[target];
        let index = *self.template_ids.entry(target.clone()).or_insert_with(|| {
            let id = self.pending.len();
            self.pending.push(template);
            id
        });
        let count = template.param_count();
        let pointer = if count == 0 {
            "null".to_owned()
        } else {
            let first = body.reserve(count);
            for arg in args {
                let ptr = body.slot(first + arg.slot as usize);
                self.eval(body, &arg.value, &ptr)?;
            }
            body.slot(first)
        };
        let name = format!("@template.{index}");
        self.call_checked(body, "rcl_render", &["%ctx", pos, &name, &pointer, dest])
    }

    /// The fields `reads` and `read_count` of a row with a default: the
    /// rows of the same array that the default reads.
    pub(super) fn reads<T: std::fmt::Display>(&mut self, rows: &[T]) -> Row {
        if rows.is_empty() {
            return Vec::new();
        }
        let name = self.name("reads");
        let words: Vec<String> = rows.iter().map(|r| format!("i64 {r}")).collect();
        let _ = writeln!(
            self.tables,
            "@{name} = private unnamed_addr constant [{} x i64] [{}]",
            words.len(),
            words.join(", ")
        );
        vec![
            ("reads", Word::Ptr(name)),
            ("read_count", Word::Int(len_of(rows))),
        ]
    }

    /// The thunks for each template use local slots starting at zero.
    /// Their expressions can append templates to the same queue.
    pub(super) fn template_tables(&mut self, first: usize) -> Result<(), Error> {
        let frames = std::mem::take(&mut self.frames);
        let vars = self.vars;
        let mut i = first;
        while let Some(&template) = self.pending.get(i) {
            self.vars = &template.variables;
            self.frames = vec![
                template
                    .variables
                    .iter()
                    .filter(|v| v.kind != rcl_plan::VarKind::Collect)
                    .map(|v| (v.id, u64::from(v.id)))
                    .collect(),
            ];
            // The place of the default of each parameter among the rows.
            let mut places = BTreeMap::new();
            for (index, _) in (0u32..)
                .zip(&template.params)
                .filter(|(_, p)| p.default.is_some())
            {
                places.insert(index, places.len());
            }
            let mut rows = Vec::new();
            for param in &template.params {
                let Some(default) = &param.default else {
                    continue;
                };
                let mut row = vec![
                    ("slot", Word::Int(param.var.into())),
                    ("init", Word::Ptr(self.thunk(default)?)),
                ];
                let reads: Vec<_> = param.reads.iter().filter_map(|r| places.get(r)).collect();
                row.extend(self.reads(&reads));
                rows.push(row);
            }
            for entry in &template.bindings {
                rows.push(vec![
                    ("slot", Word::Int(entry.var.into())),
                    ("init", Word::Ptr(self.thunk(&entry.value)?)),
                ]);
            }
            let bindings = self.array(&format!("bindings.{i}"), "rcl_binding", &rows)?;
            let body = self.thunk(&template.body)?;
            let (ty, value) = self.row(
                "rcl_template",
                &[
                    ("param_count", Word::Int(template.param_count() as u64)),
                    ("slots", Word::Int(len_of(&template.variables))),
                    ("bindings", bindings.0),
                    ("binding_count", Word::Int(bindings.1)),
                    ("body", Word::Ptr(body)),
                ],
            )?;
            let _ = writeln!(
                self.tables,
                "@template.{i} = private unnamed_addr constant {ty} {value}"
            );
            i += 1;
        }
        self.frames = frames;
        self.vars = vars;
        Ok(())
    }
}
