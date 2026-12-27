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
            Some(list) => list.parts(dollar, beside, out),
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

/// A call of `join` whose elements the template writes.
struct Joined<'a> {
    items: Vec<&'a ast::Expr>,
    separator: &'a ast::Expr,
    /// The one element is that of a comprehension, which gives any number.
    repeated: bool,
}

impl Joined<'_> {
    /// The elements and the separator as parts of the text. Each of them has
    /// the nearest text of its neighbors beside it, and the first and the last
    /// one have the text around the call.
    fn parts(&self, dollar: Span, around: Beside, out: &mut HashMap<Span, Span>) {
        // The parts in their order: an index of the elements, or `None` for
        // the separator. Three rounds of a comprehension have every neighbor.
        let rounds = if self.repeated { 3 } else { 1 };
        let items = (0..rounds).flat_map(|_| 0..self.items.len());
        let mut order: Vec<Option<usize>> = items.flat_map(|i| [Some(i), None]).collect();
        order.pop();
        let ends = self.edges(true);
        let starts = self.edges(false);
        let mut beside = vec![Beside::default(); self.items.len() + 1];
        let place = |part: Option<usize>| part.unwrap_or(self.items.len());
        let mut before = None;
        for part in &order {
            beside[place(*part)].before |= before.unwrap_or(around.before);
            before = ends[place(*part)].or(before);
        }
        let mut after = None;
        for part in order.iter().rev() {
            beside[place(*part)].after |= after.unwrap_or(around.after);
            after = starts[place(*part)].or(after);
        }
        for (item, beside) in self.items.iter().zip(&beside) {
            part(item, dollar, *beside, out);
        }
        part(self.separator, dollar, beside[self.items.len()], out);
    }

    /// What [`edge`] says about each element, and at the end about the
    /// separator. A separator can hold another call, so it is read once and
    /// not for each of its places.
    fn edges(&self, backward: bool) -> Vec<Option<bool>> {
        let parts = self.items.iter().copied().chain([self.separator]);
        parts.map(|part| edge(part, backward)).collect()
    }

    /// What [`edge`] says about the text that the call gives.
    fn edge(&self, backward: bool) -> Option<bool> {
        let mut items = self.edges(backward);
        let separator = items.pop().flatten();
        if self.repeated {
            // There can be one element, several, or none.
            let item = items.first().copied().flatten();
            return item.or(separator).filter(|text| *text);
        }
        if backward {
            items.reverse();
        }
        let (first, rest) = items.split_first()?;
        if rest.is_empty() {
            return *first;
        }
        first
            .or(separator)
            .or_else(|| rest.iter().copied().flatten().next())
    }
}

/// The first answer of `edge` from the end of the items, or from their start.
fn nearest<T>(items: &[T], backward: bool, edge: fn(&T, bool) -> Option<bool>) -> Option<bool> {
    if backward {
        items.iter().rev().find_map(|item| edge(item, true))
    } else {
        items.iter().find_map(|item| edge(item, false))
    }
}

/// The parts of a call of `join`, also as a stage of a pipeline, if the
/// template writes the elements: in a list display or in a comprehension.
fn joined(expr: &ast::Expr) -> Option<Joined<'_>> {
    let named = |call: &ast::Call| matches!(&*call.path, [name] if name.name == "join");
    let (input, call) = match expr {
        ast::Expr::Call(call) if named(call) => (None, &**call),
        ast::Expr::Pipeline { input, stages, .. } => match &**stages {
            [stage] if named(&stage.call) => (Some(&**input), &stage.call),
            _ => return None,
        },
        _ => return None,
    };
    let (mut list, mut separator) = (input, None);
    for arg in &call.args {
        let place = match &arg.name {
            Some(name) if name.name == "items" => &mut list,
            Some(name) if name.name == "separator" => &mut separator,
            Some(_) => return None,
            None if list.is_none() => &mut list,
            None => &mut separator,
        };
        *place = Some(&arg.value);
    }
    let (items, repeated) = match ungroup(list?) {
        ast::Expr::List { items, .. } => (items.iter().collect(), false),
        ast::Expr::Collect(collect) => match collect.item.as_deref() {
            Some(ArgValue::Expr(item)) => (vec![item], true),
            _ => return None,
        },
        _ => return None,
    };
    Some(Joined {
        items,
        separator: separator?,
        repeated,
    })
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
        ast::Expr::Str(literal) => nearest(&literal.pieces, backward, piece_edge),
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
            op: BinOp::Coalesce,
            left,
            right,
            ..
        } => both(edge(left, backward), edge(right, backward)),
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
        other => joined(other)?.edge(backward),
    }
}

fn mark(value: Span, dollar: Span, beside: Beside, out: &mut HashMap<Span, Span>) {
    if beside.before || beside.after {
        out.insert(value, dollar);
    }
}

fn pieces(pieces: &[Piece], around: Beside, out: &mut HashMap<Span, Span>) {
    let mut after = vec![None; pieces.len()];
    let mut next = None;
    for (piece, after) in pieces.iter().zip(&mut after).rev() {
        *after = next;
        next = piece_edge(piece, false).or(next);
    }
    let mut before = None;
    for (piece, after) in pieces.iter().zip(after) {
        let beside = Beside {
            before: before.unwrap_or(around.before),
            after: after.unwrap_or(around.after),
        };
        before = piece_edge(piece, true).or(before);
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

/// Whether the line of a piece has anything but spaces at its end, or at its
/// start. `None` if the piece has only spaces.
fn piece_edge(piece: &Piece, backward: bool) -> Option<bool> {
    let end = |c: char| match c {
        ' ' => None,
        '\n' => Some(false),
        _ => Some(true),
    };
    match piece {
        Piece::Text { text, .. } if backward => text.chars().rev().find_map(end),
        Piece::Text { text, .. } => text.chars().find_map(end),
        Piece::Escape { ch, .. } => end(*ch),
        Piece::Name(_) | Piece::Insert { .. } => Some(true),
        // Fragments have lines of their own.
        Piece::Fragments { .. } => Some(false),
    }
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
    /// beside other text of a template. A value that can be absent, such as
    /// one before `??`, stays absent.
    pub(crate) fn one_line(&self, span: Span, value: Expr) -> Expr {
        match self.lines.get(&span) {
            Some(dollar) if value.ty.is_text() => Expr {
                ty: value.ty.clone(),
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
