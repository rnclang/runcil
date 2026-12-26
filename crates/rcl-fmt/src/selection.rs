//! Canonical case headers and one-line invocations (format.md, section 9.8).

use super::{INDENT, Printer};
use rcl_diag::Span;
use rcl_syntax::ast::{Case, CaseHead, Item, MatchStep};

impl Printer<'_> {
    pub(super) fn match_step(&mut self, step: &MatchStep, indent: usize) {
        self.attached(&step.annotations, &[], indent);
        let header = step.header;
        let line = self.settle(indent, header.end, &|p| {
            let mut line = format!("match {}", p.expr(&step.subject));
            if let Some(alias) = &step.alias {
                line.push_str(" as ");
                line.push_str(&alias.name);
            }
            line.push(':');
            line
        });
        self.unit(indent, header.start, header.end, &line);
        for case in &step.cases {
            self.case(case, indent + INDENT);
        }
        self.block_end(self.column(header.start), indent + INDENT);
    }

    pub(super) fn case_head(&mut self, head: &CaseHead) -> String {
        if head.patterns.is_empty() {
            return "else:".to_owned();
        }
        let mut line = String::new();
        for pattern in &head.patterns {
            if !line.is_empty() {
                line.push_str(", ");
            }
            if pattern.minus.is_some() {
                line.push('-');
            }
            line.push_str(&self.expr(&pattern.literal));
        }
        line.push(':');
        line
    }

    fn case(&mut self, case: &Case, indent: usize) {
        let head = self.case_head(&case.head);
        let Span { start, end } = case.span;
        // Measure the whole line, with the patterns and any comment.
        if case.line
            && !case.head.patterns.is_empty()
            && case.output.is_none()
            && let [Item::Invoke(invoke)] = case.items.as_slice()
            && let Some(line) = self.compact(invoke)
            && let Some(line) = self.one_line(indent, start, end, format!("{head} {line}"))
        {
            self.unit(indent, start, end, &line);
            return;
        }
        self.unit(indent, case.head.span.start, case.head.span.end, &head);
        self.statements(&case.items, case.output.as_ref(), indent + INDENT);
        self.block_end(self.column(start), indent + INDENT);
    }
}
