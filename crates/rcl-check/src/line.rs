//! The insertions of a template that have other text on their line. A value
//! with a line break there would add a line that the author did not write
//! (language.md, section 22.1).

use std::collections::HashMap;

use rcl_diag::Span;
use rcl_plan::{Expr, ExprKind, Type};
use rcl_syntax::ast::{self, ArgValue, BinOp, Piece};

use crate::expr::ungroup;
use crate::{Checker, Place};

/// The values that the text of a template inserts beside other text of their
/// line, with the dollar signs of their insertions.
fn lines(text: &ast::Expr) -> HashMap<Span, Span> {
    let mut out = HashMap::new();
    part(text, text.span(), Beside::default(), &mut out);
    out
}

/// The sides of a place that have other text on the same line.
#[derive(Clone, Copy, Default)]
struct Beside {
    before: bool,
    after: bool,
}

/// Goes through an expression whose value is a part of the text. A literal
/// there is text of the template too, also in a branch or a case, as an
/// operand of `+` or `??`, and as an element that `join` puts together.
fn part(expr: &ast::Expr, dollar: Span, beside: Beside, out: &mut HashMap<Span, Span>) {
    match ungroup(expr) {
        ast::Expr::Str(literal) => pieces(&literal.pieces, beside, out),
        ast::Expr::Conditional {
            value, fallback, ..
        } => {
            part(value, dollar, beside, out);
            part(fallback, dollar, beside, out);
        }
        ast::Expr::Match(value) => {
            for arm in &value.arms {
                part(&arm.value, dollar, beside, out);
            }
        }
        ast::Expr::Binary {
            op: BinOp::Coalesce,
            left,
            right,
            ..
        } => {
            part(left, dollar, beside, out);
            part(right, dollar, beside, out);
        }
        ast::Expr::Binary {
            op: BinOp::Add,
            left,
            right,
            ..
        } => {
            let after = edge(right, false).unwrap_or(beside.after);
            part(left, dollar, Beside { after, ..beside }, out);
            let before = edge(left, true).unwrap_or(beside.before);
            part(right, dollar, Beside { before, ..beside }, out);
        }
        other if encodes(other) => {}
        other => match joined(other) {
            Some((items, separator)) => {
                // Text of the line can come from a neighbor of an element,
                // and the first and the last one have the text around the
                // call beside them.
                let near = |backward| {
                    let all =
                        |found, item: &&ast::Expr| found || edge(item, backward) == Some(true);
                    edge(separator, backward).unwrap_or_else(|| items.iter().fold(false, all))
                };
                let inside = Beside {
                    before: beside.before || near(true),
                    after: beside.after || near(false),
                };
                for item in items {
                    part(item, dollar, inside, out);
                }
                part(separator, dollar, inside, out);
            }
            None => mark(other.span(), dollar, beside, out),
        },
    }
}

/// Whether `expr` is a call of `json`, also as the last stage of a pipeline.
/// Its text has a line break only where the template asks for lines with
/// `indent`: a line break of the data is an escape.
fn encodes(expr: &ast::Expr) -> bool {
    let call = match expr {
        ast::Expr::Call(call) => &**call,
        ast::Expr::Pipeline { stages, .. } => match stages.last() {
            Some(stage) => &stage.call,
            None => return false,
        },
        _ => return false,
    };
    matches!(&*call.path, [name] if name.name == "json")
}

