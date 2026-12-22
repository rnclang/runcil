//! Canonical case headers and one-line invocations (format.md, section 9.8).

use super::{INDENT, Printer};
use rcl_syntax::ast::{Case, CaseHead, Item, MatchStep, MatchValue};

impl Printer<'_> {
    pub(super) fn match_value(&mut self, value: &MatchValue, indent: usize) -> String {
        let mut out = format!("match {}", self.expr_at(&value.subject, indent));
        for arm in &value.arms {
            let head = self.case_head(&arm.head);
            let line = self.after(&head, &arm.value, indent + INDENT);
            out.push_str("\n    ");
            out.push_str(&line.replace('\n', "\n    "));
        }
        out
    }

    pub(super) fn match_step(&mut self, step: &MatchStep, indent: usize) {
        self.attached(&step.directives, &[], indent);
        let mut line = format!("match {}", self.expr_at(&step.subject, indent));
        if let Some(alias) = &step.alias {
            line.push_str(" as ");
            line.push_str(&alias.name);
        }
        line.push(':');
        self.unit(indent, step.header.start, step.header.end, &line);
        for case in &step.cases {
            self.case(case, indent + INDENT);
        }
        self.block_end(self.column(step.header.start), indent + INDENT);
    }

    fn case_head(&mut self, head: &CaseHead) -> String {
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
        let col = self.column(case.span.start);
        if case.line && !case.head.patterns.is_empty()
            && case.output.is_none()
            && let [Item::Invoke(inv)] = case.items.as_slice()
            && inv.caption.is_none()
            // Probing a block would print every nested hook a second time.
            && !inv.props.iter().any(super::block_property)
            && !self.has_comment(case.span.start, case.span.end, true, col)
        {
            // Measure the whole line, with the patterns and any comment.
            let mut probe = Printer {
                text: self.text,
                source: self.source,
                tokens: self.tokens,
                comments: &[],
                literal_ends: self.literal_ends,
                kept_ends: self.kept_ends,
                next: 0,
                embedded: Default::default(),
                expanded: Default::default(),
                prev_end: None,
                out: String::new(),
            };
            probe.invoke(inv, 0);
            let line = format!("{head} {}", probe.out.trim_end_matches('\n'));
            if self.fits(indent, &line, case.span.end) {
                self.unit(indent, case.span.start, case.span.end, &line);
                return;
            }
        }
        self.unit(indent, case.head.span.start, case.head.span.end, &head);
        self.statements(&case.items, case.output.as_ref(), indent + INDENT);
        self.block_end(col, indent + INDENT);
    }
}
