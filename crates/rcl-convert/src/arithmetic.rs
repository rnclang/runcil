//! Validate arithmetic in the target language, including operations on
//! the result of a filter. The checker already knows the ranges, precision,
//! evaluation order and conditional evaluation of Runcil expressions.

use std::sync::LazyLock;

use rcl_contract::{Contract, Profile};
use rcl_diag::Code;

use crate::jinja::{Expr, Op};
use crate::play::{Play, Reason};
use crate::typed::{Ty, Typed};

/// The right operand of a Boolean operator or an arm of an `if` may be
/// discarded. Remember the first error until the choice is known.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum Arithmetic {
    #[default]
    Immediate,
    Conditional(Option<Code>),
}

fn arithmetic(e: &Expr) -> bool {
    match e {
        Expr::Neg(_) | Expr::Op(Op::Add | Op::Sub | Op::Mul | Op::Div, ..) => true,
        Expr::Filter(_, filter, _) => filter == "int",
        _ => false,
    }
}

// Use the expression without the surrounding declarations. Unknown names
// are expected. A dynamic operand can make the whole expression untypable
// here, so check the nested arithmetic before checking its parent.
fn problem(code: &str, nested: Option<Code>) -> Option<Code> {
    static CONTRACTS: LazyLock<Vec<Contract>> = LazyLock::new(rcl_contract::spec);
    static PROFILE: LazyLock<Profile> = LazyLock::new(|| Profile::all(&CONTRACTS));
    let source = format!("output: {code}\n");
    let parsed = rcl_syntax::parse("expression.rcl", source.as_bytes());
    let errors = rcl_check::check(&parsed, &CONTRACTS, &PROFILE).err()?;
    errors
        .into_iter()
        .map(|d| d.code)
        .find(|c| {
            matches!(
                c,
                Code::IntegerOverflow
                    | Code::DivisionByZero
                    | Code::NotFinite
                    | Code::ConversionFailed
            )
        })
        .or(nested)
}

pub(crate) const PREFIX: &str = "constant arithmetic: ";

impl Play<'_> {
    pub(crate) fn checked_value(
        &mut self,
        e: &Expr,
        translate: impl FnOnce(&mut Self) -> Result<Typed, Reason>,
    ) -> Result<Typed, Reason> {
        let (value, error) = if matches!(e, Expr::And(..) | Expr::Or(..) | Expr::If(..)) {
            let outer = std::mem::replace(&mut self.st.arithmetic, Arithmetic::Conditional(None));
            let result = translate(self);
            let inner = std::mem::replace(&mut self.st.arithmetic, outer);
            let value = result?;
            let Arithmetic::Conditional(Some(code)) = inner else {
                return Ok(value);
            };
            let error = problem(&value.code, Some(code));
            (value, error)
        } else {
            let value = translate(self)?;
            if !matches!(value.ty, Ty::Int | Ty::Float) || !arithmetic(e) {
                return Ok(value);
            }
            let error = problem(&value.code, None);
            (value, error)
        };
        let Some(error) = error else {
            return Ok(value);
        };
        if let Arithmetic::Conditional(first) = &mut self.st.arithmetic {
            first.get_or_insert(error);
            return Ok(value);
        }
        // Neither the checker message nor the input should quote the operands.
        let reason = match error {
            Code::IntegerOverflow => "a constant is outside the range of int",
            Code::DivisionByZero => "division by zero",
            Code::NotFinite => "a constant is outside the range of float",
            _ => "a constant cannot be parsed or converted without loss",
        };
        Err(format!("{PREFIX}{reason}"))
    }
}