/// The elements and the separator of a call of `join`, also as a stage of a
/// pipeline, if the template writes the elements: in a list display or in a
/// comprehension.
fn joined(expr: &ast::Expr) -> Option<(Vec<&ast::Expr>, &ast::Expr)> {
    let named = |call: &ast::Call| matches!(&*call.path, [name] if name.name == "join");
    let (list, separator) = match expr {
        ast::Expr::Call(call) if named(call) => match &*call.args {
            [list, separator] if list.name.is_none() => (&list.value, &separator.value),
            _ => return None,
        },
        ast::Expr::Pipeline { input, stages, .. } => match &**stages {
            [stage] if named(&stage.call) => match &*stage.call.args {
                [separator] => (&**input, &separator.value),
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    };
    let items = match ungroup(list) {
        ast::Expr::List { items, .. } => items.iter().collect(),
        ast::Expr::Collect(collect) => match collect.item.as_deref() {
            Some(ArgValue::Expr(item)) => vec![item],
            _ => return None,
        },
        _ => return None,
    };
    Some((items, separator))
}

/// Whether the line of the text that `expr` gives has anything but spaces at
/// its end, or at its start: what a neighbor finds beside it. `None` if a
/// literal ends before its line does, and for a value, whose text the author
/// did not write.
fn edge(expr: &ast::Expr, backward: bool) -> Option<bool> {
    let both = |a: Option<bool>, b: Option<bool>| match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    };
    match ungroup(expr) {
        ast::Expr::Str(literal) if backward => other_text(literal.pieces.iter().rev(), true),
        ast::Expr::Str(literal) => other_text(literal.pieces.iter(), false),
        ast::Expr::Conditional {
            value, fallback, ..
        } => both(edge(value, backward), edge(fallback, backward)),
        ast::Expr::Match(value) => value
            .arms
            .iter()
            .map(|arm| edge(&arm.value, backward))
            .reduce(both)
            .flatten(),
        ast::Expr::Binary {
            op: BinOp::Add,
            left,
            right,
            ..
        } => {
            let (near, far) = if backward {
                (right, left)
            } else {
                (left, right)
            };
            edge(near, backward).or_else(|| edge(far, backward))
        }
        _ => None,
    }
}

fn mark(value: Span, dollar: Span, beside: Beside, out: &mut HashMap<Span, Span>) {
    if beside.before || beside.after {
        out.insert(value, dollar);
    }
}

fn pieces(pieces: &[Piece], beside: Beside, out: &mut HashMap<Span, Span>) {
    for (i, piece) in pieces.iter().enumerate() {
        let beside = Beside {
            before: other_text(pieces[..i].iter().rev(), true).unwrap_or(beside.before),
            after: other_text(pieces[i + 1..].iter(), false).unwrap_or(beside.after),
        };
        match piece {
            Piece::Name(id) => {
                let dollar = Span {
                    start: id.span.start - 1,
                    end: id.span.end,
                };
                mark(id.span, dollar, beside, out);
            }
            Piece::Insert { expr, span } => part(expr, *span, beside, out),
            Piece::Text { .. } | Piece::Escape { .. } | Piece::Fragments { .. } => {}
        }
    }
}

/// Whether the line goes on with anything but spaces in the pieces, which
/// start at the insertion. `None` if they end before the line does.
fn other_text<'a>(pieces: impl Iterator<Item = &'a Piece>, backward: bool) -> Option<bool> {
    let end = |c: char| match c {
        ' ' => None,
        '\n' => Some(false),
        _ => Some(true),
    };
    pieces
        .map(|piece| match piece {
            Piece::Text { text, .. } if backward => text.chars().rev().find_map(end),
            Piece::Text { text, .. } => text.chars().find_map(end),
            Piece::Escape { ch, .. } => end(*ch),
            Piece::Name(_) | Piece::Insert { .. } => Some(true),
            // Fragments have lines of their own.
            Piece::Fragments { .. } => Some(false),
        })
        .find_map(|found| found)
}

impl Checker<'_> {
    /// The text of a template or of a section. A span does not name its file,
    /// so the insertions are known only while their text is checked.
    pub(crate) fn template_text(&mut self, text: &ast::Expr, place: Place) -> Option<Expr> {
        let around = std::mem::replace(&mut self.lines, lines(text));
        let value = self.value(text, place, Some(&Type::String));
        self.lines = around;
        if let Some(value) = &value {
            self.inserted.text(value);
        }
        value
    }

    /// The value at `span`, with the check of its line breaks if it stands
    /// beside other text of a template.
    pub(crate) fn one_line(&self, span: Span, value: Expr) -> Expr {
        match self.lines.get(&span) {
            Some(dollar) if value.ty == Type::String => Expr {
                ty: Type::String,
                at: self.pos(*dollar),
                level: value.level,
                kind: ExprKind::Line {
                    text: Box::new(value),
                },
            },
            _ => value,
        }
    }
}
