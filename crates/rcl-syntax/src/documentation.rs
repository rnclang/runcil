//! Documentation comments shared by command help and the reference views.

use rcl_diag::Span;

use crate::{Comment, Parsed};

impl Parsed {
    /// Plain text of the block immediately above a declaration, if any.
    /// The span can start at the name, after a keyword such as `primary`.
    pub fn documentation(&self, declaration: Span) -> Option<String> {
        let mut line = self.source.position(declaration.start).line;
        let indent = self
            .source
            .line(line)
            .bytes()
            .take_while(|&b| b == b' ')
            .count();
        let end = self
            .comments
            .partition_point(|c| c.span.start < declaration.start);
        let mut start = end;
        for comment in self.comments[..end].iter().rev() {
            let at = self.source.position(comment.span.start);
            if !comment.own_line
                || !comment.doc
                || at.line + 1 != line
                || at.column as usize != indent + 1
            {
                break;
            }
            line = at.line;
            start -= 1;
        }
        self.block(&self.comments[start..end])
    }

    /// The leading top-level block followed by a blank line or EOF. An ordinary
    /// preamble is allowed, but a declaration ends the search.
    pub fn file_documentation(&self) -> Option<String> {
        let start = self
            .comments
            .iter()
            .take_while(|c| c.token == 0)
            .position(|c| c.own_line && c.doc && self.source.position(c.span.start).column == 1)?;
        let mut line = self.source.position(self.comments[start].span.start).line;
        let mut end = start + 1;
        for comment in &self.comments[end..] {
            let at = self.source.position(comment.span.start);
            if !comment.own_line || !comment.doc || at.line != line + 1 || at.column != 1 {
                break;
            }
            end += 1;
            line = at.line;
        }
        let tail = &self.source.text()[self.comments[end - 1].span.end as usize..];
        if let Some((_, rest)) = tail.split_once('\n')
            && rest
                .lines()
                .next()
                .is_some_and(|line| !line.trim().is_empty())
        {
            return None;
        }
        self.block(&self.comments[start..end])
    }

    fn block(&self, comments: &[Comment]) -> Option<String> {
        let mut text = String::new();
        for (i, comment) in comments.iter().enumerate() {
            if i != 0 {
                text.push('\n');
            }
            let span = comment.span;
            let raw = &self.source.text()[span.start as usize + 2..span.end as usize];
            text.push_str(raw.strip_prefix(' ').unwrap_or(raw).trim_end());
        }
        (!text.trim().is_empty()).then_some(text)
    }
}
