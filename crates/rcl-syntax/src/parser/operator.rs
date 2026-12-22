//! Operators whose precedence or associativity differs from a simple
//! left-to-right sequence. Every pending operator uses the expression budget.

use super::{BinOp, Expr, Kind, Parser, R};
use crate::ast::Predicate;

impl Parser<'_> {
    /// Build the right spine from the last alternative back to the first.
    /// The condition itself is a coalesce expression.
    pub(super) fn conditional(&mut self) -> R<Expr> {
        let mut expr = self.coalesce()?;
        let mut pending = Vec::new();
        while self.is_word(self.peek(), "if") && !self.at_line_key() {
            self.enter()?;
            let keyword = self.bump().span;
            let condition = self.coalesce()?;
            if !self.is_word(self.peek(), "else") {
                return Err(self.unexpected(self.peek(), "else after the condition"));
            }
            let alternative = self.bump().span;
            pending.push((expr, keyword, condition, alternative));
            expr = self.coalesce()?;
        }
        for (value, keyword, condition, alternative) in pending.into_iter().rev() {
            expr = Expr::Conditional {
                value: Box::new(value),
                keyword,
                condition: Box::new(condition),
                alternative,
                fallback: Box::new(expr),
            };
        }
        Ok(expr)
    }

    fn coalesce(&mut self) -> R<Expr> {
        let depth = self.depth;
        let mut expr = self.or()?;
        let mut pending = Vec::new();
        while self.peek().kind == Kind::QuestionQuestion {
            self.enter()?;
            pending.push((expr, self.bump().span));
            expr = self.or()?;
        }
        self.depth = depth;
        for (left, op) in pending.into_iter().rev() {
            expr = self.binary(BinOp::Coalesce, op, left, expr);
        }
        Ok(expr)
    }

    /// The grammar permits only one comparison or test at this level.
    pub(super) fn test(&mut self) -> R<Expr> {
        let left = self.sum()?;
        let token = self.peek();
        if self.at_line_key() {
            return Ok(left);
        }
        let op = match token.kind {
            Kind::Eq => BinOp::Eq,
            Kind::NotEq => BinOp::NotEq,
            Kind::Lt => BinOp::Lt,
            Kind::Le => BinOp::Le,
            Kind::Gt => BinOp::Gt,
            Kind::Ge => BinOp::Ge,
            _ if self.is_word(token, "in") => BinOp::In,
            _ if self.is_word(token, "not") => self.not_in()?,
            _ if self.is_word(token, "is") || self.is_word(token, "has") => {
                return self.predicate(left);
            }
            _ => return Ok(left),
        };
        let mut span = self.bump().span;
        if op == BinOp::NotIn {
            span = span.to(self.bump().span);
        }
        let right = self.sum()?;
        Ok(self.binary(op, span, left, right))
    }

    /// `not` after an operand starts `not in`, so the first token that
    /// cannot continue is the one after it.
    pub(super) fn not_in(&mut self) -> R<BinOp> {
        if self.is_word(self.nth(1), "in") {
            return Ok(BinOp::NotIn);
        }
        self.bump();
        Err(self.unexpected(self.peek(), "\"in\" after not"))
    }

    fn predicate(&mut self, operand: Expr) -> R<Expr> {
        let op = self.bump();
        let test = if self.is_word(op, "has") {
            if !self.is_word(self.peek(), "value") {
                return Err(self.unexpected(self.peek(), "value after has"));
            }
            self.bump();
            Predicate::HasValue
        } else if self.is_word(self.peek(), "present") {
            self.bump();
            Predicate::Present
        } else if self.is_word(self.peek(), "missing") {
            self.bump();
            Predicate::Missing
        } else if self.is_word(self.peek(), "null") {
            self.bump();
            Predicate::Null
        } else {
            Predicate::Is(self.type_name()?)
        };
        Ok(Expr::Test {
            span: rcl_diag::Span::new(operand.span().start, self.last_end),
            operand: Box::new(operand),
            op: op.span,
            test: Box::new(test),
        })
    }

    fn sum(&mut self) -> R<Expr> {
        self.chain(Self::product, |p| match p.peek().kind {
            Kind::Plus => Some(BinOp::Add),
            Kind::Minus => Some(BinOp::Sub),
            _ => None,
        })
    }

    fn product(&mut self) -> R<Expr> {
        self.chain(Self::unary, |p| match p.peek().kind {
            Kind::Star => Some(BinOp::Mul),
            Kind::Slash => Some(BinOp::Div),
            Kind::Percent => Some(BinOp::Rem),
            _ => None,
        })
    }

    fn unary(&mut self) -> R<Expr> {
        let mut signs = Vec::new();
        let depth = self.depth;
        while self.peek().kind == Kind::Minus {
            self.enter()?;
            signs.push(self.bump().span);
        }
        let mut expr = self.postfix()?;
        self.depth = depth;
        for op in signs.into_iter().rev() {
            expr = Expr::Negative {
                op,
                operand: Box::new(expr),
            };
        }
        Ok(expr)
    }
}
