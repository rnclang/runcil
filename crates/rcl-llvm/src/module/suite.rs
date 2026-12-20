//! A native suite has one entry and one check function per selected test.
//! Neither the parameter table nor the steps of any scenario are used.

use rcl_plan::{ExprKind, Plan, TemplateTest};

use super::{Body, Error, Gen, INTERFACE, Pack, Row, Word, finish, generator, len, positions};

/// The checked tests selected from one entry in a test command.
pub struct TestFile<'a> {
    /// Source files and template definitions available to these tests.
    pub plan: &'a Plan,
    /// Snapshot of the files read for this entry.
    pub store: &'a rcl_plan::ResourceStore,
    /// Only tests of the entry, in declaration order.
    pub tests: &'a [TemplateTest],
    /// Directory to prepend to project-relative paths in reports. This
    /// distinguishes equal file names in separate projects.
    pub prefix: &'a str,
}

/// Write a single test program. It uses the same expression thunks and
/// render service as [super::generate]. The runtime supplies a fresh
/// context for each test, reports failures and continues after errors.
///
/// # Errors
///
/// The input must contain at least one file. Report invalid plans and
/// tests or a missing part of the pack interface.
pub fn generate_tests(files: &[TestFile<'_>], pack: &Pack) -> Result<String, Error> {
    let first = files
        .first()
        .ok_or_else(|| Error("building a test suite needs a file".into()))?;
    let mut g = generator(first.plan, pack, first.store)?;
    let mut tests = Vec::new();
    for (index, file) in files.iter().enumerate() {
        if index != 0 {
            file.plan
                .validate()
                .map_err(|e| Error(format!("invalid plan: {e}")))?;
            g.plan = file.plan;
            g.store = file.store;
            g.templates = file.plan.templates.iter().map(|t| (&t.id, t)).collect();
        }
        file.plan
            .validate_tests(file.tests)
            .map_err(|e| Error(format!("invalid tests: {e}")))?;
        // A logical module name belongs to its own project. LLVM globals
        // use unique numbers across the entire program.
        g.prefix = file.prefix;
        g.template_ids.clear();
        let start = g.pending.len();
        for test in file.tests {
            tests.push(g.test(test)?);
        }
        g.template_tables(start)?;
    }
    let table = g.array("tests", "rcl_test", &tests)?;
    let positions = positions(&mut g)?;
    let mut body = Body::new();
    g.call(&mut body, &format!("rcl_abi_{INTERFACE}"), &[])?;
    let status = g
        .call(
            &mut body,
            "rcl_run_tests",
            &[
                &positions.0.typed().1,
                &positions.1.to_string(),
                &table.0.typed().1,
                &table.1.to_string(),
            ],
        )?
        .ok_or_else(|| g.unknown("rcl_run_tests with a result"))?;
    Ok(finish(g, &body.finish_main(&status)))
}

impl Gen<'_> {
    fn test(&mut self, test: &TemplateTest) -> Result<Row, Error> {
        let ExprKind::Render { target, args } = &test.actual.kind else {
            return Err(Error(format!("{} needs a template", test.at)));
        };
        let mut body = Body::new();
        let actual = self.temp(&mut body);
        let expect = self.temp(&mut body);
        // Only explicit render calls contribute to the evaluation trace.
        self.render(&mut body, target, args, "-1", &actual)?;
        self.eval(&mut body, &test.expect, &expect)?;
        self.call(&mut body, "rcl_eq", &[&actual, &expect, "%out"])?;
        if self.pack.function("rcl_v_drop").is_none() {
            return Err(self.unknown("the function rcl_v_drop"));
        }
        let name = format!("test.{}", self.functions.len());
        self.functions.push(body.finish(&name, "rcl_v_drop"));
        Ok(vec![
            ("pos", Word::Int(self.pos(&test.at))),
            ("name", Word::Ptr(self.strings.get(&test.name))),
            ("name_len", Word::Int(len(&test.name))),
            ("check", Word::Ptr(name)),
        ])
    }
}
