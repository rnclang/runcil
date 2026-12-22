//! The condition of a build target (language.md, section 40.4, and
//! `BuildCondition` of grammar.ebnf). It has a static form of its own and
//! reads no name of the scenario: `build` is always the target there.
//! Another construct is `RCL1101` at its first token.

use super::{Kind, Parser, R};
use crate::ast::{BinOp, Expr};

/// What the parser expects where a condition starts.
const ATOM: &str = "a condition of the build target: build.os, build.arch, a string literal, \
                    true, false or \"(\"";

impl Parser<'_> {
    /// `BuildValues` after a selector: a string literal, or a nonempty
    /// list of string literals.
    pub(super) fn build_values(&mut self) -> R<Expr> {
        if self.peek().kind == Kind::LBracket {
            self.build_list()
        } else {
            self.build_string()
        }
    }

    /// `BuildOr`: the condition of a directive without a selector.
    pub(super) fn build_condition(&mut self) -> R<Expr> {
        let depth = self.depth;
        self.enter()?;
        let result = self.build_or();
        self.depth = depth;
        result
    }

    /// `BuildAnd ("or" BuildAnd)*`.
    fn build_or(&mut self) -> R<Expr> {
        let mut left = self.build_and()?;
        while self.is_word(self.peek(), "or") {
            let op = self.bump().span;
            let right = self.build_and()?;
            left = self.binary(BinOp::Or, op, left, right);
        }
        Ok(left)
    }

    /// `BuildNot ("and" BuildNot)*`.
    fn build_and(&mut self) -> R<Expr> {
        let mut left = self.build_not()?;
        while self.is_word(self.peek(), "and") {
            let op = self.bump().span;
            let right = self.build_not()?;
            left = self.binary(BinOp::And, op, left, right);
        }
        Ok(left)
    }

    /// `"not" BuildNot | BuildTest`.
    fn build_not(&mut self) -> R<Expr> {
        if !self.is_word(self.peek(), "not") {
            return self.build_test();
        }
        let op = self.bump().span;
        let depth = self.depth;
        self.enter()?;
        let operand = self.build_not();
        self.depth = depth;
        Ok(Expr::Not {
            op,
            operand: Box::new(operand?),
        })
    }

    /// `BuildAtom (("==" | "!=") BuildAtom | ("in" | "not" "in") BuildList)?`.
    fn build_test(&mut self) -> R<Expr> {
        let left = self.build_atom()?;
        let token = self.peek();
        let op = match token.kind {
            Kind::Eq => BinOp::Eq,
            Kind::NotEq => BinOp::NotEq,
            _ if self.is_word(token, "in") => BinOp::In,
            _ if self.is_word(token, "not") && self.is_word(self.nth(1), "in") => BinOp::NotIn,
            _ => return Ok(left),
        };
        let mut span = self.bump().span;
        if op == BinOp::NotIn {
            span = span.to(self.bump().span);
        }
        let right = if matches!(op, BinOp::Eq | BinOp::NotEq) {
            self.build_atom()?
        } else if self.peek().kind == Kind::LBracket {
            self.build_list()?
        } else {
            return Err(self.unexpected(self.peek(), "\"[\" and a list of string literals"));
        };
        Ok(self.binary(op, span, left, right))
    }

    /// `"build" "." ID | BuildString | "true" | "false" | "(" BuildOr ")"`.
    fn build_atom(&mut self) -> R<Expr> {
        let token = self.peek();
        match &token.kind {
            Kind::Str(_) | Kind::Raw(_) => self.build_string(),
            Kind::LParen => {
                let open = self.bump().span;
                let depth = self.depth;
                self.enter()?;
                let inner = self.build_or();
                self.depth = depth;
                let inner = inner?;
                let close = self.expect(Kind::RParen, "\")\"")?.span;
                Ok(Expr::Paren {
                    inner: Box::new(inner),
                    span: open.to(close),
                })
            }
            Kind::Ident => match self.text(token.span) {
                word @ ("true" | "false") => {
                    self.bump();
                    Ok(Expr::Bool(word == "true", token.span))
                }
                "build" => {
                    let word = self.bump();
                    let base = self.ident(word);
                    let dot = self
                        .expect(Kind::Dot, "\".\" and a field of the build target")?
                        .span;
                    let name = self.expect_ident("a field of the build target")?;
                    Ok(Expr::Field {
                        base: Box::new(Expr::Name(base)),
                        dot,
                        name,
                    })
                }
                _ => Err(self.unexpected(token, ATOM)),
            },
            _ => Err(self.unexpected(token, ATOM)),
        }
    }

    /// `"[" BuildString ("," BuildString)* ","? "]"`.
    fn build_list(&mut self) -> R<Expr> {
        let open = self.bump().span;
        let mut items = vec![self.build_string()?];
        while self.peek().kind == Kind::Comma {
            self.bump();
            if self.peek().kind == Kind::RBracket {
                break;
            }
            items.push(self.build_string()?);
        }
        let close = self.expect(Kind::RBracket, "\",\" or \"]\"")?.span;
        Ok(Expr::List {
            items,
            span: open.to(close),
        })
    }

    /// `STR | RAW` without an insertion: `RCL1204` at the opening quote
    /// (language.md, section 33.15).
    fn build_string(&mut self) -> R<Expr> {
        let value = self.static_string("a string literal")?;
        Ok(Expr::Str(Box::new(value)))
    }
}
