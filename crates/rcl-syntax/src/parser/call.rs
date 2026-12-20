//! Distinguish qualified calls with type arguments from fields and indexes.

use super::{Parser, R};
use crate::ast::{Call, CallArg, Expr, Ident};
use crate::token::Kind;
use rcl_diag::Code;

impl Parser<'_> {
    /// Look past a qualified name and a possible list of type arguments.
    /// Only a call may have an opening parenthesis immediately after it.
    fn follows_function_name(&self) -> bool {
        let mut i = 0;
        while self.nth(i).kind == Kind::Dot && self.nth(i + 1).kind == Kind::Ident {
            i += 2;
        }
        if self.nth(i).kind == Kind::LBracket {
            let mut depth = 1;
            i += 1;
            while depth > 0 {
                match self.nth(i).kind {
                    Kind::LBracket => depth += 1,
                    Kind::RBracket => depth -= 1,
                    Kind::Ident | Kind::Comma | Kind::Dot | Kind::Question => {}
                    _ => return false,
                }
                i += 1;
            }
        }
        self.nth(i).kind == Kind::LParen
    }

    pub(super) fn name_or_call(&mut self, head: Ident) -> R<Expr> {
        if !self.follows_function_name() {
            return Ok(Expr::Name(head));
        }
        let start = head.span;
        let mut path = vec![head];
        while self.peek().kind == Kind::Dot {
            self.bump();
            path.push(self.expect_ident("a function name")?);
        }
        let types = self.type_args()?;
        let open = self.expect(Kind::LParen, "\"(\" before arguments")?.span;
        let mut args = Vec::new();
        let mut named = false;
        let mut misplaced = false;
        while self.peek().kind != Kind::RParen {
            let name = if self.peek().kind == Kind::Ident && self.nth(1).kind == Kind::Colon {
                let key = self.bump();
                self.bump();
                named = true;
                Some(self.ident(key))
            } else {
                if named && !misplaced {
                    self.report(
                        Code::ConflictingParts,
                        self.position_of(self.peek()),
                        "positional arguments come before named arguments",
                    );
                    misplaced = true;
                }
                None
            };
            args.push(CallArg {
                name,
                value: self.expr()?,
            });
            if self.peek().kind != Kind::Comma {
                break;
            }
            self.bump();
        }
        let close = self.expect(Kind::RParen, "\",\" or \")\"")?.span;
        Ok(Expr::Call(Box::new(Call {
            path,
            types,
            args,
            parens: open.to(close),
            span: start.to(close),
        })))
    }
}
